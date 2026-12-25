#!/usr/bin/env python3
"""测 Synap 占多少：下载体积、打开已有库、第一次写入、没人用时还在做什么。

    python3 -B scripts/footprint.py size target/release/synap-node
    python3 -B scripts/footprint.py run --node 旧=/tmp/old/synap-node --node 新=target/release/synap-node
    python3 -B scripts/footprint.py matrix            # 只打印对照计划
    python3 -B scripts/footprint.py matrix --execute  # 专用机器上才跑，全量编译

`run` 只用临时目录和回环地址，不碰现有的库、节点和同步网络。它是小样本冒烟：
每个样本和范围都照实列出，不算分位数，也不设毫秒门槛。说明和上一次的对照见 docs/018。
"""

import argparse
import http.client
import json
import math
import os
import platform
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import elf_size  # noqa: E402

SMOKE_RECORDS, SMOKE_REPEAT = 32, 3
NOTE = "synap.workspace/note@1"
PREVIEWS = "synap.workspace/previews"
ROWS = "/v1/rows?projection=synap.workspace%2Fpreviews&limit="
REOPEN_ROWS, VERIFY_ROWS, MAX_PAGE_ROWS = 200, 200, 1000
DEFAULT_TIMEOUT = 100
SMOKE_IDLE = 6
MAX_TIMEOUT = 2**31 - 1
SAMPLE_BASE_S, PER_RECORD_S = 5, 0.02
IDLE_WINDOW_BASE_S = 15
TIMEOUT_MARGIN_S, RELAY_MARGIN_S = 30, 30
TICKS = os.sysconf("SC_CLK_TCK")
MS = 1000


class Failed(RuntimeError):
    pass


def now():
    return time.perf_counter()


# ---------------------------------------------------------------- 进程


class Server:
    """一个被测进程。只认自己启动的这一个，退出时必定回收。"""

    def __init__(self, binary, args, ready, limit):
        env = {key: value for key, value in os.environ.items() if not key.startswith("SYNAP_")}
        self.limit = limit
        self.log = tempfile.TemporaryFile()
        self.started = now()
        self.child = subprocess.Popen(
            [str(binary), *args], env=env, stdout=subprocess.PIPE, stderr=self.log, text=True
        )
        self.lines = []
        try:
            for line in self.child.stdout:
                self.lines.append(line.strip())
                if line.startswith(ready):
                    self.address = line[len(ready) :].split()[0]
                    self.listening_ms = (now() - self.started) * MS
                    return
            raise Failed(f"{Path(binary).name} 没有启动：{self.errors()}")
        except BaseException:
            self.kill()
            raise

    @classmethod
    def node(cls, binary, vault, limit, relay=None, interval=3):
        args = ["serve", "--data-dir", str(vault)]
        args += ["--listen", "127.0.0.1:0", "--mcp-listen", "127.0.0.1:0"]
        if relay:
            args += ["--relay", f"ws://{relay}/v1/sync/ws", "--sync-interval-secs", str(interval)]
        return cls(binary, args, "synap-node app on ", limit)

    def errors(self):
        self.log.seek(0)
        return self.log.read().decode("utf-8", "replace")[-600:]

    def call(self, method, path, body=None):
        link = http.client.HTTPConnection(self.address, timeout=self.limit)
        try:
            payload = None if body is None else json.dumps(body)
            link.request(method, path, payload, {"content-type": "application/json"})
            answer = link.getresponse()
            text = answer.read().decode()
        finally:
            link.close()
        if answer.status >= 300:
            raise Failed(f"{method} {path}: {answer.status} {text[:300]}")
        return json.loads(text) if text else None

    def timed(self, method, path, body=None):
        start = now()
        value = self.call(method, path, body)
        return value, (now() - start) * MS

    def usage(self):
        """进程到此刻的占用。

        `anon` 是堆、栈和改写过的页，比较产物时看它。`rss` 还含可执行文件映射进来的页，
        同一份文件重新拷一遍就能差几 MB，只供参考。
        """
        root = Path("/proc") / str(self.child.pid)
        memory = {}
        for line in (root / "smaps_rollup").read_text().splitlines()[1:]:
            name, value = line.split(":")
            memory[name] = int(value.split()[0])
        fields = (root / "stat").read_text().rsplit(")", 1)[1].split()
        threads = {}
        for task in (root / "task").iterdir():
            try:
                ran, _, slices = (task / "schedstat").read_text().split()
                threads[task.name] = ((task / "comm").read_text().strip(), int(ran), int(slices))
            except FileNotFoundError:
                pass
        return {
            "rss_kb": memory["Rss"],
            "anon_kb": memory["Anonymous"],
            "cpu_ms": (int(fields[11]) + int(fields[12])) * MS / TICKS,
            "threads": threads,
        }

    def stop(self):
        """按用户按 Ctrl-C 的路径退出，返回耗时。到点不退就算失败。"""
        start = now()
        if self.child.poll() is None:
            self.child.send_signal(signal.SIGINT)
        try:
            code = self.child.wait(self.limit)
        except subprocess.TimeoutExpired as err:
            raise Failed("进程没有在限时内退出") from err
        finally:
            self.kill()
        if code != 0:
            raise Failed(f"进程退出码 {code}：{self.errors()}")
        return (now() - start) * MS

    def kill(self):
        if self.child.poll() is None:
            self.child.kill()
            self.child.wait()
        self.child.stdout.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.kill()
        self.log.close()


