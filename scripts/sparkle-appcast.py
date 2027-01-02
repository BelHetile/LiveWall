#!/usr/bin/env python3
"""Create and verify a single signed stable release item using official Sparkle.

Private material is read from stdin. Never put it in argv, the app plist,
logs, generated artifacts, a plaintext key file or the Git repository.
"""

import argparse
import base64
import datetime
import email.utils
import hashlib
import os
import pathlib
import plistlib
import re
import stat
import subprocess
import sys
import tempfile
import unicodedata
import xml.etree.ElementTree as ET
import zipfile

sys.dont_write_bytecode = True
from sparkle_target_digest import (
    ARCHIVE_FIELD, LIVEWALL_NS, TargetDigestError, compute_target_digest,
    _hash_stream, _opened_regular, _proof_bytes, _unchanged, bundle_manifest,
    validate_appcast_target_fields, validate_archive_hash, validate_publisher_appcast,
    validate_target_hashes, verify_archive_unchanged, verify_manual_install_dmg,
    verify_production_package_layout,
)
import sparkle_publisher_proof as publisher

BUNDLE_ID = "io.github.belhetile.livewall"
REPO = "https://github.com/BelHetile/LiveWall"
FEED = f"{REPO}/releases/latest/download/appcast.xml"
ARCHIVE_NAME = "LiveWall-macOS.zip"
SPARKLE_NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
SIGN_TOOL_SHA256 = "43c249771bafc3aa581228abae00731a012d324691b8292860896635050be76b"
BOOTSTRAP_PRIOR = publisher.BOOTSTRAP_PRIOR
MAX_XML = 2 * 1024 * 1024
MAX_PLIST = 1024 * 1024
MAX_ARCHIVE = 512 * 1024 * 1024
MAX_ZIP_ENTRIES = 20_000
MAX_EXPANDED_BYTES = 1024 * 1024 * 1024
MAX_LINK_TARGET = 4096
MAX_LINK_HOPS = 32
# Bound both normalized spelling and prefix expansion. Ordinary bundle paths
# (including Sparkle framework links) are much shorter.
MAX_PATH_BYTES = 1024
MAX_COMPONENT_BYTES = 255
MAX_PATH_DEPTH = 32
MAX_PREFIX_NODES = 100_000
MAX_PREFIX_BYTES = 32 * 1024 * 1024
SECURITY = {
    "SUVerifyUpdateBeforeExtraction": True,
    "SURequireSignedFeed": True,
    "SURequireFeedBundleIdentifier": True,
    "SUAllowsKeyRotationBeforeExtraction": False,
    "SUAllowsPackageUpdates": False,
    "SUEnableJavaScript": False,
    "SUEnableAutomaticChecks": False,
    "SUAutomaticallyUpdate": False,
    "SUAllowsAutomaticUpdates": False,
    "SUEnableSystemProfiling": False,
}


class Refused(Exception):
    """Only fixed safe diagnostic messages are shown, never tool payloads."""


def require(condition, message):
    if not condition:
        raise Refused(message)


def regular(path):
    return path.is_file() and not path.is_symlink()


def bounded_read(path, limit):
    require(regular(path), "expected a regular input file")
    require(path.stat().st_size <= limit, "input exceeds its size limit")
    with path.open("rb") as file:
        data = file.read(limit + 1)
    require(len(data) <= limit, "input exceeds its size limit")
    return data


def canonical_base64(value, size):
    require(isinstance(value, str), "missing or malformed EdDSA key/signature")
    try:
        decoded = base64.b64decode(value, validate=True)
    except (ValueError, UnicodeError) as error:
        raise Refused("malformed EdDSA key/signature") from error
    require(len(decoded) == size and any(decoded) and base64.b64encode(decoded).decode("ascii") == value,
            "malformed EdDSA key/signature")
    return decoded


def version(value):
    require(isinstance(value, str) and re.fullmatch(r"(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})", value),
            "expected a stable numeric major.minor.patch version")
    return tuple(int(part) for part in value.split("."))


def build_number(value):
    require(isinstance(value, str) and re.fullmatch(r"[1-9][0-9]{0,17}", value),
            "CFBundleVersion must be a positive internal integer build number")
    return int(value)


