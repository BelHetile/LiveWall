#!/usr/bin/env python3
"""Offline synthetic contract fixtures for the standalone read-only probe.

Import only the pure Python wrapper. No native compiler, app, WindowServer,
real desktop identifier, process probe, system mutation or network is invoked.
"""
import importlib.machinery
import importlib.util
import json
from pathlib import Path
import unittest
from unittest import mock

LOADER = importlib.machinery.SourceFileLoader(
    "default_space_probe_fixture", str(Path(__file__).with_name("qa-default-space-probe"))
)
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
PROBE = importlib.util.module_from_spec(SPEC)
LOADER.exec_module(PROBE)

AUTH = "a" * 64
READBACK = "b" * 64
OTHER = "c" * 64
SYNTHETIC_IDENTIFIER = "/fixture/never-public-candidate.png"
PUBLIC_KEYS = {
    "status", "setter_semantics", "launches", "samples_per_launch",
    "same_epoch_across_launches", "coherent_native_default_identity",
    "dual_readback_equal", "native_config_roundtrip",
    "public_options_roundtrip", "same_readback_across_launches",
}


def candidate(**patch):
    return {"status": "candidate", "setter_semantics": "untested", "samples": 3,
            "authority_digest": AUTH, "readback_digest": READBACK, **patch}


def blocked(reason):
    return {"status": "blocked", "setter_semantics": "untested", "reason": reason}


