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
    validate_appcast_target_fields, validate_archive_hash, validate_publisher_appcast,
    validate_target_hashes, verify_archive_unchanged,
)

BUNDLE_ID = "io.github.belhetile.livewall"
REPO = "https://github.com/BelHetile/LiveWall"
FEED = f"{REPO}/releases/latest/download/appcast.xml"
ARCHIVE_NAME = "LiveWall-macOS.zip"
SPARKLE_NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
SIGN_TOOL_SHA256 = "43c249771bafc3aa581228abae00731a012d324691b8292860896635050be76b"
MAX_XML = 2 * 1024 * 1024
MAX_PLIST = 1024 * 1024
MAX_ARCHIVE = 512 * 1024 * 1024
MAX_ZIP_ENTRIES = 20_000
MAX_EXPANDED_BYTES = 1024 * 1024 * 1024
MAX_LINK_TARGET = 4096
MAX_LINK_HOPS = 32
# Bound both normalized spelling and prefix expansion. Ordinary bundle paths
# (including Sparkle framework links and AppleDouble metadata) are much shorter.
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
    require(digest == SIGN_TOOL_SHA256, "sign_update does not match the pinned official Sparkle 2.11.1 executable")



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


def validate_zip(archive):
    """Validate the artifact before extracting on the protected signer runner.

    Sparkle's shipped relative links need no parent traversal. Reject symlink
    targets with '..', ambiguous paths, members beneath a symbolic link, link
    cycles/dangling links, special files, and unreasonable expanded sizes. Open
    every local header with zipfile to check its name against central metadata.
    Only the small metadata and symlink contents are decompressed here.
    """
    require(archive.name == ARCHIVE_NAME and regular(archive), "expected the release ZIP named LiveWall-macOS.zip")
    require(0 < archive.stat().st_size <= MAX_ARCHIVE, "invalid archive size")
    try:
        with zipfile.ZipFile(archive) as zip_file:
            entries = zip_file.infolist()
            require(len(entries) <= MAX_ZIP_ENTRIES, "archive has too many members")
            require(sum(entry.file_size for entry in entries) <= MAX_EXPANDED_BYTES, "archive expanded size exceeds its limit")
            members, links, nodes = {}, {}, set()
            node_bytes = 0
            wanted = "LiveWall.app/Contents/Info.plist"
            info = None
            for entry in entries:
                require(entry.orig_filename == entry.filename and "\x00" not in entry.orig_filename and not (entry.flag_bits & 1), "unexpected or unsafe archive member")
                name = entry.filename[:-1] if entry.is_dir() else entry.filename
                parts = safe_parts(name)
                require(parts[0] in ("LiveWall.app", "__MACOSX"), "unexpected archive root")
                normalized = normalized_path(parts)
                require(normalized not in members, "archive contains ambiguous duplicate member names")
                mode = (entry.external_attr >> 16) & 0xFFFF
                kind = stat.S_IFMT(mode)
                require(kind in (0, stat.S_IFREG, stat.S_IFDIR, stat.S_IFLNK), "archive contains a special file")
                require(entry.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED), "unsupported archive compression")
                is_link = kind == stat.S_IFLNK
                require((not entry.is_dir() or (kind in (0, stat.S_IFDIR) and entry.file_size == 0))
                        and (kind != stat.S_IFDIR or entry.is_dir()), "inconsistent archive directory metadata")
                require(len(parts) > 1 or entry.is_dir(), "archive root is not a directory")
                require(not is_link or (parts[0] == "LiveWall.app" and not entry.is_dir() and 0 < entry.file_size <= MAX_LINK_TARGET), "unexpected symbolic link")
                members[normalized] = "link" if is_link else "dir" if entry.is_dir() else "file"
                # Avoid quadratic prefix-string amplification from arbitrarily
                # deep names or large numbers of unique implicit directories.
                for i in range(1, len(parts) + 1):
                    node = normalized_path(parts[:i])
                    if node not in nodes:
                        node_bytes += len(node.encode("utf-8"))
                        require(len(nodes) < MAX_PREFIX_NODES and node_bytes <= MAX_PREFIX_BYTES,
                                "archive path prefix inventory exceeds its limit")
                        nodes.add(node)
                # ZipFile.open verifies the local file name and flags against
                # its central-directory entry, including overlap detection.
                with zip_file.open(entry) as file:
                    if is_link:
                        target = file.read(MAX_LINK_TARGET + 1).decode("utf-8")
                        target_parts = safe_parts(target)
                        links[normalized] = normalized_path(parts[:-1] + target_parts)
                    elif name == wanted:
                        require(not entry.is_dir() and kind in (0, stat.S_IFREG) and 0 < entry.file_size <= MAX_PLIST, "invalid archived Info.plist")
                        info = file.read(MAX_PLIST + 1)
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
            return info
    except (KeyError, zipfile.BadZipFile, RuntimeError, UnicodeError) as error:
        raise Refused("invalid release ZIP or unsafe symbolic link") from error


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


def previous_appcast(path, signer, seed, current_version, current_build):
    raw = bounded_read(path, MAX_XML)
    run_tool([str(signer), "--verify", "--ed-key-file", "-", str(path)], seed, "previous signed appcast verification")
    # Refuse changed snapshots across official verification. This comparison
    # does not prove which inode was opened by the external signing tool.
    require(bounded_read(path, MAX_XML) == raw, "previous signed appcast changed during verification")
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=pathlib.Path)
    parser.add_argument("--archive", type=pathlib.Path)
    parser.add_argument("--output", type=pathlib.Path)
    parser.add_argument("--tag")
    parser.add_argument("--sign-tool", type=pathlib.Path)
    parser.add_argument("--preflight-archive", type=pathlib.Path, help="Validate ZIP structure without signing, extracting or reading a key")
    parser.add_argument("--previous-build", type=int, default=0)
    parser.add_argument("--previous-version")
    parser.add_argument("--previous-appcast", type=pathlib.Path)
    args = parser.parse_args()
    if args.preflight_archive is not None:
        require(all(value is None for value in (args.app, args.archive, args.output, args.tag, args.sign_tool, args.previous_version, args.previous_appcast)) and args.previous_build == 0,
                "archive preflight cannot be combined with signing arguments")
        validate_zip(args.preflight_archive)
        print("Release ZIP structure preflight passed.")
        return
    require(all(value is not None for value in (args.app, args.archive, args.output, args.tag, args.sign_tool)), "signing requires app, archive, output, tag and pinned sign-tool")
    require(args.output.suffix == ".xml" and args.output.parent.is_dir() and not os.path.lexists(args.output),
            "output must be a fresh XML path in an existing directory")
    verify_signer(args.sign_tool)
    short, current_version, build, minimum, public, length = app_info(args.app, args.archive, args.tag)
    require(0 <= args.previous_build < build, "new release build number must increase")
    if args.previous_version is not None:
        require(version(args.previous_version) < current_version, "new release marketing version must increase")
    # Reverify the strict actual target and exact matching archive bytes before
    # accessing a signing input. The caller cannot supply target digest strings.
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
        previous_appcast(args.previous_appcast, args.sign_tool, seed, current_version, build)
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
