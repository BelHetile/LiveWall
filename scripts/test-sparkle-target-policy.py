#!/usr/bin/env python3
"""Independent pure custom signed-appcast target-field structure fixtures.

No signing tool, native executable, feed transport, real bundle, key, process
or remote file is opened by these tests. A valid parsed pair alone is not
proof that a feed was signed, fresh or authorized to install.
"""
import base64
import json
import subprocess
import unittest
from unittest import mock
import xml.etree.ElementTree as ET

import sparkle_target_digest as policy

CDHASH = "ab" * 20
EXECUTABLE = "12" * 32
PAIR = {"bundleCDHash": CDHASH, "executableSHA256": EXECUTABLE}
ARCHIVE = "34" * 32
TRIPLE = {**PAIR, "archiveSHA256": ARCHIVE}
SIGNATURE = base64.b64encode(bytes(range(64))).decode("ascii")
SIGNATURE_FIELD = f"{{{policy.SPARKLE_NS}}}edSignature"
NS = policy.LIVEWALL_NS
QUAL = "{" + NS + "}"
OTHER_NS = "urn:fixture:untrusted"
HIDDEN_FIXTURE = "/fixture/never-echo-target"


def item(pair=PAIR):
    node = ET.Element("item")
    if pair is not None:
        for name, value in pair.items():
            ET.SubElement(node, QUAL + name).text = value
    return node


def feed(*items):
    root = ET.Element("rss")
    channel = ET.SubElement(root, "channel")
    for value in items:
        channel.append(value)
    return root


