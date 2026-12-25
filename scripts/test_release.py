#!/usr/bin/env python3
"""`release.py` 的测试：`python3 -B scripts/test_release.py`。

汇总用例里的包只是几个字节，用来验证清单、摘要和体积，不能证明架构正确；
架构检查用本机真实的 ELF 程序。
"""

import contextlib
import copy
import io
import json
import re
import shutil
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release

LABEL, VERSION, COMMIT = "v9.9.9-rc.1", "9.9.9-rc.1", "c" * 40
MANIFEST = release.load()


class TempCase(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.temp = Path(temp.name)

    def cli(self, *args):
        """按命令行方式调用，返回退出码和全部输出。"""
        output = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            code = release.main([str(arg) for arg in args])
        return code, output.getvalue()


class PlanTest(TempCase):
    def test_release_set_and_single_preview(self):
        ids = {t["id"] for group in release.plan(MANIFEST, "release").values() for t in group}
        self.assertLessEqual({
            "client-android-arm64-v8a", "client-android-armeabi-v7a", "client-android-x86_64",
            "client-windows-x86_64", "client-macos-universal", "client-linux-x86_64",
            "server-linux-x86_64", "server-linux-arm64", "client-web",
        }, ids)
        self.assertNotIn("client-linux-arm64", ids, "预览目标不能进正式发布")
        web = release.plan(MANIFEST, "client-web")
        self.assertEqual([t["id"] for t in web["server"]], ["server-linux-x86_64"], "网页要靠节点验证")
        self.assertEqual(web["android"], [])
        code, output = self.cli("plan", "--targets", "client-android-riscv64")
        self.assertEqual(code, 1)
        self.assertIn("client-android-arm64-v8a", output, "写错目标时要列出可选项")

    def test_download_table_in_docs_matches_manifest(self):
        text = (release.ROOT / "docs/019-distribution.md").read_text(encoding="utf-8")
        for channel in ("release", "preview"):
            block = re.search(rf"<!-- guide:{channel} -->\n(.*?)<!-- /guide -->", text, re.S)
            self.assertEqual(block[1], release.guide(MANIFEST, "<版本>", channel), "用 release.py guide 重新生成")

    def test_windows_product_version_includes_build(self):
        build = release.pubspec_build()
        exe = self.temp / "synap_app.exe"

        def check(value):
            exe.write_bytes(f"ProductVersion\0\0{value}\0".encode("utf-16-le"))
            release.check_client_version("windows", self.temp, VERSION)

        check(f"{VERSION}+{build}")
        for wrong in (VERSION, f"{VERSION}+{build + 1}", f"9.9.9+{build}"):
            with self.subTest(wrong), self.assertRaisesRegex(release.ReleaseError, "包里写的版本"):
                check(wrong)

    def test_android_abi_version_codes(self):
        codes = {arch: release.android_version_code(arch, 2) for arch in ("armeabi-v7a", "arm64-v8a", "x86_64")}
        self.assertEqual(codes, {"armeabi-v7a": 1002, "arm64-v8a": 2002, "x86_64": 4002})
        pubspec = self.temp / "pubspec.yaml"
        pubspec.write_text("name: app\nversion: 1.2.3-rc.1+7\n", encoding="utf-8")
        self.assertEqual(release.pubspec_build(pubspec), 7)
        pubspec.write_text("name: app\nversion: 1.2.3\n", encoding="utf-8")
        self.assertEqual(release.pubspec_build(pubspec), 1)


class CollectTest(TempCase):
    def setUp(self):
        super().setUp()
        self.source, self.out = self.temp / "artifacts", self.temp / "dist"
        for index, target in enumerate(release.select(MANIFEST, "release")):
            self.add(target, b"x" * (1000 + index))

    def add(self, target, content, label=LABEL, version=VERSION, folder=None):
        directory = self.source / (folder or target["id"])
        directory.mkdir(parents=True, exist_ok=True)
        path = directory / release.file_name(target, label)
        path.write_bytes(content)
        smoke = "passed: 测试" if MANIFEST["layouts"][target["layout"]].get("smoke") else "没有运行"
        record = {
            "id": target["id"], "file": path.name, "label": label, "version": version, "commit": COMMIT,
            "size_bytes": len(content), "sha256": release.sha256(path), "unpacked_bytes": 4000,
            "components": {"flutter": 2000, "dart": 1000, "rust": 500, "other": 500}, "smoke": smoke,
        }  # fmt: skip
        (directory / (target["id"] + release.RECORD)).write_text(json.dumps(record), encoding="utf-8")
        return path

    def artifact(self, target_id):
        return self.source / target_id / release.file_name(release.get_target(MANIFEST, target_id), LABEL)

    def collect(self):
        return self.cli("collect", "--targets", "release", "--in", self.source, "--out", self.out,
                        "--label", LABEL, "--version", VERSION, "--commit", COMMIT)  # fmt: skip

    def assert_rejected(self, *messages):
        code, output = self.collect()
        self.assertEqual(code, 1, output)
        for message in messages:
            self.assertIn(message, output)
        self.assertFalse(self.out.exists(), "不合格时不能留下可发布的目录")

    def test_complete_release_verifies_from_a_clean_copy(self):
        code, output = self.collect()
        self.assertEqual(code, 0, output)
        copy_dir = self.temp / "downloaded"
        shutil.copytree(self.out, copy_dir)
        code, output = self.cli("verify", "--dir", copy_dir)
        self.assertEqual(code, 0, output)
        listed = output.split()
        self.assertEqual(len(listed), len(release.select(MANIFEST, "release")) + 1)
        self.assertNotIn(release.SUMS, listed)

        victim = copy_dir / f"synap-client-{LABEL}-android-arm64-v8a.apk"
        victim.write_bytes(victim.read_bytes()[:-1] + b"y")
        (copy_dir / "extra.zip").write_bytes(b"x")
        (copy_dir / f"synap-web-{LABEL}.tar.gz").unlink()
        code, output = self.cli("verify", "--dir", copy_dir)
        self.assertEqual(code, 1)
        for message in (f"{victim.name} 的内容和摘要不符", "没有列出 extra.zip", "缺少 synap-web-"):
            self.assertIn(message, output)

    def test_missing_android_abi(self):
        shutil.rmtree(self.source / "client-android-armeabi-v7a")
        self.assert_rejected("client-android-armeabi-v7a：缺少")

    def test_same_name_twice(self):
        self.add(release.get_target(MANIFEST, "server-linux-x86_64"), b"other", folder="second")
        self.assert_rejected("server-linux-x86_64 有两份检查记录", "有 2 份")

    def test_old_version_mixed_in(self):
        target = release.get_target(MANIFEST, "client-windows-x86_64")
        self.add(target, b"old", label="v9.9.8", version="9.9.8", folder="old")
        self.assert_rejected("清单外的文件：synap-client-v9.9.8-windows-x86_64.zip")

    def test_old_record_under_the_new_name(self):
        path = self.source / "client-web" / f"client-web{release.RECORD}"
        record = json.loads(path.read_text(encoding="utf-8"))
        path.write_text(json.dumps({**record, "version": "9.9.8"}), encoding="utf-8")
        self.assert_rejected("检查记录的 version 是 9.9.8")

    def test_changed_empty_or_unproven_artifacts(self):
        self.artifact("client-linux-x86_64").write_bytes(b"changed after check")
        self.artifact("client-macos-universal").write_bytes(b"")
        path = self.source / "server-linux-arm64" / f"server-linux-arm64{release.RECORD}"
        record = json.loads(path.read_text(encoding="utf-8"))
        path.write_text(json.dumps({**record, "smoke": "没有运行：调用时跳过"}), encoding="utf-8")
        self.assert_rejected("不是同一份内容", "是空文件", "server-linux-arm64：运行验证没有通过")

    def test_size_report_against_previous_releases(self):
        self.assertEqual(self.collect()[0], 0)
        sizes = self.out / release.sizes_name(LABEL)
        code, output = self.cli("report", "--sizes", sizes)
        self.assertEqual(code, 0, "没有上一版不阻断发布")
        self.assertIn("没有可用的上一版数据", output)

        summary = json.loads(sizes.read_text(encoding="utf-8"))
        # 第一次发布没有体积文件，Android 还是通用包：只有同名同格式的才有对照。
        first = {"label": "v0.1.0", "assets": {"synap-client-v0.1.0-android.apk": 3000,
                                               "synap-client-v0.1.0-windows-x86_64.zip": 500}}  # fmt: skip
        rows = self.rows(release.report(MANIFEST, summary, first))
        self.assertIn("不可比 | 不可比", rows["client-android-arm64-v8a"])
        self.assertRegex(rows["client-windows-x86_64"], r"\+100\.\d%） \| 不可比")

        old = copy.deepcopy(summary["artifacts"])
        for record in old:
            record["unpacked_bytes"] = 5000
            if "android" in record["id"]:
                record["signer_sha256"] = "previous"
        later = {"label": "v0.2.0", "assets": {}, "artifacts": {record["id"]: record for record in old}}
        text = release.report(MANIFEST, summary, later)
        self.assertIn("-20.0%", self.rows(text)["client-web"])
        self.assertIn("不能覆盖安装：client-android-arm64-v8a", text)

    def rows(self, text):
        return {line.split(" | ")[0][2:]: line for line in text.splitlines() if line.count("|") > 5}


@unittest.skipUnless(sys.platform == "linux" and shutil.which("readelf"), "需要 Linux 和 readelf")
class CheckTest(TempCase):
    """用本机的真实程序验证包结构检查。"""

    def setUp(self):
        super().setUp()
        self.program = Path(shutil.which("readelf")).resolve()
        found = release.native_machines(self.program)
        self.host, self.other = ("x86_64", "arm64") if found == {"x86_64"} else ("arm64", "x86_64")
        self.manifest = copy.deepcopy(MANIFEST)
        self.manifest["layouts"]["server"].pop("glibc_max")

    def check(self, arch, program=None, mode=0o755, twice=False, stamp_commit=COMMIT, skip=()):
        target = release.get_target(self.manifest, f"server-linux-{arch}")
        artifact = self.temp / release.file_name(target, LABEL)
        stamp = self.temp / "synap-build.json"
        stamp.write_text(json.dumps(release.build_stamp(target, VERSION, stamp_commit)), encoding="utf-8")
        with tarfile.open(artifact, "w:gz") as archive:
            archive.add(stamp, "synap-build.json")
            names = [name for name in ("synap-node", "synap-relay", "synap-luau-check") if name not in skip]
            if twice:
                names.append("./synap-node")
            for name in names:
                info = archive.gettarinfo(program or self.program, name)
                info.mode = mode
                with open(program or self.program, "rb") as file:
                    archive.addfile(info, file)
        return release.check(self.manifest, target, artifact, LABEL, VERSION, COMMIT, smoke=False)

    def test_real_program(self):
        record = self.check(self.host)
        for part in ("node", "relay", "luau-check"):
            self.assertEqual(record["components"][part], self.program.stat().st_size)
        self.assertRegex(record["glibc"], r"^2\.\d+$")

    def test_rejections(self):
        cut = self.temp / "cut"
        cut.write_bytes(self.program.read_bytes()[:-200])
        cases = [
            ("的架构是", dict(arch=self.other)),
            ("没有可执行权限", dict(arch=self.host, mode=0o644)),
            ("重复路径", dict(arch=self.host, twice=True)),
            ("与本次构建不符", dict(arch=self.host, stamp_commit="d" * 40)),
            ("被截断", dict(arch=self.host, program=cut)),
            ("缺少 synap-luau-check", dict(arch=self.host, skip=("synap-luau-check",))),
        ]
        for message, options in cases:
            with self.subTest(message), self.assertRaisesRegex(release.ReleaseError, message):
                self.check(**options)
        self.manifest["layouts"]["server"]["glibc_max"] = "2.0"
        with self.assertRaisesRegex(release.ReleaseError, "高于约定的 2.0"):
            self.check(self.host)


if __name__ == "__main__":
    unittest.main()