def verify_signer(tool):
    require(regular(tool) and os.access(tool, os.X_OK), "sign_update is missing or not a regular executable")
    digest = hashlib.sha256(bounded_read(tool, 8 * 1024 * 1024)).hexdigest()
    require(digest == SIGN_TOOL_SHA256, "sign_update does not match the pinned official Sparkle 2.11.2 executable")



def bounded_path(parts):
    require(len(parts) <= MAX_PATH_DEPTH, "archive member or symbolic link path exceeds depth limit")
    require(all(len(part.encode("utf-8")) <= MAX_COMPONENT_BYTES for part in parts),
            "archive member or symbolic link path component exceeds byte limit")
    path = "/".join(parts)
    require(len(path.encode("utf-8")) <= MAX_PATH_BYTES, "archive member or symbolic link path exceeds byte limit")
    return path


def normalized_path(parts):
    return bounded_path([unicodedata.normalize("NFC", part).casefold() for part in parts])


def safe_parts(name):
    require(isinstance(name, str) and name and not name.startswith("/") and "\\" not in name and "\x00" not in name,
            "unsafe archive member or symbolic link path")
    require(len(name.encode("utf-8")) <= MAX_PATH_BYTES, "archive member or symbolic link path exceeds byte limit")
    parts = name.split("/")
    require(all(part not in ("", ".", "..") and ":" not in part for part in parts),
            "unsafe archive member or symbolic link path")
    bounded_path(parts)
    return parts


