#!/usr/bin/env python3
"""Bounded handoff from the no-secret release validator to the raw signer.

This is a trusted CI validator receipt, not a second signature or a sandbox.
A compromised validator can counterfeit it; separate runners keep inner ZIP
and DMG processing away from the signing secret. Artifact transport digests
and independently measured raw file digests are recorded separately.
"""
import base64
import hashlib
import json
import os
import pathlib
import re
from dataclasses import dataclass

from sparkle_target_digest import (
    ARCHIVE_FIELD, MAX_ARCHIVE, TARGET_FIELDS, TargetProof, TargetDigestError,
    _hash_stream, _opened_regular, _proof_bytes, _unchanged, require,
    validate_archive_hash, validate_target_hashes,
)

SCHEMA = "livewall.publisher-proof.v1"
POLICY = "sparkle-2.11.2-production-v1"
BOOTSTRAP_PRIOR = ("v2.3.0", "d847b15a7c2839da97aade8eed28b8e5bf9df00b", 107)
REPOSITORY = "BelHetile/LiveWall"
BUNDLE_ID = "io.github.belhetile.livewall"
FEED = "https://github.com/BelHetile/LiveWall/releases/latest/download/appcast.xml"
ARCHIVE = "LiveWall-macOS.zip"
DMG = "LiveWall.dmg"
SUMS = "SHA256SUMS.txt"
NOTES = "notes.md"
FILE_LIMITS = {ARCHIVE: MAX_ARCHIVE, DMG: MAX_ARCHIVE, SUMS: 4096, NOTES: 1024 * 1024}
MAX_PROOF = 16384
CONTEXT_FIELDS = {"repository", "sourceCommit", "runID", "runAttempt", "tag", "build", "publicKey"}


def positive_decimal(value, maximum):
    require(isinstance(value, str) and 0 < len(value) <= len(str(maximum))
            and re.fullmatch(r"[1-9][0-9]*", value) and int(value) <= maximum,
            "malformed publisher proof numeric identity")
    return value


def artifact_id(value):
    # The pinned download action parses IDs as JavaScript numbers.
    return positive_decimal(value, (1 << 53) - 1)


def transport_digest(value):
    require(isinstance(value, str), "malformed artifact transport digest")
    if value.startswith("sha256:"):
        value = value.removeprefix("sha256:")
    return validate_archive_hash(value)


def canonical_public_key(value):
    require(isinstance(value, str) and len(value) == 44, "malformed publisher public key")
    try:
        raw = base64.b64decode(value, validate=True)
    except (ValueError, UnicodeError) as error:
        raise TargetDigestError("malformed publisher public key") from error
    require(len(raw) == 32 and any(raw) and base64.b64encode(raw).decode("ascii") == value,
            "malformed publisher public key")
    return value


def checked_context(value):
    require(isinstance(value, dict) and set(value) == CONTEXT_FIELDS
            and value["repository"] == REPOSITORY, "publisher proof context schema mismatch")
    commit = value["sourceCommit"]
    require(isinstance(commit, str) and re.fullmatch(r"[0-9a-f]{40}", commit) and any(c != "0" for c in commit),
            "malformed publisher source commit")
    tag = value["tag"]
    require(isinstance(tag, str) and re.fullmatch(r"v(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})", tag),
            "malformed publisher release tag")
    positive_decimal(value["runID"], (1 << 53) - 1)
    positive_decimal(value["runAttempt"], (1 << 53) - 1)
    positive_decimal(value["build"], 999_999_999_999_999_999)
    canonical_public_key(value["publicKey"])
    return dict(value)


def checked_refs(rows):
    require(isinstance(rows, (list, tuple)), "missing raw artifact references")
    refs = {}
    seen_ids = set()
    for row in rows:
        require(isinstance(row, (list, tuple)) and len(row) == 3, "malformed raw artifact reference")
        name, ident, digest = row
        require(isinstance(name, str) and name in FILE_LIMITS and name not in refs,
                "unexpected or duplicate raw artifact name")
        ident = artifact_id(ident)
        require(ident not in seen_ids, "duplicate raw artifact identifier")
        seen_ids.add(ident)
        refs[name] = {"artifactID": ident, "artifactDigest": transport_digest(digest)}
    require(set(refs) == set(FILE_LIMITS), "incomplete raw artifact references")
    return refs


def minimum_version(value):
    require(isinstance(value, str) and re.fullmatch(r"[1-9][0-9]{0,2}\.[0-9]{1,3}(?:\.[0-9]{1,3})?", value)
            and tuple(int(part) for part in value.split(".")) >= (15, 0),
            "malformed publisher minimum system version")
    return value


def canonical_json(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True) + "\n").encode("ascii")


def fresh_write(path, data):
    path = pathlib.Path(path)
    require(path.parent.is_dir() and not path.parent.is_symlink(),
            "expected fresh proof directory")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as file:
        file.write(data)


def exact_file_inventory(root, names):
    root = pathlib.Path(root)
    require(root.is_dir() and not root.is_symlink() and {entry.name for entry in root.iterdir()} == set(names),
            "unexpected raw release artifact inventory")
    return root


