#!/usr/bin/env python3
"""Synthetic raw-release transport fixtures; no real gh/action/network/signing."""
import copy
import hashlib
import importlib.util
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
import sparkle_publisher_proof as proof
from sparkle_target_digest import TargetDigestError

SPEC = importlib.util.spec_from_file_location("sparkle_release_transport_fixture",
                                              pathlib.Path(__file__).with_name("sparkle-release-transport.py"))
transport = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(transport)


def sha(data):
    return hashlib.sha256(data).hexdigest()


class TransportTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="livewall-release-transport-fixture-")
        self.addCleanup(temp.cleanup)
        self.root = pathlib.Path(temp.name).resolve()
        self.env = {
            "GITHUB_REPOSITORY": proof.REPOSITORY, "GITHUB_SERVER_URL": "https://github.com",
            "GITHUB_REPOSITORY_ID": "42", "GITHUB_SHA": "12" * 20,
            "GITHUB_RUN_ID": "123", "GITHUB_RUN_ATTEMPT": "1", "RUNNER_TEMP": str(self.root),
            "BUILD_ATTEMPT": "1", "PROOF_ATTEMPT": "1", "SIGN_ATTEMPT": "1",
        }
        self.payload = {}
        for index, (name, (_, filename, _)) in enumerate(transport.SLOTS.items(), start=1):
            self.env[name + "_ID"] = str(index)
            # Transport digest is intentionally separate from independently
            # measured raw payload bytes until a real no-secret CI proves it.
            self.env[name + "_DIGEST"] = sha(filename.encode())
            self.payload[name] = ("synthetic raw " + filename).encode()
        native = patch.object(subprocess, "Popen", side_effect=AssertionError("real command forbidden"))
        native.start()
        self.addCleanup(native.stop)

    def metadata(self, name):
        return {
            "id": int(self.env[name + "_ID"]), "name": transport.SLOTS[name][1],
            "digest": "sha256:" + self.env[name + "_DIGEST"], "expired": False,
            "size_in_bytes": len(self.payload[name]),
            "workflow_run": {"id": 123, "repository_id": 42, "head_repository_id": 42,
                             "head_sha": self.env["GITHUB_SHA"]},
        }

    def mock_metadata(self, endpoint):
        prefix = f"repos/{proof.REPOSITORY}/actions/artifacts/"
        self.assertTrue(endpoint.startswith(prefix))
        ident = endpoint[len(prefix):]
        expected = [name for name in transport.SLOTS if self.env[name + "_ID"] == ident]
        self.assertEqual(len(expected), 1)
        return self.metadata(expected[0])

    def prepare(self, stage):
        with patch.object(transport, "gh_json", side_effect=self.mock_metadata) as mocked:
            root = transport.prepare_downloads(self.env, stage)
            self.assertEqual(mocked.call_count, len(transport.STAGES[stage][0]))
        self.assertEqual({entry.name for entry in (root / "in").iterdir()},
                         {transport.SLOTS[name][0] for name in transport.STAGES[stage][1]})
        for name in transport.STAGES[stage][1]:
            slot, filename, _ = transport.SLOTS[name]
            (root / "in" / slot / filename).write_bytes(self.payload[name])
        return root

    def test_exact_metadata_and_subset_collection_for_all_three_stages(self):
        for stage in transport.STAGES:
            root = self.prepare(stage)
            received = transport.collect_downloads(self.env, stage)
            self.assertEqual(received, root)
            expected = {transport.SLOTS[name][1] for name in transport.BUILD_SLOTS
                        if name in transport.STAGES[stage][1]}
            self.assertEqual({entry.name for entry in (root / "candidate").iterdir()}, expected)
        # Key-bearing signer sees raw ZIP only and the separate validator proof.
        signer = transport.stage_root(self.env, "signer")
        self.assertEqual({entry.name for entry in (signer / "candidate").iterdir()}, {proof.ARCHIVE})
        self.assertEqual({entry.name for entry in (signer / "in").iterdir()}, {"zip", "proof"})

    def test_missing_duplicate_malformed_refs_and_rerun_refuse_before_metadata(self):
        for key, changed in (("ZIP_ID", ""), ("ZIP_ID", self.env["DMG_ID"]), ("ZIP_ID", "1junk"),
                             ("ZIP_ID", str(1 << 53)), ("DMG_DIGEST", "junk"), ("BUILD_ATTEMPT", "2"),
                             ("GITHUB_RUN_ATTEMPT", "2"), ("GITHUB_REPOSITORY", "fixture/other"),
                             ("GITHUB_SERVER_URL", "https://example.invalid")):
            with self.subTest(key=key):
                env = {**self.env, key: changed}
                with patch.object(transport, "gh_json", side_effect=AssertionError("metadata request forbidden")):
                    with self.assertRaises(TargetDigestError):
                        transport.prepare_downloads(env, "validator")
        self.assertFalse(transport.stage_root(self.env, "validator").exists())

    def test_provider_metadata_wrong_identity_name_digest_expired_size_refused(self):
        identity, refs = transport.context(self.env, "validator")
        ident, digest = refs["ZIP"]
        value = self.metadata("ZIP")
        transport.verify_artifact_metadata(value, identity, "ZIP", ident, digest)
        for key, changed in (("id", ident), ("id", 100), ("name", "other.zip"), ("expired", True),
                             ("digest", "sha256:" + "f" * 64), ("size_in_bytes", True),
                             ("size_in_bytes", 0), ("size_in_bytes", proof.MAX_ARCHIVE + 1),
                             ("workflow_run", None)):
            candidate = {**value, key: changed}
            with self.assertRaises(TargetDigestError):
                transport.verify_artifact_metadata(candidate, identity, "ZIP", ident, digest)
        for key, changed in (("id", 124), ("repository_id", 43), ("head_repository_id", 43),
                             ("head_sha", "34" * 20)):
            candidate = {**value, "workflow_run": {**value["workflow_run"], key: changed}}
            with self.assertRaises(TargetDigestError):
                transport.verify_artifact_metadata(candidate, identity, "ZIP", ident, digest)
        with patch.object(transport, "gh_json", return_value={**value, "expired": True}):
            with self.assertRaises(TargetDigestError):
                transport.prepare_downloads(self.env, "validator")
        self.assertFalse(transport.stage_root(self.env, "validator").exists())

    def test_collect_refuses_extra_aliased_wrong_name_before_copy(self):
        root = self.prepare("signer")
        raw = root / "in" / "zip" / proof.ARCHIVE
        extra = raw.parent / "unexpected"
        extra.write_bytes(b"fixture")
        with self.assertRaises(TargetDigestError):
            transport.collect_downloads(self.env, "signer")
        extra.unlink()
        raw.rename(extra)
        with self.assertRaises(TargetDigestError):
            transport.collect_downloads(self.env, "signer")
        extra.rename(raw)
        backing = self.root / "backing"
        backing.write_bytes(self.payload["ZIP"])
        raw.unlink()
        raw.symlink_to(backing)
        with self.assertRaises((TargetDigestError, OSError)):
            transport.collect_downloads(self.env, "signer")
        raw.unlink()
        raw.hardlink_to(backing)
        with self.assertRaises(TargetDigestError):
            transport.collect_downloads(self.env, "signer")
        raw.unlink()
        raw.write_bytes(self.payload["ZIP"])
        transport.collect_downloads(self.env, "signer")
        self.assertEqual((root / "candidate" / proof.ARCHIVE).read_bytes(), self.payload["ZIP"])
        with self.assertRaises(TargetDigestError):
            transport.collect_downloads(self.env, "signer")

    def test_publication_copy_keeps_raw_inventory_and_binds_signer_sha(self):
        root = self.prepare("publisher")
        transport.collect_downloads(self.env, "publisher")
        manual = b'{"synthetic":"proof"}'
        (root / "manual-install-proof.json").write_bytes(manual)
        with self.assertRaises(TargetDigestError):
            transport.assemble_publication(self.env, "f" * 64)
        self.assertFalse((root / "publish").exists())
        transport.assemble_publication(self.env, sha(self.payload["APPCAST"]))
        self.assertEqual({entry.name for entry in (root / "candidate").iterdir()}, set(proof.FILE_LIMITS))
        publication = root / "publish"
        self.assertEqual((publication / transport.APPCAST_NAME).read_bytes(), self.payload["APPCAST"])
        self.assertEqual((publication / "manual-install-proof.json").read_bytes(), manual)
        self.assertEqual((publication / "signed-appcast.sha256").read_text(),
                         f"{sha(self.payload['APPCAST'])}  appcast.xml\n")
        for name in transport.BUILD_SLOTS:
            self.assertEqual((publication / transport.SLOTS[name][1]).read_bytes(), self.payload[name])
        with self.assertRaises(FileExistsError):
            transport.assemble_publication(self.env, sha(self.payload["APPCAST"]))

    def test_prior_exact_asset_id_digest_and_bootstrap_policy(self):
        self.prepare("signer")
        tag, commit, build = "v2.4.0", "ab" * 20, "108"
        data = b"synthetic prior feed"
        metadata = {"tag_name": tag, "draft": False, "prerelease": False,
                    "assets": [{"name": "appcast.xml", "id": 17, "digest": "sha256:" + sha(data),
                                "size": len(data), "state": "uploaded"}]}

        def mock_download(endpoint, limit, *, binary=False):
            self.assertEqual(endpoint, f"repos/{proof.REPOSITORY}/releases/assets/17")
            self.assertEqual(limit, transport.MAX_XML)
            self.assertTrue(binary)
            return data

        with patch.object(transport, "gh_json", return_value=metadata), \
                patch.object(transport, "gh_bytes", side_effect=mock_download):
            result = transport.fetch_prior(self.env, tag, commit, build)
            self.assertEqual(result["prior_asset_id"], "17")
            self.assertEqual(result["prior_sha256"], sha(data))
            transport.recheck_prior(self.env, tag, commit, build, "17", sha(data))
            with self.assertRaises(TargetDigestError):
                transport.recheck_prior(self.env, tag, commit, build, "18", sha(data))
        for changed in ("tag", "duplicate-asset", "absent", "digest", "size"):
            value = copy.deepcopy(metadata)
            if changed == "tag":
                value["tag_name"] = "v2.4.1"
            elif changed == "duplicate-asset":
                value["assets"].append(value["assets"][0])
            elif changed == "absent":
                value["assets"] = []
            elif changed == "digest":
                value["assets"][0]["digest"] = None
            else:
                value["assets"][0]["size"] = transport.MAX_XML + 1
            with self.subTest(changed=changed), self.assertRaises(TargetDigestError):
                transport.prior_asset(value, tag, commit, build)
        bootstrap_tag, bootstrap_commit, bootstrap_build = proof.BOOTSTRAP_PRIOR
        bootstrap = {"tag_name": bootstrap_tag, "draft": False, "prerelease": False, "assets": []}
        self.assertIsNone(transport.prior_asset(bootstrap, bootstrap_tag, bootstrap_commit, str(bootstrap_build)))
        with self.assertRaises(TargetDigestError):
            transport.prior_asset(bootstrap, bootstrap_tag, "cd" * 20, str(bootstrap_build))
        with patch.object(transport, "gh_json", return_value=metadata), \
                patch.object(transport, "gh_bytes", return_value=b"changed"):
            with self.assertRaises(TargetDigestError):
                transport.read_prior_bytes(tag, commit, build)

    def test_bounded_rest_output_with_fake_subprocess_only(self):
        class FakeProcess:
            def __init__(self, data, status=0):
                rfd, wfd = os.pipe()
                os.write(wfd, data)
                os.close(wfd)
                self.stdout = os.fdopen(rfd, "rb")
                self.status = status
                self.killed = False
            def __enter__(self):
                return self
            def __exit__(self, *_):
                self.stdout.close()
            def poll(self):
                return self.status if not self.killed else -1
            def kill(self):
                self.killed = True
            def wait(self, timeout=None):
                return self.poll()

        for data, status, accepted in ((b"abc", 0, True), (b"abcd", 0, False), (b"abc", 1, False)):
            with self.subTest(data=data, status=status):
                process = FakeProcess(data, status)
                with patch.object(subprocess, "Popen", return_value=process) as mocked:
                    if accepted:
                        self.assertEqual(transport.gh_bytes("fixture/endpoint", 3), data)
                    else:
                        with self.assertRaises(TargetDigestError):
                            transport.gh_bytes("fixture/endpoint", 3)
                    args, kwargs = mocked.call_args
                    self.assertEqual(args[0][:4], ["gh", "api", "--hostname", "github.com"])
                    self.assertEqual(args[0][-1], "fixture/endpoint")
                    self.assertEqual(kwargs["stdin"], subprocess.DEVNULL)


if __name__ == "__main__":
    unittest.main()
