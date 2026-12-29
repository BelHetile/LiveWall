#!/usr/bin/env python3
"""Read-only raw artifact/previous-release transport guards for release CI.

The GitHub hosted runner, tagged checkout, official pinned Actions and the
validator are trusted. A compromised validator can counterfeit proof; these
guards remove candidate archive extraction from the key-bearing runner,
rather than proving a malicious build/validator cannot induce a signature.
"""
import argparse
import hashlib
import json
import os
import pathlib
import re
import selectors
import stat
import subprocess
import sys
import time

sys.dont_write_bytecode = True
import sparkle_publisher_proof as proof
from sparkle_target_digest import CHUNK, MAX_XML, TargetDigestError, _opened_regular, _proof_bytes, _unchanged, require

PROOF_NAME = "validated-release-proof.json"
APPCAST_NAME = "appcast.xml"
SLOTS = {
    "ZIP": ("zip", proof.ARCHIVE, proof.FILE_LIMITS[proof.ARCHIVE]),
    "DMG": ("dmg", proof.DMG, proof.FILE_LIMITS[proof.DMG]),
    "SUMS": ("sums", proof.SUMS, proof.FILE_LIMITS[proof.SUMS]),
    "NOTES": ("notes", proof.NOTES, proof.FILE_LIMITS[proof.NOTES]),
    "PROOF": ("proof", PROOF_NAME, proof.MAX_PROOF),
    "APPCAST": ("appcast", APPCAST_NAME, MAX_XML),
}
BUILD_SLOTS = ("ZIP", "DMG", "SUMS", "NOTES")
STAGES = {
    "validator": (BUILD_SLOTS, BUILD_SLOTS),
    "signer": ((*BUILD_SLOTS, "PROOF"), ("ZIP", "PROOF")),
    "publisher": ((*BUILD_SLOTS, "PROOF", "APPCAST"), (*BUILD_SLOTS, "PROOF", "APPCAST")),
}
API_VERSION = "2022-11-28"
MAX_METADATA = 1024 * 1024
MAX_RECEIPT = 16384
RECEIPT_NAME = "transport-receipt.json"
MAX_SAFE_ID = (1 << 53) - 1


def workflow_identity(env):
    require(env.get("GITHUB_REPOSITORY") == proof.REPOSITORY
            and env.get("GITHUB_SERVER_URL") == "https://github.com",
            "release transport must use the canonical repository")
    commit = env.get("GITHUB_SHA")
    require(isinstance(commit, str) and re.fullmatch(r"[0-9a-f]{40}", commit) and any(c != "0" for c in commit),
            "invalid release transport source identity")
    rid = proof.artifact_id(env.get("GITHUB_RUN_ID"))
    repo_id = proof.artifact_id(env.get("GITHUB_REPOSITORY_ID"))
    attempt = proof.positive_decimal(env.get("GITHUB_RUN_ATTEMPT"), MAX_SAFE_ID)
    return {"run": int(rid), "repo": int(repo_id), "attempt": int(attempt), "commit": commit}


def context(env, stage):
    require(stage in STAGES, "invalid raw artifact consumer stage")
    identity = workflow_identity(env)
    attempt = str(identity["attempt"])
    attempts = ["BUILD_ATTEMPT"]
    if stage in ("signer", "publisher"):
        attempts.append("PROOF_ATTEMPT")
    if stage == "publisher":
        attempts.append("SIGN_ATTEMPT")
    require(all(env.get(name) == attempt for name in attempts),
            "artifact from a different workflow attempt; rerun the complete workflow")
    refs = {}
    seen = set()
    for name in STAGES[stage][0]:
        ident = proof.artifact_id(env.get(name + "_ID"))
        require(ident not in seen, "duplicate release artifact identifier")
        seen.add(ident)
        refs[name] = (ident, proof.transport_digest(env.get(name + "_DIGEST")))
    return identity, refs


def transport_filename(identity, name):
    # archive:false uses the physical basename, ignoring the action's name.
    # Trusted run+attempt prevents name reuse on a complete rerun, without
    # permitting overwrite or accepting arbitrary remote filenames.
    return f"livewall-{identity['run']}-{identity['attempt']}-{SLOTS[name][1]}"