def validate_zip(archive, *, expected_bundle=None, proof=None):
    """No-secret structural preflight, or compare the entire ZIP to a verified app.

    The production ZIP deliberately carries no AppleDouble sidecars. Keep the
    existing bounded path and symlink graph checks before any native extraction.
    With an expected bundle, stream every regular entry, including zero-byte
    files, and compare the exact NFC path, type, bytes, link and execute bits.
    """
    require(archive.name == ARCHIVE_NAME and regular(archive), "expected the release ZIP named LiveWall-macOS.zip")
    require(proof is None or expected_bundle is not None, "archive proof requires an exact bundle inventory")
    expected = None if expected_bundle is None else {
        "LiveWall.app": ("dir",),
        **{f"LiveWall.app/{path}": value for path, value in expected_bundle.items()},
    }
    try:
        raw, metadata = _opened_regular(archive, MAX_ARCHIVE)
        with raw, zipfile.ZipFile(raw) as zip_file:
            if proof is not None:
                raw.seek(0)
                require(metadata.st_size == proof.archive_size
                        and _hash_stream(raw, metadata.st_size, MAX_ARCHIVE) == proof.archive_sha256,
                        "archive changed after target identity verification")
            entries = zip_file.infolist()
            require(len(entries) <= MAX_ZIP_ENTRIES, "archive has too many members")
            require(sum(entry.file_size for entry in entries) <= MAX_EXPANDED_BYTES, "archive expanded size exceeds its limit")
            members, links, nodes = {}, {}, {}
            node_bytes = 0
            wanted = "LiveWall.app/Contents/Info.plist"
            info = None
            for entry in entries:
                require(entry.orig_filename == entry.filename and "\x00" not in entry.orig_filename and not (entry.flag_bits & 1), "unexpected or unsafe archive member")
                name = entry.filename[:-1] if entry.is_dir() else entry.filename
                parts = safe_parts(name)
                require(not any(part.casefold() == "__macosx" or part.startswith("._") for part in parts),
                        "production archive must not contain AppleDouble metadata")
                require(parts[0] == "LiveWall.app", "unexpected archive root")
                normalized = normalized_path(parts)
                exact = unicodedata.normalize("NFC", name)
                require(normalized not in members, "archive contains ambiguous duplicate member names")
                mode = (entry.external_attr >> 16) & 0xFFFF
                kind = stat.S_IFMT(mode)
                require(kind in (0, stat.S_IFREG, stat.S_IFDIR, stat.S_IFLNK), "archive contains a special file")
                require(not mode & (stat.S_ISUID | stat.S_ISGID | stat.S_ISVTX), "archive contains unexpected special permission bits")
                require(entry.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED), "unsupported archive compression")
                is_link = kind == stat.S_IFLNK
                require((not entry.is_dir() or (kind in (0, stat.S_IFDIR) and entry.file_size == 0))
                        and (kind != stat.S_IFDIR or entry.is_dir()), "inconsistent archive directory metadata")
                require(len(parts) > 1 or entry.is_dir(), "archive root is not a directory")
                require(not is_link or (not entry.is_dir() and 0 < entry.file_size <= MAX_LINK_TARGET), "unexpected symbolic link")
                member_type = "link" if is_link else "dir" if entry.is_dir() else "file"
                members[normalized] = member_type
                # Bound implicit directory expansion, and never allow differing
                # case or normalization spellings at any shared path prefix.
                for i in range(1, len(parts) + 1):
                    prefix = bounded_path(parts[:i])
                    node = normalized_path(parts[:i])
                    if node not in nodes:
                        node_bytes += len(node.encode("utf-8")) + len(prefix.encode("utf-8"))
                        require(len(nodes) < MAX_PREFIX_NODES and node_bytes <= MAX_PREFIX_BYTES,
                                "archive path prefix inventory exceeds its limit")
                        nodes[node] = prefix
                    else:
                        require(nodes[node] == prefix, "archive contains ambiguous ancestor spelling")
                    if expected is not None and i < len(parts):
                        require(expected.get(unicodedata.normalize("NFC", prefix)) == ("dir",),
                                "archive directory differs from the verified application")
                if expected is not None:
                    verified = expected.get(exact)
                    require(verified is not None and verified[0] == member_type,
                            "archive member differs from the verified application")
                    if member_type == "file":
                        require(verified[1:3] == (mode & 0o111, entry.file_size),
                                "archive file size or executable mode differs from the verified application")
                # ZipFile.open verifies the local file name and flags against
                # its central-directory entry, including overlap detection.
                with zip_file.open(entry) as file:
                    if is_link:
                        target = file.read(MAX_LINK_TARGET + 1).decode("utf-8")
                        target_parts = safe_parts(target)
                        links[normalized] = normalized_path(parts[:-1] + target_parts)
                        if expected is not None:
                            require(verified == ("link", target),
                                    "archive symbolic link differs from the verified application")
                    elif name == wanted:
                        require(not entry.is_dir() and kind in (0, stat.S_IFREG) and 0 < entry.file_size <= MAX_PLIST, "invalid archived Info.plist")
                        info = file.read(MAX_PLIST + 1)
                        if expected is not None:
                            require(len(info) == entry.file_size and verified[3] == hashlib.sha256(info).hexdigest(),
                                    "archive file differs from the verified application")
                    elif expected is not None:
                        if entry.is_dir() or entry.file_size == 0:
                            require(not file.read(1), "unexpected contents in empty archive member")
                            digest = hashlib.sha256(b"").hexdigest()
                        else:
                            digest = _hash_stream(file, entry.file_size, MAX_EXPANDED_BYTES)
                        if not entry.is_dir():
                            require(verified[3] == digest, "archive file differs from the verified application")
            for name in members:
                parts = name.split("/")
                require(all(members.get("/".join(parts[:i]), "dir") == "dir" for i in range(1, len(parts))),
                        "archive contains a member beneath a non-directory or symbolic link")
            # Resolve in-bundle links as a graph, including symlinked ancestor
            # paths such as Sparkle.framework/Versions/Current. Every target
            # is relative with no parent components and must resolve inside
            # the bundle to an actual member or implicit directory.
            for target in links.values():
                require(target.startswith("livewall.app/"), "symbolic link escapes the application")
                for _ in range(MAX_LINK_HOPS):
                    parts = target.split("/")
                    for i in range(1, len(parts) + 1):
                        prefix = "/".join(parts[:i])
                        if prefix in links:
                            target = bounded_path(safe_parts(links[prefix]) + parts[i:])
                            break
                    else:
                        require(target in nodes, "archive contains a dangling symbolic link")
                        break
                else:
                    raise Refused("archive contains a cyclic or excessively deep symbolic link")
            require(info is not None, "release ZIP is missing bundled Info.plist")
            if expected is not None:
                require({unicodedata.normalize("NFC", path) for path in nodes.values()} == set(expected),
                        "archive inventory differs from the verified application")
            _unchanged(archive, raw, metadata)
            return info
    except (KeyError, zipfile.BadZipFile, RuntimeError, UnicodeError) as error:
        raise Refused("invalid release ZIP or unsafe symbolic link") from error


