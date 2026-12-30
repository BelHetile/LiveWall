#!/usr/bin/env python3
"""Pure production package inventory tests; synthetic files, no app/key/mount."""
import base64
import os
from pathlib import Path
import plistlib
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
import sparkle_target_digest as target


class PackageLayoutTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="livewall-package-layout-fixture-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.source = self.root / "source"
        self.source.mkdir()
        self.app = self.root / "LiveWall.app"
        self.app.mkdir()
        self.official = self.root / "official" / "Sparkle.framework"
        binary = self.official / "Versions/B/Sparkle"
        binary.parent.mkdir(parents=True)
        binary.write_bytes(b"synthetic unsigned vendor fixture")
        binary.chmod(0o755)
        (binary.parent.parent / "Current").symlink_to("B")
        (self.official / "Sparkle").symlink_to("Versions/Current/Sparkle")
        for path in sorted(target.PRODUCTION_DIRS, key=lambda value: value.count("/")):
            if path != "Contents/Frameworks/Sparkle.framework":
                (self.app / path).mkdir()
        shutil.copytree(self.official, self.app / target.FRAMEWORK_PREFIX.rstrip("/"), symlinks=True)
        for path in target.PRODUCTION_FILES:
            (self.app / path).write_bytes(b"synthetic fixture")
        for binary_name in ("LiveWall", "lwctl", "lwinstall-publish"):
            (self.app / "Contents" / "MacOS" / binary_name).chmod(0o755)
        for bundled, source_relative in target.SOURCE_RESOURCES.items():
            source_path = self.source / source_relative
            source_path.parent.mkdir(parents=True, exist_ok=True)
            data = ("synthetic intended source " + source_relative).encode()
            source_path.write_bytes(data)
            (self.app / bundled).write_bytes(data)
        self.template = {
            "CFBundleIdentifier": "io.github.belhetile.livewall",
            "CFBundleExecutable": "LiveWall",
            "CFBundleVersion": "107",
            "CFBundleShortVersionString": "2.3.0",
            "SURequireSignedFeed": True,
        }
        (self.source / "resources").mkdir(exist_ok=True)
        (self.source / "resources/Info.plist").write_bytes(plistlib.dumps(self.template))
        self.info = {**self.template, "CFBundleVersion": "116", "CFBundleShortVersionString": "2.4.0"}
        self.write_info()

    def write_info(self):
        (self.app / "Contents/Info.plist").write_bytes(plistlib.dumps(self.info))

    def verify(self):
        target.verify_production_package_layout(self.app, self.official, self.source)

    def test_exact_package_and_vendor_tree(self):
        self.verify()
        # Canonical dummy public test key; never passed to a released build.
        self.info.update(SUFeedURL=target.PRODUCTION_FEED,
                         SUPublicEDKey=base64.b64encode(b"\x01" * 32).decode())
        self.write_info()
        self.verify()

    def test_no_extra_executables_or_sensitive_fixture_paths(self):
        for relative in (
            "Contents/MacOS/LiveWallStaging",
            "Contents/MacOS/lwctl-demo",
            "Contents/MacOS/lwinstall-publish-fixture",
            "Contents/Resources/QA-staging.json",
            "Contents/Resources/qa-full-staging-feed.py",
            "Contents/Resources/ephemeral-key",
            "Contents/Resources/PAT.txt",
            "Contents/Resources/Library",
            "Contents/Resources/en.lproj/.DS_Store",
            "Contents/Resources/LICENSES/unexpected.txt",
            "Contents/Resources/sign_update",
        ):
            with self.subTest(relative=relative):
                path = self.app / relative
                path.write_bytes(b"not a real credential")
                with self.assertRaises(target.TargetDigestError):
                    self.verify()
                path.unlink()
        self.verify()

    def test_missing_empty_or_aliased_required_file(self):
        path = self.app / "Contents/Resources/AppIcon.icns"
        raw = path.read_bytes()
        path.unlink()
        with self.assertRaises(target.TargetDigestError):
            self.verify()
        path.touch()
        with self.assertRaises(target.TargetDigestError):
            self.verify()
        path.unlink()
        path.symlink_to("LICENSE")
        with self.assertRaises(target.TargetDigestError):
            self.verify()
        path.unlink()
        path.write_bytes(raw)
        self.verify()

    def test_changed_localization_license_and_vendor_bytes(self):
        for relative in (
            "Contents/Resources/ru.lproj/Localizable.strings",
            "Contents/Resources/LICENSES/MIT-legacy.txt",
            "Contents/Frameworks/Sparkle.framework/Versions/B/Sparkle",
        ):
            with self.subTest(relative=relative):
                path = self.app / relative
                old = path.read_bytes()
                path.write_bytes(old + b" altered")
                with self.assertRaises(target.TargetDigestError):
                    self.verify()
                path.write_bytes(old)
        extra = self.app / "Contents/Frameworks/Sparkle.framework/Versions/B/not-upstream"
        extra.write_bytes(b"unexpected vendor file")
        with self.assertRaises(target.TargetDigestError):
            self.verify()
        extra.unlink()
        self.verify()

    def test_plist_refuses_extra_or_changed_keys(self):
        original = dict(self.info)
        for change in (
            {"LiveWallStagingProtocol": 2},
            {"QAProfile": "synthetic fixture"},
            {"CFBundleIdentifier": "io.github.belhetile.livewall.qa.updater.fixture"},
            {"CFBundleExecutable": "LiveWallStaging"},
            {"SURequireSignedFeed": False},
            {"SUPublicEDKey": base64.b64encode(b"\x01" * 32).decode()},
            {"SUFeedURL": "https://example.invalid/appcast.xml", "SUPublicEDKey": base64.b64encode(b"\x01" * 32).decode()},
            {"SUFeedURL": target.PRODUCTION_FEED, "SUPublicEDKey": "not-a-public-key"},
        ):
            with self.subTest(change=tuple(change)):
                self.info = original | change
                self.write_info()
                with self.assertRaises(target.TargetDigestError):
                    self.verify()
        self.info = original
        self.write_info()
        self.verify()

    def test_staging_marker_even_across_stream_chunks(self):
        binary = self.app / "Contents/MacOS/LiveWall"
        binary.write_bytes(b"fixture-prefix" + target.STAGING_MARKER + b"suffix")
        with patch.object(target, "CHUNK", 8):
            with self.assertRaises(target.TargetDigestError):
                self.verify()

    def test_required_executable_bit(self):
        for name in ("lwctl", "lwinstall-publish"):
            binary = self.app / "Contents/MacOS" / name
            binary.chmod(0o600)
            with self.assertRaises(target.TargetDigestError):
                self.verify()
            binary.chmod(0o755)


if __name__ == "__main__":
    unittest.main()