def gh_bytes(endpoint, limit, *, binary=False):
    """Bound even the captured output of the fixed, read-only REST requests."""
    args = ["gh", "api", "--hostname", "github.com", "-H", f"X-GitHub-Api-Version: {API_VERSION}",
            "-H", "Accept: application/octet-stream" if binary else "Accept: application/vnd.github+json",
            endpoint]
    deadline = time.monotonic() + 90
    with subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as proc:
        try:
            data = bytearray()
            with selectors.DefaultSelector() as selector:
                selector.register(proc.stdout, selectors.EVENT_READ)
                while True:
                    remaining = deadline - time.monotonic()
                    require(remaining > 0 and bool(selector.select(remaining)), "release metadata request timed out")
                    block = os.read(proc.stdout.fileno(), min(CHUNK, limit + 1 - len(data)))
                    if not block:
                        break
                    data.extend(block)
                    require(len(data) <= limit, "release metadata or prior asset exceeded its bound")
            require(proc.wait(timeout=max(0.1, deadline - time.monotonic())) == 0,
                    "release read-only REST request failed")
            return bytes(data)
        except BaseException:
            if proc.poll() is None:
                proc.kill()
            proc.wait()
            raise


def gh_json(endpoint):
    raw = gh_bytes(endpoint, MAX_METADATA)
    try:
        value = json.loads(raw, object_pairs_hook=proof._unique_pairs, parse_constant=proof._invalid_constant)
    except (ValueError, UnicodeError, RecursionError) as error:
        raise TargetDigestError("invalid release REST metadata") from error
    require(isinstance(value, dict), "invalid release REST metadata object")
    return value


def verify_artifact_metadata(value, identity, name, ident, digest):
    _, _, limit = SLOTS[name]
    filename = transport_filename(identity, name)
    require(isinstance(value, dict), "invalid release artifact metadata object")
    run = value.get("workflow_run")
    require(type(value.get("id")) is int and value["id"] == int(ident)
            and value.get("name") == filename and value.get("expired") is False
            and type(value.get("size_in_bytes")) is int and 0 < value["size_in_bytes"] <= limit
            and proof.transport_digest(value.get("digest")) == digest
            and isinstance(run, dict) and type(run.get("id")) is int and run["id"] == identity["run"]
            and type(run.get("repository_id")) is int and run["repository_id"] == identity["repo"]
            and type(run.get("head_repository_id")) is int and run["head_repository_id"] == identity["repo"]
            and run.get("head_sha") == identity["commit"],
            "release artifact metadata differs from exact current run/source/name/digest")


def stage_root(env, stage):
    parent = pathlib.Path(env["RUNNER_TEMP"])
    require(parent.is_absolute() and parent.is_dir() and not parent.is_symlink(),
            "expected trusted runner temporary directory")
    return parent / f"livewall-release-{stage}"


def private_dir(path):
    meta = path.lstat()
    require(stat.S_ISDIR(meta.st_mode) and meta.st_uid == os.geteuid()
            and stat.S_IMODE(meta.st_mode) == 0o700, "expected private release transport directory")


def fresh_dir(path):
    path.mkdir(mode=0o700)
    private_dir(path)


def prepare_downloads(env, stage):
    identity, refs = context(env, stage)
    records = {}
    for name, (ident, digest) in refs.items():
        value = gh_json(f"repos/{proof.REPOSITORY}/actions/artifacts/{ident}")
        verify_artifact_metadata(value, identity, name, ident, digest)
        records[name] = {"id": ident, "sha256": digest, "size": value["size_in_bytes"]}
    root = stage_root(env, stage)
    fresh_dir(root)
    fresh_dir(root / "in")
    fresh_dir(root / "candidate")
    for name in STAGES[stage][1]:
        fresh_dir(root / "in" / SLOTS[name][0])
        if name == "PROOF":
            fresh_dir(root / "proof")
        elif name == "APPCAST":
            fresh_dir(root / "signed-input")
    # Store only checked metadata before download. Never derive the expected
    # raw digest or size from a subsequently downloaded file or manifest.
    receipt = proof.canonical_json({"identity": identity, "records": records})
    require(len(receipt) <= MAX_RECEIPT, "transport receipt exceeds bound")
    proof.fresh_write(root / RECEIPT_NAME, receipt)
    return root


