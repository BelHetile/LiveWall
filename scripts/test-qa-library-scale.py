#!/usr/bin/env python3
"""Pure scale-harness regressions: no app launch, IPC, or fixture filesystem writes."""
import hashlib
import importlib.util
import json
from pathlib import Path
import struct
import sys
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("qa_library_scale", Path(__file__).with_name("qa-library-scale.py"))
scale = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scale)


class ScalePlanTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.variants = [scale.synthetic_png(i) for i in range(16)]

    def test_tier_plans_and_manifest_bounds(self):
        for variant in self.variants:
            self.assertEqual(variant[:8], b"\x89PNG\r\n\x1a\n")
            self.assertEqual(struct.unpack(">II", variant[16:24]), (320, 180))
        for kind in scale.KINDS:
            for count in (128, 512, 1000):
                with self.subTest(kind=kind, count=count):
                    rows = list(scale.fixture_sources(count, kind, self.variants))
                    self.assertEqual(len(rows), count)
                    self.assertEqual(len({name for name, _, _ in rows}), count)
                    prefix = "Reference" if kind == "reference" else "Managed-source"
                    total = sum(len(payload) for _, payload, _ in rows)
                    self.assertLessEqual(total, scale.MAX_FIXTURE_BYTES)
                    records = []
                    for i, (name, payload, digest) in enumerate(rows):
                        self.assertEqual(name, f"sources/{prefix}-{i:04d}.png")
                        self.assertEqual(digest, hashlib.sha256(payload).hexdigest())
                        # Synthetic metadata for serialized-size regression only;
                        # real prepare always records actual fstat dev/inode.
                        records.append({"file": name, "bytes": len(payload), "sha256": digest,
                                        "device": 2**32 - 1, "inode": 2**64 - 1 - i})
                    raw = scale.fixture_manifest(kind, records, total)
                    self.assertLessEqual(len(raw), 512 * 1024)
                    manifest = json.loads(raw)
                    self.assertEqual((manifest["fixture_kind"], manifest["total_bytes"], len(manifest["sources"])),
                                     (kind, total, count))

    def test_settings_isolation_and_kind(self):
        for kind in scale.KINDS:
            settings = scale.fixture_settings(kind)
            self.assertEqual(settings["copy_added_files"], kind == "managed")
            for key in ("open_library_at_launch", "launch_at_login", "auto_rotate", "optimize_on_import"):
                self.assertIs(settings[key], False)
            self.assertTrue(settings["muted"])
            self.assertEqual(settings["volume"], 0)
            self.assertFalse(settings["scenes"]["listen"])
            self.assertTrue(all(value is None for value in settings["hotkeys"].values()))
        with self.assertRaises(scale.Stop):
            scale.fixture_settings("mixed")

    def test_invalid_plan_bounds(self):
        for count, kind, variants in [(0, "reference", self.variants), (1001, "managed", self.variants),
                                      (128, "mixed", self.variants), (128, "managed", []),
                                      (1000, "managed", [bytes(17 * 1024)] * 16)]:
            with self.assertRaises(scale.Stop):
                list(scale.fixture_sources(count, kind, variants))

    def test_socket_identity_refuses_replacement(self):
        root = Path("/private/tmp/lwscale.fake")
        sock = root / "ipc.sock"
        with patch.object(scale, "socket_identity", side_effect=[(1, 2), (1, 2)]), \
             patch.object(scale, "command", return_value=f"n{sock}"):
            self.assertEqual(scale.socket_guard(root, 12, (1, 2)), (sock, (1, 2)))
        with patch.object(scale, "socket_identity", return_value=(1, 3)), \
             patch.object(scale, "command") as run:
            with self.assertRaises(scale.Stop):
                scale.socket_guard(root, 12, (1, 2))
            run.assert_not_called()
        with patch.object(scale, "socket_identity", side_effect=[(1, 2), (1, 3)]), \
             patch.object(scale, "command", return_value=f"n{sock}"):
            with self.assertRaises(scale.Stop):
                scale.socket_guard(root, 12, (1, 2))
        with patch.object(scale, "socket_identity", return_value=(1, 2)), \
             patch.object(scale, "command", return_value="n/not-the-qa-socket"):
            with self.assertRaises(scale.Stop):
                scale.socket_guard(root, 12, (1, 2))


if __name__ == "__main__":
    unittest.main()