def exact_extracted_root(app):
    app = app.absolute()
    parent = app.parent
    require(app.name == "LiveWall.app" and parent.is_dir() and not parent.is_symlink()
            and parent.resolve(strict=True) == parent and app.resolve(strict=True) == app,
            "release extraction root is not canonical")
    with os.scandir(parent) as entries:
        found = next(entries, None)
        require(found is not None and found.name == "LiveWall.app"
                and found.is_dir(follow_symlinks=False) and next(entries, None) is None,
                "release extraction root must contain only the real application")


def verify_exact_zip_payload(archive, app, *, proof=None, extracted=False):
    """Full raw member proof for the producer and no-secret validator only."""
    require(app.name == "LiveWall.app" and app.is_dir() and not app.is_symlink(),
            "expected the production LiveWall application bundle")
    if extracted:
        exact_extracted_root(app)
    expected = bundle_manifest(app)
    validate_zip(archive, expected_bundle=expected, proof=proof)
    require(bundle_manifest(app) == expected, "verified application changed during ZIP inventory comparison")
    if extracted:
        exact_extracted_root(app)


def app_info(app, archive, tag):
    require(app.name == "LiveWall.app" and app.is_dir() and not app.is_symlink(), "expected LiveWall.app")
    require(archive.name == ARCHIVE_NAME and regular(archive), "expected the release ZIP named LiveWall-macOS.zip")
    length = archive.stat().st_size
    require(0 < length <= MAX_ARCHIVE, "invalid archive size")
    require(tag.startswith("v"), "release tag must start with v")
    short = tag[1:]
    current_version = version(short)
    raw = bounded_read(app / "Contents/Info.plist", MAX_PLIST)
    try:
        info = plistlib.loads(raw)
    except (ValueError, plistlib.InvalidFileException, TypeError) as error:
        raise Refused("invalid application Info.plist") from error
    require(isinstance(info, dict) and info.get("CFBundleIdentifier") == BUNDLE_ID and info.get("CFBundleExecutable") == "LiveWall",
            "application bundle identity does not match LiveWall")
    require(info.get("CFBundleShortVersionString") == short, "release tag does not match CFBundleShortVersionString")
    build = build_number(info.get("CFBundleVersion"))
    minimum = info.get("LSMinimumSystemVersion")
    require(isinstance(minimum, str) and re.fullmatch(r"[1-9][0-9]{0,2}\.[0-9]{1,3}(?:\.[0-9]{1,3})?", minimum)
            and tuple(int(part) for part in minimum.split(".")) >= (15, 0), "invalid minimum system version")
    require(info.get("SUFeedURL") == FEED, "missing or unexpected signed update feed URL")
    public = info.get("SUPublicEDKey")
    canonical_base64(public, 32)
    for key, expected in SECURITY.items():
        require(info.get(key) is expected, f"required security policy is missing: {key}")
    expiry = info.get("SUSignedFeedFailureExpirationInterval")
    require(type(expiry) is int and expiry == 0, "signed feed validation failures must never expire")
    # Also validate the archive again at signing time. The protected release
    # job uses the same preflight before it extracts the local artifact.
    require(validate_zip(archive) == raw, "release ZIP metadata does not match the validated app")
    return short, current_version, build, minimum, public, length


def run_tool(args, seed, label):
    # The caller always supplies the key over stdin. Discard stderr even on
    # failures: never echo a signing tool's diagnostics or secret input.
    result = subprocess.run(args, input=seed, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=180, check=False)
    require(result.returncode == 0, f"{label} failed; nothing was published")
    return result.stdout.strip()


def exact_prior_field(parent, local):
    """The protected publisher accepts only the generated direct prior fields."""
    name = f"{{{SPARKLE_NS}}}{local}"
    fields = [node for node in parent.iter()
              if isinstance(node.tag, str) and node.tag.rsplit("}", 1)[-1] == local]
    require(len(fields) == 1 and fields[0] in parent and fields[0].tag == name
            and not fields[0].attrib and not len(fields[0])
            and not any(attr.rsplit("}", 1)[-1] == local for node in parent.iter() for attr in node.attrib),
            "ambiguous previous signed appcast identity field")
    return fields[0].text


