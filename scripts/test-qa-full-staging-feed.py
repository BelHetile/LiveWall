#!/usr/bin/env python3
"""Pure fixture-integrity tests; fake bytes, no key/signature/network/app."""
import base64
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

    def fresh_fixture(self):
        # Structural synthetic vectors, not real signed bytes. The paired
        # publisher/native signature verification remains a separate test.
        self.marker["offer_policy"] = feed.FRESH_POLICY
        self.marker["public_key"] = base64.b64encode(bytes([1]) * 32).decode()
        sig = base64.b64encode(bytes([2]) * 64).decode()
        self.xml = (f'<rss version="2.0" xmlns:sparkle="{feed.SP[1:-1]}" xmlns:livewall="{feed.LW[1:-1]}"><channel>'
                    '<title>Isolated full-product staging</title>'
                    f'<sparkle:bundleIdentifier>{self.marker["bundle_id"]}</sparkle:bundleIdentifier><item>'
                    '<title>Staging fixture 9002</title><sparkle:version>9002</sparkle:version>'
                    '<sparkle:shortVersionString>9.0.2</sparkle:shortVersionString>'
                    '<description sparkle:format="plain-text">Disposable local full-product staging fixture.</description>'
                    f'<livewall:bundleCDHash>{self.evidence["target_cdhash"]}</livewall:bundleCDHash>'
                    f'<livewall:executableSHA256>{self.evidence["target_sha256"]}</livewall:executableSHA256>'
                    f'<livewall:archiveSHA256>{feed.digest(self.archive)}</livewall:archiveSHA256>'
                    f'<enclosure url="http://127.0.0.1:49152/update.zip" length="{len(self.archive)}" '
                    f'type="application/octet-stream" sparkle:edSignature="{sig}"/></item></channel></rss>').encode()
        self.write_fixture()

    def test_fresh_policy_requires_exact_marker_and_triple(self):
        baseline = self.xml
        self.fresh_fixture()
        self.assertEqual(feed.load(self.root)[0], 49152)
        fresh = self.xml
        # Even if the alternate profile and feed have newly computed mock
        # evidence hashes, they cannot downgrade or invent the marker policy.
        for policy in (None, False, 0, "baseline", "Fresh-archive-v1", "unknown", []):
            self.marker["offer_policy"] = policy
            self.write_fixture()
            with self.subTest(policy=policy), self.assertRaises(ValueError):
                feed.load(self.root)
        self.marker.pop("offer_policy")
        self.write_fixture()
        with self.assertRaises(ValueError):
            feed.load(self.root)  # legacy must forbid the new archive field
        self.marker["offer_policy"] = feed.FRESH_POLICY
        self.xml = baseline
        self.write_fixture()
        with self.assertRaises(ValueError):
            feed.load(self.root)  # fresh must require the complete triple
        self.xml = fresh
        self.write_fixture()
        raw = json.dumps(self.marker).encode()
        self.write(".livewall-staging.json", raw[:-1] + b', "offer_policy":"fresh-archive-v1"}')
        with self.assertRaises(ValueError):
            feed.load(self.root)
        self.write_fixture()
        self.assertEqual(feed.load(self.root)[0], 49152)

    def test_fresh_raw_signed_claim_and_schema_refusals(self):
        self.fresh_fixture()
        original = self.xml
        archive = feed.digest(self.archive).encode()
        field = b"<livewall:archiveSHA256>" + archive + b"</livewall:archiveSHA256>"
        sig = base64.b64encode(bytes([2]) * 64)
        mutations = (
            original.replace(field, b""),
            original.replace(field, field + field),
            original.replace(field, field.replace(b"livewall:", b"sparkle:")),
            original.replace(field, field.replace(archive, b"0" * 64)),
            original.replace(field, field.replace(archive, b"1" * 64)),
            original.replace(field, field.replace(archive, archive.upper())),
            original.replace(sig, b"synthetic"),
            original.replace(sig, base64.b64encode(bytes(64))),
            original.replace(b'length="' + str(len(self.archive)).encode(), b'length="0' + str(len(self.archive)).encode()),
            original.replace(b'http://127.0.0.1:', b'http://localhost:'),
            original.replace(b' type="application/octet-stream"', b' type="application/octet-stream" sparkle:dsaSignature="alias"'),
            original.replace(b' type="application/octet-stream"', b' type="application/octet-stream" sparkle:installationType="application"'),
            original.replace(b"</item>", b"<sparkle:deltas/></item>"),
            original.replace(b"</item>", b"<link>https://example.invalid</link></item>"),
            original.replace(b"<sparkle:shortVersionString>9.0.2", b"<sparkle:shortVersionString>9.0.3"),
            original.replace(b'sparkle:format="plain-text"', b'sparkle:format="html"'),
        )
        for index, changed in enumerate(mutations):
            self.assertNotEqual(changed, original)
            self.xml = changed
            self.write_fixture()
            with self.subTest(index=index), self.assertRaises(ValueError):
                feed.load(self.root)
        self.xml = original
        self.marker["public_key"] = base64.b64encode(bytes(32)).decode()
        self.write_fixture()
        with self.assertRaises(ValueError):
            feed.load(self.root)

    def test_fresh_refuses_dtd_entity_expansion_and_alternate_encodings(self):
        self.fresh_fixture()
        original = self.xml
        description = b"Disposable local full-product staging fixture."
        entity = (b'<!DOCTYPE rss [<!ENTITY fixture "' + description + b'">]>'
                  + original.replace(description, b"&fixture;"))
        # ElementTree can expand these internal entities into otherwise
        # canonical leaves; exact artifact hashes alone must not admit them.
        self.assertEqual(feed.ET.fromstring(entity).findtext("channel/item/description"), description.decode())
        for malformed in (entity, b"<!DOCTYPE rss>" + original,
                          original.decode().encode("utf-16"), b"\xff" + original,
                          original.replace(b"Isolated full-product", b"Isolated\x00 full-product")):
            self.xml = malformed
            self.write_fixture()
            with self.assertRaises(ValueError):
                feed.load(self.root)
        self.xml = original
        self.write_fixture()
        self.assertEqual(feed.load(self.root)[0], 49152)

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


