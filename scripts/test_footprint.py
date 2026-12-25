import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import elf_size

SCRIPT = Path(__file__).with_name("footprint.py")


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


class Guards(unittest.TestCase):
    def call(self, *args):
        command = [sys.executable, "-B", str(SCRIPT), *args]
        return subprocess.run(command, capture_output=True, text=True, timeout=30)

    def test_large_samples_need_an_explicit_dedicated_machine(self):
        out = self.call("run", "--node", f"x={sys.executable}", "--records", "33")
        self.assertNotEqual(out.returncode, 0)
        self.assertIn("--dedicated", out.stderr)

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


if __name__ == "__main__":
    unittest.main()