def previous_appcast(path, signer, seed, current_version, current_build, *,
                     expected_sha256=None, expected_prior=None):
    require((expected_sha256 is None) == (expected_prior is None),
            "pinned prior digest and release identity must be supplied together")
    path = pathlib.Path(path)
    file, metadata = _opened_regular(path, MAX_XML)
    with file:
        raw = file.read(MAX_XML + 1)
        require(len(raw) == metadata.st_size, "previous signed appcast changed during read")
        _unchanged(path, file, metadata)
        if expected_sha256 is not None:
            require(hashlib.sha256(raw).hexdigest() == validate_archive_hash(expected_sha256),
                    "previous signed appcast differs from pinned release asset")
        run_tool([str(signer), "--verify", "--ed-key-file", "-", str(path)], seed, "previous signed appcast verification")
        # Hold the regular unaliased file and recheck both its bytes and identity
        # across official verification. The signer opens a separate path; this
        # is deliberately not a same-UID ABA or signer-FD identity guarantee.
        # Positional OS read avoids replaying any Python buffered bytes.
        require(os.pread(file.fileno(), MAX_XML + 1, 0) == raw,
                "previous signed appcast changed during verification")
        _unchanged(path, file, metadata)
    require(b"<!DOCTYPE" not in raw and b"<!ENTITY" not in raw, "unexpected previous appcast XML declaration")
    try:
        root = ET.fromstring(raw)
    except ET.ParseError as error:
        raise Refused("malformed previous signed appcast") from error
    channel = root.find("channel")
    require(root.tag == "rss" and channel is not None and channel.findtext(f"{{{SPARKLE_NS}}}bundleIdentifier") == BUNDLE_ID,
            "previous feed targets a different application")
    items = channel.findall("item")
    require(bool(items), "previous signed feed has no releases")
    # Explicit prior-feed migration only: authentic historic feeds may
    # uniformly omit identity fields or carry the older exact target pair.
    # Partial, mixed, duplicate or wrong-namespace fields are always refused.
    validate_appcast_target_fields(root, allow_legacy=True, archive_policy="optional")
    if expected_prior is not None:
        # Official releases generated by this publisher contain a single item.
        # Do not let a valid but older signed feed stand in for the pinned
        # previous release, or choose among ambiguous duplicate identities.
        all_items = [node for node in root.iter()
                     if isinstance(node.tag, str) and node.tag.rsplit("}", 1)[-1] == "item"]
        require(len(items) == 1 and len(all_items) == 1 and all_items[0] is items[0]
                and exact_prior_field(channel, "bundleIdentifier") == BUNDLE_ID,
                "ambiguous previous signed appcast release item")
        prior = (exact_prior_field(items[0], "shortVersionString"),
                 build_number(exact_prior_field(items[0], "version")))
        require(prior == expected_prior, "signed prior feed does not match pinned previous release")
    for item in items:
        old_build = build_number(item.findtext(f"{{{SPARKLE_NS}}}version"))
        old_version = version(item.findtext(f"{{{SPARKLE_NS}}}shortVersionString"))
        require(old_build < current_build and old_version < current_version, "new release must advance both signed feed versions")


def make_xml(path, tag, short, build, minimum, signature, proof):
    target = {**validate_target_hashes(proof.fields),
              ARCHIVE_FIELD: validate_archive_hash(proof.archive_sha256)}
    length = proof.archive_size
    ET.register_namespace("sparkle", SPARKLE_NS)
    ET.register_namespace("livewall", LIVEWALL_NS)
    def sparkle(name):
        return f"{{{SPARKLE_NS}}}{name}"
    root = ET.Element("rss", {"version": "2.0"})
    channel = ET.SubElement(root, "channel")
    ET.SubElement(channel, "title").text = "LiveWall Updates"
    ET.SubElement(channel, "link").text = f"{REPO}/releases"
    ET.SubElement(channel, "description").text = "Signed stable LiveWall releases"
    ET.SubElement(channel, "language").text = "en"
    ET.SubElement(channel, sparkle("bundleIdentifier")).text = BUNDLE_ID
    item = ET.SubElement(channel, "item")
    ET.SubElement(item, "title").text = f"LiveWall {short}"
    ET.SubElement(item, "link").text = f"{REPO}/releases/tag/{tag}"
    ET.SubElement(item, "description", {sparkle("format"): "plain-text"}).text = f"LiveWall {short}. Full release notes are available on the release page."
    ET.SubElement(item, "pubDate").text = email.utils.format_datetime(datetime.datetime.now(datetime.timezone.utc), usegmt=True)
    ET.SubElement(item, sparkle("version")).text = str(build)
    ET.SubElement(item, sparkle("shortVersionString")).text = short
    ET.SubElement(item, sparkle("minimumSystemVersion")).text = minimum
    ET.SubElement(item, sparkle("hardwareRequirements")).text = "arm64"
    for field, value in target.items():
        ET.SubElement(item, f"{{{LIVEWALL_NS}}}{field}").text = value
    ET.SubElement(item, "enclosure", {"url": f"{REPO}/releases/download/{tag}/{ARCHIVE_NAME}",
                                      sparkle("edSignature"): signature, "length": str(length), "type": "application/octet-stream"})
    tree = ET.ElementTree(root)
    ET.indent(tree, space="  ")
    tree.write(path, encoding="UTF-8", xml_declaration=True)