class Wire:
    """夹在节点和中继之间的回环转发，只数字节和连接，不看内容。"""

    def __init__(self, target):
        host, port = target.rsplit(":", 1)
        self.target = (host, int(port))
        self.sent = self.received = self.links = 0
        self.door = socket.create_server(("127.0.0.1", 0))
        self.address = "127.0.0.1:%d" % self.door.getsockname()[1]
        self.open = [self.door]
        threading.Thread(target=self._accept, daemon=True).start()

    def _accept(self):
        while True:
            try:
                near, _ = self.door.accept()
                far = socket.create_connection(self.target)
            except OSError:
                return
            self.links += 1
            self.open += [near, far]
            for pair, name in (((near, far), "sent"), ((far, near), "received")):
                threading.Thread(target=self._pump, args=(*pair, name), daemon=True).start()

    def _pump(self, source, sink, name):
        try:
            while data := source.recv(65536):
                setattr(self, name, getattr(self, name) + len(data))
                sink.sendall(data)
        except OSError:
            pass
        for end in (source, sink):
            try:
                end.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def __enter__(self):
        return self

    def __exit__(self, *_):
        for item in self.open:
            item.close()


# ---------------------------------------------------------------- 场景


def memory(server, prefix):
    used = server.usage()
    return {f"{prefix}_anon_kb": used["anon_kb"], f"{prefix}_rss_kb": used["rss_kb"]}


def note(index):
    return {"schema": NOTE, "args": {"title": f"样本 {index:03}", "text": "合成正文。" * 12}}


def write(server, index, draft=None):
    path = "/v1/entities" + (f"?draft={draft}" if draft else "")
    return server.timed("POST", path, note(index))


def count_rows(server, page_size=VERIFY_ROWS):
    """用窗口游标分页数完整投影行数；首屏计时不含这里的翻页请求。"""
    if not 0 < page_size <= MAX_PAGE_ROWS:
        raise ValueError(f"每页应在 1 到 {MAX_PAGE_ROWS} 条之间")
    window = {"kind": "page", "limit": page_size}
    request = {"queries": {"notes": {"projection": PREVIEWS, "window": window}}}
    total, seen = 0, set()
    while True:
        result = server.call("POST", "/v1/read", request)
        page = result["results"]["notes"]
        total += len(page["rows"])
        after = page["next"]
        if after is None:
            return total
        if not page["rows"] or after in seen:
            raise Failed("分页游标没有前进，无法确认总数")
        seen.add(after)
        window["after"] = after


