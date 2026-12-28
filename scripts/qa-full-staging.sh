#!/bin/bash
# Offline, non-launching package plan for the future full-App Sparkle staging QA.
set -euo pipefail
umask 077
usage() {
  cat <<'HELP'
Usage: scripts/qa-full-staging.sh --dry-run [PORT]
       scripts/qa-full-staging.sh --prepare STAGING_BINARY SHA256 SPARKLE_TAR_XZ PORT

The staging-support build is a separate, deliberately non-launchable target:
  cargo build --locked --release -p livewall --features staging-support --bin LiveWallStaging

--dry-run only reports the fixture plan. --prepare accepts the exact compiled
staging executable and SHA256, an already-downloaded pinned Sparkle archive,
and an explicit numeric loopback port. It creates a new private fixture with
two signed bundles, a local-only signed appcast/archive, synthetic source/data
roots, and a code-sealed identity marker. The ephemeral test signing key is
removed. It does NOT bind a port, start a server or launch any app/updater.
Neither production LiveWall nor its profile, account, key or release is used.
PORT must be reserved by a separately approved exact loopback responder in a
future test. Full App startup is currently blocked even for valid packages.
HELP
}
case "${1:-}" in
  --help|-h|'') usage; exit 0 ;;
  --dry-run) [[ $# -le 2 ]] || { usage >&2; exit 64; }; mode=dry; port=${2:-49152} ;;
  --prepare) [[ $# == 5 ]] || { usage >&2; exit 64; }; mode=prepare; host=$2; host_sha=$3; archive=$4; port=$5 ;;
  *) usage >&2; exit 64 ;;
esac
[[ $port =~ ^[1-9][0-9]{0,4}$ && $port -le 65535 ]] || { echo 'Expected a canonical nonzero TCP port.' >&2; exit 64; }
if [[ $mode == dry ]]; then
  printf 'Plan: /private/tmp/livewall-updater-qa.<32-lowercase-hex-nonce>/LiveWallStaging.app\n'
  printf 'Data: sibling data/; socket: sibling ipc.sock; sources: sibling sources/\n'
  printf 'Bundle ID: io.github.belhetile.livewall.qa.updater.<same-nonce>\n'
  printf 'Feed: http://127.0.0.1:%s/appcast.xml; versions: 9001 -> 9002\n' "$port"
  printf 'Read-only dry-run: no files, listener, app launch, production credentials or real profile. Startup disabled.\n'
  exit 0
fi
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || { echo 'Requires Apple Silicon macOS.' >&2; exit 1; }
script_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
repo="$(cd "$script_root/.." && pwd -P)"
source "$script_root/sparkle.sh"
[[ -f $host && ! -L $host && -x $host && $(basename "$host") == LiveWallStaging ]] || { echo 'Expected exact staging executable.' >&2; exit 1; }
[[ $host_sha =~ ^[0-9a-f]{64}$ && $(shasum -a 256 "$host" | awk '{print $1}') == "$host_sha" ]] || { echo 'Staging executable SHA256 mismatch.' >&2; exit 1; }
[[ " $(lipo -archs "$host") " == *" arm64 "* ]] || exit 1
/usr/bin/strings "$host" | /usr/bin/grep -F 'LIVEWALL_FULL_STAGING_PROTOCOL_1_PREFLIGHT_ONLY' >/dev/null || { echo 'Compiled staging marker absent.' >&2; exit 1; }
sparkle_verify_archive "$archive"
root=$(python3 - <<'PY'
import pathlib,uuid
base=pathlib.Path('/private/tmp')
assert base.resolve(strict=True)==base
p=base/('livewall-updater-qa.'+uuid.uuid4().hex)
p.mkdir(mode=0o700)
print(p)
PY
)
[[ $root =~ ^/private/tmp/livewall-updater-qa\.[0-9a-f]{32}$ && -d $root && ! -L $root && $(cd "$root" && pwd -P) == "$root" ]] || exit 1
nonce=${root##*.}; bundle_id="io.github.belhetile.livewall.qa.updater.$nonce"
app="$root/LiveWallStaging.app"; next="$root/next/LiveWallStaging.app"; key="$root/ephemeral-key"
# Retain a failed fixture for diagnosis, but never retain the ephemeral signer.
# No recursive deletion, app launch, process stop or user profile inspection.
cleanup() {
  local status=$?
  trap - EXIT
  if [[ -f $key && ! -L $key ]]; then rm -f -- "$key"; fi
  if [[ $status != 0 ]]; then echo "Preparation failed; disposable fixture retained: $root" >&2; fi
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT TERM HUP
mkdir "$root/data" "$root/sources" "$root/dist" "$root/next" "$root/feed"
tar -xf "$archive" -C "$root/dist"
sparkle_validate_distribution "$root/dist"
public_key=$(/usr/bin/swift -e 'import Foundation; import CryptoKit; let key=Curve25519.Signing.PrivateKey(); try Data(key.rawRepresentation.base64EncodedString().utf8).write(to:URL(fileURLWithPath:CommandLine.arguments[1]),options:.withoutOverwriting); print(key.publicKey.rawRepresentation.base64EncodedString())' "$key")
chmod 600 "$key"
feed="http://127.0.0.1:$port/appcast.xml"
python3 - "$root/.livewall-staging.json" "$nonce" "$bundle_id" "$feed" "$public_key" <<'PY'
import json,sys
p,nonce,bid,feed,pub=sys.argv[1:]
with open(p,'x') as out: json.dump({'protocol':1,'nonce':nonce,'bundle_id':bid,'feed':feed,'public_key':pub,'data':'data','socket':'ipc.sock','sources':'sources'},out,separators=(',',':'),sort_keys=True)
PY
chmod 600 "$root/.livewall-staging.json"
make_bundle() {
  local target=$1 build=$2 version=$3
  mkdir -p "$target/Contents/MacOS" "$target/Contents/Frameworks" "$target/Contents/Resources"
  cp "$host" "$target/Contents/MacOS/LiveWallStaging"
  chmod 700 "$target/Contents/MacOS/LiveWallStaging"
  cp "$root/.livewall-staging.json" "$target/Contents/Resources/QA-staging.json"
  /usr/bin/ditto "$root/dist/Sparkle.framework" "$target/Contents/Frameworks/Sparkle.framework"
  /usr/bin/codesign --verify --deep --strict "$target/Contents/Frameworks/Sparkle.framework"
  cp "$root/dist/LICENSE" "$target/Contents/Resources/Sparkle-LICENSE.txt"
  cp "$repo/LICENSE" "$repo/COPYRIGHT.md" "$target/Contents/Resources/"
  cp -R "$repo/resources/en.lproj" "$repo/resources/ru.lproj" "$target/Contents/Resources/"
  python3 - "$target/Contents/Info.plist" "$bundle_id" "$feed" "$public_key" "$build" "$version" <<'PY'
import plistlib,sys
path,bid,feed,pub,build,version=sys.argv[1:]
p={'CFBundleIdentifier':bid,'CFBundleExecutable':'LiveWallStaging','CFBundleName':'LiveWall Staging Preflight','CFBundleDisplayName':'LiveWall Staging Preflight','CFBundlePackageType':'APPL','CFBundleVersion':build,'CFBundleShortVersionString':version,'LSMinimumSystemVersion':'15.0','LiveWallStagingProtocol':1,'SUFeedURL':feed,'SUPublicEDKey':pub,'SUSignedFeedFailureExpirationInterval':0,'NSAppTransportSecurity':{'NSAllowsLocalNetworking':True}}
for key in ('SUVerifyUpdateBeforeExtraction','SURequireSignedFeed','SURequireFeedBundleIdentifier'): p[key]=True
for key in ('SUAllowsKeyRotationBeforeExtraction','SUAllowsPackageUpdates','SUEnableJavaScript','SUEnableAutomaticChecks','SUAllowsAutomaticUpdates','SUAutomaticallyUpdate','SUEnableSystemProfiling'): p[key]=False
with open(path,'xb') as f: plistlib.dump(p,f)
PY
  if ! otool -l "$target/Contents/MacOS/LiveWallStaging" | grep -F 'path @executable_path/../Frameworks ' >/dev/null; then
    install_name_tool -add_rpath '@executable_path/../Frameworks' "$target/Contents/MacOS/LiveWallStaging"
  fi
  plutil -lint -s "$target/Contents/Info.plist"
  codesign --force --sign - "$target"
  codesign --verify --deep --strict "$target"
  cmp -s "$root/.livewall-staging.json" "$target/Contents/Resources/QA-staging.json"
}
make_bundle "$app" 9001 9.0.1
make_bundle "$next" 9002 9.0.2
zip="$root/feed/update.zip"
/usr/bin/ditto -c -k --sequesterRsrc --keepParent "$next" "$zip"
signer="$root/dist/bin/sign_update"
sig=$("$signer" --ed-key-file - -p "$zip" < "$key")
"$signer" --verify --ed-key-file - "$zip" "$sig" < "$key" >/dev/null
xml="$root/feed/appcast.xml"
python3 - "$xml" "$bundle_id" "$port" "$zip" "$sig" <<'PY'
import pathlib,sys,xml.etree.ElementTree as ET
path,bid,port,zip_path,sig=sys.argv[1:]; ns='http://www.andymatuschak.org/xml-namespaces/sparkle'; ET.register_namespace('sparkle',ns)
def sp(k): return f'{{{ns}}}{k}'
r=ET.Element('rss',{'version':'2.0'}); c=ET.SubElement(r,'channel'); ET.SubElement(c,'title').text='Isolated full-product staging preflight'; ET.SubElement(c,sp('bundleIdentifier')).text=bid
i=ET.SubElement(c,'item'); ET.SubElement(i,'title').text='Staging fixture 9002'; ET.SubElement(i,sp('version')).text='9002'; ET.SubElement(i,sp('shortVersionString')).text='9.0.2'; ET.SubElement(i,'description').text='Disposable local fixture, startup disabled.'
ET.SubElement(i,'enclosure',{'url':f'http://127.0.0.1:{port}/update.zip','length':str(pathlib.Path(zip_path).stat().st_size),'type':'application/octet-stream',sp('edSignature'):sig}); ET.ElementTree(r).write(path,encoding='utf-8',xml_declaration=True)
PY
"$signer" --ed-key-file - "$xml" < "$key" >/dev/null
"$signer" --verify --ed-key-file - "$xml" < "$key" >/dev/null
rm -f -- "$key"
[[ ! -e $key && ! -L $key ]] || exit 1
shasum -a 256 "$root/.livewall-staging.json" "$zip" "$xml"
printf 'Prepared offline-only disposable fixture %s\nValidated both signed bundles and loopback feed/archive. No server, app or updater launched. Startup disabled.\n' "$root"