def raw_record(path, limit):
    file, meta = _opened_regular(path, limit)
    with file:
        digest = _hash_stream(file, meta.st_size, limit)
        _unchanged(path, file, meta)
        return {"sha256": digest, "size": meta.st_size}


def _exact_manifest(root, files):
    expected = (f'{files[ARCHIVE]["sha256"]}  {ARCHIVE}\n'
                f'{files[DMG]["sha256"]}  {DMG}\n').encode("ascii")
    require(_proof_bytes(root / SUMS, FILE_LIMITS[SUMS]) == expected,
            "raw artifact checksum manifest differs from validated proof")


def create_publisher_proof(root, output, context, refs, target, dmg_sha256, minimum):
    """Called only after full app/ZIP/DMG/layout verification in the validator."""
    context = checked_context(context)
    refs = checked_refs(refs)
    root = exact_file_inventory(root, FILE_LIMITS)
    files = {name: {**refs[name], **raw_record(root / name, limit)}
             for name, limit in FILE_LIMITS.items()}
    require(files[ARCHIVE]["sha256"] == validate_archive_hash(target.archive_sha256)
            and files[ARCHIVE]["size"] == target.archive_size
            and files[DMG]["sha256"] == validate_archive_hash(dmg_sha256),
            "release bytes changed after validator verification")
    _exact_manifest(root, files)
    manual = {**validate_target_hashes(target.fields),
              ARCHIVE_FIELD: files[ARCHIVE]["sha256"], "dmgSHA256": files[DMG]["sha256"]}
    value = {"schema": SCHEMA, "policy": POLICY, "context": context,
             "bundleID": BUNDLE_ID, "feedURL": FEED, "minimumSystemVersion": minimum_version(minimum),
             "files": files, "manualProof": manual}
    raw = canonical_json(value)
    require(len(raw) <= MAX_PROOF, "publisher proof exceeds bound")
    fresh_write(output, raw)
    return hashlib.sha256(raw).hexdigest()


@dataclass(frozen=True)
class VerifiedPublisherProof:
    context: dict
    minimum: str
    target: TargetProof
    manual_proof: dict


def _unique_pairs(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate publisher proof field")
        result[key] = value
    return result


def _invalid_constant(_):
    raise TargetDigestError("invalid publisher proof number")


def verify_publisher_proof(proof_path, expected_sha256, context, refs, root, *, all_files=False):
    """Verify receipt and exact raw ZIP (signer), or every asset (publisher).

    No ZIP reader, application verifier, DMG mount or native tool is called.
    The expected proof hash and artifact references must come from trusted
    job outputs, not from the untrusted candidate or its own checksum file.
    """
    context = checked_context(context)
    refs = checked_refs(refs)
    raw = _proof_bytes(pathlib.Path(proof_path), MAX_PROOF)
    require(hashlib.sha256(raw).hexdigest() == validate_archive_hash(expected_sha256),
            "publisher proof digest differs from validator output")
    try:
        value = json.loads(raw, object_pairs_hook=_unique_pairs, parse_constant=_invalid_constant)
    except (ValueError, UnicodeError, RecursionError) as error:
        raise TargetDigestError("malformed publisher proof") from error
    require(isinstance(value, dict)
            and set(value) == {"schema", "policy", "context", "bundleID", "feedURL", "minimumSystemVersion", "files", "manualProof"}
            and value["schema"] == SCHEMA and value["policy"] == POLICY
            and value["bundleID"] == BUNDLE_ID and value["feedURL"] == FEED
            and checked_context(value["context"]) == context,
            "publisher proof context or policy mismatch")
    minimum = minimum_version(value["minimumSystemVersion"])
    files = value["files"]
    require(isinstance(files, dict) and set(files) == set(FILE_LIMITS),
            "publisher proof file schema mismatch")
    for name, limit in FILE_LIMITS.items():
        record = files[name]
        require(isinstance(record, dict) and set(record) == {"artifactID", "artifactDigest", "sha256", "size"}
                and record["artifactID"] == refs[name]["artifactID"]
                and record["artifactDigest"] == refs[name]["artifactDigest"]
                and type(record["size"]) is int and 0 < record["size"] <= limit,
                "publisher proof artifact identity or size mismatch")
        validate_archive_hash(record["sha256"])
    manual = value["manualProof"]
    require(isinstance(manual, dict) and set(manual) == {*TARGET_FIELDS, ARCHIVE_FIELD, "dmgSHA256"}
            and manual[ARCHIVE_FIELD] == files[ARCHIVE]["sha256"]
            and manual["dmgSHA256"] == files[DMG]["sha256"],
            "publisher manual install proof mismatch")
    fields = validate_target_hashes({name: manual[name] for name in TARGET_FIELDS})
    require(raw == canonical_json(value), "publisher proof serialization is not canonical")
    names = FILE_LIMITS if all_files else (ARCHIVE,)
    root = exact_file_inventory(root, names)
    for name in names:
        require(raw_record(root / name, FILE_LIMITS[name]) ==
                {key: files[name][key] for key in ("sha256", "size")},
                "raw release artifact differs from validator proof")
    if all_files:
        _exact_manifest(root, files)
    return VerifiedPublisherProof(context, minimum,
                                  TargetProof(fields, files[ARCHIVE]["sha256"], files[ARCHIVE]["size"]),
                                  dict(manual))
