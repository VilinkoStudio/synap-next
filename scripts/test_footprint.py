import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

import elf_size
import footprint

SCRIPT = Path(__file__).with_name("footprint.py")


class FakeReadServer:
    """按 /v1/read 的 page 窗口和 next 游标回答，不启动节点。"""

    def __init__(self, total, stuck=False):
        self.total = total
        self.stuck = stuck
        self.page_sizes = []
        self.calls = 0

    def call(self, method, path, body):
        assert (method, path) == ("POST", "/v1/read")
        (name, query), = body["queries"].items()
        assert query["projection"] == footprint.PREVIEWS
        window = query["window"]
        assert window["kind"] == "page"
        self.calls += 1
        self.page_sizes.append(window["limit"])
        if self.stuck:
            page = {"rows": [{"key": "row", "value": {}}], "next": "same"}
            return {"results": {name: page}}
        after = window.get("after")
        start = 0 if after is None else int(after) + 1
        end = min(start + window["limit"], self.total)
        rows = [{"key": str(index), "value": {}} for index in range(start, end)]
        next_cursor = str(end - 1) if end < self.total else None
        page = {"rows": rows, "next": next_cursor}
        return {"results": {name: page}}


class Pagination(unittest.TestCase):
    def test_counting_follows_cursors_across_200_and_1000(self):
        for total in (0, 199, 200, 201, 1000, 1001, 2000):
            with self.subTest(total=total):
                server = FakeReadServer(total)
                self.assertEqual(footprint.count_rows(server), total)
                pages = max(1, (total + footprint.VERIFY_ROWS - 1) // footprint.VERIFY_ROWS)
                self.assertEqual(server.calls, pages)
                self.assertEqual(set(server.page_sizes), {footprint.VERIFY_ROWS})
                self.assertLessEqual(max(server.page_sizes), footprint.MAX_PAGE_ROWS)

    def test_page_size_cannot_exceed_the_server_cap(self):
        with self.assertRaises(ValueError):
            footprint.count_rows(FakeReadServer(1), footprint.MAX_PAGE_ROWS + 1)
        with self.assertRaises(ValueError):
            footprint.count_rows(FakeReadServer(1), 0)

    def test_a_stuck_cursor_fails_instead_of_looping(self):
        server = FakeReadServer(500, stuck=True)
        with self.assertRaisesRegex(footprint.Failed, "游标"):
            footprint.count_rows(server)
        self.assertEqual(server.calls, 2)


def run_options(**changes):
    values = {
        "node": [("x", Path("/bin/true"))],
        "relay": None,
        "records": footprint.SMOKE_RECORDS,
        "repeat": footprint.SMOKE_REPEAT,
        "idle": 0.0,
        "limit": 20.0,
        "timeout": None,
        "dedicated": False,
    }
    values.update(changes)
    return SimpleNamespace(**values)


class TimeoutBudget(unittest.TestCase):
    def test_default_daily_run_stays_short(self):
        self.assertEqual(footprint.run_timeout(run_options()), footprint.DEFAULT_TIMEOUT)
        two = run_options(node=[("a", Path("/bin/true")), ("b", Path("/bin/true"))])
        self.assertEqual(footprint.run_timeout(two), footprint.DEFAULT_TIMEOUT)

    def test_long_idle_and_large_samples_get_roomier_defaults(self):
        quiet = footprint.run_timeout(run_options(dedicated=True, idle=600))
        self.assertGreater(quiet, 2 * 600)
        relayed = footprint.run_timeout(run_options(dedicated=True, idle=600, relay=Path("/bin/true")))
        self.assertGreater(relayed, 3 * 600)
        big = footprint.run_timeout(run_options(dedicated=True, records=2000, repeat=9))
        self.assertGreater(big, 100)
        self.assertGreaterEqual(big, 9 * 2000 * 0.02)

    def test_explicit_timeout_is_kept(self):
        self.assertEqual(footprint.run_timeout(run_options(dedicated=True, idle=600, timeout=7)), 7)
        self.assertEqual(
            footprint.run_timeout(run_options(dedicated=True, timeout=footprint.MAX_TIMEOUT)),
            footprint.MAX_TIMEOUT,
        )

    def test_invalid_parameters_are_rejected(self):
        bad = [
            {"records": 0},
            {"records": -1},
            {"repeat": 0},
            {"repeat": -2},
            {"idle": -1},
            {"idle": float("nan")},
            {"idle": float("inf")},
            {"limit": 0},
            {"limit": -1},
            {"limit": float("inf")},
            {"limit": 1e20},
            {"timeout": 0},
            {"timeout": -3},
            {"timeout": footprint.MAX_TIMEOUT + 1},
            {"idle": 1e20},
            {"dedicated": True, "records": 10**400},
            {"dedicated": True, "idle": footprint.MAX_TIMEOUT},
        ]
        for change in bad:
            with self.subTest(change=change):
                with self.assertRaises(ValueError):
                    footprint.run_timeout(run_options(**change))


class Attribution(unittest.TestCase):
    def test_generic_code_counts_for_the_crate_it_serves(self):
        timeout = (
            "_RNvXs_NtNtCsLotjXxZblC_5tokio4time7timeoutINtB4_7TimeoutNCINvMs0_NtCseA5UstEi53h_4iroh"
            "8endpointNtB11_8Endpoint7connectE0ENtNtNtCs7dN9nWpWfSQ_4core6future6future6Future4poll"
        )
        self.assertEqual(elf_size.owner(timeout), "iroh")
        self.assertEqual(elf_size.owner("_RNvNtCs7dN9nWpWfSQ_4core3fmt5write"), "core")

    def test_c_code_and_unknown_code_are_not_guessed(self):
        self.assertEqual(elf_size.owner("lj_vm_call"), "luajit (C)")
        self.assertEqual(elf_size.owner("memcpy"), "其他 C / 汇编")

    def test_every_byte_of_a_real_file_lands_in_one_group(self):
        report = elf_size.describe(Path(sys.executable).resolve())
        self.assertEqual(sum(report["groups"].values()), report["bytes"])

    def test_other_formats_are_refused(self):
        with self.assertRaises(elf_size.NotElf):
            elf_size.Elf(__file__)

    def test_estimates_are_reported_separately_from_the_file(self):
        path = Path(sys.executable).resolve()
        report = elf_size.describe(path)
        self.assertEqual(report["bytes"], path.stat().st_size)
        self.assertNotIn("gzip", report)
        self.assertNotIn("without_separable", report)
        self.assertEqual(
            set(report["estimates"]),
            {"gzip_bytes", "without_separable_bytes", "gzip_without_separable_bytes"},
        )
        self.assertTrue(all(size > 0 for size in report["estimates"].values()))


class Guards(unittest.TestCase):
    def call(self, *args):
        command = [sys.executable, "-B", str(SCRIPT), *args]
        return subprocess.run(command, capture_output=True, text=True, timeout=30)

    def test_large_samples_need_an_explicit_dedicated_machine(self):
        out = self.call("run", "--node", f"x={sys.executable}", "--records", "33")
        self.assertNotEqual(out.returncode, 0)
        self.assertIn("--dedicated", out.stderr)

    def test_large_runs_need_an_explicit_dedicated_machine(self):
        for extra in (["--repeat", "4"], ["--idle", "600"], ["--timeout", "601"],
                      ["--node", f"y={sys.executable}", "--node", f"z={sys.executable}"]):
            with self.subTest(extra=extra):
                out = self.call("run", "--node", f"x={sys.executable}", *extra)
                self.assertNotEqual(out.returncode, 0)
                self.assertIn("--dedicated", out.stderr)

    def test_size_cli_separates_actual_file_from_simulated_estimates(self):
        out = self.call("size", str(Path(sys.executable).resolve()), "--top", "1")
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertIn("实际文件", out.stdout)
        self.assertIn("模拟估算", out.stdout)

    def test_matrix_only_prints_the_plan_by_default(self):
        with tempfile.TemporaryDirectory() as work:
            out = self.call("matrix", "--work", work)
            self.assertEqual(out.returncode, 0, out.stderr)
            self.assertEqual(list(Path(work).iterdir()), [])

    def test_a_program_that_never_serves_fails_and_leaves_nothing(self):
        before = set(Path(tempfile.gettempdir()).glob("synap-footprint-*"))
        out = self.call("run", "--node", f"x={sys.executable}", "--timeout", "10")
        self.assertNotEqual(out.returncode, 0)
        self.assertIn("没有启动", out.stderr)
        self.assertEqual(set(Path(tempfile.gettempdir()).glob("synap-footprint-*")) - before, set())

    def test_a_hung_program_is_stopped_at_the_hard_timeout(self):
        with tempfile.TemporaryDirectory() as work:
            hung = Path(work) / "hung"
            hung.write_text(f"#!{sys.executable}\nimport time\ntime.sleep(60)\n")
            hung.chmod(0o755)
            out = self.call("run", "--node", f"x={hung}", "--timeout", "1")
            self.assertNotEqual(out.returncode, 0)
            self.assertIn("整轮超过 1 秒", out.stderr)

    def test_invalid_parameters_are_rejected_before_starting(self):
        with tempfile.TemporaryDirectory() as work:
            dead = Path(work) / "dead"
            dead.write_text(f"#!{sys.executable}\nraise SystemExit(1)\n")
            dead.chmod(0o755)
            cases = [
                (["--timeout", "0"], "--timeout"),
                (["--timeout", "-2"], "--timeout"),
                (["--idle", "-1"], "--idle"),
                (["--idle", "nan"], "--idle"),
                (["--records", "0"], "--records"),
                (["--repeat", "0"], "--repeat"),
                (["--limit", "0"], "--limit"),
            ]
            for extra, expected in cases:
                with self.subTest(extra=extra):
                    out = self.call("run", "--node", f"x={dead}", *extra)
                    self.assertNotEqual(out.returncode, 0)
                    self.assertIn(expected, out.stderr)
                    self.assertNotIn("没有启动", out.stderr)


if __name__ == "__main__":
    unittest.main()
