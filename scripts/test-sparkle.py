#!/usr/bin/env python3
"""Offline Sparkle release and package fixtures. Never uses the installed app or Keychain."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import runpy
import shutil
import subprocess
import stat
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SPARKLE_VERSION = "2.11.1"
BUNDLE_ID = "io.github.belhetile.livewall"
FEED = "https://github.com/BelHetile/LiveWall/releases/latest/download/appcast.xml"
RELEASE_URL = "https://github.com/BelHetile/LiveWall/releases/download/"
NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
TARGET_NS = "https://github.com/BelHetile/LiveWall/xml-namespaces/livewall"
# PUBLIC RFC 8032 examples, not secrets. Never configure a production bundle with
# these public keys. Private fixture seeds are passed to sign_update via stdin only.
FIXTURE_SEEDS = (
    "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
    "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
)
FIXTURE_PUBLIC = (
    base64.b64encode(bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")).decode(),
    base64.b64encode(bytes.fromhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")).decode(),
)
POLICY = {
    "SUVerifyUpdateBeforeExtraction": True,
    "SURequireSignedFeed": True,
    "SURequireFeedBundleIdentifier": True,
    "SUEnableAutomaticChecks": False,
    "SUAutomaticallyUpdate": False,
    "SUAllowsAutomaticUpdates": False,
    "SUEnableSystemProfiling": False,
    "SUAllowsKeyRotationBeforeExtraction": False,
    "SUAllowsPackageUpdates": False,
    "SUEnableJavaScript": False,
    "SUSignedFeedFailureExpirationInterval": 0,
}


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def seed(index):
    return base64.b64encode(bytes.fromhex(FIXTURE_SEEDS[index])) + b"\n"


def run(label, args, data=None, success=True, timeout=180, expected_error=None):
    # The release workflow may have a signing step elsewhere. No production
    # private key is inherited or read by the test subprocesses.
    env = {
        key: value
        for key, value in os.environ.items()
        if not ("SPARKLE" in key.upper() and ("PRIVATE" in key.upper() or "SECRET" in key.upper()))
    }
    result = subprocess.run(
        [str(arg) for arg in args],
        input=data,
        capture_output=True,
        cwd=ROOT,
        env=env,
        timeout=timeout,
        check=False,
    )
    if (result.returncode == 0) != success:
        detail = result.stderr.decode(errors="replace")[-2000:]
        raise AssertionError(f"{label}: unexpected exit {result.returncode}: {detail}")
    if expected_error is not None:
        require(expected_error in result.stderr.decode(errors="replace"),
                f"{label}: refused for an unexpected reason")
    print(f"PASS: {label}")
    return result.stdout


def contained(parent, child):
    try:
        child.relative_to(parent)
        return True
    except ValueError:
        return False


def check_policy(plist):
    for key, expected in POLICY.items():
        value = plist.get(key)
        require(type(value) is type(expected) and value == expected, f"invalid/missing {key}")


def check_bundle(dist):
    app = ROOT / "build" / "LiveWall.app"
    # This script has no option to inspect or update the installed application.
    require(app.is_dir() and not app.is_symlink() and contained((ROOT / "build").resolve(), app.resolve()),
            "build a local LiveWall.app first; no installed app paths are accepted")
    run("exact production package allowlist and pinned framework contents",
        [sys.executable, ROOT / "scripts" / "sparkle_target_digest.py",
         "--verify-package-layout", app, "--official-framework", dist / "Sparkle.framework",
         "--source-root", ROOT])
    info = plistlib.loads((app / "Contents" / "Info.plist").read_bytes())
    require(info.get("CFBundleIdentifier") == BUNDLE_ID, "wrong application bundle ID")
    check_policy(info)
    key, feed = info.get("SUPublicEDKey"), info.get("SUFeedURL")
    if key is None:
        require(feed is None, "unconfigured updater has an active feed")
        print("PASS: missing production key leaves feed/key absent")
    else:
        require(isinstance(key, str), "public key must be text")
        decoded = base64.b64decode(key, validate=True)
        require(len(decoded) == 32 and any(decoded) and base64.b64encode(decoded).decode() == key, "noncanonical public key")
        require(key not in FIXTURE_PUBLIC, "PUBLIC TEST KEY MUST NEVER BE USED IN A PRODUCTION BUNDLE")
        require(feed == FEED, "production feed must be the fixed HTTPS release URL")
        print("PASS: configured updater contains canonical non-fixture key and fixed feed")
    framework = app / "Contents" / "Frameworks" / "Sparkle.framework"
    require(framework.is_dir() and not framework.is_symlink(), "Sparkle.framework missing")
    canonical = framework.resolve(strict=True)
    require(contained(app.resolve(), canonical), "framework escapes bundle")
    require((framework / "Versions" / "Current").is_symlink(), "framework Current symlink was flattened")
    require((framework / "Sparkle").is_symlink(), "framework executable symlink was flattened")
    for entry in framework.rglob("*"):
        if entry.is_symlink():
            require(contained(canonical, entry.resolve(strict=True)), f"escaped framework link: {entry.name}")
    version = (framework / "Versions" / "Current").resolve(strict=True)
    fwinfo = plistlib.loads((version / "Resources" / "Info.plist").read_bytes())
    require(fwinfo.get("CFBundleShortVersionString") == SPARKLE_VERSION, "unexpected Sparkle version")
    sparkle = version / "Sparkle"
    app_exec = app / "Contents" / "MacOS" / "LiveWall"
    for file, target in ((app_exec, "LiveWall"), (sparkle, "Sparkle.framework")):
        arch = run(f"{target} architecture", ["lipo", "-archs", file]).decode().split()
        require("arm64" in arch, f"{target} lacks arm64")
    load_commands = run("LiveWall runtime loader paths", ["otool", "-l", app_exec]).decode()
    require("path @executable_path/../Frameworks (" in load_commands, "missing bundled framework rpath")
    for path in (app_exec, sparkle):
        dependencies = run(f"inspect dependencies for {path.name}", ["otool", "-arch", "arm64", "-L", path]).decode()
        require(not any(line.strip().startswith(("/Users/", "/private/tmp/", "/tmp/"))
                        for line in dependencies.splitlines()[1:]), "absolute build dependency")
    for label, item in (("app", app), ("framework", framework),
                        ("Updater helper", version / "Updater.app"),
                        ("Autoupdate helper", version / "Autoupdate")):
        require(item.exists(), f"{label} missing")
        run(f"{label} strict code signature", ["codesign", "--verify", "--deep", "--strict", item])
    for service in sorted((version / "XPCServices").glob("*.xpc")):
        run(f"{service.name} strict code signature", ["codesign", "--verify", "--deep", "--strict", service])
    require((dist / "LICENSE").is_file(), "upstream Sparkle license missing")
    license_file = app / "Contents" / "Resources" / "LICENSES" / f"Sparkle-{SPARKLE_VERSION}.txt"
    require(license_file.is_file() and not license_file.is_symlink()
            and license_file.read_bytes() == (dist / "LICENSE").read_bytes(), "Sparkle upstream license not included intact")
    print("PASS: exact official Sparkle license, bounded bundle configuration and native loader layout")


def check_disk_image(dist):
    """Package the built app like a release and check the real disk image the way a release does."""
    app = ROOT / "build" / "LiveWall.app"
    build = plistlib.loads((app / "Contents" / "Info.plist").read_bytes())["CFBundleVersion"]
    with tempfile.TemporaryDirectory(prefix="livewall-dmg-fixture-") as name:
        temp = Path(name).resolve(strict=True)
        archive, image, contents = temp / "LiveWall-macOS.zip", temp / "LiveWall.dmg", temp / "dmg"
        contents.mkdir()
        run("package the built app as an archive",
            ["ditto", "-c", "-k", "--norsrc", "--noextattr", "--keepParent", app, archive])
        run("copy the built app for the disk image", ["ditto", app, contents / "LiveWall.app"])
        (contents / "Applications").symlink_to("/Applications")
        run("package the built app as a disk image",
            ["hdiutil", "create", "-volname", "LiveWall", "-srcfolder", contents, "-ov", "-format", "UDZO", image])
        check = [sys.executable, ROOT / "scripts" / "sparkle_target_digest.py", "--app", app, "--archive", archive,
                 "--bundle-id", BUNDLE_ID, "--executable", "LiveWall", "--build", build,
                 "--manual-install-dmg", image, "--official-framework", dist / "Sparkle.framework",
                 "--source-root", ROOT]
        proof = json.loads(run("real disk image of the built app", check, timeout=600))
        require(proof["dmgSHA256"] == hashlib.sha256(image.read_bytes()).hexdigest(), "disk image proof SHA mismatch")
        damaged = bytearray(image.read_bytes())
        middle = len(damaged) // 2
        damaged[middle:middle + 16] = bytes(byte ^ 0xFF for byte in damaged[middle:middle + 16])
        image.write_bytes(damaged)
        run("damaged disk image rejected", check, success=False, timeout=600,
            expected_error="manual-install DMG is damaged")


def synthetic_plist(index=0, version="2.4.0", build="108"):
    return {
        "CFBundleIdentifier": BUNDLE_ID,
        "CFBundlePackageType": "APPL",
        "CFBundleExecutable": "LiveWall",
        "CFBundleName": "TEST ONLY LiveWall release fixture",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": build,
        "LSMinimumSystemVersion": "15.0",
        "SUPublicEDKey": FIXTURE_PUBLIC[index],
        "SUFeedURL": FEED,
        **POLICY,
    }


def write_fixture(directory, info, zip_info=None):
    directory.mkdir()
    host = directory / "LiveWall.app"
    plist = host / "Contents" / "Info.plist"
    plist.parent.mkdir(parents=True)
    plist.write_bytes(plistlib.dumps(info, fmt=plistlib.FMT_XML))
    resource = host / "Contents" / "Resources" / "TEST-ONLY.txt"
    resource.parent.mkdir()
    resource.write_text("Synthetic release fixture; never launch.")
    # Real target-proof fixtures need a signed, single-architecture native
    # executable. Compile one harmless tiny C fixture once, never run it, and
    # independently ad-hoc sign each bundle after its test plist is written.
    # Invalid build plists are deliberately refused before signature checking.
    if re.fullmatch(r"[1-9][0-9]{0,17}", str(info.get("CFBundleVersion", ""))):
        template = directory.parent / "fixture-arm64"
        if not template.exists():
            source = directory.parent / "fixture-arm64.c"
            source.write_text("int main(void) { return 0; }\n")
            subprocess.run(["/usr/bin/clang", "-arch", "arm64", "-Os", str(source), "-o", str(template)],
                           check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        executable = host / "Contents" / "MacOS" / "LiveWall"
        executable.parent.mkdir()
        shutil.copyfile(template, executable)
        executable.chmod(0o700)
        subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", "--timestamp=none", str(host)],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    archive = directory / "LiveWall-macOS.zip"
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as out:
        entry = zipfile.ZipInfo("LiveWall.app/Contents/Info.plist", (2020, 1, 1, 0, 0, 0))
        out.writestr(entry, plist.read_bytes() if zip_info is None else plistlib.dumps(zip_info))
        for path in sorted(host.rglob("*")):
            if path.is_file() and path != plist:
                out.write(path, path.relative_to(directory))
    return host, archive, directory / "appcast.xml"


def rewrite_archive_member(archive, name, transform):
    replacement = archive.with_suffix(".replacement.zip")
    with zipfile.ZipFile(archive) as source, zipfile.ZipFile(replacement, "w") as destination:
        found = False
        for entry in source.infolist():
            content = source.read(entry)
            if entry.filename == name:
                content = transform(content)
                found = True
            destination.writestr(entry, content)
    require(found, "fixture did not contain target archive member")
    os.replace(replacement, archive)


def corrupt_executable(data):
    require(len(data) > 4096, "fixture executable unexpectedly small")
    changed = bytearray(data)
    changed[4096] ^= 1
    return bytes(changed)


def appcast_command(host, archive, output, tool, tag, extra=()):
    return [
        sys.executable, ROOT / "scripts" / "sparkle-appcast.py",
        "--app", host, "--archive", archive, "--output", output, "--tag", tag,
        "--sign-tool", tool, *extra,
    ]


def verified_fixture(dist):
    tool = dist / "bin" / "sign_update"
    require(tool.is_file() and contained(dist.resolve(), tool.resolve()), "verified signing tool unavailable")
    with tempfile.TemporaryDirectory(prefix="livewall-sparkle-fixture-") as name:
        temp = Path(name)
        host, archive, feed = write_fixture(temp / "valid", synthetic_plist())
        command = appcast_command(host, archive, feed, tool, "v2.4.0", ("--previous-build", "107", "--previous-version", "2.3.0"))
        run("actual official signing of version 2.4.0 build108 after v2.3.0 build107", command, seed(0), timeout=90)
        channel = ET.parse(feed).getroot().find("channel")
        require(channel is not None, "missing channel")
        item = channel.find("item")
        require(item is not None, "missing appcast item")
        require(channel.findtext(f"{{{NS}}}bundleIdentifier") == BUNDLE_ID, "wrong appcast bundle ID")
        require(item.findtext(f"{{{NS}}}version") == "108", "wrong Sparkle build number")
        require(item.findtext(f"{{{NS}}}shortVersionString") == "2.4.0", "wrong display version")
        require(item.findtext(f"{{{NS}}}minimumSystemVersion") == "15.0", "wrong minimum system")
        require(item.findtext(f"{{{NS}}}hardwareRequirements") == "arm64", "wrong hardware requirement")
        descriptions = item.findall("description")
        require(len(descriptions) == 1 and descriptions[0].attrib == {f"{{{NS}}}format": "plain-text"}
                and len(descriptions[0]) == 0
                and descriptions[0].text == "LiveWall 2.4.0. Full release notes are available on the release page.",
                "signed release description must use the actual pinned Sparkle plain-text attribute")
        require(item.findtext("link") == "https://github.com/BelHetile/LiveWall/releases/tag/v2.4.0"
                and item.find(f"{{{NS}}}releaseNotesLink") is None
                and item.find(f"{{{NS}}}fullReleaseNotesLink") is None,
                "unexpected release notes or informational URL")
        print("PASS: exact canonical signed release link and Sparkle plain-text description")
        proof = json.loads(run("strict native target identity from exact signed bundle + ZIP",
                               [sys.executable, ROOT / "scripts" / "sparkle_target_digest.py",
                                "--app", host, "--archive", archive, "--bundle-id", BUNDLE_ID,
                                "--executable", "LiveWall", "--build", "108"]))
        require(proof["archiveSHA256"] == hashlib.sha256(archive.read_bytes()).hexdigest(),
                "target proof archive SHA mismatch")
        for field, size in (("bundleCDHash", 40), ("executableSHA256", 64), ("archiveSHA256", 64)):
            value = item.findtext(f"{{{TARGET_NS}}}{field}")
            require(value == proof[field] and re.fullmatch(r"[0-9a-f]{%d}" % size, value),
                    "signed target field differs from verified archive/bundle")
        enclosure = item.find("enclosure")
        require(enclosure is not None, "missing enclosure")
        require(enclosure.get("url") == RELEASE_URL + "v2.4.0/LiveWall-macOS.zip", "non-exact archive URL")
        require(enclosure.get("length") == str(archive.stat().st_size), "wrong signed archive byte length")
        signature = enclosure.get(f"{{{NS}}}edSignature")
        require(isinstance(signature, str), "missing EdDSA signature")
        raw_signature = base64.b64decode(signature, validate=True)
        require(len(raw_signature) == 64 and any(raw_signature)
                and base64.b64encode(raw_signature).decode("ascii") == signature,
                "invalid EdDSA signature")
        run("official archive verification", [tool, "--verify", "--ed-key-file", "-", archive, signature], seed(0))
        run("wrong public-key pair rejects archive", [tool, "--verify", "--ed-key-file", "-", archive, signature], seed(1), success=False)
        tampered = temp / "tampered.zip"
        tampered.write_bytes(archive.read_bytes() + b"tampered")
        run("tampered archive rejected", [tool, "--verify", "--ed-key-file", "-", tampered, signature], seed(0), success=False)
        run("official signed feed verification", [tool, "--verify", "--ed-key-file", "-", feed], seed(0))
        run("wrong public-key pair rejects feed", [tool, "--verify", "--ed-key-file", "-", feed], seed(1), success=False)
        altered = temp / "altered.xml"
        changed = feed.read_bytes().replace(b"2.4.0", b"2.4.1")
        require(changed != feed.read_bytes(), "tamper fixture did not change")
        altered.write_bytes(changed)
        run("tampered signed feed rejected", [tool, "--verify", "--ed-key-file", "-", altered], seed(0), success=False)
        for field in ("bundleCDHash", "executableSHA256", "archiveSHA256"):
            value = proof[field].encode()
            replacement = (b"1" if value[0:1] != b"1" else b"2") + value[1:]
            target_tampered = temp / (field + "-tampered.xml")
            original = feed.read_bytes()
            require(original.count(value) == 1, "target field tamper fixture ambiguous")
            target_tampered.write_bytes(original.replace(value, replacement, 1))
            run("signed target digest tamper rejected: " + field,
                [tool, "--verify", "--ed-key-file", "-", target_tampered], seed(0), success=False)
        unsigned = temp / "unsigned.xml"
        unsigned.write_bytes(ET.tostring(ET.parse(feed).getroot(), encoding="utf-8", xml_declaration=True))
        run("unsigned feed rejected", [tool, "--verify", "--ed-key-file", "-", unsigned], seed(0), success=False)

        # The next legitimate feed must advance both display and numeric versions
        # while validating the previously signed feed; replay/rollback publishing fails.
        newer_host, newer_archive, newer_feed = write_fixture(temp / "newer", synthetic_plist(version="2.4.1", build="109"))
        run("monotonically newer update after prior signed feed",
            appcast_command(newer_host, newer_archive, newer_feed, tool, "v2.4.1", ("--previous-appcast", feed)),
            seed(0), timeout=90)
        run("official verification of newer signed feed", [tool, "--verify", "--ed-key-file", "-", newer_feed], seed(0))

        def reject(label, directory, modify=None, signing_key=None, tag="v2.4.0", extra=(), zip_info=None,
                   corrupt=False, expected_error=None):
            info = synthetic_plist()
            if modify:
                modify(info)
            fake_host, fake_archive, fake_feed = write_fixture(temp / directory, info, zip_info)
            if corrupt:
                fake_archive.write_bytes(b"not a zip")
            payload = seed(0) if signing_key is None else signing_key
            run(label, appcast_command(fake_host, fake_archive, fake_feed, tool, tag, extra),
                payload, success=False, timeout=180, expected_error=expected_error)
            require(not fake_feed.exists(), f"{label} published an output despite failure")

        # A previous authentic feed may predate the target identity extension.
        # It must be wholly legacy; a correctly signed malformed extension is
        # rejected even though its EdDSA signature itself is authentic.
        def previous_variant(name, modify):
            root = ET.parse(feed).getroot()
            target = root.find("channel/item")
            require(target is not None, "missing fixture item")
            modify(target)
            path = temp / (name + ".xml")
            ET.ElementTree(root).write(path, encoding="utf-8", xml_declaration=True)
            run("sign prior feed fixture: " + name, [tool, "--ed-key-file", "-", path], seed(0))
            run("verify prior feed fixture: " + name, [tool, "--verify", "--ed-key-file", "-", path], seed(0))
            return path

        def remove_fields(target):
            for field in ("bundleCDHash", "executableSHA256", "archiveSHA256"):
                target.remove(target.find(f"{{{TARGET_NS}}}{field}"))

        legacy = previous_variant("legacy-target-absent", remove_fields)
        compatible_host, compatible_zip, compatible_feed = write_fixture(
            temp / "legacy-compatible-newer", synthetic_plist(version="2.4.1", build="109"))
        run("authentic wholly legacy prior feed upgrades to target identity",
            appcast_command(compatible_host, compatible_zip, compatible_feed, tool, "v2.4.1",
                            ("--previous-appcast", legacy)), seed(0), timeout=90)
        run("verify compatible newer feed", [tool, "--verify", "--ed-key-file", "-", compatible_feed], seed(0))
        prior_pair = previous_variant("historic-target-pair", lambda item: item.remove(
            item.find(f"{{{TARGET_NS}}}archiveSHA256")))
        pair_host, pair_zip, pair_feed = write_fixture(
            temp / "pair-compatible-newer", synthetic_plist(version="2.4.1", build="109"))
        run("authentic historic target pair upgrades to archive commitment",
            appcast_command(pair_host, pair_zip, pair_feed, tool, "v2.4.1",
                            ("--previous-appcast", prior_pair)), seed(0), timeout=90)
        run("verify archive commitment after historic pair", [tool, "--verify", "--ed-key-file", "-", pair_feed], seed(0))
        # Newer than prior prevents the version check masking a malformed field.
        for mode, modify in (
            ("partial-target", lambda item: item.remove(item.find(f"{{{TARGET_NS}}}bundleCDHash"))),
            ("duplicate-target", lambda item: ET.SubElement(item, f"{{{TARGET_NS}}}bundleCDHash").__setattr__("text", proof["bundleCDHash"])),
            ("unknown-target", lambda item: ET.SubElement(item, f"{{{TARGET_NS}}}unexpected").__setattr__("text", "fixture")),
            ("shadow-target", lambda item: ET.SubElement(item, "{urn:fixture}executableSHA256").__setattr__("text", proof["executableSHA256"])),
            ("duplicate-archive", lambda item: ET.SubElement(item, f"{{{TARGET_NS}}}archiveSHA256").__setattr__("text", proof["archiveSHA256"])),
            ("shadow-archive", lambda item: ET.SubElement(item, "{urn:fixture}archiveSHA256").__setattr__("text", proof["archiveSHA256"])),
        ):
            prior = previous_variant(mode, modify)
            next_host, next_zip, next_feed = write_fixture(
                temp / ("reject-" + mode), synthetic_plist(version="2.4.1", build="109"))
            run("authentic malformed prior target refused: " + mode,
                appcast_command(next_host, next_zip, next_feed, tool, "v2.4.1", ("--previous-appcast", prior)),
                seed(0), success=False, expected_error="target identity field")
            require(not next_feed.exists(), "malformed target prior feed published an output")

        bad_host, bad_zip, bad_feed = write_fixture(temp / "archive-executable-mismatch", synthetic_plist())
        rewrite_archive_member(bad_zip, "LiveWall.app/Contents/MacOS/LiveWall", corrupt_executable)
        run("archive executable differs despite matching plist", appcast_command(bad_host, bad_zip, bad_feed, tool, "v2.4.0"),
            seed(0), success=False, expected_error="archive target executable differs")
        require(not bad_feed.exists(), "mismatched archived executable published a feed")
        unsigned_host, unsigned_zip, unsigned_feed = write_fixture(temp / "invalid-target-signature", synthetic_plist())
        target_exec = unsigned_host / "Contents/MacOS/LiveWall"
        target_exec.write_bytes(corrupt_executable(target_exec.read_bytes()))
        run("tampered target code signature refused", appcast_command(unsigned_host, unsigned_zip, unsigned_feed, tool, "v2.4.0"),
            seed(0), success=False, expected_error="strict code-signature verification failed")
        require(not unsigned_feed.exists(), "invalid target signature published a feed")

        reject("wrong private fixture key rejected", "wrong-key", signing_key=seed(1),
               expected_error="private signing key does not match")
        reject("malformed private seed rejected", "bad-key", signing_key=b"not canonical base64\n",
               expected_error="malformed EdDSA key/signature")
        reject("missing signing secret fails closed", "missing-key", signing_key=b"",
               expected_error="missing or oversized private signing key on stdin")
        reject("oversized signing secret refused", "oversized-key", signing_key=b"x" * 4097,
               expected_error="missing or oversized private signing key on stdin")
        # A substituted tool is never executed, even with an otherwise valid fixture.
        marker = temp / "unexpected-signer-call"
        stub = temp / "signer-stub"
        stub.write_text(f"#!/bin/sh\ntouch '{marker}'\nexit 99\n")
        stub.chmod(0o700)
        fake_host, fake_archive, fake_feed = write_fixture(temp / "fake-tool", synthetic_plist())
        run("untrusted signer rejected before execution", appcast_command(fake_host, fake_archive, fake_feed, stub, "v2.4.0"),
            seed(0), success=False, expected_error="does not match the pinned official")
        require(not marker.exists() and not fake_feed.exists(), "untrusted signer executed or wrote feed")
        reject("tag/plist mismatch rejected", "tag-mismatch", tag="v2.4.1", expected_error="release tag does not match")
        reject("zero build rejected", "zero-build", lambda p: p.update(CFBundleVersion="0"), expected_error="positive internal integer")
        reject("invalid build rejected", "bad-build", lambda p: p.update(CFBundleVersion="2.4.0"), expected_error="positive internal integer")
        reject("equal build replay rejected", "equal-build", extra=("--previous-build", "108", "--previous-version", "2.3.0"), expected_error="build number must increase")
        reject("lower build rejected", "lower-build", extra=("--previous-build", "109", "--previous-version", "2.3.0"), expected_error="build number must increase")
        reject("equal semantic version rejected", "equal-version", extra=("--previous-build", "107", "--previous-version", "2.4.0"), expected_error="marketing version must increase")
        reject("lower semantic version rejected", "lower-version", extra=("--previous-build", "107", "--previous-version", "2.4.1"), expected_error="marketing version must increase")
        reject("signed prior feed replay rejected", "replay", extra=("--previous-appcast", feed), expected_error="advance both signed feed versions")
        reject("invalid previous unsigned feed rejected", "unsigned-previous", extra=("--previous-appcast", unsigned), expected_error="previous signed appcast verification failed")
        reject("tampered previous signed feed rejected", "tampered-previous", extra=("--previous-appcast", altered), expected_error="previous signed appcast verification failed")
        foreign_host, foreign_archive, foreign_feed = write_fixture(
            temp / "other-key", synthetic_plist(index=1, version="2.3.0", build="107"))
        run("distinct public fixture signing key produces valid independent signed feed",
            appcast_command(foreign_host, foreign_archive, foreign_feed, tool, "v2.3.0"), seed(1), timeout=90)
        reject("previous feed signed by another key rejected", "wrong-previous-key",
               extra=("--previous-appcast", foreign_feed), expected_error="previous signed appcast verification failed")
        reject("missing public key rejected", "no-public-key", lambda p: p.pop("SUPublicEDKey"), expected_error="missing or malformed EdDSA")
        reject("missing feed URL rejected", "no-feed", lambda p: p.pop("SUFeedURL"), expected_error="missing or unexpected signed update feed")
        reject("malformed public key rejected", "bad-public", lambda p: p.update(SUPublicEDKey="not-a-key"), expected_error="malformed EdDSA")
        reject("unexpected feed rejected", "bad-feed", lambda p: p.update(SUFeedURL="http://127.0.0.1/appcast.xml"), expected_error="missing or unexpected signed update feed")
        reject("wrong bundle ID rejected", "wrong-id", lambda p: p.update(CFBundleIdentifier="io.github.livewall.qa.invalid"), expected_error="bundle identity does not match")
        reject("unsigned-feed policy rejected", "weak-feed", lambda p: p.update(SURequireSignedFeed=False), expected_error="required security policy is missing: SURequireSignedFeed")
        reject("pre-extraction verification disabled rejected", "weak-archive", lambda p: p.update(SUVerifyUpdateBeforeExtraction=False), expected_error="required security policy is missing: SUVerifyUpdateBeforeExtraction")
        reject("automatic installation enabled rejected", "auto-install", lambda p: p.update(SUAllowsAutomaticUpdates=True), expected_error="required security policy is missing: SUAllowsAutomaticUpdates")
        reject("mismatched ZIP plist rejected", "zip-mismatch", zip_info=synthetic_plist(build="999"), expected_error="release ZIP metadata does not match")
        reject("corrupt archive rejected", "corrupt-zip", corrupt=True, expected_error="invalid release ZIP")


        # Already signed output is immutable: a repeated invocation may not
        # clobber the previous feed even with valid inputs.
        original = feed.read_bytes()
        run("existing feed output cannot be overwritten", command, seed(0), success=False,
            expected_error="signing requires pinned tool and fresh XML output")
        require(feed.read_bytes() == original, "existing signed feed changed")

        for mode in ("traversal", "duplicate", "symlink-plist"):
            bad_host, bad_zip, bad_feed = write_fixture(temp / mode, synthetic_plist())
            if mode == "symlink-plist":
                info_entry = zipfile.ZipInfo("LiveWall.app/Contents/Info.plist")
                info_entry.create_system = 3
                info_entry.external_attr = (stat.S_IFLNK | 0o777) << 16
                with zipfile.ZipFile(bad_zip, "w") as out:
                    out.writestr(info_entry, "../outside.plist")
            else:
                with zipfile.ZipFile(bad_zip, "a") as out:
                    if mode == "traversal":
                        out.writestr("LiveWall.app/../escape", b"fixture only")
                    else:
                        out.writestr("LiveWall.app/Resources/A.txt", b"one")
                        out.writestr("LiveWall.app/Resources/a.txt", b"two")
            run(f"unsafe fixture ZIP rejected: {mode}", appcast_command(bad_host, bad_zip, bad_feed, tool, "v2.4.0"),
                seed(0), success=False)
            require(not bad_feed.exists(), "unsafe ZIP published a feed")

        # The protected tag signer must preflight artifact paths BEFORE ditto
        # extraction. Exercise this entry point independently of signing.
        def preflight(mode, entries, success=False, expected_error=None):
            _, candidate, _ = write_fixture(temp / ("preflight-" + mode), synthetic_plist())
            with zipfile.ZipFile(candidate, "a") as out:
                for name, kind, value in entries:
                    entry = zipfile.ZipInfo(name)
                    entry.create_system = 3
                    entry.external_attr = (kind | 0o755) << 16
                    out.writestr(entry, value)
            run("archive extraction preflight: " + mode,
                [sys.executable, ROOT / "scripts" / "sparkle-appcast.py",
                 "--preflight-archive", candidate],
                success=success, expected_error=expected_error)

        root = "LiveWall.app/Contents/Frameworks/Sparkle.framework/"
        regular, link, directory = stat.S_IFREG, stat.S_IFLNK, stat.S_IFDIR
        preflight("valid-relative-framework-links", [
            (root + "Versions/B/Sparkle", regular, b"synthetic executable"),
            (root + "Versions/Current", link, b"B"),
            (root + "Sparkle", link, b"Versions/Current/Sparkle"),
        ], success=True)
        for label, target in (("relative-escape", b"../outside"),
                              ("absolute-link", b"/private/tmp/outside"),
                              ("backslash-link", b"Versions\\B"),
                              ("nul-link", b"Versions\x00B")):
            preflight(label, [(root + "Escape", link, target)],
                      expected_error="unsafe archive member or symbolic link path")
        preflight("dangling-link", [(root + "Missing", link, b"Nothing")],
                  expected_error="dangling symbolic link")
        preflight("cyclic-links", [(root + "A", link, b"B"), (root + "B", link, b"A")],
                  expected_error="cyclic or excessively deep symbolic link")
        preflight("member-below-link", [(root + "Dir", link, b"Real"),
                   (root + "Real/file", regular, b"known file"),
                   (root + "Dir/injected", regular, b"not extracted")],
                  expected_error="member beneath a non-directory or symbolic link")
        preflight("unicode-equivalent-names", [(root + "caf\u00e9", regular, b"one"),
                   (root + "cafe\u0301", regular, b"two")],
                  expected_error="ambiguous duplicate member names")
        preflight("directory-link-metadata", [(root + "Dir/", link, b"Real")],
                  expected_error="inconsistent archive directory metadata")
        preflight("non-directory-parent", [(root + "File", regular, b"one"),
                   (root + "File/child", regular, b"two")],
                  expected_error="member beneath a non-directory or symbolic link")
        preflight("special-file", [(root + "fifo", stat.S_IFIFO, b"")],
                  expected_error="special file")
        preflight("directory-with-content", [(root + "Dir/", directory, b"unexpected")],
                  expected_error="inconsistent archive directory metadata")
        preflight("absolute-member", [("/private/tmp/escape", regular, b"not extracted")],
                  expected_error="unsafe archive member or symbolic link path")
        preflight("unexpected-root", [("Other.app/Contents/Info.plist", regular, b"not ours")],
                  expected_error="unexpected archive root")
        preflight("maximum-realistic-path-depth", [("LiveWall.app/" + "/".join(["d"] * 30 + ["asset"]),
                   regular, b"bounded asset")], success=True)
        preflight("excessive-member-depth", [("LiveWall.app/" + "/".join(["d"] * 31 + ["asset"]),
                   regular, b"not extracted")], expected_error="path exceeds depth limit")
        preflight("excessive-component-utf8-bytes", [(root + "é" * 128,
                   regular, b"not extracted")], expected_error="path component exceeds byte limit")
        preflight("excessive-member-utf8-bytes", [(root + "/".join(["é" * 120] * 5),
                   regular, b"not extracted")], expected_error="path exceeds byte limit")
        preflight("excessive-combined-link-depth", [("LiveWall.app/" + "/".join(["d"] * 30 + ["link"]),
                   link, b"two/components")], expected_error="path exceeds depth limit")
        preflight("excessive-normalized-component-bytes", [(root + "İ" * 100,
                   regular, b"not extracted")], expected_error="path component exceeds byte limit")

        # Exercise the aggregate guards with tiny injected limits; never
        # allocate a huge adversarial central directory or prefix graph.
        _, prefix_candidate, _ = write_fixture(temp / "prefix-budget", synthetic_plist())
        fixture_module = runpy.run_path(str(ROOT / "scripts" / "sparkle-appcast.py"))
        validate = fixture_module["validate_zip"]
        validate(prefix_candidate)
        for limit, value in (("MAX_PREFIX_NODES", 3), ("MAX_PREFIX_BYTES", 40)):
            original = validate.__globals__[limit]
            validate.__globals__[limit] = value
            try:
                validate(prefix_candidate)
            except fixture_module["Refused"] as error:
                require(str(error) == "archive path prefix inventory exceeds its limit", "unexpected prefix refusal")
                print(f"PASS: archive extraction preflight: injected {limit} guard")
            else:
                raise AssertionError(f"missing {limit} guard")
            finally:
                validate.__globals__[limit] = original

        # Even a cryptographically authentic but wrong-product feed is not a
        # valid previous release of this app.
        wrong_product = temp / "wrong-product.xml"
        wrong_tree = ET.parse(feed)
        wrong_tree.getroot().find(f"channel/{{{NS}}}bundleIdentifier").text = "io.github.livewall.qa.other"
        wrong_tree.write(wrong_product, encoding="utf-8", xml_declaration=True)
        run("sign synthetic wrong-product prior feed", [tool, "--ed-key-file", "-", wrong_product], seed(0))
        reject("signed previous feed with wrong product refused", "wrong-product-previous",
               extra=("--previous-appcast", wrong_product), expected_error="previous feed targets a different application")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixtures-only", action="store_true", help="sign and verify synthetic appcast fixtures without a built app")
    args = parser.parse_args()
    require(sys.platform == "darwin", "native Sparkle tests require macOS")
    dist = Path(run("prepare checksum-pinned official Sparkle distribution",
                    ["bash", ROOT / "scripts" / "sparkle.sh", "prepare"], timeout=240).decode().strip()).resolve(strict=True)
    try:
        if not args.fixtures_only:
            check_bundle(dist)
            check_disk_image(dist)
        verified_fixture(dist)
    finally:
        run("remove only the private extracted distribution",
            ["bash", ROOT / "scripts" / "sparkle.sh", "cleanup", dist], timeout=30)
    print("PASS: all selected Sparkle regression fixtures (no app launched, no update installed)")


if __name__ == "__main__":
    main()
