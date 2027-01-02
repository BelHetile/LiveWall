#!/usr/bin/env python3
"""Offline tests of the native harness oracles. These never launch an app or capture a screen."""
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


def module(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(name + ".py"))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


desktop = module("e2e-desktop")
perf = module("e2e-performance")


class Visibility(unittest.TestCase):
    def observed(self, current, windows, pixels):
        result = []
        with patch.object(desktop, "until", side_effect=lambda label, probe: result.append(probe())), \
             patch.object(desktop, "ctl", side_effect=[current, {"windows": windows}]), \
             patch.object(desktop, "pixels", return_value=pixels):
            desktop.visible("item", Path("unused"), (40, 160, 20))
        return result == [True]

    def test_ipc_and_native_window_and_pixel_quorum_are_all_required(self):
        current = {"item": "item", "ready": True}
        window = {"item": "item", "active": True, "ready": True, "is_on_active_space": True}
        pixels = [(40, 160, 20)] * 25
        self.assertTrue(self.observed(current, [window], pixels))
        self.assertFalse(self.observed({"item": "other", "ready": True}, [window], pixels))
        self.assertFalse(self.observed(current, [], pixels))
        for flag in ("ready", "is_on_active_space", "active"):
            self.assertFalse(self.observed(current, [dict(window, **{flag: False})], pixels))
        self.assertFalse(self.observed(current, [window], pixels[:16] + [(220, 0, 0)] * 9))

    def test_refuses_unattended_personal_session_without_probing_it(self):
        with patch.dict("os.environ", {}, clear=True), patch.object(desktop, "run") as run:
            with self.assertRaisesRegex(RuntimeError, "disposable"):
                desktop.guard(False)
            run.assert_not_called()


class Comparison(unittest.TestCase):
    @staticmethod
    def report(parent, name, model="Mac-A", supply="battery", value=8):
        path = parent / (name + ".tsv")
        path.write_text("meta\t0\tplatform\t15.2 arm64\nmeta\t0\tsample-count\t8\n"
                        f"meta\t0\tbinary-sha256\t{name}\nmeta\t0\tresult\tcompleted\n"
                        f"state\t1000\tidle-start\t{supply} 75\nsummary\t5000\tidle\t8\t{value}\t0\t9\t120\t118\t127\n"
                        f"state\t5500\tidle-end\t{supply} 75\n", encoding="utf-8")
        Path(str(path) + ".power.json").write_text(json.dumps({"result": 0, "model": model,
            "samples": [[1000, 4], [1500, 6], [5000, 5]]}), encoding="utf-8")
        return path

    def test_matches_machine_and_power_and_uses_medians(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            before = self.report(root, "first")
            after = self.report(root, "second", value=6)
            console = io.StringIO()
            with contextlib.redirect_stdout(console):
                perf.compare(before, after)
            self.assertIn("8.00 / 6.00", console.getvalue())
            self.assertIn("5.00 / 5.00", console.getvalue())
            with self.assertRaisesRegex(ValueError, "Hardware"):
                perf.compare(before, self.report(root, "other", model="Mac-B"))
            with contextlib.redirect_stdout(io.StringIO()) as console:
                perf.compare(before, self.report(root, "on-ac", supply="ac"))
            self.assertIn("NOT MATCHED", console.getvalue())


if __name__ == "__main__":
    unittest.main()
