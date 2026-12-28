#!/usr/bin/env python3
"""Compute and validate the signed appcast's exact target identity.

This module never reads a signing seed. The digest is obtained from a strictly
verified, single-arm64 signed application and the exact ZIP's matching main
executable and plist, not from caller-supplied digest strings. The CLI exists
for the isolated staging signer; the production appcast uses the same helper.
"""

import argparse
import hashlib
import json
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
from dataclasses import dataclass

LIVEWALL_NS = "https://github.com/BelHetile/LiveWall/xml-namespaces/livewall"
TARGET_FIELDS = ("bundleCDHash", "executableSHA256")
MAX_ARCHIVE = 512 * 1024 * 1024
MAX_EXECUTABLE = 512 * 1024 * 1024
MAX_PLIST = 1024 * 1024
MAX_ZIP_ENTRIES = 20_000
MAX_EXPANDED_BYTES = 1024 * 1024 * 1024
MAX_BUNDLE_ENTRIES = 20_000
MAX_BUNDLE_BYTES = MAX_EXPANDED_BYTES
MAX_XML = 2 * 1024 * 1024
CHUNK = 1024 * 1024


class TargetDigestError(ValueError):
    """Fixed diagnostic only; do not propagate tool output, paths or payloads."""


def require(condition, message):
    if not condition:
        raise TargetDigestError(message)


def validate_target_hashes(values):
    require(isinstance(values, dict) and set(values) == set(TARGET_FIELDS),
            "expected the exact paired target identity fields")
    for field, length in zip(TARGET_FIELDS, (40, 64)):
        value = values[field]
        require(isinstance(value, str) and re.fullmatch(r"[0-9a-f]{%d}" % length, value)
                and any(character != "0" for character in value),
                "malformed target identity hash")
    return {field: values[field] for field in TARGET_FIELDS}


def _target_node(node):
    if not isinstance(node.tag, str):
        return False
    return node.tag.startswith("{" + LIVEWALL_NS + "}") or node.tag.rsplit("}", 1)[-1] in TARGET_FIELDS


def parse_target_fields(item, *, allow_legacy=False):
    """Return one exact pair; legacy absence is permitted only explicitly."""
    values = {}
    children = list(item)
    for node in item.iter():
        if not _target_node(node):
            continue
        name = node.tag.rsplit("}", 1)[-1]
        require(node in children and name in TARGET_FIELDS
                and node.tag == f"{{{LIVEWALL_NS}}}{name}"
                and not node.attrib and len(node) == 0 and name not in values,
                "unexpected, misplaced or duplicate target identity field")
        values[name] = node.text
    if not values and allow_legacy:
        return None
    return validate_target_hashes(values)


def validate_appcast_target_fields(root, *, allow_legacy=False):
    """Verify placement of the reserved namespace and all target identities."""
    channels = root.findall("channel")
    require(root.tag == "rss" and len(channels) == 1, "invalid target appcast channel")
    items = channels[0].findall("item")
    require(bool(items), "target appcast has no release items")
    allowed = {node for item in items for node in item if _target_node(node)}
    require(all(node in allowed for node in root.iter() if _target_node(node)),
            "misplaced target identity field")
    values = [parse_target_fields(item, allow_legacy=allow_legacy) for item in items]
    # The migration policy is an entirely legacy signed feed, not mixed or
    # partial target proofs. Unrelated RSS/Sparkle extension fields are fine.
    require(all(value is None for value in values) or all(value is not None for value in values),
            "mixed legacy and identity-bearing appcast items")
    return values


def _stamp(metadata):
    return (metadata.st_dev, metadata.st_ino, metadata.st_mode, metadata.st_nlink,
            metadata.st_size, metadata.st_mtime_ns, metadata.st_ctime_ns)


def _opened_regular(path, limit):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        metadata = os.fstat(fd)
        require(stat.S_ISREG(metadata.st_mode) and metadata.st_nlink == 1
                and 0 < metadata.st_size <= limit,
                "expected a bounded, regular, unaliased target file")
        require(_stamp(os.lstat(path)) == _stamp(metadata), "target file identity changed")
        return os.fdopen(fd, "rb"), metadata
    except BaseException:
        os.close(fd)
        raise


