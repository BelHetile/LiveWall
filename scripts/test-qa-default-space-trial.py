#!/usr/bin/env python3
"""Synthetic-only setter trial parser/rollback oracle. Every native action is mocked."""
from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import plistlib
import struct
import tempfile
import unittest
from unittest import mock
import zlib

LOADER = importlib.machinery.SourceFileLoader("default_space_trial_test", str(Path(__file__).with_name("qa-default-space-trial")))
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
assert SPEC and SPEC.loader
TRIAL = importlib.util.module_from_spec(SPEC)
LOADER.exec_module(TRIAL)


def report(phase, reason="none", status="ok"):
    return {"status": status, "phase": phase, "reason": reason,
            "setter_semantics": "untested" if phase in ("none", "prepared") else "single-screen-trial"}


def encode(value):
    return json.dumps(value, separators=(",", ":")).encode()


class TrialFixtures(unittest.TestCase):
    def test_exact_native_result_phase_status_reason_matrix(self):
        expected = {
            "none": {"none"}, "prepared": {"none"}, "confirmed-a": {"none"}, "confirmed-b": {"none"},
            "recovery-only-a": {"none", "restoration-required"},
            "recovery-only-b": {"none", "restoration-required"}, "restored": {"none"},
            "restored-incomplete": {"trial-incomplete"},
        }
        phases = set(expected) | {"unknown", "pending-a", "pending-b", "pending-original"}
        self.assertEqual(phases, TRIAL.PHASES)
        reasons = {"none", "restoration-required", "trial-incomplete", "guard-blocked", "target-not-confirmed"}
        for phase in sorted(phases):
            for reason in sorted(reasons):
                for status in ("ok", "blocked"):
                    for rc in (0, 2):
                        value = report(phase, reason, status)
                        allowed = ((rc == 0 and status == "ok" and reason in expected.get(phase, set()))
                                   or (rc == 2 and status == "blocked" and reason != "none"))
                        if allowed:
                            self.assertEqual(TRIAL.decode_native(encode(value), rc), value)
                        else:
                            with self.assertRaises(TRIAL.TrialError):
                                TRIAL.decode_native(encode(value), rc)

    def test_malformed_native_output_has_only_redacted_categorical_failure(self):
        valid = report("prepared")
        samples = [b"", b"\xff", b"[]", b"null", b"true", b"{", b"NaN", b" " * 2049,
                   encode(valid) + b"\n{}", encode(valid).replace(b'"phase":', b'"phase":"prepared","phase":'),
                   encode({**valid, "private_path": "/synthetic/secret"}),
                   encode({**valid, "phase": "/synthetic/secret"}),
                   encode({**valid, "reason": "/synthetic/secret"}),
                   encode({**valid, "phase": ["prepared"]}),
                   encode({**valid, "setter_semantics": "single-screen-trial"}),
                   encode({**valid, "status": 1}), encode({**valid, "reason": None}),
                   encode({k: v for k, v in valid.items() if k != "phase"})]
        for sample in samples:
            with self.assertRaises(TRIAL.TrialError) as error:
                TRIAL.decode_native(sample, 0)
            self.assertEqual(str(error.exception), "invalid-native-report")
        for rc in (-1, 1, 3, 255, True, 0.0, "0"):
            with self.assertRaises(TRIAL.TrialError):
                TRIAL.decode_native(encode(valid), rc)
        blocked = TRIAL.blocked("/synthetic/secret", "unexpected")
        self.assertEqual(blocked["phase"], "unknown")
        self.assertEqual(blocked["reason"], "guard-blocked")
        self.assertNotIn("secret", json.dumps(blocked))

    def test_pending_unknown_and_completed_never_authorize_another_setter(self):
        forward = {"prepared": "--apply-a", "confirmed-a": "--apply-b", "confirmed-b": "--restore",
                   "recovery-only-a": "--restore", "recovery-only-b": "--restore"}
        explicit_recovery = {"confirmed-a": "--restore", "confirmed-b": "--restore",
                             "recovery-only-a": "--restore", "recovery-only-b": "--restore"}
        for phase in sorted(TRIAL.PHASES | {"unverified", "", "confirmed-c", "pending", "restored?"}):
            self.assertEqual(TRIAL.next_action(phase, recovery=False), forward.get(phase))
            self.assertEqual(TRIAL.next_action(phase, recovery=True), explicit_recovery.get(phase))

    def simulate(self, results, steps, *, guards=None, cleanup=True, recovery=None, receipt=None):
        """Use the production wrapper loop but replace all OS/FS/native adapters."""
        native = mock.Mock(side_effect=results)
        guarded = mock.Mock(side_effect=guards) if guards is not None else mock.Mock(return_value=123)
        cleanup_mock = mock.Mock(return_value=cleanup)
        fake_root = Path("/synthetic/disposable")
        fake_os = mock.Mock()
        token = "ab" * 16
        with mock.patch.multiple(TRIAL, guard=guarded, private_root=mock.Mock(return_value=(token, fake_root, 101, 102)),
                                 native=native, retire_root=cleanup_mock, os=fake_os):
            result = TRIAL.run_trial("not-a-real-binary", {}, Path("/synthetic/build"), 70, recovery, receipt)
        self.assertEqual([call.args[3] for call in native.call_args_list], steps)
        if receipt is not None:
            self.assertTrue(all(call.args[-1] == receipt for call in native.call_args_list))
        self.assertEqual(fake_os.close.call_args_list, [mock.call(102), mock.call(101)])
        return result, cleanup_mock

    def test_mocked_trial_full_success_requires_both_settles_and_exact_restoration(self):
        result, cleanup = self.simulate([report("prepared"), report("confirmed-a"), report("confirmed-b"),
                                         report("restored"), report("restored")], ["--prepare", "--apply-a", "--apply-b", "--restore", "--recover"])
        self.assertEqual(result["phase"], "restored")
        self.assertFalse(result["recovery_retained"])
        cleanup.assert_called_once()
        for phase, observed, steps in (
                ("pending-a", [report("prepared")], ["--prepare", "--apply-a"]),
                ("pending-b", [report("prepared"), report("confirmed-a")], ["--prepare", "--apply-a", "--apply-b"]),
                ("pending-original", [report("prepared"), report("confirmed-a"), report("confirmed-b")],
                 ["--prepare", "--apply-a", "--apply-b", "--restore"])):
            result, cleanup = self.simulate([*observed, report(phase, "target-not-confirmed", "blocked")], steps)
            self.assertEqual(result["phase"], phase)
            self.assertTrue(result["recovery_retained"])
            self.assertEqual(result["recovery_token"], "ab" * 16)
            cleanup.assert_not_called()

    def test_mocked_recovery_only_and_guard_loss_retains_uncertain_evidence(self):
        result, cleanup = self.simulate([report("recovery-only-a", "restoration-required"),
                                         report("restored-incomplete", "trial-incomplete"),
                                         report("restored-incomplete", "trial-incomplete")],
                                        ["--recover", "--restore", "--recover"], recovery="ab" * 16)
        self.assertEqual(result["phase"], "restored-incomplete")
        self.assertFalse(result["recovery_retained"])
        cleanup.assert_called_once()
        result, cleanup = self.simulate([report("pending-a", "target-not-confirmed", "blocked")],
                                        ["--recover"], recovery="ab" * 16)
        self.assertTrue(result["recovery_retained"])
        cleanup.assert_not_called()
        # Identity changed after preparation and before any setter.
        result, cleanup = self.simulate([report("prepared")], ["--prepare"], guards=[123, 123, 456])
        self.assertEqual(result["status"], "blocked")
        self.assertTrue(result["recovery_retained"])
        cleanup.assert_not_called()
        # Even a successful restoration cannot authorize deletion when the
        # final ownership/guard/cleanup check fails.
        result, cleanup = self.simulate([report("prepared"), report("confirmed-a"), report("confirmed-b"),
                                         report("restored"), report("restored")], ["--prepare", "--apply-a", "--apply-b", "--restore", "--recover"],
                                        cleanup=False)
        self.assertEqual(result["reason"], "cleanup-unverified")
        self.assertTrue(result["recovery_retained"])
        cleanup.assert_called_once()

    def test_mocked_exact_pre_b_refusal_can_restore_but_unknown_never_retries(self):
        # A native refusal while the exact A proof is still settled permits
        # the already authorized restore, not B retry or a guessed target.
        result, cleanup = self.simulate([report("prepared"), report("confirmed-a"),
                                         report("confirmed-a", "step-refused", "blocked"),
                                         report("restored-incomplete", "trial-incomplete"),
                                         report("restored-incomplete", "trial-incomplete")],
                                        ["--prepare", "--apply-a", "--apply-b", "--restore", "--recover"])
        self.assertEqual(result["phase"], "restored-incomplete")
        self.assertFalse(result["recovery_retained"])
        cleanup.assert_called_once()
        for phase in ("unknown", "pending-b"):
            result, cleanup = self.simulate([report("prepared"), report("confirmed-a"),
                                             report(phase, "target-not-confirmed", "blocked")],
                                            ["--prepare", "--apply-a", "--apply-b"])
            self.assertTrue(result["recovery_retained"])
            cleanup.assert_not_called()
        # Exact restoration claim must be independently reconfirmed before
        # deleting evidence, even when every earlier setter returned "ok".
        result, cleanup = self.simulate([report("prepared"), report("confirmed-a"), report("confirmed-b"),
                                         report("restored"), report("unknown", "identity-unverified", "blocked")],
                                        ["--prepare", "--apply-a", "--apply-b", "--restore", "--recover"])
        self.assertTrue(result["recovery_retained"])
        cleanup.assert_not_called()

    def test_known_receipt_cli_gate_rejects_missing_or_malformed_explicit_authority(self):
        token = "AbCd1234"
        base = ["--user-present", "--original-quit-verified"]
        owner = [*base, "--original-static-confirmed"]
        invalid = [
            ["--inspect-known", *base],
            ["--inspect-known", "--user-present", "--known-static-receipt", token],
            ["--inspect-known", "--original-quit-verified", "--known-static-receipt", token],
            ["--run", *owner, "--known-static-receipt", token],
            ["--run", *base, "--known-static-receipt", token, "--owner-known-static-test-confirmed"],
            ["--run", *owner, "--owner-known-static-test-confirmed"],
            ["--recover", "ab" * 16, *owner, "--known-static-receipt", token],
            ["--audit", "--known-static-receipt", token],
            ["--verify-known-receipt"],
            ["--inspect-known", *base, "--known-static-receipt", token, "--min-battery", "69"],
        ]
        for malformed in ("", "seven77", "nine99999", "../abcde", "ąBCD1234", "AbCd1234\n", "AbCd 234"):
            invalid.append(["--inspect-known", *base, "--known-static-receipt", malformed])
        compile_mock, guard_mock, native_mock = mock.Mock(), mock.Mock(), mock.Mock()
        with mock.patch.multiple(TRIAL, compiled=compile_mock, guard=guard_mock, native=native_mock), redirect_stderr(io.StringIO()):
            for args in invalid:
                with self.subTest(args=args), self.assertRaises(SystemExit) as error:
                    TRIAL.main(args)
                self.assertEqual(error.exception.code, 2)
        compile_mock.assert_not_called()
        guard_mock.assert_not_called()
        native_mock.assert_not_called()

    def test_known_receipt_native_route_and_all_setter_calls_remain_exactly_bound(self):
        token = "AbCd1234"
        result, cleanup = self.simulate([report("prepared"), report("confirmed-a"), report("confirmed-b"),
                                         report("restored"), report("restored")],
                                        ["--prepare-known", "--apply-a", "--apply-b", "--restore", "--recover"], receipt=token)
        self.assertFalse(result["recovery_retained"])
        cleanup.assert_called_once()
        result, cleanup = self.simulate([report("none", "known-receipt-mismatch", "blocked")],
                                        ["--prepare-known"], receipt=token)
        self.assertEqual(result["status"], "blocked")
        cleanup.assert_called_once()
        # Valid CLI branches are also fully mocked: neither the native helper,
        # guard, file-only verifier nor any production action actually runs.
        compiled = mock.MagicMock()
        binary, env, build = "synthetic-helper", {}, Path("/synthetic/build")
        compiled.return_value.__enter__.return_value = (binary, env, build)
        native = mock.Mock(return_value=report("none"))
        driver = mock.Mock(return_value=report("restored"))
        with mock.patch.multiple(TRIAL, compiled=compiled, guard=mock.Mock(return_value=123), native=native,
                                 run_trial=driver), mock.patch.object(TRIAL.READONLY, "minimal_env", return_value={}), redirect_stdout(io.StringIO()):
            self.assertEqual(TRIAL.main(["--inspect-known", "--user-present", "--original-quit-verified",
                                         "--known-static-receipt", token]), 0)
            native.assert_called_once_with(binary, env, build, "--inspect-known", 123, receipt_token=token)
            driver.assert_not_called()
            self.assertEqual(TRIAL.main(["--run", "--user-present", "--original-quit-verified", "--original-static-confirmed",
                                         "--known-static-receipt", token, "--owner-known-static-test-confirmed"]), 0)
            driver.assert_called_once_with(binary, env, build, 70, None, token)

    def owned_fixture(self, directory):
        root = directory / ("lw-default-space-trial." + "ab" * 16)
        root.mkdir(mode=0o700)
        note = root.stat()
        for name, blob in (("a.png", TRIAL.png_bytes("a")), ("b.png", TRIAL.png_bytes("b")),
                           ("trial.lock", b"owner-only trial lock\n"),
                           ("state.plist", plistlib.dumps({"v": 1, "root": {"dev": note.st_dev, "ino": note.st_ino},
                                                           "phase": "restored"}))):
            path = root / name
            with path.open("xb") as stream:
                stream.write(blob)
            path.chmod(0o600)
        return root

    def test_cleanup_deletes_only_exact_owned_synthetic_leaves(self):
        with tempfile.TemporaryDirectory() as path:
            parent = Path(path).resolve()
            root = self.owned_fixture(parent)
            sentinel = parent / "untouched.txt"
            sentinel.write_bytes(b"outside synthetic sentinel")
            fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            try:
                self.assertTrue(TRIAL.retire_root(root, fd))
            finally:
                os.close(fd)
            self.assertFalse(root.exists())
            self.assertEqual(sentinel.read_bytes(), b"outside synthetic sentinel")

    def test_cleanup_refuses_replaced_alias_or_unknown_leaf_and_retains_evidence(self):
        for case in range(8):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as path:
                parent = Path(path).resolve()
                root = self.owned_fixture(parent)
                sentinel = parent / "untouched.txt"
                sentinel.write_bytes(b"outside synthetic sentinel")
                sentinel.chmod(0o600)
                fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
                held = root
                try:
                    if case == 0:
                        (root / "a.png").write_bytes(b"not the generated image")
                    elif case == 1:
                        (root / "a.png").unlink()
                        (root / "a.png").symlink_to(sentinel)
                    elif case == 2:
                        (root / "a.png").unlink()
                        os.link(sentinel, root / "a.png")
                    elif case in (3, 4):
                        note = root.stat()
                        (root / "state.plist").write_bytes(plistlib.dumps({"v": 1, "root": {"dev": note.st_dev,
                            "ino": note.st_ino + int(case == 3)}, "phase": "pending-a" if case == 4 else "restored"}))
                    elif case == 5:
                        (root / "unrelated.txt").write_bytes(b"retain this leaf")
                    elif case == 6:
                        (root / "trial.lock").chmod(0o644)
                    else:
                        held = parent / "renamed-original"
                        root.rename(held)
                        root.mkdir(mode=0o700)
                        (root / "untouched.txt").write_bytes(b"replacement root sentinel")
                    self.assertFalse(TRIAL.retire_root(root, fd))
                    self.assertTrue((held / "b.png").is_file())
                    self.assertTrue((held / "state.plist").is_file())
                    self.assertEqual(sentinel.read_bytes(), b"outside synthetic sentinel")
                    if case == 7:
                        self.assertEqual((root / "untouched.txt").read_bytes(), b"replacement root sentinel")
                finally:
                    os.close(fd)

    def test_generated_static_images_are_distinct_deterministic_and_well_formed(self):
        images = [TRIAL.png_bytes(label) for label in ("a", "b")]
        self.assertNotEqual(*images)
        for label, blob in zip(("a", "b"), images):
            self.assertEqual(blob, TRIAL.png_bytes(label))
            self.assertEqual(blob[:8], b"\x89PNG\r\n\x1a\n")
            offset = 8
            chunks = []
            while offset < len(blob):
                size, kind = struct.unpack_from(">I4s", blob, offset)
                data = blob[offset + 8:offset + 8 + size]
                crc, = struct.unpack_from(">I", blob, offset + 8 + size)
                self.assertEqual(crc, zlib.crc32(kind + data) & 0xFFFFFFFF)
                chunks.append((kind, data))
                offset += size + 12
            self.assertEqual(offset, len(blob))
            self.assertEqual([kind for kind, _ in chunks], [b"IHDR", b"IDAT", b"IEND"])
            self.assertEqual(struct.unpack(">IIBBBBB", chunks[0][1]), (1280, 720, 8, 2, 0, 0, 0))
            self.assertEqual(len(zlib.decompress(chunks[1][1])), (1 + 1280 * 3) * 720)
        with self.assertRaises(ValueError):
            TRIAL.png_bytes("not-a-fixture")


if __name__ == "__main__":
    unittest.main()
