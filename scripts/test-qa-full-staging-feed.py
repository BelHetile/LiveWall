#!/usr/bin/env python3
"""Pure fixture-integrity tests; fake bytes, no key/signature/network/app."""
import importlib.util
import json
import os
import pathlib
import shutil
import sys
import unittest
import uuid

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("feed", pathlib.Path(__file__).with_name("qa-full-staging-feed.py"))
feed = importlib.util.module_from_spec(spec)
spec.loader.exec_module(feed)


class FixtureTest(unittest.TestCase):
    def setUp(self):
        self.nonce = uuid.uuid4().hex
        self.root = feed.BASE / (feed.PREFIX + self.nonce)
        self.root.mkdir(mode=0o700)
        self.addCleanup(shutil.rmtree, self.root)
        for name in ("data", "sources", "feed"):
            (self.root / name).mkdir(mode=0o700)
        r, d, s = (p.stat() for p in (self.root, self.root / "data", self.root / "sources"))
        self.marker = dict(protocol=2, nonce=self.nonce, bundle_id="io.github.belhetile.livewall.qa.updater." + self.nonce,
                           feed="http://127.0.0.1:49152/appcast.xml", public_key="synthetic-test-key-not-a-signature",
                           data="data", socket="ipc.sock", sources="sources", root_dev=r.st_dev, root_ino=r.st_ino,
                           data_dev=d.st_dev, data_ino=d.st_ino, sources_dev=s.st_dev, sources_ino=s.st_ino,
                           from_build=9001, target_build=9002)
        self.evidence = dict(protocol=2, from_build=9001, target_build=9002, old_cdhash="1" * 40, old_sha256="2" * 64,
                             target_cdhash="3" * 40, target_sha256="4" * 64)
        self.archive = b"synthetic archive bytes, not signed"
        self.xml = (f'<rss xmlns:sparkle="{feed.SP[1:-1]}" xmlns:livewall="{feed.LW[1:-1]}"><channel>'
                    f'<sparkle:bundleIdentifier>{self.marker["bundle_id"]}</sparkle:bundleIdentifier><item>'
                    '<sparkle:version>9002</sparkle:version>'
                    f'<livewall:bundleCDHash>{self.evidence["target_cdhash"]}</livewall:bundleCDHash>'
                    f'<livewall:executableSHA256>{self.evidence["target_sha256"]}</livewall:executableSHA256>'
                    f'<enclosure url="http://127.0.0.1:49152/update.zip" length="{len(self.archive)}" '
                    'sparkle:edSignature="synthetic"/></item></channel></rss>').encode()
        self.write_fixture()

    def write(self, name, data):
        path = self.root / name
        path.write_bytes(data)
        path.chmod(0o600)

    def write_fixture(self):
        marker = json.dumps(self.marker).encode()
        self.write(".livewall-staging.json", marker)
        self.write("feed/appcast.xml", self.xml)
        self.write("feed/update.zip", self.archive)
        self.evidence.update(marker_sha256=feed.digest(marker), appcast_sha256=feed.digest(self.xml), archive_sha256=feed.digest(self.archive))
        self.write("offer-evidence.json", json.dumps(self.evidence).encode())

    def test_exact_hash_bound_two_routes(self):
        port, routes = feed.load(self.root)
        self.assertEqual(port, 49152)
        self.assertEqual(set(routes), {"/appcast.xml", "/update.zip"})
        self.assertEqual(routes["/update.zip"][1], self.archive)

    def test_tampering_and_marker_identity_rejected(self):
        self.write("feed/update.zip", b"tampered")
        with self.assertRaises(ValueError):
            feed.load(self.root)
        self.marker["data_ino"] += 1
        self.write_fixture()
        with self.assertRaises(ValueError):
            feed.load(self.root)

    def test_loopback_and_target_proof_required(self):
        self.marker["feed"] = "https://github.com/appcast.xml"
        self.write_fixture()
        with self.assertRaises(ValueError):
            feed.load(self.root)
        self.marker["feed"] = "http://127.0.0.1:49152/appcast.xml"
        self.xml = self.xml.replace(b"3" * 40, b"5" * 40)
        self.write_fixture()
        with self.assertRaises(ValueError):
            feed.load(self.root)

    def test_exact_sparkle_description_format(self):
        original = self.xml
        description = b'<description sparkle:format="plain-text">Disposable local full-product staging fixture.</description>'
        self.xml = original.replace(b"</item>", description + b"</item>")
        self.write_fixture()
        self.assertEqual(feed.load(self.root)[0], 49152)
        for malformed in (description.replace(b"sparkle:format", b"format"),
                          description.replace(b"sparkle:format", b"sparkle:descriptionFormat"),
                          description.replace(b"plain-text", b"html"),
                          description.replace(b"fixture.", b"https://example.invalid")):
            self.xml = original.replace(b"</item>", malformed + b"</item>")
            self.write_fixture()
            with self.assertRaises(ValueError):
                feed.load(self.root)

    def test_strict_shared_target_namespace_and_placement(self):
        original = self.xml
        cdhash = f'<livewall:bundleCDHash>{self.evidence["target_cdhash"]}</livewall:bundleCDHash>'.encode()
        for malformed in (
            original.replace(cdhash, cdhash + cdhash),
            original.replace(cdhash, cdhash.replace(b"livewall:", b"sparkle:")),
            original.replace(cdhash, b"<wrapper>" + cdhash + b"</wrapper>"),
            original.replace(b"</channel>", cdhash + b"</channel>"),
        ):
            with self.subTest(malformed=malformed[:100]):
                self.xml = malformed
                self.write_fixture()  # even matching fixture artifact hashes cannot authorize malformed fields
                with self.assertRaises(ValueError):
                    feed.load(self.root)

    def test_unsafe_marker_or_remaining_key_rejected(self):
        self.write("ephemeral-key", b"fake")
        with self.assertRaises(ValueError):
            feed.load(self.root)
        (self.root / "ephemeral-key").unlink()
        (self.root / "offer-evidence.json").chmod(0o644)
        with self.assertRaises(ValueError):
            feed.load(self.root)
        (self.root / "offer-evidence.json").chmod(0o600)
        (self.root / "feed/update.zip").unlink()
        os.symlink(self.root / "feed/appcast.xml", self.root / "feed/update.zip")
        with self.assertRaises(ValueError):
            feed.load(self.root)


if __name__ == "__main__":
    unittest.main()