def open_and_use(node, vault, records, limit):
    """空库第一次打开 → 填数据 → 重新打开 → 读、写、草稿。返回这一轮的全部读数。"""
    out = {}
    with Server.node(node, vault, limit) as server:
        out["new_listen_ms"] = server.listening_ms
        out["new_first_query_ms"] = server.timed("GET", ROWS + "50")[1]
        out.update(memory(server, "new"))
        presets = count_rows(server)
        spent = [write(server, index)[1] for index in range(records)]
        out["new_first_write_ms"] = spent[0]
        if len(spent) > 1:
            out["new_next_write_ms"] = statistics.median(spent[1:])
        server.stop()

    with Server.node(node, vault, limit) as server:
        out["reopen_listen_ms"] = server.listening_ms
        found, out["reopen_first_query_ms"] = server.timed("GET", ROWS + str(REOPEN_ROWS))
        expected = presets + records
        first = len(found["rows"])
        if first != min(expected, REOPEN_ROWS):
            raise Failed(f"重开后首屏应有 {min(expected, REOPEN_ROWS)} 条，读到 {first} 条")
        out["reopen_cpu_ms"] = server.usage()["cpu_ms"]
        out.update(memory(server, "reopen"))
        counted = count_rows(server)
        if counted != expected:
            raise Failed(f"重开后应有 {expected} 条，分页数到 {counted} 条")
        out["read_again_ms"] = statistics.median(
            server.timed("GET", ROWS + "50")[1] for _ in range(10)
        )
        out.update(memory(server, "after_reads"))

        out["first_write_ms"] = write(server, 900)[1]
        out["next_write_ms"] = statistics.median(write(server, 901 + n)[1] for n in range(4))
        out.update(memory(server, "after_writes"))

        draft = server.call("POST", "/v1/drafts")["id"]
        spent = [write(server, 910 + n, draft)[1] for n in range(4)]
        out["draft_first_write_ms"], out["draft_next_write_ms"] = spent[0], statistics.median(spent[1:])
        review = server.call("GET", f"/v1/drafts/{draft}")
        _, out["draft_apply_ms"] = server.timed(
            "POST", f"/v1/drafts/{draft}/apply", {"expected_root": review.get("root")}
        )
        counted = count_rows(server)
        if counted != presets + records + 9:
            raise Failed(f"草稿应用后应有 {presets + records + 9} 条，分页数到 {counted} 条")
        out.update(memory(server, "after_draft"))
        out["exit_ms"] = server.stop()
    return out


def idle_window(server, seconds, wire=None):
    before, bytes_before = server.usage(), (wire.sent, wire.received, wire.links) if wire else None
    time.sleep(seconds)
    after = server.usage()
    threads = {}
    for task, (name, ran, slices) in after["threads"].items():
        _, ran_before, slices_before = before["threads"].get(task, (name, 0, 0))
        if slices > slices_before:
            entry = threads.setdefault(name, {"ran_us": 0, "scheduled": 0})
            entry["ran_us"] += (ran - ran_before) // 1000
            entry["scheduled"] += slices - slices_before
    out = {
        "seconds": seconds,
        "cpu_us": sum(item["ran_us"] for item in threads.values()),
        "scheduled": sum(item["scheduled"] for item in threads.values()),
        "threads": threads,
        "thread_count": len(after["threads"]),
    }
    if wire:
        now_bytes = (wire.sent, wire.received, wire.links)
        names = ("bytes_out", "bytes_in", "new_links")
        out.update({name: b - a for name, a, b in zip(names, bytes_before, now_bytes)})
    return out


def wait_rows(server, count, limit):
    start = now()
    while now() - start < limit:
        found = count_rows(server)
        if found == count:
            return (now() - start) * MS
        time.sleep(0.05)
    raise Failed(f"{limit} 秒内没有追平到 {count} 条，现有 {count_rows(server)} 条")


def closed_port():
    with socket.create_server(("127.0.0.1", 0)) as probe:
        return "127.0.0.1:%d" % probe.getsockname()[1]


def idle_and_return(node, relay, work, records, seconds, limit):
    """没人用时三种状态各看一段；再让离线副本回来，收到、读到、重开还在。"""
    left, right = work / "left", work / "right"
    out = {}
    with Server.node(node, left, limit) as server:
        for index in range(records):
            write(server, index)
        records = count_rows(server)  # 连同自带的预设行
        time.sleep(0.5)
        out["同步关闭"] = idle_window(server, seconds)
        server.stop()
    with Server.node(node, left, limit, relay=closed_port()) as server:
        time.sleep(0.5)
        out["同步开启但连不上"] = idle_window(server, seconds)
        server.stop()
    if relay is None:
        return out

    shutil.copytree(left, right)  # 节点停着时整目录复制，第二个临时副本
    relay_args = ["serve", "--listen", "127.0.0.1:0", "--no-key", "--store", "memory"]
    with Server(relay, relay_args, "synap-relay blind mode on ", limit) as hub, Wire(hub.address) as wire:
        with Server.node(node, left, limit, relay=wire.address) as near:
            with Server.node(node, right, limit, relay=hub.address) as far:
                write(near, 950)
                out["在线副本收到_ms"] = wait_rows(far, records + 1, limit)
                time.sleep(1)
                out["对齐后空闲"] = idle_window(near, seconds, wire)
                far.stop()
            write(near, 951)
            with Server.node(node, right, limit, relay=hub.address) as far:
                out["离线副本回来后收到_ms"] = far.listening_ms + wait_rows(far, records + 2, limit)
                far.stop()
            near.stop()
        with Server.node(node, right, limit) as far:
            if count_rows(far) != records + 2:
                raise Failed("副本重开后丢了记录")
            out["副本重开后仍在"] = True
            far.stop()
        hub.kill()
    return out


