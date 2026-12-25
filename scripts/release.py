#!/usr/bin/env python3
"""发布产物的清单、校验和汇总。只用标准库。

`release/targets.json` 写明发布哪些包；构建工作流、发布前核对、下载说明都从它生成。
用法见 docs/019-distribution.md。任何一项不合格都打印原因并以 1 退出。
"""

import argparse
import contextlib
import fnmatch
import hashlib
import json
import os
import platform
import plistlib
import re
import shutil
import signal
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MANIFEST = ROOT / "release" / "targets.json"
SUMS = "SHA256SUMS"
RECORD = ".record.json"
# 工作流里每一步都相同的参数，可以从环境变量取。
ENVIRONMENT = {"label": "LABEL", "version": "VERSION", "commit": "GITHUB_SHA"}

# 清单里的架构名 → 原生文件头里应当出现的全部机器类型。
MACHINES = {
    "x86_64": {"x86_64"},
    "arm64": {"aarch64"},
    "arm64-v8a": {"aarch64"},
    "armeabi-v7a": {"arm"},
    "universal": {"x86_64", "aarch64"},
    "any": set(),
}
ELF_MACHINES = {40: "arm", 62: "x86_64", 183: "aarch64"}
PE_MACHINES = {0x8664: "x86_64", 0xAA64: "aarch64"}
MACHO_CPUS = {0x01000007: "x86_64", 0x0100000C: "aarch64"}

# Android 系统自带的库；其余依赖必须随包。
ANDROID_SYSTEM = {
    f"lib{name}.so"
    for name in "c m dl log android z EGL GLESv2 GLESv3 vulkan jnigraphics nativewindow "
    "OpenSLES aaudio mediandk camera2ndk stdc++".split()
}
# Flutter 给 --split-per-abi 的 versionCode 是 ABI 前缀 × 1000 + pubspec 的 build 号。
ANDROID_ABI_CODES = {"armeabi-v7a": 1, "arm64-v8a": 2, "x86_64": 4}


class ReleaseError(Exception):
    """产物或输入不合格。"""


def need(ok, message):
    if not ok:
        raise ReleaseError(message)


# ---- 清单 ----


def load(path=MANIFEST):
    manifest = json.loads(Path(path).read_text(encoding="utf-8"))
    targets = manifest["targets"]
    for field in ("id", "file"):
        values = [target[field] for target in targets]
        need(len(values) == len(set(values)), f"清单里的 {field} 有重复")
    for target in targets:
        need(target["layout"] in manifest["layouts"], f"{target['id']} 的 layout 不存在")
        need(target["arch"] in MACHINES, f"{target['id']} 的架构 {target['arch']} 不认识")
        need(target["channel"] in ("release", "preview"), f"{target['id']} 的 channel 不认识")
    return manifest


def select(manifest, spec):
    """`release`、`preview`、`all`，或逗号分隔的目标 id。保持清单顺序，补上验证要用到的目标。"""
    targets = {target["id"]: target for target in manifest["targets"]}
    if spec in ("release", "preview", "all"):
        chosen = {t["id"] for t in targets.values() if spec in ("all", t["channel"])}
    else:
        chosen = {part.strip() for part in spec.split(",") if part.strip()}
        unknown = sorted(chosen - targets.keys())
        need(chosen and not unknown, f"没有这些目标：{unknown}。可选：release、preview、all、{'、'.join(targets)}")
    for target_id in list(chosen):
        chosen.update(targets[target_id].get("needs", []))
    return [target for target in targets.values() if target["id"] in chosen]


def get_target(manifest, target_id):
    found = [target for target in manifest["targets"] if target["id"] == target_id]
    need(found, f"没有这个目标：{target_id}")
    return found[0]


def file_name(target, label):
    return target["file"].format(label=label)


def plan(manifest, spec):
    """工作流用的构建计划：每种打包方式一组，没有选中的组是空列表。"""
    groups = {layout: [] for layout in manifest["layouts"]}
    for target in select(manifest, spec):
        groups[target["layout"]].append(
            {key: target[key] for key in ("id", "arch", "runner", "flutter_platform") if key in target}
        )
    return groups


# ---- 读取产物 ----


