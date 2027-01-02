#!/usr/bin/env python3
"""Synthetic validator, metadata-free package and raw signer tests. No native execution."""
import base64
import hashlib
import importlib.util
import io
import json
import os
import pathlib
import stat
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch
import xml.etree.ElementTree as ET
import zipfile

sys.dont_write_bytecode = True
import sparkle_publisher_proof as policy
from sparkle_target_digest import TargetDigestError, TargetProof

SPEC = importlib.util.spec_from_file_location("sparkle_appcast_fixture",
                                              pathlib.Path(__file__).with_name("sparkle-appcast.py"))
appcast = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(appcast)


def sha(data):
    return hashlib.sha256(data).hexdigest()


class PublisherProofTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="livewall-publisher-proof-fixture-")
        self.addCleanup(temp.cleanup)
        self.root = pathlib.Path(temp.name).resolve()
        self.candidate = self.root / "candidate"
        self.signer = self.root / "signer"
        self.candidate.mkdir()
        self.signer.mkdir()
        self.archive = b"synthetic raw bytes, deliberately not a ZIP"
        self.dmg = b"synthetic raw disk image, not mountable"
        (self.candidate / policy.ARCHIVE).write_bytes(self.archive)
        (self.candidate / policy.DMG).write_bytes(self.dmg)
        (self.candidate / policy.NOTES).write_bytes(b"synthetic notes")
        (self.candidate / policy.SUMS).write_bytes(
            f"{sha(self.archive)}  {policy.ARCHIVE}\n{sha(self.dmg)}  {policy.DMG}\n".encode("ascii"))
        (self.signer / policy.ARCHIVE).write_bytes(self.archive)
        self.context = {
            "repository": policy.REPOSITORY, "sourceCommit": "12" * 20,
            "runID": "101", "runAttempt": "1", "tag": "v2.4.0", "build": "108",
            "publicKey": base64.b64encode(b"p" * 32).decode("ascii"),
        }
        # The provider digest is separate from the independently measured raw hash.
        self.refs = [[name, str(index), sha(name.encode())]
                     for index, name in enumerate(policy.FILE_LIMITS, start=1)]
        self.target = TargetProof({"bundleCDHash": "1" * 40, "executableSHA256": "2" * 64},
                                  sha(self.archive), len(self.archive))
        self.path = self.root / "validated-release-proof.json"
        self.digest = policy.create_publisher_proof(self.candidate, self.path, self.context, self.refs,
                                                    self.target, sha(self.dmg), "15.0")
        self.original = self.path.read_bytes()
        runner = patch.object(subprocess, "run", side_effect=AssertionError("native execution forbidden"))
        runner.start()
        self.addCleanup(runner.stop)
        archive_reader = patch.object(zipfile, "ZipFile", side_effect=AssertionError("ZIP parser forbidden"))
        archive_reader.start()
        self.addCleanup(archive_reader.stop)

    def verify(self, *, all_files=False, digest=None, context=None, refs=None):
        return policy.verify_publisher_proof(self.path, self.digest if digest is None else digest,
                                            self.context if context is None else context,
                                            self.refs if refs is None else refs,
                                            self.candidate if all_files else self.signer,
                                            all_files=all_files)

    def test_exact_receipt_validates_only_raw_zip_at_signer_and_all_bytes_at_publisher(self):
        raw = self.verify()
        full = self.verify(all_files=True)
        self.assertEqual(raw, full)
        self.assertEqual(raw.target, self.target)
        self.assertEqual(raw.manual_proof, {**self.target.fields, "archiveSHA256": sha(self.archive),
                                           "dmgSHA256": sha(self.dmg)})
        # Signer has no DMG, manifest, notes or extracted app at all.
        self.assertEqual([entry.name for entry in self.signer.iterdir()], [policy.ARCHIVE])
        self.assertEqual(self.digest, sha(self.path.read_bytes()))

    def test_malformed_refs_context_and_proof_digest_refused(self):
        for row in ([], self.refs[:-1], [*self.refs, self.refs[0]],
                    [[policy.ARCHIVE, "01", "a" * 64], *self.refs[1:]],
                    [[policy.ARCHIVE, "1x", "a" * 64], *self.refs[1:]],
                    [[policy.ARCHIVE, str(1 << 53), "a" * 64], *self.refs[1:]],
                    [[policy.ARCHIVE, self.refs[1][1], "a" * 64], *self.refs[1:]],
                    [[policy.ARCHIVE, "1", "0" * 64], *self.refs[1:]]):
            with self.assertRaises(TargetDigestError):
                self.verify(refs=row)
        for key, changed in (("sourceCommit", "34" * 20), ("runID", "102"), ("runAttempt", "2"),
                             ("tag", "v2.4.1"), ("build", "109"),
                             ("publicKey", base64.b64encode(b"q" * 32).decode("ascii"))):
            with self.assertRaises(TargetDigestError):
                self.verify(context={**self.context, key: changed})
        with self.assertRaises(TargetDigestError):
            self.verify(digest="9" * 64)

    def test_malformed_receipt_even_with_recomputed_expected_hash(self):
        for mutation in (
            lambda v: v.update(extra="fixture"),
            lambda v: v.update(schema="fixture"),
            lambda v: v.update(policy="fixture"),
            lambda v: v.update(feedURL="https://example.invalid"),
            lambda v: v.update(minimumSystemVersion="14.9"),
            lambda v: v["files"].update({"../fixture": {}}),
            lambda v: v["files"][policy.ARCHIVE].update(size=True),
            lambda v: v["files"][policy.ARCHIVE].update(size=0),
            lambda v: v["files"][policy.ARCHIVE].update(size=policy.MAX_ARCHIVE + 1),
            lambda v: v["files"][policy.ARCHIVE].update(sha256="0" * 64),
            lambda v: v["files"][policy.ARCHIVE].update(artifactID="9"),
            lambda v: v["files"][policy.ARCHIVE].update(artifactDigest="f" * 64),
            lambda v: v["manualProof"].update(archiveSHA256="3" * 64),
            lambda v: v["manualProof"].update(bundleCDHash="4" * 39),
            lambda v: v["manualProof"].update(dmgSHA256="5" * 64),
            lambda v: v["context"].update(extra="fixture"),
        ):
            value = json.loads(self.original)
            mutation(value)
            raw = policy.canonical_json(value)
            self.path.write_bytes(raw)
            with self.assertRaises(TargetDigestError):
                self.verify(digest=sha(raw))
        for raw in (self.original[:-2] + b',"schema":"livewall.publisher-proof.v1"}\n',
                    self.original + b"\n", b'{"value":NaN}', b"[" * (policy.MAX_PROOF + 1)):
            self.path.write_bytes(raw)
            with self.assertRaises(TargetDigestError):
                self.verify(digest=sha(raw))
        self.path.write_bytes(self.original)
        self.verify()

    def test_mutated_raw_archive_and_publisher_only_artifacts_refuse(self):
        signer_archive = self.signer / policy.ARCHIVE
        signer_archive.write_bytes(b"!" + self.archive[1:])
        with self.assertRaises(TargetDigestError):
            self.verify()
        signer_archive.write_bytes(self.archive)
        for name in (policy.ARCHIVE, policy.DMG, policy.NOTES, policy.SUMS):
            path = self.candidate / name
            original = path.read_bytes()
            path.write_bytes(b"!" + original[1:])
            with self.assertRaises(TargetDigestError):
                self.verify(all_files=True)
            path.write_bytes(original)
        self.verify(all_files=True)

    def test_unexpected_and_aliased_raw_files_refused(self):
        extra = self.signer / "unexpected"
        extra.write_bytes(b"fixture")
        with self.assertRaises(TargetDigestError):
            self.verify()
        extra.unlink()
        archive = self.signer / policy.ARCHIVE
        backing = self.root / "backing"
        backing.write_bytes(self.archive)
        archive.unlink()
        archive.symlink_to(backing)
        with self.assertRaises((TargetDigestError, OSError)):
            self.verify()
        archive.unlink()
        os.link(backing, archive)
        with self.assertRaises(TargetDigestError):
            self.verify()
        archive.unlink()
        archive.write_bytes(self.archive)
        self.verify()

    def proof_args(self):
        args = ["sparkle-appcast.py", "--publisher-proof", str(self.path),
                "--expected-proof-sha256", self.digest, "--candidate-dir", str(self.signer),
                "--source-commit", self.context["sourceCommit"], "--run-id", self.context["runID"],
                "--run-attempt", self.context["runAttempt"], "--tag", self.context["tag"],
                "--expected-build", self.context["build"], "--expected-public-key", self.context["publicKey"]]
        for row in self.refs:
            args.extend(["--artifact-ref", *row])
        return args

    def sign_args(self):
        return self.proof_args() + [
            "--sign-tool", str(self.root / "never-executed-synthetic-signer"),
            "--output", str(self.root / "appcast.xml"), "--previous-build", "107",
            "--previous-version", "2.3.0", "--previous-tag", appcast.BOOTSTRAP_PRIOR[0],
            "--previous-commit", appcast.BOOTSTRAP_PRIOR[1],
        ]

    def test_raw_signing_mode_never_calls_inner_parsers_and_only_known_bootstrap(self):
        args = self.sign_args()
        # Public synthetic fixture bytes, never a production key or real signer.
        fake_seed = base64.b64encode(b"q" * 32)
        calls = []

        def mocked_tool(command, seed, label):
            self.assertEqual(seed, fake_seed)
            calls.append(label)
            if label == "public key derivation":
                return self.context["publicKey"].encode("ascii")
            if label == "archive signing":
                self.assertEqual(command[-1], str(self.signer / policy.ARCHIVE))
                return base64.b64encode(b"s" * 64)
            return b""

        with patch.object(sys, "argv", args), patch.object(sys, "stdin", SimpleNamespace(buffer=io.BytesIO(fake_seed))), \
                patch.object(appcast, "verify_signer"), patch.object(appcast, "run_tool", side_effect=mocked_tool), \
                patch.object(appcast, "app_info", side_effect=AssertionError("app parser forbidden")), \
                patch.object(appcast, "compute_target_digest", side_effect=AssertionError("target parser forbidden")), \
                patch.object(appcast, "verify_manual_install_dmg", side_effect=AssertionError("DMG mount forbidden")), \
                patch.object(appcast, "verify_exact_zip_payload", side_effect=AssertionError("ZIP inventory forbidden")), \
                patch.object(appcast, "validate_zip", side_effect=AssertionError("ZIP parser forbidden")):
            appcast.main()
        self.assertEqual(calls, ["public key derivation", "archive signing", "archive verification",
                                 "appcast signing", "appcast verification"])
        item = ET.parse(self.root / "appcast.xml").find("channel/item")
        self.assertEqual(item.findtext(f"{{{appcast.LIVEWALL_NS}}}archiveSHA256"), sha(self.archive))
        # Invalid bootstrap cannot even access stdin, let alone invoke signer.
        args[-1] = "34" * 20
        args[args.index("--output") + 1] = str(self.root / "must-not-create.xml")

        class NoInput:
            def read(self, _):
                raise AssertionError("private input access forbidden")

        with patch.object(sys, "argv", args), patch.object(sys, "stdin", SimpleNamespace(buffer=NoInput())), \
                patch.object(appcast, "run_tool", side_effect=AssertionError("signer forbidden")):
            with self.assertRaisesRegex(appcast.Refused, "known bootstrap"):
                appcast.main()
        self.assertFalse((self.root / "must-not-create.xml").exists())

    def test_validator_receipt_cli_performs_all_validations_without_private_input(self):
        output = self.root / "second-proof.json"
        args = ["sparkle-appcast.py", "--create-publisher-proof", str(output),
                "--candidate-dir", str(self.candidate), "--app", "synthetic.app",
                "--official-framework", "Synthetic.framework", "--source-root", "synthetic-source",
                "--source-commit", self.context["sourceCommit"], "--run-id", self.context["runID"],
                "--run-attempt", self.context["runAttempt"], "--tag", self.context["tag"],
                "--expected-build", self.context["build"], "--expected-public-key", self.context["publicKey"]]
        for row in self.refs:
            args.extend(["--artifact-ref", *row])

        class NoInput:
            def read(self, _):
                raise AssertionError("private input access forbidden")

        with patch.object(sys, "argv", args), patch.object(sys, "stdin", SimpleNamespace(buffer=NoInput())), \
                patch.object(appcast, "app_info",
                             return_value=("2.4.0", (2, 4, 0), 108, "15.0",
                                           self.context["publicKey"], len(self.archive))) as metadata, \
                patch.object(appcast, "compute_target_digest", return_value=self.target) as digest, \
                patch.object(appcast, "verify_production_package_layout") as layout, \
                patch.object(appcast, "verify_exact_zip_payload") as payload, \
                patch.object(appcast, "verify_manual_install_dmg", return_value=sha(self.dmg)) as dmg, \
                patch.object(appcast, "run_tool", side_effect=AssertionError("signer forbidden")):
            appcast.main()
            metadata.assert_called_once()
            digest.assert_called_once()
            layout.assert_called_once()
            payload.assert_called_once_with(self.candidate / policy.ARCHIVE, pathlib.Path("synthetic.app"),
                                            proof=self.target, extracted=True)
            dmg.assert_called_once()
        self.assertEqual(output.read_bytes(), self.original)
        output.unlink()
        with patch.object(sys, "argv", args), patch.object(sys, "stdin", SimpleNamespace(buffer=NoInput())), \
                patch.object(appcast, "app_info",
                             return_value=("2.4.0", (2, 4, 0), 108, "15.0",
                                           self.context["publicKey"], len(self.archive))), \
                patch.object(appcast, "compute_target_digest", return_value=self.target), \
                patch.object(appcast, "verify_production_package_layout"), \
                patch.object(appcast, "verify_exact_zip_payload", side_effect=appcast.Refused("extra ZIP member")), \
                patch.object(appcast, "verify_manual_install_dmg", side_effect=AssertionError("DMG mount forbidden")):
            with self.assertRaisesRegex(appcast.Refused, "extra ZIP member"):
                appcast.main()
        self.assertFalse(output.exists())

    def test_existing_prior_requires_exact_asset_identity_and_digest(self):
        prior = self.root / "prior.xml"
        prior.write_bytes(b"<rss>synthetic signed-feed bytes</rss>")
        args = SimpleNamespace(previous_version="2.3.1", previous_tag="v2.3.1",
                               previous_commit="ab" * 20, previous_build=109,
                               previous_appcast=prior, previous_asset_id="17",
                               previous_appcast_sha256=sha(prior.read_bytes()))
        appcast.check_production_prior(args, (2, 4, 0), 110)
        args.previous_asset_id = None
        with self.assertRaises(TargetDigestError):
            appcast.check_production_prior(args, (2, 4, 0), 110)
        args.previous_asset_id = "17"
        prior.write_bytes(b"<rss>changed</rss>")
        with self.assertRaisesRegex(appcast.Refused, "pinned release asset"):
            appcast.check_production_prior(args, (2, 4, 0), 110)

    @staticmethod
    def prior_tree(version="2.4.1", build="109"):
        root = ET.Element("rss")
        channel = ET.SubElement(root, "channel")
        def field(name):
            return f"{{{appcast.SPARKLE_NS}}}{name}"
        ET.SubElement(channel, field("bundleIdentifier")).text = appcast.BUNDLE_ID
        item = ET.SubElement(channel, "item")
        ET.SubElement(item, field("shortVersionString")).text = version
        ET.SubElement(item, field("version")).text = build
        return root, channel, item

    def test_pinned_prior_matches_exact_signed_item_not_merely_older_feed(self):
        prior = self.root / "prior.xml"
        signer = self.root / "never-executed-synthetic-signer"

        def verify(raw, expected=("2.4.1", 109)):
            prior.write_bytes(raw)
            with patch.object(appcast, "run_tool", return_value=b"") as mocked:
                appcast.previous_appcast(prior, signer, b"synthetic-not-a-key", (2, 4, 2), 110,
                                         expected_sha256=sha(raw), expected_prior=expected)
                mocked.assert_called_once()

        root, _, _ = self.prior_tree()
        verify(ET.tostring(root))
        for version, build in (("2.4.0", "108"), ("2.4.1", "108"), ("2.4.0", "109")):
            root, _, _ = self.prior_tree(version, build)
            with self.assertRaisesRegex(appcast.Refused, "pinned previous release"):
                verify(ET.tostring(root))
        for change in ("duplicate", "wrong-namespace", "plain-shadow", "attribute-shadow",
                       "nested-item", "second-item", "bundle-shadow"):
            root, channel, item = self.prior_tree()
            if change == "duplicate":
                ET.SubElement(item, f"{{{appcast.SPARKLE_NS}}}version").text = "109"
            elif change == "wrong-namespace":
                ET.SubElement(item, "{urn:fixture}shortVersionString").text = "2.4.0"
            elif change == "plain-shadow":
                ET.SubElement(item, "version").text = "108"
            elif change == "attribute-shadow":
                ET.SubElement(item, "enclosure", {f"{{{appcast.SPARKLE_NS}}}version": "108"})
            elif change == "nested-item":
                ET.SubElement(ET.SubElement(item, "description"), "item")
            elif change == "second-item":
                _, _, second = self.prior_tree("2.4.0", "108")
                channel.append(second)
            else:
                ET.SubElement(channel, "{urn:fixture}bundleIdentifier").text = appcast.BUNDLE_ID
            with self.subTest(change=change), self.assertRaisesRegex(appcast.Refused, "ambiguous"):
                verify(ET.tostring(root))
        # Direct signer fixtures retain the original historic multi-item policy.
        root, channel, _ = self.prior_tree("2.4.0", "108")
        _, _, second = self.prior_tree("2.3.1", "107")
        channel.append(second)
        prior.write_bytes(ET.tostring(root))
        with patch.object(appcast, "run_tool", return_value=b""):
            appcast.previous_appcast(prior, signer, b"synthetic-not-a-key", (2, 4, 2), 110)

    def test_prior_regular_snapshot_rejects_aliases_and_same_bytes_replacement(self):
        root, _, _ = self.prior_tree()
        original = ET.tostring(root)
        prior = self.root / "prior.xml"
        backing = self.root / "prior-backing"
        backing.write_bytes(original)
        signer = self.root / "never-executed-synthetic-signer"

        def verify():
            appcast.previous_appcast(prior, signer, b"synthetic-not-a-key", (2, 4, 2), 110,
                                     expected_sha256=sha(original), expected_prior=("2.4.1", 109))

        for alias in ("symlink", "hardlink"):
            if alias == "symlink":
                prior.symlink_to(backing)
            else:
                os.link(backing, prior)
            with patch.object(appcast, "run_tool", side_effect=AssertionError("signer forbidden")):
                with self.assertRaises((TargetDigestError, OSError)):
                    verify()
            prior.unlink()

        prior.write_bytes(original)

        def replace_same_bytes(*_):
            prior.unlink()
            prior.write_bytes(original)
            return b""

        with patch.object(appcast, "run_tool", side_effect=replace_same_bytes):
            with self.assertRaises(TargetDigestError):
                verify()
        with patch.object(appcast, "run_tool", return_value=b""):
            verify()

    def test_publisher_check_all_materializes_exact_manual_proof_without_key(self):
        args = self.proof_args()
        args[args.index("--candidate-dir") + 1] = str(self.candidate)
        manual = self.root / "manual-install-proof.json"
        args.extend(["--check-publisher-proof-all", "--materialize-manual-proof", str(manual)])

        class NoInput:
            def read(self, _):
                raise AssertionError("private input access forbidden")

        with patch.object(sys, "argv", args), patch.object(sys, "stdin", SimpleNamespace(buffer=NoInput())), \
                patch.object(appcast, "run_tool", side_effect=AssertionError("signer forbidden")):
            appcast.main()
            with self.assertRaises(FileExistsError):
                appcast.main()
        self.assertEqual(json.loads(manual.read_bytes()), {**self.target.fields,
                         "archiveSHA256": sha(self.archive), "dmgSHA256": sha(self.dmg)})

    def test_precheck_rejects_combined_app_parser_and_proof_modes(self):
        with patch.object(sys, "argv", self.proof_args() + ["--check-publisher-proof"]):
            appcast.main()
        for extra in (["--app", "synthetic.app"], ["--check-publisher-proof", "--check-publisher-proof-all"],
                      ["--check-publisher-proof", "--output", "synthetic.xml"]):
            with patch.object(sys, "argv", self.proof_args() + extra), \
                    patch.object(appcast, "app_info", side_effect=AssertionError("app parser forbidden")):
                with self.assertRaises(appcast.Refused):
                    appcast.main()


class ExactProductionZipTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="livewall-exact-package-fixture-")
        self.addCleanup(temp.cleanup)
        self.root = pathlib.Path(temp.name).resolve()
        self.extracted = self.root / "extracted"
        self.app = self.extracted / "LiveWall.app"
        self.app.mkdir(parents=True)
        self.archive = self.root / policy.ARCHIVE
        # The independent application tree has an explicit empty directory,
        # zero-length regular file, executable, regular payload and valid link.
        self.rows = [
            ("Contents/Info.plist", stat.S_IFREG | 0o644, b"synthetic plist bytes"),
            ("Contents/MacOS/LiveWall", stat.S_IFREG | 0o755, b"synthetic executable"),
            ("Contents/Resources/empty", stat.S_IFREG | 0o644, b""),
            ("Contents/Resources/data", stat.S_IFREG | 0o644, b"abc"),
            ("Contents/Resources/other", stat.S_IFREG | 0o644, b"def"),
            ("Contents/Resources/link", stat.S_IFLNK | 0o777, b"data"),
            ("Contents/Empty/", stat.S_IFDIR | 0o755, b""),
        ]
        for relative, mode, raw in self.rows:
            leaf = self.app / relative
            leaf.parent.mkdir(parents=True, exist_ok=True)
            if stat.S_ISDIR(mode):
                leaf.mkdir()
            elif stat.S_ISLNK(mode):
                leaf.symlink_to(raw.decode("ascii"))
            else:
                leaf.write_bytes(raw)
                leaf.chmod(mode & 0o777)

    def write_zip(self, rows=None, *, extra=(), explicit_dirs=False):
        rows = self.rows if rows is None else rows
        with zipfile.ZipFile(self.archive, "w", compression=zipfile.ZIP_DEFLATED) as out:
            def write(name, mode, data):
                info = zipfile.ZipInfo(name)
                info.create_system = 3
                info.external_attr = mode << 16
                info.compress_type = zipfile.ZIP_DEFLATED
                out.writestr(info, data)
            if explicit_dirs:
                for name in ("", "Contents/", "Contents/MacOS/", "Contents/Resources/"):
                    path = "LiveWall.app/" + name
                    write(path, stat.S_IFDIR | 0o755, b"")
            for relative, mode, data in rows:
                write("LiveWall.app/" + relative, mode, data)
            for name, mode, data in extra:
                write(name, mode, data)
        data = self.archive.read_bytes()
        return TargetProof({"bundleCDHash": "1" * 40, "executableSHA256": "2" * 64}, sha(data), len(data))

    def test_exact_complete_raw_zip_with_explicit_or_implicit_nonempty_dirs(self):
        for explicit in (False, True):
            with self.subTest(explicit=explicit):
                proof = self.write_zip(explicit_dirs=explicit)
                appcast.validate_zip(self.archive)
                appcast.verify_exact_zip_payload(self.archive, self.app)
                appcast.verify_exact_zip_payload(self.archive, self.app, proof=proof, extracted=True)

    def test_preflight_refuses_all_metadata_roots_inline_names_and_ancestor_aliases(self):
        for name in ("__MACOSX/qa-fixture.txt", "__MACOSX/",
                     "__MACOSX/LiveWall.app/Contents/._Info.plist",
                     "LiveWall.app/Contents/Resources/._data",
                     "LiveWall.app/Contents/__macosx/extra",
                     "Other.app/Contents/Info.plist"):
            with self.subTest(name=name):
                mode = stat.S_IFDIR | 0o755 if name.endswith("/") else stat.S_IFREG | 0o644
                self.write_zip(extra=[(name, mode, b"" if name.endswith("/") else b"fixture")])
                with self.assertRaises(appcast.Refused):
                    appcast.validate_zip(self.archive)
        # Different full paths can still collide at an implicit parent.
        for first, second in (("Album", "album"), ("caf\u00e9", "cafe\u0301")):
            self.write_zip(extra=[
                (f"LiveWall.app/Contents/{first}/a", stat.S_IFREG | 0o644, b"a"),
                (f"LiveWall.app/Contents/{second}/b", stat.S_IFREG | 0o644, b"b"),
            ])
            with self.assertRaisesRegex(appcast.Refused, "ambiguous ancestor spelling"):
                appcast.validate_zip(self.archive)
        self.write_zip(extra=[("LiveWall.app/Contents/extra", stat.S_IFREG | 0o4644, b"extra")])
        with self.assertRaisesRegex(appcast.Refused, "special permission bits"):
            appcast.validate_zip(self.archive)

    def test_full_payload_refuses_extra_missing_changed_type_content_mode_or_link(self):
        for label, rows, extra in (
            ("extra", self.rows, [("LiveWall.app/Contents/Resources/qa-fixture", stat.S_IFREG | 0o644, b"fixture")]),
            ("missing-empty-dir", self.rows[:-1], []),
            ("missing-file", [row for row in self.rows if row[0] != "Contents/Resources/empty"], []),
            ("wrong-bytes", [(name, mode, b"xyz" if name.endswith("/data") else data) for name, mode, data in self.rows], []),
            ("wrong-mode", [(name, stat.S_IFREG | 0o644 if name.endswith("/LiveWall") else mode, data) for name, mode, data in self.rows], []),
            ("wrong-link", [(name, mode, b"other" if name.endswith("/link") else data) for name, mode, data in self.rows], []),
            ("wrong-type", [(name, stat.S_IFREG | 0o644 if name.endswith("/link") else mode, data) for name, mode, data in self.rows], []),
            ("wrong-case", [(name.replace("Resources/data", "Resources/Data"), mode, data) for name, mode, data in self.rows], []),
        ):
            with self.subTest(label=label):
                proof = self.write_zip(rows, extra=extra)
                with self.assertRaises(appcast.Refused):
                    appcast.verify_exact_zip_payload(self.archive, self.app, proof=proof, extracted=True)

    def test_exact_extraction_root_and_prior_archive_digest_refusals(self):
        proof = self.write_zip()
        sibling = self.extracted / "unexpected-fixture"
        sibling.write_bytes(b"not an app member")
        # A producer's build directory may contain other build outputs; the
        # validator's fresh extraction directory may never contain siblings.
        appcast.verify_exact_zip_payload(self.archive, self.app)
        with self.assertRaisesRegex(appcast.Refused, "extraction root must contain only"):
            appcast.verify_exact_zip_payload(self.archive, self.app, proof=proof, extracted=True)
        self.assertEqual(sibling.read_bytes(), b"not an app member")
        sibling.unlink()
        sibling.symlink_to(self.app)
        with self.assertRaisesRegex(appcast.Refused, "extraction root must contain only"):
            appcast.verify_exact_zip_payload(self.archive, self.app, proof=proof, extracted=True)
        sibling.unlink()
        wrong = TargetProof(proof.fields, "f" * 64, proof.archive_size)
        with self.assertRaisesRegex(appcast.Refused, "archive changed after target identity"):
            appcast.verify_exact_zip_payload(self.archive, self.app, proof=wrong, extracted=True)

    def test_built_zip_cli_cannot_read_private_input_or_combine_modes(self):
        self.write_zip()
        args = ["sparkle-appcast.py", "--verify-built-zip", "--app", str(self.app), "--archive", str(self.archive)]

        class NoInput:
            def read(self, _):
                raise AssertionError("private input access forbidden")

        with patch.object(sys, "stdin", SimpleNamespace(buffer=NoInput())), \
                patch.object(appcast, "run_tool", side_effect=AssertionError("signer forbidden")):
            with patch.object(sys, "argv", args):
                appcast.main()
            for extra in (["--tag", "v2.4.0"], ["--sign-tool", "fixture"], ["--preflight-archive", str(self.archive)],
                          ["--check-publisher-proof"], ["--create-publisher-proof", "fixture.json"]):
                with self.subTest(extra=extra), patch.object(sys, "argv", args + extra):
                    with self.assertRaises(appcast.Refused):
                        appcast.main()


if __name__ == "__main__":
    unittest.main()