# ---------------------------------------------------------------- 命令


def write_raw(args, body):
    if args.out:
        Path(args.out).write_text(json.dumps(body, ensure_ascii=False, indent=1) + "\n")
        print(f"原始数据：{args.out}")


def mb(size):
    return f"{size / 1e6:.2f} MB".rjust(10)


def size_command(args):
    found = [elf_size.describe(path, args.top) for path in args.files]
    print("实际文件读数来自磁盘；模拟估算只在内存里计算，不生成压缩包或裁剪后的 ELF。")
    for item in found:
        estimates = item["estimates"]
        print(f"\n实际文件 {item['path']}\n  {item['arch']}  {item['bytes']} 字节  build-id {item['build_id']}")
        print(f"  模拟估算（不生成产物）：gzip 后约 {mb(estimates['gzip_bytes'])}")
        print(
            "  模拟估算（不生成产物）：去掉可分离符号与调试段后约 "
            f"{mb(estimates['without_separable_bytes'])}，再 gzip 约 "
            f"{mb(estimates['gzip_without_separable_bytes'])}"
        )
        print(f"  编译与链接：{'; '.join(item['producers']) or '未记录'}")
        for name, size in item["groups"].items():
            print(f"  {mb(size)} {size / item['bytes']:6.1%}  {name}")
        code = item["code_by_crate"]
        if not code["available"]:
            print("  没有符号表，机器码来源未知")
            continue
        print("  机器码按来源（泛型算给它服务的 crate）：")
        for entry in code["top"]:
            print(f"  {mb(entry['bytes'])} {entry['functions']:6}  {entry['crate']}")
        print(f"  {mb(code['rest'])}         其余 crate 合计")
        print(f"  {mb(code['unattributed'])}         没有符号对应，来源未知")
    write_raw(args, found)


def labelled(text):
    label, _, path = text.rpartition("=")
    binary = Path(path).resolve()
    if not os.access(binary, os.X_OK):
        raise argparse.ArgumentTypeError(f"{path} 不是可执行文件")
    return label or binary.name, binary


def cpu_name():
    for line in Path("/proc/cpuinfo").read_text().splitlines():
        if line.startswith("model name"):
            return line.split(":", 1)[1].strip()
    return platform.machine()


def estimated_timeout(args):
    """没给 --timeout 时，按写库样本和空闲状态预算留足余量。"""
    nodes = len(args.node)
    windows = 3 if args.relay else 2
    samples = nodes * args.repeat * (SAMPLE_BASE_S + args.records * PER_RECORD_S)
    quiet = nodes * windows * (args.idle + IDLE_WINDOW_BASE_S) if args.idle else 0
    fixed = TIMEOUT_MARGIN_S + (RELAY_MARGIN_S if args.relay else 0)
    return max(DEFAULT_TIMEOUT, math.ceil(samples + quiet + fixed))


def run_timeout(args):
    if args.records < 1:
        raise ValueError("--records 至少是 1")
    if args.repeat < 1:
        raise ValueError("--repeat 至少是 1")
    if not (math.isfinite(args.idle) and 0 <= args.idle <= MAX_TIMEOUT):
        raise ValueError(f"--idle 必须在 0 到 {MAX_TIMEOUT} 秒之间")
    if not (math.isfinite(args.limit) and 0 < args.limit <= MAX_TIMEOUT):
        raise ValueError(f"--limit 必须在 0 到 {MAX_TIMEOUT} 秒之间")
    if args.timeout is not None and not 1 <= args.timeout <= MAX_TIMEOUT:
        raise ValueError(f"--timeout 必须在 1 到 {MAX_TIMEOUT} 秒之间")
    if not args.dedicated:
        if (args.records > SMOKE_RECORDS or args.repeat > SMOKE_REPEAT
                or args.idle > SMOKE_IDLE or len(args.node) > 2
                or (args.timeout or 0) > DEFAULT_TIMEOUT):
            raise ValueError(
                f"冒烟上限：{SMOKE_RECORDS} 条、{SMOKE_REPEAT} 次、每段空闲 {SMOKE_IDLE} 秒、"
                f"两个产物、整轮 {DEFAULT_TIMEOUT} 秒；专用机器请加 --dedicated"
            )
        return args.timeout or DEFAULT_TIMEOUT
    if args.timeout is not None:
        return args.timeout
    try:
        seconds = estimated_timeout(args)
    except OverflowError as err:
        raise ValueError("按参数估算的超时过大，请缩小参数或显式指定 --timeout") from err
    if seconds > MAX_TIMEOUT:
        raise ValueError(f"整轮超时超过上限 {MAX_TIMEOUT} 秒")
    return seconds