def wire(payload):
    return json.dumps(payload, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


class ProbeFixtures(unittest.TestCase):
    def setUp(self):
        # Even a regression that tries to invoke the wrapper's native command
        # while executing a pure fixture must fail the test, not run the probe.
        self.command = mock.patch.object(PROBE, "command", side_effect=AssertionError("native execution forbidden"))
        self.command.start()
        self.addCleanup(self.command.stop)

    def rejected(self, raw, rc):
        with self.assertRaises(PROBE.ProbeError) as caught:
            PROBE.decode_probe_result(raw, rc)
        self.assertEqual(caught.exception.reason, "invalid-probe-output")
        self.assertNotIn(SYNTHETIC_IDENTIFIER, str(caught.exception))

    def test_exact_native_schema_and_blocked_reason_allowlist(self):
        self.assertEqual(PROBE.decode_probe_result(wire(candidate()), 0), candidate())
        self.assertEqual(PROBE.decode_probe_result(wire(candidate()) + b"\n", 0), candidate())
        for reason in sorted(PROBE.NATIVE_REASONS):
            with self.subTest(reason=reason):
                self.assertEqual(PROBE.decode_probe_result(wire(blocked(reason)), 2), blocked(reason))
        # Wrapper-only categoricals cannot be asserted by native output.
        for reason in PROBE.REASONS - PROBE.NATIVE_REASONS:
            with self.subTest(reason=reason):
                self.rejected(wire(blocked(reason)), 2)

    def test_invalid_framing_types_exit_and_fields_refused(self):
        valid = wire(candidate())
        for raw, rc in [
            (b"", 0), ("not bytes", 0), (bytearray(valid), 0),
            (b"{", 0), (b"\xff", 0), (b"{}", 0), (b"[]", 0), (b"null", 0),
            (valid + b"{}", 0), (valid + b"\0", 0),
            (b" " * (PROBE.MAX_OUTPUT + 1), 0),
            (valid, -1), (valid, 1), (valid, 2), (valid, True),
            (wire(blocked("topology-unverified")), 0),
            (wire(blocked("topology-unverified")), 3),
            (wire(blocked(SYNTHETIC_IDENTIFIER)), 2),
            (wire({**blocked("topology-unverified"), "raw": SYNTHETIC_IDENTIFIER}), 2),
            (wire(candidate(raw_space_uuid="")), 0),
            (wire(candidate(path=SYNTHETIC_IDENTIFIER)), 0),
            (wire(candidate(setter_semantics="verified")), 0),
            (wire(candidate(status="ok")), 0),
            (wire(candidate(samples=True)), 0),
            (wire(candidate(samples=3.0)), 0),
            (wire(candidate(samples=2)), 0),
            (wire(candidate(authority_digest="A" * 64)), 0),
            (wire(candidate(authority_digest="a" * 63)), 0),
            (wire(candidate(readback_digest="b" * 64 + "\n")), 0),
            (wire(candidate(readback_digest=None)), 0),
            (valid[:-1] + b',"samples":3}', 0),
            (valid.replace(b'"samples":3', b'"samples":NaN'), 0),
        ]:
            with self.subTest(raw=str(raw)[:80], rc=rc):
                self.rejected(raw, rc)
        for key in candidate():
            incomplete = candidate()
            del incomplete[key]
            self.rejected(wire(incomplete), 0)

    def test_independent_processes_coherence_is_redacted_not_setter_authority(self):
        report = PROBE.combine_processes(candidate(), candidate())
        self.assertEqual(set(report), PUBLIC_KEYS)
        self.assertEqual(report["status"], "candidate")
        self.assertEqual(report["setter_semantics"], "untested")
        self.assertEqual(report["launches"], 2)
        self.assertEqual(report["samples_per_launch"], 3)
        for key in PUBLIC_KEYS - {"status", "setter_semantics", "launches", "samples_per_launch"}:
            self.assertIs(report[key], True)
        encoded = wire(report)
        for secret in (AUTH, READBACK, OTHER, SYNTHETIC_IDENTIFIER):
            self.assertNotIn(secret.encode(), encoded)
        self.assertNotIn(b"digest", encoded)
        self.assertEqual(PROBE.combine_processes(candidate(), candidate(authority_digest=OTHER)),
                         blocked("authority-mismatch-across-launches"))
        self.assertEqual(PROBE.combine_processes(candidate(), candidate(readback_digest=OTHER)),
                         blocked("readback-mismatch-across-launches"))
        for reason in sorted(PROBE.NATIVE_REASONS):
            self.assertEqual(PROBE.combine_processes(blocked(reason), candidate()), blocked(reason))
            self.assertEqual(PROBE.combine_processes(candidate(), blocked(reason)), blocked(reason))
        for first, second in [(candidate(raw=AUTH), candidate()), (None, candidate()),
                              (candidate(), blocked(SYNTHETIC_IDENTIFIER)),
                              (candidate(samples=1), candidate())]:
            with self.assertRaises(PROBE.ProbeError) as rejected:
                PROBE.combine_processes(first, second)
            self.assertEqual(rejected.exception.reason, "invalid-probe-output")

    def test_source_symbol_allowlist_refuses_dynamic_or_mutating_lookup(self):
        # Synthetic lexical samples only, no compiler or device.
        symbols = sorted(PROBE.READ_SYMBOLS)
        source = "\n".join(f'dlsym(handle, "{name}")' for name in symbols)
        source += "\n" + "\n".join(PROBE.REQUIRED_READS)
        PROBE.audit_source_text(source)
        for changed in [
            "", source + "\ndlsym(handle, variable)",
            source + f'\ndlsym(handle, "{symbols[0]}")',
            source.replace(symbols[0], "UnknownNativeReader"),
            source.replace(PROBE.REQUIRED_READS[0], "MissingRequiredReader"),
            source + "\nobjc_msgSend(target, selector)", source + "\nopen(path, 0)",
            *[source + "\n" + name for name in PROBE.FORBIDDEN],
        ]:
            with self.subTest(changed=changed[-60:]):
                with self.assertRaises(PROBE.ProbeError) as refused:
                    PROBE.audit_source_text(changed)
                self.assertEqual(refused.exception.reason, "source-audit-failed")

    def test_binary_audit_uses_only_synthetic_symbol_and_string_tables(self):
        symbols = b"\n".join(("_" + name).encode() for name in PROBE.REQUIRED_READS)
        strings = b"\n".join(name.encode() for name in sorted(PROBE.READ_SYMBOLS | set(PROBE.REQUIRED_READS)))
        PROBE.audit_binary_text(symbols, strings)
        for altered_symbols, altered_strings in [
            (None, strings), (symbols, "not bytes"),
            (symbols + b"\n _open\n", strings), (symbols + b"\n _fork\n", strings),
            (symbols, strings.replace(b"CGSMainConnectionID", b"MissingRequiredReader")),
            *[(symbols, strings + b"\n" + name.encode()) for name in PROBE.FORBIDDEN],
        ]:
            with self.subTest(symbols=str(altered_symbols)[-25:], strings=str(altered_strings)[-25:]):
                with self.assertRaises(PROBE.ProbeError) as refused:
                    PROBE.audit_binary_text(altered_symbols, altered_strings)
                self.assertEqual(refused.exception.reason, "binary-audit-failed")


if __name__ == "__main__":
    unittest.main()
