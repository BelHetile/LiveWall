#!/usr/bin/env python3
"""Offline release DMG/proof regressions: fake mount commands, no image mounted.

All files are synthetic under TemporaryDirectory. The actual hdiutil subprocess
is replaced for every mount-path test; no credentials, updater or app launch.
"""
import base64
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET

sys.dont_write_bytecode = True
import sparkle_target_digest as target

APPCAST_SPEC = importlib.util.spec_from_file_location("sparkle_appcast_fixture",
                                                      Path(__file__).with_name("sparkle-appcast.py"))
appcast = importlib.util.module_from_spec(APPCAST_SPEC)
APPCAST_SPEC.loader.exec_module(appcast)


def sha(data):
    return hashlib.sha256(data).hexdigest()


class BundleTreeTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="livewall-dmg-tree-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.a, self.b = self.root / "a.app", self.root / "b.app"
        for root in (self.a, self.b):
            framework = root / "Contents/Frameworks/Sparkle.framework/Versions/B"
            framework.mkdir(parents=True)
            (framework / "Sparkle").write_bytes(b"fixture framework")
            (framework / "Sparkle").chmod(0o755)
            (framework / "empty").touch()
            (framework.parent / "Current").symlink_to("B")
            (root / "Contents/Frameworks/Sparkle.framework/Sparkle").symlink_to("Versions/Current/Sparkle")
            (root / "Contents/Info.plist").write_bytes(b"fixture plist")

    def test_exact_tree_and_relative_links(self):
        self.assertEqual(target.bundle_manifest(self.a), target.bundle_manifest(self.b))
        framework = self.b / "Contents/Frameworks/Sparkle.framework/Versions/B/Sparkle"
        framework.write_bytes(b"altered framework")
        self.assertNotEqual(target.bundle_manifest(self.a), target.bundle_manifest(self.b))

    def test_executable_bit_and_extra_file(self):
        framework = self.b / "Contents/Frameworks/Sparkle.framework/Versions/B/Sparkle"
        framework.chmod(0o600)
        self.assertNotEqual(target.bundle_manifest(self.a), target.bundle_manifest(self.b))
        framework.chmod(0o755)
        (self.b / "extra").write_bytes(b"unexpected")
        self.assertNotEqual(target.bundle_manifest(self.a), target.bundle_manifest(self.b))

    def test_outside_alias_and_hardlink_fail(self):
        external = self.root / "outside"
        external.write_bytes(b"untouched")
        alias = self.a / "alias"
        alias.symlink_to("../outside")
        with self.assertRaises(target.TargetDigestError):
            target.bundle_manifest(self.a)
        alias.unlink()
        os.link(external, alias)
        with self.assertRaises(target.TargetDigestError):
            target.bundle_manifest(self.a)
        self.assertEqual(external.read_bytes(), b"untouched")

    def test_aggregate_limits_and_special_file(self):
        with patch.object(target, "MAX_BUNDLE_ENTRIES", 2):
            with self.assertRaises(target.TargetDigestError):
                target.bundle_manifest(self.a)
        with patch.object(target, "MAX_BUNDLE_BYTES", 1):
            with self.assertRaises(target.TargetDigestError):
                target.bundle_manifest(self.a)
        os.mkfifo(self.a / "not-regular")
        with self.assertRaises(target.TargetDigestError):
            target.bundle_manifest(self.a)


class CandidateProofTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="livewall-release-proof-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.zip, self.dmg = self.root / "LiveWall-macOS.zip", self.root / "LiveWall.dmg"
        self.zip.write_bytes(b"synthetic archive")
        self.dmg.write_bytes(b"synthetic disk image")
        self.fields = {"bundleCDHash": "1" * 40, "executableSHA256": "2" * 64}
        self.proof = {**self.fields, "archiveSHA256": sha(self.zip.read_bytes()), "dmgSHA256": sha(self.dmg.read_bytes())}
        self.proof_path = self.root / "manual-install-proof.json"
        self.proof_path.write_text(json.dumps(self.proof))
        self.manifest = self.root / "SHA256SUMS.txt"
        self.manifest.write_text(f'{self.proof["archiveSHA256"]}  LiveWall-macOS.zip\n{self.proof["dmgSHA256"]}  LiveWall.dmg\n')
        self.xml = self.root / "appcast.xml"
        self.sidecar = self.root / "signed-appcast.sha256"
        self.make_xml(self.fields)

    def make_xml(self, fields):
        # Deliberately unsigned synthetic XML; this tests only the independent
        # hash/proof guard, never claims cryptographic appcast authentication.
        rss = ET.Element("rss")
        item = ET.SubElement(ET.SubElement(rss, "channel"), "item")
        for field, value in {**fields, target.ARCHIVE_FIELD: self.proof[target.ARCHIVE_FIELD]}.items():
            ET.SubElement(item, f"{{{target.LIVEWALL_NS}}}{field}").text = value
        ET.SubElement(item, "enclosure", {
            "url": "https://example.invalid/synthetic.zip", "length": str(self.zip.stat().st_size),
            "type": "application/octet-stream",
            f"{{{target.SPARKLE_NS}}}edSignature": base64.b64encode(b"x" * 64).decode("ascii"),
        })
        self.write_xml(rss)

    def write_xml(self, rss):
        self.xml.write_bytes(ET.tostring(rss))
        self.sidecar.write_text(f"{sha(self.xml.read_bytes())}  appcast.xml\n")

    def test_complete_proof_passes(self):
        target.verify_release_candidate(self.root)

    def test_same_size_zip_and_dmg_mutation(self):
        for path in (self.zip, self.dmg):
            old = path.read_bytes()
            path.write_bytes(b"!" + old[1:])
            with self.assertRaises(target.TargetDigestError):
                target.verify_release_candidate(self.root)
            path.write_bytes(old)
        target.verify_release_candidate(self.root)

    def test_appcast_bytes_and_target_pair_mismatch(self):
        old = self.xml.read_bytes()
        self.xml.write_bytes(old + b"\n")
        with self.assertRaises(target.TargetDigestError):
            target.verify_release_candidate(self.root)
        self.make_xml({"bundleCDHash": "3" * 40, "executableSHA256": "2" * 64})
        with self.assertRaises(target.TargetDigestError):
            target.verify_release_candidate(self.root)

    def test_archive_signing_rechecks_same_bytes_at_each_boundary(self):
        original = self.zip.read_bytes()
        proof = target.TargetProof(self.fields, self.proof["archiveSHA256"], len(original))
        signature = base64.b64encode(b"x" * 64)
        signer = self.root / "never-executed-synthetic-signer"
        changed = b"!" + original[1:]
        for boundary, expected_calls in (
            ("before", []), ("archive signing", ["archive signing"]),
            ("archive verification", ["archive signing", "archive verification"]),
            (None, ["archive signing", "archive verification"]),
        ):
            with self.subTest(boundary=boundary):
                self.zip.write_bytes(changed if boundary == "before" else original)
                calls = []

                def mocked_tool(command, seed, label):
                    self.assertEqual(command[0], str(signer))
                    self.assertIn(str(self.zip), command)
                    self.assertEqual(seed, b"synthetic-not-a-key")
                    calls.append(label)
                    if label == boundary:
                        self.zip.write_bytes(changed)
                    return signature if label == "archive signing" else b""

                with patch.object(appcast, "run_tool", side_effect=mocked_tool), \
                        patch.object(subprocess, "run", side_effect=AssertionError("native execution forbidden")):
                    if boundary is None:
                        self.assertEqual(appcast.sign_verified_archive(signer, self.zip, proof,
                                                                       b"synthetic-not-a-key"),
                                         signature.decode("ascii"))
                    else:
                        with self.assertRaises(target.TargetDigestError):
                            appcast.sign_verified_archive(signer, self.zip, proof, b"synthetic-not-a-key")
                self.assertEqual(calls, expected_calls)

    def test_previous_feed_changed_across_mock_verification_refused(self):
        prior = self.root / "prior.xml"
        rss = ET.Element("rss")
        channel = ET.SubElement(rss, "channel")
        def sparkle(name):
            return f"{{{appcast.SPARKLE_NS}}}{name}"
        ET.SubElement(channel, sparkle("bundleIdentifier")).text = appcast.BUNDLE_ID
        item = ET.SubElement(channel, "item")
        ET.SubElement(item, sparkle("version")).text = "108"
        ET.SubElement(item, sparkle("shortVersionString")).text = "2.4.0"
        original = ET.tostring(rss)
        changed = original.replace(b">108<", b">109<")
        self.assertNotEqual(changed, original)
        self.assertEqual(len(changed), len(original))
        signer = self.root / "never-executed-synthetic-signer"
        for mutate in (False, True):
            with self.subTest(mutate=mutate):
                prior.write_bytes(original)

                def mocked_tool(command, seed, label):
                    self.assertEqual(command[0], str(signer))
                    self.assertEqual(command[-1], str(prior))
                    self.assertEqual(seed, b"synthetic-not-a-key")
                    self.assertEqual(label, "previous signed appcast verification")
                    if mutate:
                        prior.write_bytes(changed)
                    return b""

                with patch.object(appcast, "run_tool", side_effect=mocked_tool), \
                        patch.object(subprocess, "run", side_effect=AssertionError("native execution forbidden")):
                    if mutate:
                        with self.assertRaisesRegex(appcast.Refused, "changed during verification"):
                            appcast.previous_appcast(prior, signer, b"synthetic-not-a-key", (2, 4, 1), 110)
                    else:
                        appcast.previous_appcast(prior, signer, b"synthetic-not-a-key", (2, 4, 1), 110)

    def test_signed_xml_commitment_even_with_matching_sidecar(self):
        for change in ("missing-hash", "wrong-hash", "duplicate-hash", "wrong-length", "missing-signature"):
            with self.subTest(change=change):
                self.make_xml(self.fields)
                rss = ET.parse(self.xml).getroot()
                item = rss.find("channel/item")
                archive = item.find(f"{{{target.LIVEWALL_NS}}}{target.ARCHIVE_FIELD}")
                enclosure = item.find("enclosure")
                if change == "missing-hash":
                    item.remove(archive)
                elif change == "wrong-hash":
                    archive.text = "3" * 64
                elif change == "duplicate-hash":
                    ET.SubElement(item, archive.tag).text = archive.text
                elif change == "wrong-length":
                    enclosure.set("length", str(self.zip.stat().st_size + 1))
                else:
                    del enclosure.attrib[f"{{{target.SPARKLE_NS}}}edSignature"]
                # Refresh the synthetic sidecar so rejection is specifically
                # the independent publisher proof, not an earlier byte mismatch.
                self.write_xml(rss)
                with self.assertRaises(target.TargetDigestError):
                    target.verify_release_candidate(self.root)
        self.make_xml(self.fields)
        target.verify_release_candidate(self.root)

    def test_invalid_or_duplicate_proof_and_manifest(self):
        old = self.proof_path.read_text()
        self.proof_path.write_text(old[:-1] + ',"archiveSHA256":"' + self.proof["archiveSHA256"] + '"}')
        with self.assertRaises(target.TargetDigestError):
            target.verify_release_candidate(self.root)
        self.proof_path.write_text(old)
        self.manifest.write_text(self.manifest.read_text() + "untrusted extra line\n")
        with self.assertRaises(target.TargetDigestError):
            target.verify_release_candidate(self.root)

    def test_symlink_sidecar_and_archive(self):
        for path in (self.sidecar, self.zip):
            original = path.read_bytes()
            backing = self.root / "backing"
            backing.write_bytes(original)
            path.unlink()
            path.symlink_to(backing.name)
            with self.assertRaises(target.TargetDigestError):
                target.verify_release_candidate(self.root)
            path.unlink()
            path.write_bytes(original)
            backing.unlink()