def _unchanged(path, file, metadata):
    require(_stamp(os.fstat(file.fileno())) == _stamp(metadata)
            and _stamp(os.lstat(path)) == _stamp(metadata),
            "target file changed during verification")


def _hash_stream(file, size, limit):
    require(0 < size <= limit, "target file size exceeds its limit")
    digest = hashlib.sha256()
    remaining = size
    while remaining:
        block = file.read(min(CHUNK, remaining))
        require(bool(block), "target file truncated during verification")
        digest.update(block)
        remaining -= len(block)
    require(not file.read(1), "target file grew during verification")
    return digest.hexdigest()


def _read_plist(path):
    file, metadata = _opened_regular(path, MAX_PLIST)
    with file:
        raw = file.read(MAX_PLIST + 1)
        require(len(raw) == metadata.st_size, "target plist size changed")
        _unchanged(path, file, metadata)
    try:
        return raw, plistlib.loads(raw), _stamp(metadata)
    except (ValueError, TypeError, plistlib.InvalidFileException) as error:
        raise TargetDigestError("invalid target application plist") from error


def _canonical_bundle_files(app, executable):
    require(app.name.endswith(".app") and app.is_dir() and not app.is_symlink(),
            "expected a real target application bundle")
    canonical = app.resolve(strict=True)
    for relative in (pathlib.Path("Contents"), pathlib.Path("Contents/MacOS")):
        path = canonical / relative
        require(path.is_dir() and not path.is_symlink() and path.resolve(strict=True) == path,
                "target application directory is not canonical")
    plist = canonical / "Contents" / "Info.plist"
    binary = canonical / "Contents" / "MacOS" / executable
    require(plist.resolve(strict=True) == plist and binary.resolve(strict=True) == binary,
            "target executable or plist is an alias")
    return canonical, plist, binary


def _tool(args, reason, capture=False):
    result = subprocess.run(args, stdout=subprocess.PIPE if capture else subprocess.DEVNULL,
                            stderr=subprocess.PIPE if capture else subprocess.DEVNULL,
                            timeout=120, check=False)
    require(result.returncode == 0, reason)
    if capture:
        return (result.stdout + result.stderr).decode("utf-8", errors="strict")
    return ""


def _verified_cdhash(app, binary, bundle_id):
    require(_tool(["/usr/bin/lipo", "-archs", str(binary)], "target architecture verification failed",
                  capture=True).strip() == "arm64", "target executable must be single-architecture arm64")
    _tool(["/usr/bin/codesign", "--verify", "--deep", "--strict", "--all-architectures", str(app)],
          "target application strict code-signature verification failed")
    display = _tool(["/usr/bin/codesign", "-d", "--arch", "arm64", "--verbose=4", str(app)],
                    "target signing identity unavailable", capture=True)
    hashes = re.findall(r"^CDHash=([^\r\n]+)$", display, flags=re.MULTILINE)
    identifiers = re.findall(r"^Identifier=([^\r\n]+)$", display, flags=re.MULTILINE)
    executables = re.findall(r"^Executable=([^\r\n]+)$", display, flags=re.MULTILINE)
    require(len(hashes) == 1 and identifiers == [bundle_id] and len(executables) == 1
            and pathlib.Path(executables[0]).resolve(strict=True) == binary,
            "target code-signing identity does not match the application")
    return hashes[0]


def _normalized(name):
    return unicodedata.normalize("NFC", name).casefold()