def sha256(path):
    with open(path, "rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def native_machines(path):
    """原生文件支持的机器类型；不是原生文件返回 None。顺便发现被截断的 ELF。"""
    with open(path, "rb") as file:
        head = file.read(4096)
    if head[:4] == b"\x7fELF":
        need(len(head) >= 52 and head[5] == 1, f"{path.name} 的 ELF 头不完整")
        wide = head[4] == 2
        need(len(head) >= (64 if wide else 52), f"{path.name} 的 ELF 头不完整")
        size = path.stat().st_size
        if wide:
            phoff = struct.unpack_from("<Q", head, 32)[0]
            phentsize, phnum = struct.unpack_from("<HH", head, 54)
            shoff = struct.unpack_from("<Q", head, 40)[0]
            shentsize, shnum = struct.unpack_from("<HH", head, 58)
        else:
            phoff = struct.unpack_from("<I", head, 28)[0]
            phentsize, phnum = struct.unpack_from("<HH", head, 42)
            shoff = struct.unpack_from("<I", head, 32)[0]
            shentsize, shnum = struct.unpack_from("<HH", head, 46)
        need(phnum == 0 or (phentsize >= (56 if wide else 32) and phoff + phentsize * phnum <= size),
             f"{path.name} 被截断")  # fmt: skip
        need(shnum == 0 or (shentsize >= (64 if wide else 40) and shoff + shentsize * shnum <= size),
             f"{path.name} 被截断")  # fmt: skip
        return {ELF_MACHINES.get(struct.unpack_from("<H", head, 18)[0], "unknown")}
    if head[:2] == b"MZ" and len(head) >= 64:
        offset = struct.unpack_from("<I", head, 60)[0]
        need(offset + 6 <= len(head) and head[offset : offset + 4] == b"PE\0\0", f"{path.name} 的 PE 头不完整")
        return {PE_MACHINES.get(struct.unpack_from("<H", head, offset + 4)[0], "unknown")}
    if head[:4] == b"\xcf\xfa\xed\xfe":
        need(len(head) >= 8, f"{path.name} 的 Mach-O 头不完整")
        return {MACHO_CPUS.get(struct.unpack_from("<I", head, 4)[0], "unknown")}
    # Java class 和 universal Mach-O 的魔数相同，靠切片数区分。
    if head[:4] == b"\xca\xfe\xba\xbe" and len(head) >= 8:
        count = struct.unpack_from(">I", head, 4)[0]
        if 0 < count <= 8:
            need(len(head) >= 8 + 20 * count, f"{path.name} 的 Mach-O 头不完整")
            return {
                MACHO_CPUS.get(struct.unpack_from(">I", head, 8 + 20 * index)[0], "unknown")
                for index in range(count)
            }
    return None


def run(*command, **options):
    result = subprocess.run(
        [str(part) for part in command], capture_output=True, text=True, errors="replace", timeout=600, **options
    )
    need(result.returncode == 0, f"{Path(str(command[0])).name} 失败：{(result.stderr or result.stdout).strip()[-800:]}")
    return result.stdout


def android_tool(name):
    for root in filter(None, (os.environ.get("ANDROID_HOME"), os.environ.get("ANDROID_SDK_ROOT"))):
        found = sorted(
            Path(root).glob(f"build-tools/*/{name}"),
            key=lambda path: [int(part) for part in re.findall(r"\d+", path.parent.name)],
        )
        if found:
            return found[-1]
    found = shutil.which(name)
    need(found, f"找不到 {name}，需要 Android SDK 的 build-tools")
    return found


@contextlib.contextmanager
def opened(artifact):
    """把最终文件解到临时目录（DMG 只读挂载），产出根目录。"""
    with tempfile.TemporaryDirectory(prefix="synap-release-") as temp:
        root = Path(temp) / "root"
        root.mkdir()
        if artifact.suffix == ".dmg":
            need(sys.platform == "darwin", "DMG 只能在 macOS 上校验")
            run("hdiutil", "verify", artifact)
            run("hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", root, artifact)
            try:
                yield root
            finally:
                run("hdiutil", "detach", "-force", root)
            return
        try:
            if artifact.name.endswith(".tar.gz"):
                with tarfile.open(artifact, "r:gz") as archive:
                    names = [os.path.normpath(member.name) for member in archive if not member.isdir()]
                    # 较旧的 3.11 没有 filter 参数。
                    safe = {"filter": "data"} if hasattr(tarfile, "data_filter") else {}
                    archive.extractall(root, **safe)
            else:
                with zipfile.ZipFile(artifact) as archive:
                    names = [name for name in archive.namelist() if not name.endswith("/")]
                    archive.extractall(root)
        except (tarfile.TarError, zipfile.BadZipFile, EOFError, OSError) as error:
            raise ReleaseError(f"无法解开 {artifact.name}：{error}") from error
        repeated = sorted({name for name in names if names.count(name) > 1}) if len(set(names)) < len(names) else []
        need(not repeated, f"包内有重复路径：{repeated[:5]}")
        yield root


def payload(root):
    return {
        path.relative_to(root).as_posix(): path
        for path in sorted(root.rglob("*"))
        if path.is_file() and not path.is_symlink()
    }


# ---- 单个产物的检查 ----


def elf_facts(path):
    """依赖的库、未解析的符号和要求的最高 glibc 版本。"""
    dynamic = run("readelf", "--dynamic", "--wide", path)
    symbols = run("readelf", "--dyn-syms", "--wide", path)
    versions = re.findall(r"GLIBC_(\d+(?:\.\d+)+)", run("readelf", "--version-info", "--wide", path))
    return {
        "needed": re.findall(r"\(NEEDED\).*\[(.+?)\]", dynamic),
        "undefined": set(re.findall(r"\sUND\s+([^\s@]+)", symbols)),
        "glibc": max(versions, key=version_key, default=None),
    }


def version_key(text):
    return [int(part) for part in text.split(".")]


def declared_version(layout, root):
    """包里自己写的版本。每个平台取用户实际看到的那一处。"""
    if layout in ("linux", "web"):
        path = root / ("data/flutter_assets/version.json" if layout == "linux" else "version.json")
        return json.loads(path.read_text(encoding="utf-8"))["version"]
    if layout == "windows":
        # VERSIONINFO 里的字符串是 UTF-16，键后补零对齐再放值。
        match = re.search(
            "ProductVersion".encode("utf-16-le") + rb"\0{2,4}((?:[^\0]\0)+)", (root / "synap_app.exe").read_bytes()
        )
        return match and match[1].decode("utf-16-le")
    if layout == "macos":
        return plistlib.loads((root / "Synap.app/Contents/Info.plist").read_bytes())["CFBundleShortVersionString"]
    return None


def apple_version(version):
    """Flutter 给 Apple 平台的版本只留数字和点，与 validatedBuildNameForPlatform 一致。"""
    return ".".join(part for part in re.sub(r"[^\d.]", "", version).split(".") if part)


def android_version_code(arch, build):
    return ANDROID_ABI_CODES[arch] * 1000 + build


def pubspec_build(path=ROOT / "client" / "pubspec.yaml"):
    text = Path(path).read_text(encoding="utf-8")
    match = re.search(r"^version:\s*\S+\+(\d+)\s*$", text, re.M)
    return int(match[1]) if match else 1


def check_client_version(layout, root, version):
    shown = declared_version(layout, root)
    if layout == "windows":
        # Runner.rc 的 ProductVersion 是完整的 FLUTTER_VERSION，包含构建号。
        version = f"{version}+{pubspec_build()}"
    elif layout == "macos":
        version = apple_version(version)
    need(shown == version, f"包里写的版本是 {shown}，应为 {version}")


def check_android(artifact, root, files, target, layout, version):
    stray = sorted({name.split("/")[1] for name in files if name.startswith("lib/")} - {target["arch"]})
    need(not stray, f"混入了其他 ABI：{stray}")
    libraries = {name.rsplit("/", 1)[1]: path for name, path in files.items() if name.startswith("lib/")}
    for name, path in libraries.items():
        facts = elf_facts(path)
        missing = sorted(set(facts["needed"]) - libraries.keys() - ANDROID_SYSTEM)
        need(not missing, f"{name} 依赖包里没有的库：{missing}")
        need("__clear_cache" not in facts["undefined"], f"{name} 仍依赖外部 __clear_cache")
    badging = run(android_tool("aapt2"), "dump", "badging", artifact)
    match = re.search(r"^package: name='(.+?)' versionCode='(\d+)' versionName='(.*?)'", badging, re.M)
    need(match, "读不出 APK 的包名和版本")
    need(match[1] == layout["app_id"], f"包名是 {match[1]}，应为 {layout['app_id']}")
    need(match[3] == version, f"APK 写的版本是 {match[3]}，应为 {version}")
    code, build = int(match[2]), pubspec_build()
    expected_code = android_version_code(target["arch"], build)
    need(code == expected_code,
         f"APK 的 versionCode 是 {code}，应为 {expected_code}（{target['arch']} 加 build {build}）")  # fmt: skip
    signature = run(android_tool("apksigner"), "verify", "--print-certs", artifact)
    digest = re.search(r"certificate SHA-256 digest: (\w+)", signature)
    need(digest, "读不出 APK 签名证书")
    return {
        "version_code": code,
        "signer_sha256": digest[1],
        "signing": "debug" if "CN=Android Debug" in signature else "release",
    }


def check_macos(root):
    need(os.path.islink(root / "Applications"), "DMG 里没有「应用程序」快捷方式")
    run("codesign", "--verify", "--deep", "--strict", root / "Synap.app")
    detail = subprocess.run(
        ["codesign", "-dv", "--verbose=2", str(root / "Synap.app")], capture_output=True, text=True, check=True
    ).stderr
    # ad-hoc 只能说明文件没被改过，不代表 Apple 认得发布者。
    adhoc = "Signature=adhoc" in detail
    if adhoc:
        # codesign 的默认展示格式不是 plist；显式要求 XML，再读实际签入的权限。
        entitlements = plistlib.loads(run(
            "codesign", "-d", "--entitlements", "-", "--xml", root / "Synap.app"
        ).encode())
        expected = plistlib.loads((ROOT / "client/macos/Runner/Release.entitlements").read_bytes())
        need(entitlements == expected, f"ad-hoc 包的签名权限与 Release 不符：{sorted(entitlements)}")
    return {"signing": "ad-hoc" if adhoc else "certificate"}


def check_web(root):
    need('"useLocalCanvasKit":true' in (root / "flutter_bootstrap.js").read_text(encoding="utf-8").replace(" ", ""),
         "网页会从外部 CDN 取渲染引擎，构建时要加 --no-web-resources-cdn")
    need('<base href="/">' in (root / "index.html").read_text(encoding="utf-8"), "入口页的 base href 不是 /")
    return {}


def check(manifest, target, artifact, label, version, commit, smoke=True, node_archive=None):
    """检查一个最终文件，返回写进记录和体积报告的事实。"""
    layout = manifest["layouts"][target["layout"]]
    expected = file_name(target, label)
    need(artifact.name == expected, f"文件名是 {artifact.name}，应为 {expected}")
    need(artifact.is_file() and artifact.stat().st_size, f"{artifact.name} 不存在或为空")
    record = {
        "id": target["id"], "file": artifact.name, "layout": target["layout"], "arch": target["arch"],
        "label": label, "version": version, "commit": commit,
        "size_bytes": artifact.stat().st_size, "sha256": sha256(artifact),
    }  # fmt: skip
    with opened(artifact) as root:
        files = payload(root)
        sizes = {name: path.stat().st_size for name, path in files.items()}
        parts = {
            part: [pattern.format(arch=target["arch"]) for pattern in patterns]
            for part, patterns in layout["components"].items()
        }
        for pattern in [*(p for patterns in parts.values() for p in patterns), *layout.get("require", [])]:
            hits = fnmatch.filter(files, pattern)
            need(hits and all(sizes[name] for name in hits if "*" not in pattern), f"缺少 {pattern}，或它是空文件")
        for name in layout.get("executable", []):
            need(os.access(files[name], os.X_OK), f"{name} 没有可执行权限")

        native = {name: found for name, path in files.items() if (found := native_machines(path)) is not None}
        for name, found in native.items():
            need(found == MACHINES[target["arch"]],
                 f"{name} 的架构是 {sorted(found)}，应为 {sorted(MACHINES[target['arch']])}")
        need(native or target["arch"] == "any", "包里没有原生文件")

        if target["layout"] == "server":
            stamp = json.loads(files["synap-build.json"].read_text(encoding="utf-8"))
            need(stamp == build_stamp(target, version, commit), f"synap-build.json 与本次构建不符：{stamp}")
        elif target["layout"] != "android":
            check_client_version(target["layout"], root, version)
        if target["layout"] in ("linux", "server"):
            glibc = max(filter(None, (elf_facts(files[name])["glibc"] for name in native)), key=version_key)
            limit = layout.get("glibc_max")
            need(not limit or version_key(glibc) <= version_key(limit), f"要求 glibc {glibc}，高于约定的 {limit}")
            record["glibc"] = glibc
        if target["layout"] == "android":
            record.update(check_android(artifact, root, files, target, layout, version))
        elif target["layout"] == "macos":
            record.update(check_macos(root))
        elif target["layout"] == "web":
            record.update(check_web(root))

        record["unpacked_bytes"] = sum(sizes.values())
        record["components"] = {
            part: sum(sizes[name] for name in {n for p in patterns for n in fnmatch.filter(files, p)})
            for part, patterns in parts.items()
        }
        record["components"]["other"] = record["unpacked_bytes"] - sum(record["components"].values())
        kind = layout.get("smoke")
        if not kind:
            record["smoke"] = "没有运行：构建机跑不了这个平台，只检查了包结构"
        elif not smoke:
            record["smoke"] = "没有运行：调用时跳过"
        else:
            record["smoke"] = "passed: " + SMOKES[kind](root, files, target, layout, node_archive)
    return record


def build_stamp(target, version, commit):
    return {"target": target["id"], "version": version, "commit": commit}


# ---- 运行验证：只用临时目录和回环地址，每一步都有时限 ----


def host_machine():
    return {"amd64": "x86_64", "arm64": "aarch64"}.get(platform.machine().lower(), platform.machine().lower())


@contextlib.contextmanager
def service(command, marker, log):
    """启动一个进程，等它打印监听地址；离开时发中断并确认正常退出。"""
    with open(log, "wb") as output:
        process = subprocess.Popen([str(part) for part in command], stdout=output, stderr=subprocess.STDOUT)
    try:
        deadline = time.monotonic() + 30
        while not (match := re.search(rf"^{marker} (\S+)$", log.read_text(errors="replace"), re.M)):
            need(process.poll() is None and time.monotonic() < deadline,
                 f"{Path(str(command[0])).name} 没能启动：{log.read_text(errors='replace')[-800:]}")
            time.sleep(0.05)
        yield f"http://{match[1]}"
        process.send_signal(signal.SIGINT)
        try:
            code = process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            raise ReleaseError(f"{Path(str(command[0])).name} 收到中断后 20 秒没有退出") from None
        need(code == 0, f"{Path(str(command[0])).name} 退出码是 {code}")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()


def fetch(url):
    try:
        with urllib.request.urlopen(url, timeout=20) as response:
            return response.status, response.headers.get_content_type(), response.read()
    except urllib.error.HTTPError as error:
        with error:
            return error.code, "", b""


def node_command(node, temp, *extra):
    return [node, "serve", "--data-dir", temp / "vault", "--listen", "127.0.0.1:0", "--mcp-listen", "127.0.0.1:0", *extra]


def smoke_server(root, files, target, layout, node_archive):
    need(MACHINES[target["arch"]] == {host_machine()}, f"这台机器是 {host_machine()}，跑不了 {target['arch']}")
    node, relay, analyzer = files["synap-node"], files["synap-relay"], files["synap-luau-check"]
    version = run(analyzer, "--version").strip()
    need(version.startswith("synap-luau-check luau "), f"静态分析器版本输出异常：{version}")
    text = "发布前的一次读写"
    with tempfile.TemporaryDirectory(prefix="synap-smoke-") as name:
        temp = Path(name)
        with service([relay, "serve", "--no-key", "--listen", "127.0.0.1:0"], "synap-relay blind mode on", temp / "relay") as url:
            need(fetch(f"{url}/healthz")[0] == 200, "中继的健康检查没有通过")
        with service(node_command(node, temp), "synap-node app on", temp / "first") as url:
            entity = run(node, "create", "--url", url, "--schema", "std/record@1",
                         "--args", json.dumps({"body": text})).strip()  # fmt: skip
            need(text in run(node, "get", "--url", url, entity), "写入后读不回原文")
        with service(node_command(node, temp), "synap-node app on", temp / "second") as url:
            need(text in run(node, "get", "--url", url, entity), "重开库后读不回原文")
    return "节点建库、写入、重开后读回；中继启动并应答；静态分析器可以运行"


def smoke_bridge(root, files, target, layout, node_archive):
    need(host_machine() in MACHINES[target["arch"]], f"这台机器是 {host_machine()}，加载不了 {target['arch']} 的桥")
    bridge = files[layout["components"]["rust"][0]]
    if target["layout"] == "linux":
        for name in (*layout["executable"], *(n for n in files if n.endswith(".so"))):
            missing = [line.strip() for line in run("ldd", files[name]).splitlines() if "not found" in line]
            need(not missing, f"{name} 缺少依赖：{missing}")
    # 放在子进程里加载：崩溃不带走校验，Windows 上也不会占着文件。
    code = "import ctypes,sys; ctypes.CDLL(sys.argv[1]).frb_get_rust_content_hash; print('loaded')"
    need("loaded" in run(sys.executable, "-c", code, bridge), "本地内核加载失败")
    if target["layout"] == "macos":
        # 启动只读挂载的最终程序，不能只看 open 的返回码或签名完整性。
        try:
            launch = subprocess.run(
                [root / "Synap.app/Contents/MacOS/Synap"], env={**os.environ, "SYNAP_LAUNCH_PROBE": "1"},
                capture_output=True, text=True, errors="replace", timeout=90,
            )
        except subprocess.TimeoutExpired as error:
            raise ReleaseError("Synap 未在 90 秒内完成首帧、本地库和钥匙串验证") from error
        need(launch.returncode == 0 and "SYNAP_LAUNCH_OK" in launch.stdout.splitlines(),
             f"Synap 启动验收失败（{launch.returncode}）：{launch.stderr[-1200:]}")
        return f"在 {host_machine()} 上启动 Synap，首帧、临时库和登录钥匙串读写删除通过"
    return f"在 {host_machine()} 上加载随包的本地内核；没有启动界面"


def smoke_web(root, files, target, layout, node_archive):
    need(node_archive, "网页要用节点托管后验证，需要 --node-archive")
    with opened(Path(node_archive)) as server, tempfile.TemporaryDirectory(prefix="synap-smoke-") as name:
        temp = Path(name)
        command = node_command(server / "synap-node", temp, "--web-dir", root)
        with service(command, "synap-node app on", temp / "node") as url:
            need(fetch(f"{url}/")[2] == files["index.html"].read_bytes(), "节点根路径返回的不是入口页")
            page = files["index.html"].read_text(encoding="utf-8")
            linked = {link for link in re.findall(r'(?:src|href)="([^"]+)"', page) if link != "/"}
            icons = {icon["src"] for icon in json.loads(files["manifest.json"].read_text(encoding="utf-8"))["icons"]}
            engine = {name for name in files if name.startswith(("canvaskit/", "assets/"))}
            for path in sorted(linked | icons | engine | {"main.dart.js", "version.json"}):
                need(path in files, f"入口页引用了包里没有的 {path}")
                status, kind, body = fetch(f"{url}/{urllib.request.quote(path)}")
                need(status == 200 and body == files[path].read_bytes(), f"节点没有正确返回 {path}（{status}）")
                wanted = {".wasm": "application/wasm", ".js": "text/javascript"}.get(Path(path).suffix)
                need(not wanted or kind == wanted, f"{path} 的类型是 {kind}，应为 {wanted}")
            need(fetch(f"{url}/v1/status")[0] == 200, "托管网页后接口不可用")
            need(fetch(f"{url}/v1/missing")[0] == 404, "不存在的接口没有返回 404")
    return "由同一次构建的节点托管，入口、脚本、渲染引擎和资源都能取到；没有打开浏览器"


SMOKES = {"server": smoke_server, "bridge": smoke_bridge, "web": smoke_web}


# ---- 汇总 ----


def collect(manifest, targets, source, out, label, version, commit):
    """核对一批产物并放进干净的发布目录。先列出全部问题，有一条就不产出目录。"""
    need(not out.exists() or not any(out.iterdir()), f"{out} 不是空目录")
    problems, records, payloads = [], {}, {}
    for path in sorted(p for p in source.rglob("*") if p.is_file()):
        if not path.name.endswith(RECORD):
            payloads.setdefault(path.name, []).append(path)
            continue
        record = json.loads(path.read_text(encoding="utf-8"))
        if record["id"] in records:
            problems.append(f"{record['id']} 有两份检查记录")
        records[record["id"]] = record
    expected = {target["id"]: target for target in targets}
    names = {file_name(target, label): target_id for target_id, target in expected.items()}
    problems += [f"清单外的检查记录：{key}" for key in sorted(records.keys() - expected.keys())]
    problems += [f"清单外的文件：{name}" for name in sorted(payloads.keys() - names.keys())]
    for name, target_id in names.items():
        found, record = payloads.get(name, []), records.get(target_id)
        if len(found) != 1:
            problems.append(f"{target_id}：缺少 {name}" if not found else f"{target_id}：{name} 有 {len(found)} 份")
            continue
        if not record:
            problems.append(f"{target_id}：没有检查记录")
            continue
        for key, value in {"file": name, "label": label, "version": version, "commit": commit}.items():
            if record.get(key) != value:
                problems.append(f"{target_id}：检查记录的 {key} 是 {record.get(key)}，应为 {value}")
        size = found[0].stat().st_size
        if not size:
            problems.append(f"{target_id}：{name} 是空文件")
        elif size != record["size_bytes"] or sha256(found[0]) != record["sha256"]:
            problems.append(f"{target_id}：{name} 和检查时不是同一份内容")
        smoke = manifest["layouts"][expected[target_id]["layout"]].get("smoke")
        if smoke and not record["smoke"].startswith("passed"):
            problems.append(f"{target_id}：运行验证没有通过（{record['smoke']}）")
    need(not problems, "产物不完整：\n  - " + "\n  - ".join(problems))
    out.mkdir(parents=True, exist_ok=True)
    for name in names:
        shutil.copyfile(payloads[name][0], out / name)
    summary = {
        "label": label, "version": version, "commit": commit,
        "artifacts": [records[target_id] for target_id in expected],
    }  # fmt: skip
    text = json.dumps(summary, ensure_ascii=False, indent=2) + "\n"
    (out / sizes_name(label)).write_text(text, encoding="utf-8", newline="\n")
    lines = [f"{sha256(path)}  {path.name}\n" for path in sorted(out.iterdir())]
    (out / SUMS).write_text("".join(lines), encoding="utf-8", newline="\n")
    verify(out)
    return summary


def sizes_name(label):
    return f"synap-{label}-sizes.json"


def verify(directory):
    """按 SHA256SUMS 核对目录：内容、缺失和多出来的文件。"""
    need((directory / SUMS).is_file(), f"{directory} 里没有 {SUMS}")
    listed = {}
    for line in (directory / SUMS).read_text(encoding="utf-8").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([^/\\]+)", line)
        need(match and match[2] not in listed, f"{SUMS} 有无法识别或重复的行：{line}")
        listed[match[2]] = match[1]
    actual = {path.name for path in directory.iterdir()} - {SUMS}
    problems = [f"缺少 {name}" for name in sorted(listed.keys() - actual)]
    problems += [f"{SUMS} 没有列出 {name}" for name in sorted(actual - listed.keys())]
    problems += [f"{name} 的内容和摘要不符" for name in sorted(actual & listed.keys())
                 if sha256(directory / name) != listed[name]]  # fmt: skip
    need(listed and not problems, "核对失败：\n  - " + "\n  - ".join(problems or ["清单为空"]))
    return sorted(listed)


# ---- 体积与说明 ----


def fetch_baseline(tag):
    """上一版的文件大小；它带体积文件时一并取回。取不到就没有基线，不影响发布。"""
    if not tag:
        return None
    view = subprocess.run(["gh", "release", "view", tag, "--json", "tagName,assets"], capture_output=True, text=True)
    if view.returncode:
        print(f"::warning::读不到上一版 {tag}：{view.stderr.strip()}", file=sys.stderr)
        return None
    release = json.loads(view.stdout)
    baseline = {"label": tag, "assets": {asset["name"]: asset["size"] for asset in release["assets"]}}
    if sizes_name(tag) in baseline["assets"]:
        sizes = run("gh", "release", "download", tag, "--pattern", sizes_name(tag), "--output", "-")
        baseline["artifacts"] = {record["id"]: record for record in json.loads(sizes)["artifacts"]}
    return baseline


def mib(size):
    return f"{size / 1024 / 1024:.1f}"


def delta(new, old):
    return f"{(new - old) / 1024 / 1024:+.1f}（{(new - old) / old * 100:+.1f}%）"


def report(manifest, summary, baseline):
    targets = {target["id"]: target for target in manifest["targets"]}
    lines = [
        f"### 体积：{summary['label']}（{summary['commit'][:7]}）",
        "",
        "单位 MiB。下载是压缩后的文件，其余是解包后的大小，两者不能相加；universal 含两份架构。",
        "",
        "| 产物 | 下载 | 解包 | Flutter | Dart | Rust | 其他 | 下载变化 | 解包变化 |",
        "|---|--:|--:|--:|--:|--:|--:|--:|--:|",
    ]
    signers = []
    for record in summary["artifacts"]:
        parts = record["components"]
        rust = sum(parts.get(name, 0) for name in ("rust", "node", "relay"))
        old = (baseline or {}).get("artifacts", {}).get(record["id"])
        if old:
            change = [delta(record[key], old[key]) for key in ("size_bytes", "unpacked_bytes")]
            if old.get("signer_sha256") != record.get("signer_sha256"):
                signers.append(record["id"])
        else:
            name = file_name(targets[record["id"]], baseline["label"]) if baseline else None
            size = baseline["assets"].get(name) if baseline else None
            change = [delta(record["size_bytes"], size) if size else "不可比", "不可比"]
        cells = [record["size_bytes"], record["unpacked_bytes"]]
        other = parts.get("other", 0) + parts.get("luau-check", 0)
        cells += [parts.get("flutter"), parts.get("dart"), rust or None, other]
        lines.append(f"| {record['id']} | " + " | ".join([*("—" if c is None else mib(c) for c in cells), *change]) + " |")
    lines += ["", f"对照 {baseline['label']}。「不可比」表示那一版没有同一种包，或没有记录解包大小。"
              if baseline else "没有可用的上一版数据，全部不可比。"]  # fmt: skip
    if signers:
        lines += ["", f"签名证书与上一版不同，不能覆盖安装：{'、'.join(signers)}。"]
    lines += ["", "| 产物 | 运行验证 |", "|---|---|"]
    lines += [f"| {record['id']} | {record['smoke']} |" for record in summary["artifacts"]]
    return "\n".join(lines) + "\n"


def guide(manifest, label, channel="release"):
    rows = [f"| {t['who']} | `{file_name(t, label)}` |" for t in manifest["targets"] if t["channel"] == channel]
    return "\n".join(["| 你的设备 | 下载 |", "|---|---|", *rows]) + "\n"


# ---- 命令行 ----


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)

    def command(name, text, *options):
        sub = commands.add_parser(name, help=text)
        for option in options:
            default = os.environ.get(ENVIRONMENT.get(option, ""))
            kind = Path if option in ("file", "in", "out", "dir", "sizes") else str
            sub.add_argument(f"--{option}", required=not default, default=default, type=kind)
        return sub

    command("plan", "打印构建计划（JSON）", "targets")
    command("name", "打印一个目标的文件名", "target", "label")
    command("stamp", "打印随服务端包发布的构建信息（JSON）", "target", "version", "commit")
    sub = command("check", "检查一个最终文件，在旁边写下记录", "target", "file", "label", "version", "commit")
    sub.add_argument("--node-archive", type=Path, help="验证网页时用来托管它的服务端包")
    sub.add_argument("--no-smoke", action="store_true", help="只检查包结构；这样的记录过不了汇总")
    command("collect", "核对全部产物，生成发布目录", "targets", "in", "out", "label", "version", "commit")
    command("verify", "按 SHA256SUMS 核对一个目录", "dir")
    sub = command("report", "打印体积报告（Markdown）", "sizes")
    sub.add_argument("--previous-tag", default="", help="用 gh 读取这一版作对照")
    sub = command("guide", "打印下载表（Markdown）", "label")
    sub.add_argument("--channel", default="release", choices=["release", "preview"])

    args = parser.parse_args(argv)
    try:
        manifest = load()
        if args.command == "plan":
            print(json.dumps(plan(manifest, args.targets), separators=(",", ":")))
        elif args.command == "name":
            print(file_name(get_target(manifest, args.target), args.label))
        elif args.command == "stamp":
            print(json.dumps(build_stamp(get_target(manifest, args.target), args.version, args.commit)))
        elif args.command == "check":
            record = check(manifest, get_target(manifest, args.target), args.file, args.label, args.version,
                           args.commit, not args.no_smoke, args.node_archive)  # fmt: skip
            text = json.dumps(record, ensure_ascii=False, indent=2)
            args.file.with_name(record["id"] + RECORD).write_text(text, encoding="utf-8")
            print(text)
        elif args.command == "collect":
            targets = select(manifest, args.targets)
            collect(manifest, targets, getattr(args, "in"), args.out, args.label, args.version, args.commit)
            print("\n".join(verify(args.out)))
        elif args.command == "verify":
            print("\n".join(verify(args.dir)))
        elif args.command == "report":
            summary = json.loads(args.sizes.read_text(encoding="utf-8"))
            print(report(manifest, summary, fetch_baseline(args.previous_tag)), end="")
        elif args.command == "guide":
            print(guide(manifest, args.label, args.channel), end="")
    except ReleaseError as error:
        print(f"::error::{str(error).replace(chr(10), '%0A')}" if os.environ.get("GITHUB_ACTIONS") else error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    # Windows 的默认编码写不出中文。
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    sys.exit(main())