class TargetPolicyFixtures(unittest.TestCase):
    def setUp(self):
        # Any accidental use of the native target digest/verification command
        # while executing a pure parser fixture fails the test without running.
        self.runner = mock.patch.object(subprocess, "run", side_effect=AssertionError("native execution forbidden"))
        self.runner.start()
        self.addCleanup(self.runner.stop)

    def rejected(self, function, *args, **kwargs):
        with self.assertRaises(policy.TargetDigestError) as caught:
            function(*args, **kwargs)
        self.assertNotIn(HIDDEN_FIXTURE, str(caught.exception))

    def test_exact_hashes_and_namespace_identity(self):
        self.assertEqual(policy.validate_target_hashes(PAIR), PAIR)
        self.assertEqual(policy.parse_target_fields(item()), PAIR)
        self.assertEqual(policy.validate_appcast_target_fields(feed(item())), [PAIR])
        # Exact namespace, not a particular lexical prefix.
        raw = f'<item xmlns:q="{NS}" xmlns:o="{OTHER_NS}"><o:unrelated>fixture</o:unrelated><q:bundleCDHash>{CDHASH}</q:bundleCDHash><q:executableSHA256>{EXECUTABLE}</q:executableSHA256></item>'
        self.assertEqual(policy.parse_target_fields(ET.fromstring(raw)), PAIR)
        other = {"bundleCDHash": "01" * 20, "executableSHA256": "cd" * 32}
        self.assertEqual(policy.validate_appcast_target_fields(feed(item(), item(other))), [PAIR, other])
        # Independent items need independently authenticated version checks;
        # this structural helper is intentionally not a replay detector.

    def test_hash_shape_type_nonzero_and_canonical_encoding(self):
        for name, routine_length in zip(policy.TARGET_FIELDS, (40, 64)):
            valid = PAIR[name]
            bad_values = [
                None, False, 42, valid.encode(), "", "0" * routine_length,
                valid[:-1], valid + "a", valid.upper().replace("1", "A", 1),
                " " + valid, valid + "\n", "g" + valid[1:], "Ｆ" + valid[1:],
                HIDDEN_FIXTURE, {"not": "a string"},
            ]
            # An all-numeric valid digest has no uppercase alternative; the
            # explicit invalid uppercase sample above still contains 'A'.
            for bad in bad_values:
                with self.subTest(field=name, value=str(bad)[:45]):
                    self.rejected(policy.validate_target_hashes, {**PAIR, name: bad})
        for malformed in [None, [], {}, {"bundleCDHash": CDHASH},
                          {"executableSHA256": EXECUTABLE}, {**PAIR, "thirdDigest": CDHASH}]:
            self.rejected(policy.validate_target_hashes, malformed)

    def test_duplicate_wrong_namespace_nested_attribute_and_missing_field_refused(self):
        for change in [
            "duplicate", "wrong-namespace", "plain-field", "unknown-owned",
            "nested", "attribute", "child", "missing", "extra-shadow", "blank",
        ]:
            with self.subTest(change=change):
                current = item()
                cd, sha = list(current)
                if change == "duplicate":
                    ET.SubElement(current, cd.tag).text = CDHASH
                elif change == "wrong-namespace":
                    cd.tag = "{" + OTHER_NS + "}bundleCDHash"
                elif change == "plain-field":
                    sha.tag = "executableSHA256"
                elif change == "unknown-owned":
                    ET.SubElement(current, QUAL + "unexpected").text = HIDDEN_FIXTURE
                elif change == "nested":
                    current.remove(cd)
                    ET.SubElement(current, "description").append(cd)
                elif change == "attribute":
                    cd.set("algorithm", "sha1")
                elif change == "child":
                    ET.SubElement(sha, "nested")
                elif change == "missing":
                    current.remove(sha)
                elif change == "extra-shadow":
                    ET.SubElement(current, "{urn:fixture:fake}executableSHA256").text = EXECUTABLE
                else:
                    cd.text = None
                self.rejected(policy.parse_target_fields, current, allow_legacy=True)
                self.rejected(policy.validate_appcast_target_fields, feed(current), allow_legacy=True)

    def test_legacy_requires_explicit_total_absence_and_homogeneous_items(self):
        self.rejected(policy.parse_target_fields, item(None))
        self.assertIsNone(policy.parse_target_fields(item(None), allow_legacy=True))
        self.rejected(policy.validate_appcast_target_fields, feed(item(None)))
        self.assertEqual(policy.validate_appcast_target_fields(feed(item(None), item(None)), allow_legacy=True),
                         [None, None])
        self.assertEqual(policy.validate_appcast_target_fields(feed(item(), item()), allow_legacy=True),
                         [PAIR, PAIR])
        self.rejected(policy.validate_appcast_target_fields, feed(item(None), item()), allow_legacy=True)
        self.rejected(policy.validate_appcast_target_fields, feed(item(), item(None)), allow_legacy=True)
        partial = item(None)
        ET.SubElement(partial, QUAL + "bundleCDHash").text = CDHASH
        self.rejected(policy.parse_target_fields, partial, allow_legacy=True)

    def test_fields_outside_exact_direct_release_item_are_refused(self):
        for location in ("root", "channel", "other-item", "nested-channel", "enclosure"):
            with self.subTest(location=location):
                root = feed(item())
                channel = root.find("channel")
                current = channel.find("item")
                containers = {
                    "root": root, "channel": channel,
                    "other-item": ET.SubElement(channel, "not-item"),
                    "nested-channel": ET.SubElement(ET.SubElement(root, "other"), "channel"),
                    "enclosure": ET.SubElement(current, "enclosure"),
                }
                ET.SubElement(containers[location], QUAL + "bundleCDHash").text = CDHASH
                self.rejected(policy.validate_appcast_target_fields, root, allow_legacy=True)
        root = feed(item())
        ET.SubElement(root, "channel")
        self.rejected(policy.validate_appcast_target_fields, root)
        self.rejected(policy.validate_appcast_target_fields, ET.Element("feed"))
        self.rejected(policy.validate_appcast_target_fields, feed(), allow_legacy=True)

    def test_archive_commitment_requires_explicit_publisher_or_prior_feed_policy(self):
        self.rejected(policy.parse_target_fields, item(TRIPLE))
        self.assertEqual(policy.parse_target_fields(item(TRIPLE), archive_policy="required"), TRIPLE)
        self.assertEqual(policy.validate_appcast_target_fields(feed(item(TRIPLE)), archive_policy="required"),
                         [TRIPLE])
        for prior in (None, PAIR, TRIPLE):
            self.assertEqual(policy.validate_appcast_target_fields(feed(item(prior), item(prior)),
                                                                  allow_legacy=True, archive_policy="optional"),
                             [prior, prior])
        for partial in (None, PAIR, {"archiveSHA256": ARCHIVE},
                        {"bundleCDHash": CDHASH, "archiveSHA256": ARCHIVE}):
            self.rejected(policy.parse_target_fields, item(partial),
                          allow_legacy=True, archive_policy="required")
        for prior in (None, PAIR):
            self.rejected(policy.validate_appcast_target_fields, feed(item(prior), item(TRIPLE)),
                          allow_legacy=True, archive_policy="optional")
        self.rejected(policy.parse_target_fields, item(TRIPLE), archive_policy="unknown")

    def test_archive_commitment_invalid_hash_alias_and_placement_refused(self):
        for value in (None, "", "0" * 64, ARCHIVE[:-1], ARCHIVE + "f",
                      "A" + ARCHIVE[1:], ARCHIVE + " ", HIDDEN_FIXTURE):
            with self.subTest(value=value):
                for schema in ("optional", "required"):
                    self.rejected(policy.parse_target_fields,
                                  item({**TRIPLE, "archiveSHA256": value}), archive_policy=schema)
        for change in ("duplicate", "wrong-namespace", "plain-field", "nested", "attribute", "child"):
            current = item(TRIPLE)
            archive = current.find(QUAL + "archiveSHA256")
            if change == "duplicate":
                ET.SubElement(current, archive.tag).text = ARCHIVE
            elif change == "wrong-namespace":
                archive.tag = "{" + OTHER_NS + "}archiveSHA256"
            elif change == "plain-field":
                archive.tag = "archiveSHA256"
            elif change == "nested":
                current.remove(archive)
                ET.SubElement(current, "description").append(archive)
            elif change == "attribute":
                archive.set("algorithm", "sha256")
            else:
                ET.SubElement(archive, "fixture")
            self.rejected(policy.validate_appcast_target_fields, feed(current), archive_policy="optional")
        root = feed(item())
        ET.SubElement(root.find("channel"), QUAL + "archiveSHA256").text = ARCHIVE
        self.rejected(policy.validate_appcast_target_fields, root, archive_policy="optional")

    def test_reserved_attribute_aliases_refused_in_all_schemas_and_locations(self):
        names = [name for field in (*policy.TARGET_FIELDS, policy.ARCHIVE_FIELD)
                 for name in (field, QUAL + field, "{" + OTHER_NS + "}" + field)]
        names.append(QUAL + "unexpected")
        for prior in (None, PAIR, TRIPLE):
            schema = "optional"  # all three otherwise valid historic schemas
            for name in names:
                for location in ("root", "channel", "item", "nested", "enclosure"):
                    with self.subTest(prior=prior, name=name, location=location):
                        root = feed(item(prior))
                        channel = root.find("channel")
                        release = channel.find("item")
                        container = {"root": root, "channel": channel, "item": release,
                                     "nested": ET.SubElement(release, "description"),
                                     "enclosure": ET.SubElement(release, "enclosure")}[location]
                        container.set(name, HIDDEN_FIXTURE)
                        self.rejected(policy.validate_appcast_target_fields, root,
                                      allow_legacy=True, archive_policy=schema)
                        if location in ("item", "nested", "enclosure"):
                            self.rejected(policy.parse_target_fields, release,
                                          allow_legacy=True, archive_policy=schema)
                        if prior == TRIPLE:
                            self.rejected(policy.validate_appcast_target_fields, root,
                                          archive_policy="required")
        # Ordinary declarations and unrelated nonreserved attributes are fine.
        raw = f'<rss version="2.0" xmlns:q="{NS}" xmlns:o="{OTHER_NS}"><channel><item o:ordinary="fixture"><q:bundleCDHash>{CDHASH}</q:bundleCDHash><q:executableSHA256>{EXECUTABLE}</q:executableSHA256><q:archiveSHA256>{ARCHIVE}</q:archiveSHA256></item></channel></rss>'
        self.assertEqual(policy.validate_appcast_target_fields(ET.fromstring(raw), archive_policy="required"),
                         [TRIPLE])

    def test_exact_publisher_proof_length_and_signature_encoding(self):
        def publisher():
            release = item(TRIPLE)
            enclosure = ET.SubElement(release, "enclosure", {
                "url": "https://example.invalid/synthetic.zip", "length": "123",
                "type": "application/octet-stream", SIGNATURE_FIELD: SIGNATURE,
            })
            return feed(release), release, enclosure

        root, _, _ = publisher()
        policy.validate_publisher_appcast(root, PAIR, ARCHIVE, 123, expected_signature=SIGNATURE)
        self.rejected(policy.validate_publisher_appcast, root, PAIR, "56" * 32, 123)
        self.rejected(policy.validate_publisher_appcast, root, PAIR, ARCHIVE, 124)
        self.rejected(policy.validate_publisher_appcast, root, PAIR, ARCHIVE, True)
        self.rejected(policy.validate_publisher_appcast, root, PAIR, ARCHIVE, 123, expected_signature="fixture")
        for field, malformed in (
            ("length", "0123"), ("length", "123 "), ("length", None),
            ("length", "0"), ("length", "+123"), ("type", "application/zip"),
            (SIGNATURE_FIELD, None), (SIGNATURE_FIELD, SIGNATURE + "\n"),
            (SIGNATURE_FIELD, SIGNATURE[:-2]), (SIGNATURE_FIELD, "@" + SIGNATURE[1:]),
            (SIGNATURE_FIELD, base64.b64encode(b"\0" * 64).decode("ascii")),
            # Noncanonical trailing pad bits: same decoded bytes, distinct spelling.
            (SIGNATURE_FIELD, SIGNATURE[:-3] + "x=="),
            (SIGNATURE_FIELD, base64.b64encode(b"a" * 63).decode("ascii")),
        ):
            with self.subTest(field=field, malformed=malformed):
                root, _, enclosure = publisher()
                if malformed is None:
                    del enclosure.attrib[field]
                else:
                    enclosure.set(field, malformed)
                self.rejected(policy.validate_publisher_appcast, root, PAIR, ARCHIVE, 123)
        for change in ("duplicate", "nested", "alias", "extra-attribute", "extra-item"):
            root, release, enclosure = publisher()
            if change == "duplicate":
                ET.SubElement(release, "enclosure", enclosure.attrib)
            elif change == "nested":
                release.remove(enclosure)
                ET.SubElement(release, "description").append(enclosure)
            elif change == "alias":
                enclosure.tag = "{urn:fixture}enclosure"
            elif change == "extra-attribute":
                enclosure.set("edSignature", SIGNATURE)
            else:
                root.find("channel").append(item(TRIPLE))
            self.rejected(policy.validate_publisher_appcast, root, PAIR, ARCHIVE, 123)

    def test_redacted_diagnostic_for_synthetic_untrusted_target_values(self):
        malformed = item({**PAIR, "bundleCDHash": HIDDEN_FIXTURE})
        with self.assertRaises(policy.TargetDigestError) as caught:
            policy.parse_target_fields(malformed)
        self.assertNotIn(HIDDEN_FIXTURE, str(caught.exception))
        # Verify the output of the pure validator, not a serialized key or
        # a native execution. No secret-bearing field is returned.
        self.assertEqual(set(json.loads(json.dumps(policy.validate_target_hashes(PAIR)))),
                         set(policy.TARGET_FIELDS))


if __name__ == "__main__":
    unittest.main()