def _verify_archived_files(file, app_name, executable, plist, binary_size, binary_sha):
    wanted_plist = f"{app_name}/Contents/Info.plist"
    wanted_binary = f"{app_name}/Contents/MacOS/{executable}"
    selected = {}
    prefixes = {_normalized(name) for name in (app_name, f"{app_name}/Contents", f"{app_name}/Contents/MacOS")}
    with zipfile.ZipFile(file) as archive:
        entries = archive.infolist()
        require(len(entries) <= MAX_ZIP_ENTRIES
                and sum(entry.file_size for entry in entries) <= MAX_EXPANDED_BYTES,
                "target archive inventory exceeds its limit")
        for entry in entries:
            name = entry.filename.rstrip("/")
            normal = _normalized(name)
            if normal in prefixes:
                kind = stat.S_IFMT(entry.external_attr >> 16)
                require(entry.is_dir() and kind in (0, stat.S_IFDIR),
                        "target archive parent is not a real directory")
            if normal not in (_normalized(wanted_plist), _normalized(wanted_binary)):
                continue
            require(name in (wanted_plist, wanted_binary) and name not in selected
                    and entry.orig_filename == entry.filename and not entry.is_dir()
                    and not entry.flag_bits & 1
                    and stat.S_IFMT(entry.external_attr >> 16) in (0, stat.S_IFREG)
                    and entry.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED),
                    "ambiguous or unsafe archived target file")
            selected[name] = entry
        require(set(selected) == {wanted_plist, wanted_binary},
                "archive is missing the exact target executable or plist")
        info = selected[wanted_plist]
        require(info.file_size == len(plist) <= MAX_PLIST, "archive target plist size mismatch")
        with archive.open(info) as member:
            require(member.read(MAX_PLIST + 1) == plist, "archive target plist differs from verified bundle")
        binary = selected[wanted_binary]
        require(binary.file_size == binary_size <= MAX_EXECUTABLE, "archive target executable size mismatch")
        with archive.open(binary) as member:
            require(_hash_stream(member, binary_size, MAX_EXECUTABLE) == binary_sha,
                    "archive target executable differs from verified bundle")


@dataclass(frozen=True)
class TargetProof:
    fields: dict
    archive_sha256: str
    archive_size: int

    def json_value(self):
        return {**self.fields, "archiveSHA256": self.archive_sha256}


def compute_target_digest(app, archive, bundle_id, executable, build):
    """Verify the signed bundle and exact archive; return a bound target proof."""
    app, archive = pathlib.Path(app), pathlib.Path(archive)
    require(isinstance(bundle_id, str) and len(bundle_id) <= 255
            and re.fullmatch(r"[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+", bundle_id)
            and isinstance(executable, str) and executable not in (".", "..")
            and re.fullmatch(r"[A-Za-z0-9_.-]{1,128}", executable)
            and isinstance(build, str) and re.fullmatch(r"[1-9][0-9]{0,17}", build),
            "invalid expected target bundle identity")
    try:
        canonical, plist_path, binary = _canonical_bundle_files(app, executable)
        plist, info, plist_stamp = _read_plist(plist_path)
        require(isinstance(info, dict) and info.get("CFBundleIdentifier") == bundle_id
                and info.get("CFBundleExecutable") == executable
                and info.get("CFBundleVersion") == build, "target application ID, build or executable mismatch")
        file, metadata = _opened_regular(binary, MAX_EXECUTABLE)
        with file:
            require(metadata.st_mode & stat.S_IXUSR, "target main executable is not executable")
            binary_sha = _hash_stream(file, metadata.st_size, MAX_EXECUTABLE)
            cdhash = _verified_cdhash(canonical, binary, bundle_id)
            _unchanged(binary, file, metadata)
        require(_stamp(os.lstat(plist_path)) == plist_stamp, "target plist changed during signature verification")
        fields = validate_target_hashes({"bundleCDHash": cdhash, "executableSHA256": binary_sha})
        file, archive_metadata = _opened_regular(archive, MAX_ARCHIVE)
        with file:
            archive_sha = _hash_stream(file, archive_metadata.st_size, MAX_ARCHIVE)
            file.seek(0)
            _verify_archived_files(file, canonical.name, executable, plist, metadata.st_size, binary_sha)
            _unchanged(archive, file, archive_metadata)
        require(_stamp(os.lstat(binary)) == _stamp(metadata) and _stamp(os.lstat(plist_path)) == plist_stamp,
                "target bundle changed during archive verification")
        return TargetProof(fields, archive_sha, archive_metadata.st_size)
    except TargetDigestError:
        raise
    except (OSError, RuntimeError, UnicodeError, zipfile.BadZipFile, subprocess.SubprocessError) as error:
        raise TargetDigestError("target bundle or archive verification failed") from error