def run_command(args):
    try:
        timeout = run_timeout(args)
    except ValueError as err:
        sys.exit(str(err))
    if len({label for label, _ in args.node}) != len(args.node):
        sys.exit("每个 --node 要有不同的标签，例如 --node 旧=… --node 新=…")

    def expire(*_):
        raise Failed(f"整轮超过 {timeout} 秒，已停止")

    for name in (signal.SIGALRM, signal.SIGTERM):
        signal.signal(name, expire)
    signal.alarm(timeout)
    started = now()
    body = {
        "platform": f"{platform.system()} {platform.release()} {platform.machine()}",
        "cpu": cpu_name(),
        "cores": os.cpu_count(),
        "load_before": os.getloadavg(),
        "cache": "热：不清页缓存，两份产物都先读过一遍",
        "records": args.records,
        "binaries": {},
        "samples": {label: [] for label, _ in args.node},
        "idle": {},
    }
    work = Path(tempfile.mkdtemp(prefix="synap-footprint-"))
    try:
        for label, path in args.node:
            body["binaries"][label] = elf_size.identity(path)
        for turn in range(args.repeat):
            order = args.node if turn % 2 == 0 else args.node[::-1]  # 交替先后，免得总是同一份占便宜
            for label, path in order:
                vault = work / "vault"
                body["samples"][label].append(open_and_use(path, vault, args.records, args.limit))
                shutil.rmtree(vault)
        if args.idle:
            for label, path in args.node:
                place = work / "idle"
                place.mkdir()
                body["idle"][label] = idle_and_return(
                    path, args.relay, place, min(args.records, 8), args.idle, args.limit
                )
                shutil.rmtree(place)
    except Failed as err:
        body["failed"] = str(err)
    finally:
        signal.alarm(0)
        shutil.rmtree(work, ignore_errors=True)
    body["load_after"] = os.getloadavg()
    body["elapsed_s"] = round(now() - started, 1)
    show_run(body)
    write_raw(args, body)
    if "failed" in body:
        sys.exit(f"失败：{body['failed']}")


def show_run(body):
    print(f"{body['platform']}  {body['cpu']}  负载 {body['load_before'][0]:.1f}  {body['cache']}")
    for label, item in body["binaries"].items():
        print(f"  {label}: {item['bytes']} 字节  sha256 {item['sha256'][:16]}")
    for name in next((samples[0] for samples in body["samples"].values() if samples), {}):
        for label, samples in body["samples"].items():
            values = [sample[name] for sample in samples]
            if values:
                listed = " ".join(f"{value:9.1f}" for value in values)
                print(f"{name:<24} {label:<8} 中位 {statistics.median(values):9.1f}  各次 {listed}")
    for label, states in body["idle"].items():
        print(f"空闲与回来  {label}")
        for name, value in states.items():
            if not isinstance(value, dict):
                print(f"  {name}: {value}")
                continue
            net = f"，发 {value['bytes_out']} 收 {value['bytes_in']} 字节" if "bytes_out" in value else ""
            print(
                f"  {name}: {value['seconds']} 秒里 CPU {value['cpu_us']} 微秒，"
                f"线程被调度 {value['scheduled']} 次（不是硬件唤醒）{net}"
            )
            for thread, item in sorted(value["threads"].items(), key=lambda pair: -pair[1]["scheduled"]):
                print(f"      {thread:<18} {item['scheduled']:5} 次 {item['ran_us']:7} 微秒")
    print(f"用时 {body['elapsed_s']} 秒")