class FakeClock:
    def __init__(self):
        self.value = 0.0
        self.waits = []

    def now(self):
        return self.value

    def sleep(self, seconds):
        if not 0 < seconds <= 0.1:
            raise AssertionError("invalid bounded sleep")
        self.waits.append(seconds)
        self.value += seconds


class FakeWriter:
    def __init__(self, fail_at=None, short_at=None):
        self.parts = []
        self.calls = 0
        self.fail_at = fail_at
        self.short_at = short_at

    def write(self, data):
        self.calls += 1
        if self.calls == self.fail_at:
            raise BrokenPipeError("synthetic disconnect")
        chunk = bytes(data)
        if self.calls == self.short_at:
            self.parts.append(chunk[:-1])
            return len(chunk) - 1
        self.parts.append(chunk)
        return len(chunk)


class FeederBoundsTest(unittest.TestCase):
    def test_exact_routes_only(self):
        routes = {"/appcast.xml": ("application/rss+xml", b"fixture"),
                  "/update.zip": ("application/zip", b"fixture"),
                  "/unexpected": ("text/plain", b"not allowed")}
        self.assertEqual(feed.exact_route(routes, "/appcast.xml"), routes["/appcast.xml"])
        self.assertEqual(feed.exact_route(routes, "/update.zip"), routes["/update.zip"])
        for path in ("/", "/update.zip?x=1", "/%75pdate.zip", "/../update.zip",
                     "/unexpected", "//update.zip", "http://127.0.0.1/update.zip", "https://example.invalid"):
            self.assertIsNone(feed.exact_route(routes, path))

    def test_accepted_before_header_and_active_budget(self):
        budget = feed.ConnectionBudget(max_connections=5, max_active=2)
        self.assertTrue(budget.try_acquire("127.0.0.1"))
        self.assertTrue(budget.try_acquire("127.0.0.1"))
        self.assertFalse(budget.try_acquire("127.0.0.1"))  # no extra handler
        self.assertEqual(budget.snapshot(), (3, 2))
        budget.release()
        self.assertFalse(budget.try_acquire("192.0.2.1"))  # still consumes accepted budget
        self.assertEqual(budget.snapshot(), (4, 1))
        self.assertTrue(budget.try_acquire("127.0.0.1"))
        self.assertTrue(budget.exhausted())
        self.assertFalse(budget.try_acquire("127.0.0.1"))
        self.assertEqual(budget.snapshot(), (5, 2))
        budget.release()
        budget.release()
        self.assertEqual(budget.snapshot(), (5, 0))
        with self.assertRaises(ValueError):
            budget.release()

    def test_invalid_budget_configuration_rejected(self):
        for limit, active in ((65, 4), (64, 5), (0, 0), (1, 2), (64, True), (True, 1)):
            with self.subTest(limit=limit, active=active), self.assertRaises(ValueError):
                feed.ConnectionBudget(limit, active)

    def transfer(self, writer, clock, *, slow, deadline=60.0, stopped=lambda: False):
        return feed.write_body(writer, b"abcdefghij", slow=slow, deadline=deadline,
                               stopped=stopped, now=clock.now, sleep=clock.sleep, chunk_size=4)

    def test_immediate_body_exact_no_sleep(self):
        clock, writer = FakeClock(), FakeWriter()
        self.assertTrue(self.transfer(writer, clock, slow=False))
        self.assertEqual(writer.parts, [b"abcd", b"efgh", b"ij"])
        self.assertEqual(clock.waits, [])

    def test_paced_zip_exact_bytes_and_fixed_total_time(self):
        clock, writer = FakeClock(), FakeWriter()
        self.assertTrue(self.transfer(writer, clock, slow=True))
        self.assertEqual(writer.parts, [b"abcd", b"efgh", b"ij"])
        self.assertAlmostEqual(clock.now(), feed.SLOW_ZIP_SECONDS)
        self.assertTrue(clock.waits)
        self.assertLessEqual(max(clock.waits), 0.1)

    def test_cancel_before_final_chunk_never_retries(self):
        clock, writer = FakeClock(), FakeWriter()
        self.assertFalse(self.transfer(writer, clock, slow=True, stopped=lambda: writer.calls >= 1))
        self.assertEqual(writer.calls, 1)
        self.assertEqual(writer.parts, [b"abcd"])
        self.assertLess(clock.now(), feed.SLOW_ZIP_SECONDS)

    def test_absolute_deadline_interrupts_paced_zip(self):
        clock, writer = FakeClock(), FakeWriter()
        self.assertFalse(self.transfer(writer, clock, slow=True, deadline=15.0))
        self.assertEqual(writer.parts, [b"abcd"])
        self.assertAlmostEqual(clock.now(), 15.0)

    def test_disconnect_and_short_write_are_not_retried(self):
        for writer in (FakeWriter(fail_at=2), FakeWriter(short_at=2)):
            with self.subTest(writer=writer):
                clock = FakeClock()
                self.assertFalse(self.transfer(writer, clock, slow=True))
                self.assertEqual(writer.calls, 2)
                self.assertLess(len(b"".join(writer.parts)), 10)

    def test_already_stopped_or_expired_sends_nothing(self):
        for stopped, deadline in ((lambda: True, 60.0), (lambda: False, 0.0)):
            clock, writer = FakeClock(), FakeWriter()
            self.assertFalse(self.transfer(writer, clock, slow=True, deadline=deadline, stopped=stopped))
            self.assertEqual(writer.calls, 0)
            self.assertEqual(clock.waits, [])


if __name__ == "__main__":
    unittest.main()