def checked_receipt(env, stage, root):
    identity, refs = context(env, stage)
    raw = _proof_bytes(root / RECEIPT_NAME, MAX_RECEIPT)
    try:
        value = json.loads(raw, object_pairs_hook=proof._unique_pairs, parse_constant=proof._invalid_constant)
    except (ValueError, UnicodeError, RecursionError) as error:
        raise TargetDigestError("invalid raw transport receipt") from error
    require(isinstance(value, dict) and set(value) == {"identity", "records"}
            and isinstance(value["identity"], dict) and value["identity"] == identity
            and all(type(value["identity"].get(name)) is int for name in ("run", "repo", "attempt"))
            and isinstance(value["records"], dict) and set(value["records"]) == set(refs),
            "raw transport receipt differs from trusted workflow context")
    records = value["records"]
    for name, (ident, digest) in refs.items():
        record = records[name]
        require(isinstance(record, dict) and set(record) == {"id", "sha256", "size"}
                and record["id"] == ident and record["sha256"] == digest
                and type(record["size"]) is int and 0 < record["size"] <= SLOTS[name][2],
                "raw transport receipt artifact identity or size mismatch")
    require(proof.canonical_json(value) == raw, "raw transport receipt serialization is not canonical")
    return {name: {key: record[key] for key in ("sha256", "size")} for name, record in records.items()}


def downloaded(root, identity, name, expected):
    slot, _, limit = SLOTS[name]
    filename = transport_filename(identity, name)
    directory = root / "in" / slot
    private_dir(directory)
    proof.exact_file_inventory(directory, (filename,))
    path = directory / filename
    record = proof.raw_record(path, limit)
    # Pinned archive:false uploads and skip-decompress downloads are intended
    # to be the exact raw object. Fail closed if the provider reports different
    # digest/size semantics; never try a wrapped archive fallback.
    require(record == expected, "downloaded raw bytes differ from provider digest or size")
    return path, record