# 先只动一个因素；第二组在第一组有结论之后再看。
PLANS = {
    "原样": {},
    "只去符号": {"STRIP": "symbols"},
    "Thin LTO": {"LTO": "thin", "STRIP": "symbols"},
    "体积优化 s": {"OPT_LEVEL": "s", "STRIP": "symbols"},
}
MORE_PLANS = {
    "单代码生成单元": {"CODEGEN_UNITS": "1", "STRIP": "symbols"},
    "Fat LTO": {"LTO": "fat", "STRIP": "symbols"},
    "体积优化 z": {"OPT_LEVEL": "z", "STRIP": "symbols"},
}
# 三份产物分三条命令编。两个服务端写进同一条命令时，node 的依赖特性会并进 relay。
PRODUCTS = {
    "synap-node": ["-p", "synap-node"],
    "synap-relay": ["-p", "synap-relay"],
    "libsynap_bridge.so": ["--manifest-path", "crates/synap-bridge/Cargo.toml", "--lib"],
}


def matrix_command(args):
    plans = {**PLANS, **(MORE_PLANS if args.more else {})}
    root = Path(__file__).resolve().parent.parent
    work = Path(args.work).resolve()
    print("每一档都从空目录全量编译三份产物，只能在专用机器或手动 CI 上跑。")
    for name, settings in plans.items():
        shown = " ".join(f"CARGO_PROFILE_RELEASE_{key}={value}" for key, value in settings.items())
        print(f"  {name}: {shown or '（仓库现有参数）'}")
    if not args.execute:
        print("这里只列计划。确认机器合适后加 --execute。")
        return
    results = []
    for index, (name, settings) in enumerate(plans.items()):
        target = work / f"plan-{index}"
        env = {**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_INCREMENTAL": "0"}
        env.update({f"CARGO_PROFILE_RELEASE_{key}": value for key, value in settings.items()})
        for product, select in PRODUCTS.items():
            command = ["cargo", "build", "--release", "--locked", *select]
            command += ["--target", args.target] if args.target else []
            before, start = os.times(), now()
            subprocess.run(command, cwd=root, env=env, check=True)
            after = os.times()
            place = target / args.target / "release" if args.target else target / "release"
            item = elf_size.describe(place / product, 40)
            item.update(
                plan=name,
                settings=settings,
                product=product,
                build_wall_s=round(now() - start, 1),
                build_cpu_s=round(after[2] + after[3] - before[2] - before[3], 1),
            )
            results.append(item)
            print(f"{name}  {product}  {item['bytes']} 字节  编译 {item['build_wall_s']} 秒")
    write_raw(args, results)
    nodes = " ".join(
        f"--node '{name}={work / f'plan-{index}' / (args.target or '') / 'release' / 'synap-node'}'"
        for index, name in enumerate(plans)
    )
    print(f"再比速度：python3 -B scripts/footprint.py run --dedicated --records 2000 --repeat 9 {nodes}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)

    size = commands.add_parser("size", help="拆开 ELF 文件看体积去了哪里，只读")
    size.add_argument("files", nargs="+")
    size.add_argument("--top", type=int, default=25, help="列出多少个来源")
    size.set_defaults(run=size_command)

    run = commands.add_parser("run", help="在临时目录里跑一轮小样本（仅 Linux）")
    run.add_argument("--node", type=labelled, action="append", required=True, metavar="标签=路径")
    run.add_argument("--relay", type=Path, help="给了才测对齐后的空闲和副本回来")
    run.add_argument("--records", type=int, default=SMOKE_RECORDS, help="记录条数，至少 1；超过 32 要加 --dedicated")
    run.add_argument("--repeat", type=int, default=SMOKE_REPEAT, help="重复次数，至少 1；超过 3 要加 --dedicated")
    run.add_argument("--idle", type=float, default=0, help="每种空闲状态看多少秒，0 为不看；长实验请加 --dedicated")
    run.add_argument("--limit", type=float, default=20, help="单个请求或退出最多等多少秒")
    run.add_argument(
        "--timeout",
        type=int,
        default=None,
        help="整轮硬超时（秒）；冒烟默认且最多 100，专用机器默认按样本和空闲窗口估算",
    )
    run.add_argument("--dedicated", action="store_true", help="确认这是专用机器，放开样本上限")
    run.set_defaults(run=run_command)

    matrix = commands.add_parser("matrix", help="发布参数对照；默认只列计划")
    matrix.add_argument("--work", default="target/footprint", help="各档的独立构建目录")
    matrix.add_argument("--target", help="目标三元组，默认本机")
    matrix.add_argument("--more", action="store_true", help="加上第二组参数")
    matrix.add_argument("--execute", action="store_true", help="真的编译")
    matrix.set_defaults(run=matrix_command)

    for item in (size, run, matrix):
        item.add_argument("--out", help="把原始数据写成 JSON")
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