def verify_archive_unchanged(archive, proof):
    """Compare exact bytes again after signing, not just archive length."""
    archive = pathlib.Path(archive)
    try:
        file, metadata = _opened_regular(archive, MAX_ARCHIVE)
        with file:
            require(metadata.st_size == proof.archive_size
                    and _hash_stream(file, metadata.st_size, MAX_ARCHIVE) == proof.archive_sha256,
                    "target archive changed after identity verification")
            _unchanged(archive, file, metadata)
    except TargetDigestError:
        raise
    except OSError as error:
        raise TargetDigestError("target archive verification failed") from error



def bundle_manifest(app):
    """Bounded no-follow tree proof for the ZIP/DMG manual-install bundle pair."""
    app = pathlib.Path(app)
    require(app.is_dir() and not app.is_symlink(), "manual-install bundle is not a real directory")
    canonical = app.resolve(strict=True)
    root_dev = canonical.lstat().st_dev
    result, total, pending = {}, 0, [canonical]
    while pending:
        parent = pending.pop()
        require(parent.resolve(strict=True) == parent and parent.is_dir() and not parent.is_symlink(),
                "manual-install bundle path is not canonical")
        with os.scandir(parent) as entries:
            for entry in entries:
                child = parent / entry.name
                relative = unicodedata.normalize("NFC", child.relative_to(canonical).as_posix())
                require(len(result) < MAX_BUNDLE_ENTRIES and len(relative.encode("utf-8")) <= 1024
                        and len(child.relative_to(canonical).parts) <= 32 and relative not in result,
                        "manual-install bundle inventory exceeds its limit")
                meta = entry.stat(follow_symlinks=False)
                require(meta.st_dev == root_dev, "manual-install bundle crosses a filesystem")
                if stat.S_ISLNK(meta.st_mode):
                    link = os.readlink(child)
                    require(not os.path.isabs(link) and child.resolve(strict=True).is_relative_to(canonical),
                            "manual-install bundle contains an escaping symbolic link")
                    result[relative] = ("link", link)
                elif stat.S_ISDIR(meta.st_mode):
                    result[relative] = ("dir",)
                    pending.append(child)
                elif stat.S_ISREG(meta.st_mode):
                    total += meta.st_size
                    require(total <= MAX_BUNDLE_BYTES, "manual-install bundle exceeds its byte limit")
                    # Code/resource seals bind contents; compare regular bytes and
                    # executable bits, not mount-dependent ownership metadata.
                    if meta.st_size == 0:
                        fd = os.open(child, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
                        with os.fdopen(fd, "rb") as file:
                            require(_stamp(os.fstat(file.fileno())) == _stamp(meta)
                                    and meta.st_nlink == 1 and not file.read(1),
                                    "manual-install bundle file changed")
                            _unchanged(child, file, meta)
                        digest = hashlib.sha256(b"").hexdigest()
                    else:
                        file, opened = _opened_regular(child, MAX_BUNDLE_BYTES)
                        with file:
                            require(_stamp(opened) == _stamp(meta), "manual-install bundle file changed")
                            digest = _hash_stream(file, meta.st_size, MAX_BUNDLE_BYTES)
                            _unchanged(child, file, meta)
                    result[relative] = ("file", meta.st_mode & 0o111, meta.st_size, digest)
                else:
                    raise TargetDigestError("manual-install bundle contains a special file")
    return result


def compare_manual_install_bundles(expected, mounted):
    # Both application signatures and the main executable proof are checked
    # separately. Require the exact complete bundle, including lwctl and every
    # framework file/symlink, rather than only the app's display version.
    expected, mounted = pathlib.Path(expected), pathlib.Path(mounted)
    for app in (expected, mounted):
        canonical, _, binary = _canonical_bundle_files(app, "lwctl")
        require(binary.is_file() and not binary.is_symlink(), "manual-install lwctl missing")
        require(_tool(["/usr/bin/lipo", "-archs", str(binary)], "manual-install lwctl architecture unavailable",
                      capture=True).strip() == "arm64", "manual-install lwctl must be arm64")
        framework = canonical / "Contents" / "Frameworks" / "Sparkle.framework"
        require(framework.is_dir() and not framework.is_symlink()
                and framework.resolve(strict=True) == framework,
                "manual-install Sparkle framework missing")
    require(bundle_manifest(expected) == bundle_manifest(mounted),
            "manual-install DMG application differs from the verified ZIP bundle")


def verify_manual_install_dmg(dmg, app, archive, bundle_id, executable, build, expected_proof):
    """Read-only mount and verify the actual DMG; never execute or install it."""
    dmg = pathlib.Path(dmg)
    scratch = pathlib.Path(tempfile.mkdtemp(prefix="livewall-dmg-verify-")).resolve(strict=True)
    mount = scratch / "mounted"
    mount.mkdir(mode=0o700)
    try:
        # Keep the exact regular image open; compare its bytes again after the
        # mount has been checked and detached. Fail closed if read-only status
        # or the specific mount cannot be proven.
        image, metadata = _opened_regular(dmg, MAX_ARCHIVE)
        with image:
            image_sha = _hash_stream(image, metadata.st_size, MAX_ARCHIVE)
            _unchanged(dmg, image, metadata)
            try:
                result = subprocess.run(
                    ["/usr/bin/hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen",
                     "-plist", "-mountpoint", str(mount), str(dmg.resolve(strict=True))],
                    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=180, check=False)
                require(result.returncode == 0 and len(result.stdout) <= MAX_PLIST,
                        "manual-install DMG could not be mounted read-only")
                info = plistlib.loads(result.stdout)
                require(isinstance(info, dict) and isinstance(info.get("system-entities"), list),
                        "manual-install DMG mount evidence unavailable")
                points = [entity.get("mount-point") for entity in info["system-entities"]
                          if isinstance(entity, dict) and "mount-point" in entity]
                require(points == [str(mount)] and os.path.ismount(mount)
                        and bool(os.statvfs(mount).f_flag & os.ST_RDONLY),
                        "manual-install DMG did not mount at the exact read-only location")
                mounted_app = mount / pathlib.Path(app).name
                actual = compute_target_digest(mounted_app, archive, bundle_id, executable, build)
                require(actual == expected_proof, "manual-install DMG target identity differs from ZIP")
                compare_manual_install_bundles(app, mounted_app)
            finally:
                # Do not recursively erase a possibly mounted filesystem or
                # force-detach anything. Only this unique mountpoint is ours.
                if os.path.ismount(mount):
                    result = subprocess.run(["/usr/bin/hdiutil", "detach", str(mount)],
                                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                            timeout=120, check=False)
                    require(result.returncode == 0 and not os.path.ismount(mount),
                            "manual-install DMG could not be detached safely")
            image.seek(0)
            require(_hash_stream(image, metadata.st_size, MAX_ARCHIVE) == image_sha,
                    "manual-install DMG changed during verification")
            _unchanged(dmg, image, metadata)
        return image_sha
    except TargetDigestError:
        raise
    except (OSError, RuntimeError, ValueError, UnicodeError, subprocess.SubprocessError) as error:
        raise TargetDigestError("manual-install DMG verification failed") from error
    finally:
        if not os.path.ismount(mount):
            # Leave any unexpected contents intact; no broad cleanup.
            try:
                mount.rmdir()
                scratch.rmdir()
            except OSError as error:
                raise TargetDigestError("manual-install verification scratch could not be retired safely") from error


def _proof_bytes(path, limit):
    file, metadata = _opened_regular(path, limit)
    with file:
        data = file.read(limit + 1)
        require(len(data) == metadata.st_size, "release proof input changed")
        _unchanged(path, file, metadata)
    return data


def verify_release_candidate(candidate):
    """Ensure draft upload is still tied to the verified signed ZIP/DMG/feed."""
    candidate = pathlib.Path(candidate)
    try:
        def unique(pairs):
            fields = {}
            for key, value in pairs:
                require(key not in fields, "duplicate manual-install proof field")
                fields[key] = value
            return fields

        proof = json.loads(_proof_bytes(candidate / "manual-install-proof.json", 4096), object_pairs_hook=unique)
        require(isinstance(proof, dict) and set(proof) == {*TARGET_FIELDS, "archiveSHA256", "dmgSHA256"},
                "manual-install proof schema mismatch")
        fields = validate_target_hashes({field: proof[field] for field in TARGET_FIELDS})
        for name in ("archiveSHA256", "dmgSHA256"):
            require(isinstance(proof[name], str) and re.fullmatch(r"[0-9a-f]{64}", proof[name]),
                    "manual-install artifact proof hash malformed")
        expected = (f'{proof["archiveSHA256"]}  LiveWall-macOS.zip\n'
                    f'{proof["dmgSHA256"]}  LiveWall.dmg\n').encode()
        require(_proof_bytes(candidate / "SHA256SUMS.txt", 4096) == expected,
                "release artifact manifest differs from verified manual-install proof")
        for filename, field in (("LiveWall-macOS.zip", "archiveSHA256"), ("LiveWall.dmg", "dmgSHA256")):
            path = candidate / filename
            file, metadata = _opened_regular(path, MAX_ARCHIVE)
            with file:
                require(_hash_stream(file, metadata.st_size, MAX_ARCHIVE) == proof[field],
                        "release artifact changed after manual-install verification")
                _unchanged(path, file, metadata)
        xml = _proof_bytes(candidate / "appcast.xml", MAX_XML)
        expected_feed = f"{hashlib.sha256(xml).hexdigest()}  appcast.xml\n".encode()
        require(_proof_bytes(candidate / "signed-appcast.sha256", 4096) == expected_feed,
                "signed appcast changed before publication")
        require(b"<!DOCTYPE" not in xml and b"<!ENTITY" not in xml,
                "unexpected signed appcast XML declaration")
        require(validate_appcast_target_fields(ET.fromstring(xml)) == [fields],
                "signed appcast target differs from verified manual-install proof")
    except TargetDigestError:
        raise
    except (OSError, RuntimeError, ValueError, ET.ParseError, UnicodeError) as error:
        raise TargetDigestError("release candidate proof verification failed") from error


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=pathlib.Path)
    parser.add_argument("--archive", type=pathlib.Path)
    parser.add_argument("--bundle-id")
    parser.add_argument("--executable")
    parser.add_argument("--build")
    parser.add_argument("--manual-install-dmg", type=pathlib.Path)
    parser.add_argument("--verify-release-candidate", type=pathlib.Path)
    args = parser.parse_args()
    identity = (args.app, args.archive, args.bundle_id, args.executable, args.build)
    if args.verify_release_candidate is not None:
        require(all(value is None for value in (*identity, args.manual_install_dmg)),
                "release candidate verification cannot be combined with target arguments")
        verify_release_candidate(args.verify_release_candidate)
        print("Verified exact manual-install ZIP/DMG and signed appcast before publication.")
        return
    require(all(value is not None for value in identity), "target verification requires bundle, archive and identity")
    proof = compute_target_digest(*identity)
    result = proof.json_value()
    if args.manual_install_dmg is not None:
        result["dmgSHA256"] = verify_manual_install_dmg(args.manual_install_dmg, *identity, proof)
    print(json.dumps(result, sort_keys=True, separators=(",", ":")))


if __name__ == "__main__":
    try:
        main()
    except TargetDigestError as error:
        print(f"Target digest refused: {error}", file=sys.stderr)
        sys.exit(1)