def sign_verified_archive(signer, archive, proof, seed):
    """Sign the verified archive and recheck the same byte commitment at each boundary."""
    verify_archive_unchanged(archive, proof)
    signature = run_tool([str(signer), "--ed-key-file", "-", "-p", str(archive)], seed, "archive signing").decode("ascii")
    canonical_base64(signature, 64)
    verify_archive_unchanged(archive, proof)
    run_tool([str(signer), "--verify", "--ed-key-file", "-", str(archive), signature], seed, "archive verification")
    verify_archive_unchanged(archive, proof)
    return signature


def check_signing_output(args):
    require(args.output is not None and args.sign_tool is not None and args.output.suffix == ".xml"
            and args.output.parent.is_dir() and not os.path.lexists(args.output),
            "signing requires pinned tool and fresh XML output")
    verify_signer(args.sign_tool)


def publisher_context(args):
    return publisher.checked_context({
        "repository": publisher.REPOSITORY, "sourceCommit": args.source_commit,
        "runID": args.run_id, "runAttempt": args.run_attempt, "tag": args.tag,
        "build": args.expected_build, "publicKey": args.expected_public_key,
    })


def check_production_prior(args, current_version, build):
    require(isinstance(args.previous_version, str) and args.previous_tag == "v" + args.previous_version
            and isinstance(args.previous_commit, str) and re.fullmatch(r"[0-9a-f]{40}", args.previous_commit)
            and any(c != "0" for c in args.previous_commit)
            and 0 < args.previous_build < build and version(args.previous_version) < current_version,
            "invalid pinned prior release identity")
    if args.previous_appcast is None:
        require((args.previous_tag, args.previous_commit, args.previous_build) == BOOTSTRAP_PRIOR
                and args.previous_asset_id is None and args.previous_appcast_sha256 is None,
                "missing signed prior feed is allowed only for the known bootstrap release")
    else:
        publisher.artifact_id(args.previous_asset_id)
        require(hashlib.sha256(_proof_bytes(args.previous_appcast, MAX_XML)).hexdigest()
                == validate_archive_hash(args.previous_appcast_sha256),
                "previous signed appcast differs from pinned release asset")