class ReadOnlyMountMocks(unittest.TestCase):
    def exercise(self, *, bad_mount=False, read_only=True, bad_target=False,
                 wrong_tree=False, detach_fails=False, attach_fails=False, mutate=False,
                 extra_root=False, bad_link=False, aliased_app=False, damaged=False):
        with tempfile.TemporaryDirectory(prefix="livewall-dmg-mock-") as directory:
            root = Path(directory).resolve()
            scratch = root / "scratch"
            scratch.mkdir()
            mount = scratch / "mounted"
            dmg, app, archive = root / "LiveWall.dmg", root / "LiveWall.app", root / "LiveWall-macOS.zip"
            dmg.write_bytes(b"fixture disk image")
            proof = target.TargetProof({"bundleCDHash": "1" * 40, "executableSHA256": "2" * 64}, "3" * 64, 42)
            state = {"mounted": False, "commands": []}

            def run(args, **kwargs):
                state["commands"].append(args)
                self.assertEqual(args[0], "/usr/bin/hdiutil")
                if args[1] == "verify" or args[1] == "attach" and "-noverify" not in args:
                    # After a check hdiutil writes an attribute, and the file has another change time.
                    os.utime(dmg, ns=(dmg.stat().st_atime_ns, dmg.stat().st_mtime_ns))
                if args[1] == "verify":
                    self.assertEqual(args, ["/usr/bin/hdiutil", "verify", str(dmg)])
                    return subprocess.CompletedProcess(args, 1 if damaged else 0)
                if args[1] == "attach":
                    self.assertIn("-readonly", args)
                    self.assertIn("-nobrowse", args)
                    self.assertIn("-noautoopen", args)
                    self.assertNotIn("-force", args)
                    self.assertEqual(args[args.index("-mountpoint") + 1], str(mount))
                    self.assertEqual(args[-1], str(dmg))
                    state["mounted"] = True
                    if aliased_app:
                        (mount / "LiveWall.app").symlink_to("Applications")
                    else:
                        (mount / "LiveWall.app").mkdir()
                    (mount / "Applications").symlink_to("/private/tmp/not-applications" if bad_link else "/Applications")
                    if extra_root:
                        (mount / ".unexpected-fixture").write_bytes(b"synthetic extra payload")
                    result = plistlib.dumps({"system-entities": [
                        {"mount-point": str(root / "wrong") if bad_mount else str(mount)}
                    ]})
                    return subprocess.CompletedProcess(args, 1 if attach_fails else 0, stdout=result)
                self.assertEqual(args, ["/usr/bin/hdiutil", "detach", str(mount)])
                if not detach_fails:
                    state["mounted"] = False
                    (mount / "Applications").unlink()
                    if aliased_app:
                        (mount / "LiveWall.app").unlink()
                    else:
                        (mount / "LiveWall.app").rmdir()
                    if extra_root:
                        (mount / ".unexpected-fixture").unlink()
                return subprocess.CompletedProcess(args, 1 if detach_fails else 0)

            def compare(expected, mounted):
                self.assertEqual(expected, app)
                self.assertEqual(mounted, mount / "LiveWall.app")
                if wrong_tree:
                    raise target.TargetDigestError("fixture bundle tree mismatch")
                if mutate:
                    dmg.write_bytes(b"!" + dmg.read_bytes()[1:])

            expected_error = (bad_mount or not read_only or bad_target or wrong_tree or detach_fails
                              or attach_fails or mutate or extra_root or bad_link or aliased_app or damaged)
            actual = target.TargetProof({"bundleCDHash": "4" * 40, "executableSHA256": "2" * 64},
                                        "3" * 64, 42) if bad_target else proof
            with patch.object(target.tempfile, "mkdtemp", return_value=str(scratch)), \
                 patch.object(target.os.path, "ismount", side_effect=lambda path: Path(path) == mount and state["mounted"]), \
                 patch.object(target.os, "statvfs", return_value=SimpleNamespace(f_flag=os.ST_RDONLY if read_only else 0)), \
                 patch.object(target.subprocess, "run", side_effect=run), \
                 patch.object(target, "compute_target_digest", return_value=actual) as compute, \
                 patch.object(target, "compare_manual_install_bundles", side_effect=compare) as compare_call:
                if expected_error:
                    with self.assertRaises(target.TargetDigestError):
                        target.verify_manual_install_dmg(dmg, app, archive, "io.github.belhetile.livewall", "LiveWall", "116", proof)
                else:
                    self.assertEqual(target.verify_manual_install_dmg(dmg, app, archive, "io.github.belhetile.livewall", "LiveWall", "116", proof),
                                     sha(dmg.read_bytes()))
                self.assertEqual([args[1] for args in state["commands"]],
                                 ["verify"] if damaged else ["verify", "attach", "detach"])
                if bad_mount or not read_only or attach_fails or extra_root or bad_link or aliased_app or damaged:
                    compute.assert_not_called()
                    compare_call.assert_not_called()
                else:
                    compute.assert_called_once_with(mount / "LiveWall.app", archive, "io.github.belhetile.livewall", "LiveWall", "116")
                if bad_target:
                    compare_call.assert_not_called()
                if detach_fails:
                    self.assertTrue(scratch.exists())
                else:
                    self.assertFalse(scratch.exists())

    def test_read_only_attach_exact_and_detach(self):
        self.exercise()

    def test_wrong_mount_and_writable_mount_refused(self):
        self.exercise(bad_mount=True)
        self.exercise(read_only=False)

    def test_target_or_complete_tree_mismatch_refused(self):
        self.exercise(bad_target=True)
        self.exercise(wrong_tree=True)

    def test_partial_attach_and_detach_failure_fail_closed(self):
        self.exercise(attach_fails=True)
        self.exercise(detach_fails=True)

    def test_image_changes_during_mount_refused(self):
        self.exercise(mutate=True)

    def test_damaged_image_is_never_mounted(self):
        self.exercise(damaged=True)

    def test_volume_rejects_extra_payload_wrong_link_and_aliased_app(self):
        self.exercise(extra_root=True)
        self.exercise(bad_link=True)
        self.exercise(aliased_app=True)


if __name__ == "__main__":
    unittest.main()