def copy_unaliased(source, destination, limit):
    """Copy only a held bounded regular file; no path/metadata from file bytes."""
    source = pathlib.Path(source)
    destination = pathlib.Path(destination)
    file, meta = _opened_regular(source, limit)
    with file:
        fd = os.open(destination, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        digest = hashlib.sha256()
        with os.fdopen(fd, "wb") as out:
            remaining = meta.st_size
            while remaining:
                block = file.read(min(CHUNK, remaining))
                require(bool(block), "raw release artifact truncated while copying")
                remaining -= len(block)
                digest.update(block)
                out.write(block)
            require(not file.read(1), "raw release artifact grew while copying")
        _unchanged(source, file, meta)
    result = {"sha256": digest.hexdigest(), "size": meta.st_size}
    require(proof.raw_record(destination, limit) == result, "raw release artifact copy differs")
    return result


def collect_downloads(env, stage):
    identity, _ = context(env, stage)
    root = stage_root(env, stage)
    private_dir(root)
    private_dir(root / "in")
    private_dir(root / "candidate")
    extra = (["proof"] if "PROOF" in STAGES[stage][1] else []) + (["signed-input"] if "APPCAST" in STAGES[stage][1] else [])
    proof.exact_file_inventory(root, ("in", "candidate", RECEIPT_NAME, *extra))
    proof.exact_file_inventory(root / "in", (SLOTS[name][0] for name in STAGES[stage][1]))
    proof.exact_file_inventory(root / "candidate", ())
    for directory in extra:
        private_dir(root / directory)
        proof.exact_file_inventory(root / directory, ())
    expected = checked_receipt(env, stage, root)
    for name in STAGES[stage][1]:
        path, record = downloaded(root, identity, name, expected[name])
        # Normalize the checked physical transport name into fixed logical
        # filenames; no path comes from provider or artifact contents.
        directory = "proof" if name == "PROOF" else ("signed-input" if name == "APPCAST" else "candidate")
        require(copy_unaliased(path, root / directory / SLOTS[name][1], SLOTS[name][2]) == record,
                "raw artifact changed after download inventory")
    proof.exact_file_inventory(root / "candidate",
                               (SLOTS[name][1] for name in STAGES[stage][1] if name in BUILD_SLOTS))
    if "PROOF" in STAGES[stage][1]:
        proof.exact_file_inventory(root / "proof", (PROOF_NAME,))
    if "APPCAST" in STAGES[stage][1]:
        proof.exact_file_inventory(root / "signed-input", (APPCAST_NAME,))
    return root


def prepare_uploads(env, stage):
    identity = workflow_identity(env)
    if stage == "build":
        workspace = pathlib.Path(env["GITHUB_WORKSPACE"])
        require(workspace.is_absolute() and workspace.is_dir() and not workspace.is_symlink(),
                "invalid release build workspace")
        source = workspace / "build"
        require(source.is_dir() and not source.is_symlink(), "invalid release build directory")
        destination = stage_root(env, "build-out")
        names = BUILD_SLOTS
    else:
        require(stage in ("validator", "signer"), "invalid raw upload producer stage")
        context(env, stage)
        root = stage_root(env, stage)
        private_dir(root)
        source = root / ("proof-out" if stage == "validator" else "signed")
        private_dir(source)
        destination = root / "out"
        names = ("PROOF",) if stage == "validator" else ("APPCAST",)
        proof.exact_file_inventory(source, (SLOTS[name][1] for name in names))
    fresh_dir(destination)
    for name in names:
        _, logical, limit = SLOTS[name]
        copy_unaliased(source / logical, destination / transport_filename(identity, name), limit)
    proof.exact_file_inventory(destination, (transport_filename(identity, name) for name in names))


def assemble_publication(env, expected_appcast_sha256):
    context(env, "publisher")
    root = stage_root(env, "publisher")
    private_dir(root)
    raw = root / "candidate"
    private_dir(raw)
    proof.exact_file_inventory(raw, proof.FILE_LIMITS)
    expected = checked_receipt(env, "publisher", root)
    private_dir(root / "signed-input")
    proof.exact_file_inventory(root / "signed-input", (APPCAST_NAME,))
    source = root / "signed-input" / APPCAST_NAME
    record = proof.raw_record(source, MAX_XML)
    require(record == expected["APPCAST"]
            and record["sha256"] == proof.validate_archive_hash(expected_appcast_sha256),
            "signed appcast differs from signer output")
    # Keep the four-file raw inventory intact for an independent proof reread
    # after assembly. Publish only a fresh fixed-name copy of verified assets.
    candidate = root / "publish"
    fresh_dir(candidate)
    for slot in BUILD_SLOTS:
        _, name, limit = SLOTS[slot]
        require(copy_unaliased(raw / name, candidate / name, limit) == expected[slot],
                "publication asset copy differs from exact raw artifact")
    require(copy_unaliased(source, candidate / APPCAST_NAME, MAX_XML) == record,
            "signed appcast changed during publication assembly")
    copy_unaliased(root / "manual-install-proof.json", candidate / "manual-install-proof.json", 4096)
    proof.fresh_write(candidate / "signed-appcast.sha256",
                      f"{record['sha256']}  {APPCAST_NAME}\n".encode("ascii"))
    proof.exact_file_inventory(candidate, (*proof.FILE_LIMITS, APPCAST_NAME,
                                          "manual-install-proof.json", "signed-appcast.sha256"))


def prior_asset(value, tag, commit, build):
    require(isinstance(value, dict) and isinstance(tag, str) and re.fullmatch(r"v(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})", tag)
            and isinstance(commit, str) and re.fullmatch(r"[0-9a-f]{40}", commit) and any(c != "0" for c in commit)
            and proof.positive_decimal(build, 999_999_999_999_999_999)
            and value.get("tag_name") == tag and value.get("draft") is False and value.get("prerelease") is False,
            "latest stable prior release changed or invalid")
    assets = value.get("assets")
    require(isinstance(assets, list) and all(isinstance(asset, dict) and isinstance(asset.get("name"), str)
                                             for asset in assets), "invalid prior release asset inventory")
    matches = [asset for asset in assets if asset["name"] == APPCAST_NAME]
    if not matches:
        require((tag, commit, int(build)) == proof.BOOTSTRAP_PRIOR,
                "prior release lacks required signed appcast beyond bootstrap")
        return None
    require(len(matches) == 1, "ambiguous prior signed appcast asset")
    asset = matches[0]
    require(type(asset.get("id")) is int and asset.get("state") == "uploaded"
            and type(asset.get("size")) is int and 0 < asset["size"] <= MAX_XML,
            "invalid prior signed appcast asset")
    return proof.artifact_id(str(asset["id"])), proof.transport_digest(asset.get("digest")), asset["size"]


def read_prior_bytes(tag, commit, build):
    value = gh_json(f"repos/{proof.REPOSITORY}/releases/latest")
    asset = prior_asset(value, tag, commit, build)
    if asset is None:
        return None, None
    ident, digest, size = asset
    data = gh_bytes(f"repos/{proof.REPOSITORY}/releases/assets/{ident}", MAX_XML, binary=True)
    require(len(data) == size and hashlib.sha256(data).hexdigest() == digest,
            "prior appcast raw bytes differ from pinned asset metadata")
    return asset, data


def fetch_prior(env, tag, commit, build):
    context(env, "signer")
    root = stage_root(env, "signer")
    private_dir(root)
    asset, data = read_prior_bytes(tag, commit, build)
    fresh_dir(root / "prior")
    if asset is not None:
        proof.fresh_write(root / "prior" / APPCAST_NAME, data)
    # All values are checked canonical strings; safe as exact workflow outputs.
    return {"prior_tag": tag, "prior_commit": commit, "prior_build": build,
            "prior_asset_id": asset[0] if asset else "", "prior_sha256": asset[1] if asset else ""}


def recheck_prior(env, tag, commit, build, expected_id, expected_sha):
    context(env, "publisher")
    asset, _ = read_prior_bytes(tag, commit, build)
    if asset is None:
        require(not expected_id and not expected_sha, "prior signed appcast asset unexpectedly absent")
    else:
        require(asset[0] == proof.artifact_id(expected_id) and
                asset[1] == proof.validate_archive_hash(expected_sha),
                "prior signed release asset changed after signing")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("prepare-upload", "metadata", "collect", "assemble", "fetch-prior", "recheck-prior"))
    parser.add_argument("--stage", required=True, choices=(*STAGES, "build"))
    parser.add_argument("--appcast-sha256")
    parser.add_argument("--prior-tag")
    parser.add_argument("--prior-commit")
    parser.add_argument("--prior-build")
    parser.add_argument("--expected-prior-asset-id")
    parser.add_argument("--expected-prior-sha256")
    args = parser.parse_args()
    prior = (args.prior_tag, args.prior_commit, args.prior_build)
    expected_prior = (args.expected_prior_asset_id, args.expected_prior_sha256)
    if args.operation in ("prepare-upload", "metadata", "collect"):
        require(args.appcast_sha256 is None and all(value is None for value in (*prior, *expected_prior)),
                "unexpected release transport arguments")
        action = {"prepare-upload": prepare_uploads, "metadata": prepare_downloads, "collect": collect_downloads}[args.operation]
        action(os.environ, args.stage)
    elif args.operation == "assemble":
        require(args.stage == "publisher" and args.appcast_sha256 is not None
                and all(value is None for value in (*prior, *expected_prior)),
                "invalid publication assembly arguments")
        assemble_publication(os.environ, args.appcast_sha256)
    elif args.operation == "fetch-prior":
        require(args.stage == "signer" and args.appcast_sha256 is None
                and all(value is not None for value in prior) and all(value is None for value in expected_prior),
                "invalid prior feed retrieval arguments")
        for key, value in fetch_prior(os.environ, *prior).items():
            print(f"{key}={value}")
    else:
        require(args.stage == "publisher" and args.appcast_sha256 is None
                and all(value is not None for value in (*prior, *expected_prior)),
                "invalid prior feed recheck arguments")
        recheck_prior(os.environ, *prior, *expected_prior)


if __name__ == "__main__":
    try:
        main()
    except (TargetDigestError, OSError, ValueError, UnicodeError, subprocess.SubprocessError, KeyError) as error:
        # Fixed messages only, never provider metadata, paths, or token values.
        if isinstance(error, TargetDigestError):
            print(f"Release transport refused: {error}", file=sys.stderr)
        else:
            print("Release transport refused: input or read-only request failed.", file=sys.stderr)
        sys.exit(1)