def create_publisher_receipt(args):
    context = publisher_context(args)
    publisher.checked_refs(args.artifact_ref)
    candidate = publisher.exact_file_inventory(args.candidate_dir, publisher.FILE_LIMITS)
    archive, dmg = candidate / publisher.ARCHIVE, candidate / publisher.DMG
    short, _, build, minimum, public, length = app_info(args.app, archive, args.tag)
    require(short == args.tag[1:] and str(build) == context["build"] and public == context["publicKey"],
            "validator app identity differs from trusted workflow context")
    proof = compute_target_digest(args.app, archive, BUNDLE_ID, "LiveWall", str(build))
    require(proof.archive_size == length, "target archive length changed")
    verify_production_package_layout(args.app, args.official_framework, args.source_root)
    verify_exact_zip_payload(archive, args.app, proof=proof, extracted=True)
    dmg_sha = verify_manual_install_dmg(dmg, args.app, archive, BUNDLE_ID, "LiveWall", str(build), proof)
    return publisher.create_publisher_proof(candidate, args.create_publisher_proof, context, args.artifact_ref,
                                            proof, dmg_sha, minimum)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=pathlib.Path)
    parser.add_argument("--archive", type=pathlib.Path)
    parser.add_argument("--output", type=pathlib.Path)
    parser.add_argument("--tag")
    parser.add_argument("--sign-tool", type=pathlib.Path)
    parser.add_argument("--preflight-archive", type=pathlib.Path, help="Validate ZIP structure without signing, extracting or reading a key")
    parser.add_argument("--verify-built-zip", action="store_true", help="Compare every raw ZIP member to the locally built app without signing or extracting")
    parser.add_argument("--previous-build", type=int, default=0)
    parser.add_argument("--previous-version")
    parser.add_argument("--previous-appcast", type=pathlib.Path)
    parser.add_argument("--previous-tag")
    parser.add_argument("--previous-commit")
    parser.add_argument("--previous-asset-id")
    parser.add_argument("--previous-appcast-sha256")
    parser.add_argument("--create-publisher-proof", type=pathlib.Path)
    parser.add_argument("--publisher-proof", type=pathlib.Path)
    parser.add_argument("--expected-proof-sha256")
    parser.add_argument("--check-publisher-proof", action="store_true")
    parser.add_argument("--check-publisher-proof-all", action="store_true")
    parser.add_argument("--materialize-manual-proof", type=pathlib.Path)
    parser.add_argument("--candidate-dir", type=pathlib.Path)
    parser.add_argument("--official-framework", type=pathlib.Path)
    parser.add_argument("--source-root", type=pathlib.Path)
    parser.add_argument("--source-commit")
    parser.add_argument("--run-id")
    parser.add_argument("--run-attempt")
    parser.add_argument("--expected-build")
    parser.add_argument("--expected-public-key")
    parser.add_argument("--artifact-ref", nargs=3, action="append", default=[])
    args = parser.parse_args()
    new_prior = (args.previous_tag, args.previous_commit, args.previous_asset_id, args.previous_appcast_sha256)
    prior = (args.previous_version, args.previous_appcast, *new_prior)
    has_prior = any(value is not None for value in prior) or args.previous_build != 0
    new_proof = (args.create_publisher_proof, args.publisher_proof, args.expected_proof_sha256,
                 args.materialize_manual_proof, args.candidate_dir, args.official_framework, args.source_root,
                 args.source_commit, args.run_id, args.run_attempt, args.expected_build, args.expected_public_key)
    has_proof = (any(value is not None for value in new_proof) or bool(args.artifact_ref)
                 or args.check_publisher_proof or args.check_publisher_proof_all)
    if args.preflight_archive is not None:
        require(not args.verify_built_zip and not has_prior and not has_proof
                and all(value is None for value in (args.app, args.archive, args.output, args.tag, args.sign_tool)),
                "archive preflight cannot be combined with signing arguments")
        validate_zip(args.preflight_archive)
        print("Release ZIP structure preflight passed.")
        return
    if args.verify_built_zip:
        require(args.preflight_archive is None and not has_prior and not has_proof
                and all(value is None for value in (args.output, args.tag, args.sign_tool))
                and args.app is not None and args.archive is not None,
                "built ZIP verification cannot be combined with signing or proof arguments")
        verify_exact_zip_payload(args.archive, args.app)
        print("Verified exact metadata-free ZIP application inventory.")
        return
    if args.create_publisher_proof is not None:
        require(not has_prior and not args.check_publisher_proof and not args.check_publisher_proof_all
                and all(value is None for value in (args.archive, args.output, args.sign_tool, args.publisher_proof,
                                                     args.expected_proof_sha256, args.materialize_manual_proof))
                and all(value is not None for value in (args.app, args.candidate_dir, args.official_framework, args.source_root)),
                "publisher validation cannot be combined with signing or proof-consumer arguments")
        print(create_publisher_receipt(args))
        return
    if args.publisher_proof is not None:
        require(all(value is None for value in (args.app, args.archive, args.official_framework, args.source_root))
                and args.candidate_dir is not None and args.expected_proof_sha256 is not None
                and not (args.check_publisher_proof and args.check_publisher_proof_all)
                and (args.materialize_manual_proof is None or args.check_publisher_proof_all),
                "publisher proof mode cannot be combined with application or archive parsing")
        verified = publisher.verify_publisher_proof(
            args.publisher_proof, args.expected_proof_sha256, publisher_context(args),
            args.artifact_ref, args.candidate_dir, all_files=args.check_publisher_proof_all)
        short = verified.context["tag"][1:]
        current_version, build = version(short), build_number(verified.context["build"])
        minimum, public, proof = verified.minimum, verified.context["publicKey"], verified.target
        args.archive = args.candidate_dir / ARCHIVE_NAME
        if args.check_publisher_proof or args.check_publisher_proof_all:
            require(args.output is None and (not args.check_publisher_proof_all or
                    (args.sign_tool is None and not has_prior)), "proof check cannot sign or publish")
            if args.sign_tool is not None:
                verify_signer(args.sign_tool)
            if has_prior:
                check_production_prior(args, current_version, build)
            if args.materialize_manual_proof is not None:
                publisher.fresh_write(args.materialize_manual_proof, publisher.canonical_json(verified.manual_proof))
            print("Verified trusted publisher proof and exact raw release bytes.")
            return
        check_production_prior(args, current_version, build)
        check_signing_output(args)
    else:
        require(not has_proof and all(value is None for value in new_prior)
                and all(value is not None for value in (args.app, args.archive, args.output, args.tag, args.sign_tool)),
                "signing requires a validated publisher proof or the direct fixture arguments")
        check_signing_output(args)
        short, current_version, build, minimum, public, length = app_info(args.app, args.archive, args.tag)
        require(0 <= args.previous_build < build, "new release build number must increase")
        if args.previous_version is not None:
            require(version(args.previous_version) < current_version, "new release marketing version must increase")
        # Direct signing is retained for isolated fixtures; protected CI uses
        # only the validator proof above, never the application/ZIP parser.
        proof = compute_target_digest(args.app, args.archive, BUNDLE_ID, "LiveWall", str(build))
        require(proof.archive_size == length, "target archive length changed")
    raw_seed = sys.stdin.buffer.read(4097)
    require(0 < len(raw_seed) <= 4096, "missing or oversized private signing key on stdin")
    try:
        key = raw_seed.decode("ascii").rstrip("\r\n")
    except UnicodeError as error:
        raise Refused("malformed private signing key") from error
    canonical_base64(key, 32)
    seed = key.encode("ascii")
    derived = run_tool(["/usr/bin/swift", str(pathlib.Path(__file__).with_name("sparkle-public-key.swift"))], seed, "public key derivation")
    require(derived == public.encode("ascii"), "private signing key does not match the public key in LiveWall.app")
    if args.previous_appcast is not None:
        previous_appcast(args.previous_appcast, args.sign_tool, seed, current_version, build,
                         expected_sha256=args.previous_appcast_sha256,
                         expected_prior=(args.previous_version, args.previous_build)
                         if args.publisher_proof is not None else None)
    signature = sign_verified_archive(args.sign_tool, args.archive, proof, seed)
    with tempfile.TemporaryDirectory(prefix=".livewall-appcast-", dir=args.output.parent) as temp:
        path = pathlib.Path(temp) / "appcast.xml"
        make_xml(path, args.tag, short, build, minimum, signature, proof)
        run_tool([str(args.sign_tool), "--ed-key-file", "-", str(path)], seed, "appcast signing")
        run_tool([str(args.sign_tool), "--verify", "--ed-key-file", "-", str(path)], seed, "appcast verification")
        require(path.stat().st_size <= MAX_XML, "signed appcast exceeds its size limit")
        try:
            signed = ET.fromstring(bounded_read(path, MAX_XML))
        except ET.ParseError as error:
            raise Refused("signed appcast XML could not be verified") from error
        validate_publisher_appcast(signed, proof.fields, proof.archive_sha256, proof.archive_size,
                                   expected_signature=signature)
        verify_archive_unchanged(args.archive, proof)
        # Atomic no-overwrite publication of the verified feed from scratch.
        os.link(path, args.output)
    print(f"Signed and verified appcast for {args.tag} (build {build}).")


if __name__ == "__main__":
    try:
        main()
    except (Refused, TargetDigestError) as error:
        print(f"Sparkle appcast refused: {error}", file=sys.stderr)
        sys.exit(1)
    except (OSError, ValueError, UnicodeError, subprocess.SubprocessError):
        print("Sparkle appcast refused: signing input or tool failed; nothing was published.", file=sys.stderr)
        sys.exit(1)
