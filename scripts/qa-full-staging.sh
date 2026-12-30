#!/bin/bash
# Offline package preparation for the isolated full-App Sparkle staging QA.
set -euo pipefail
umask 077
usage() {
  cat <<'HELP'
Usage: scripts/qa-full-staging.sh --dry-run [PORT]
       scripts/qa-full-staging.sh --prepare STAGING_BINARY SHA256 SPARKLE_TAR_XZ PORT
       scripts/qa-full-staging.sh --prepare-fresh-offer STAGING_BINARY SHA256 SPARKLE_TAR_XZ PORT

The staging-support build is a separate isolated target:
  cargo build --locked --release -p livewall --features staging-support --bin LiveWallStaging

--dry-run only reports the fixture plan. --prepare accepts the exact compiled
staging executable and SHA256, an already-downloaded pinned Sparkle archive,
and an explicit numeric loopback port. It creates a new private fixture with
two signed bundles, a local-only signed appcast/archive, synthetic source/data
roots, and a code-sealed identity marker. The ephemeral test signing key is
removed. It does NOT bind a port, start a server or launch any app/updater.
Neither production LiveWall nor its profile, account, key or release is used.
PORT must be reserved by a separately approved exact loopback responder in a
future test. Do not launch without a fresh, explicitly approved QA window.
--prepare-fresh-offer creates a NEW fixture with the explicit code-sealed
fresh-archive-v1 policy and signed archive commitment. It never changes or
reuses a baseline fixture. Requires the matching dedicated staging executable.
HELP
}
case "${1:-}" in
  --help|-h|'') usage; exit 0 ;;
  --dry-run) [[ $# -le 2 ]] || { usage >&2; exit 64; }; mode=dry; port=${2:-49152} ;;
  --prepare|--prepare-fresh-offer)
    [[ $# == 5 ]] || { usage >&2; exit 64; }
    mode=prepare; host=$2; host_sha=$3; archive=$4; port=$5; offer_policy=baseline
    if [[ $1 == --prepare-fresh-offer ]]; then offer_policy=fresh-archive-v1; fi
    ;;
  *) usage >&2; exit 64 ;;
esac
[[ $port =~ ^[1-9][0-9]{0,4}$ && $port -le 65535 ]] || { echo 'Expected a canonical nonzero TCP port.' >&2; exit 64; }
if [[ $mode == dry ]]; then
  printf 'Plan: /private/tmp/livewall-updater-qa.<32-lowercase-hex-nonce>/LiveWallStaging.app\n'
  printf 'Data: sibling data/; socket: sibling ipc.sock; sources: sibling sources/\n'
  printf 'Bundle ID: io.github.belhetile.livewall.qa.updater.<same-nonce>\n'
  printf 'Feed: http://127.0.0.1:%s/appcast.xml; versions: 9001 -> 9002\n' "$port"
  printf 'Read-only dry-run: no files, listener, app launch, production credentials or real profile.\n'
  exit 0
fi
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || { echo 'Requires Apple Silicon macOS.' >&2; exit 1; }
script_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
repo="$(cd "$script_root/.." && pwd -P)"
source "$script_root/sparkle.sh"
source "$script_root/qa-full-staging-extract.sh"
[[ -f $host && ! -L $host && -x $host && $(basename "$host") == LiveWallStaging ]] || { echo 'Expected exact staging executable.' >&2; exit 1; }
[[ $host_sha =~ ^[0-9a-f]{64}$ && $(shasum -a 256 "$host" | awk '{print $1}') == "$host_sha" ]] || { echo 'Staging executable SHA256 mismatch.' >&2; exit 1; }
[[ $(lipo -archs "$host") == arm64 ]] || exit 1
/usr/bin/strings "$host" | /usr/bin/grep -F 'LIVEWALL_FULL_STAGING_PROTOCOL_2_ISOLATED' >/dev/null || { echo 'Compiled staging marker absent.' >&2; exit 1; }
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
# Only the attempted ephemeral signer inside this same fresh root may be
# removed. An uncertain/replaced root is retained, never cleaned by fallback.
# No recursive deletion, app launch, process stop or user profile inspection.
root_stamp="$(staging_private_stamp "$root" "$root")" || exit 1
key_stamp=
cleanup() {
  local status=$?
  trap - EXIT
  if [[ -n "$key_stamp" ]] && ! staging_remove_ephemeral_key "$root" "$root_stamp" "$key_stamp"; then
    status=1
    echo 'Ephemeral test signer identity uncertain; fixture retained.' >&2
  fi
  if [[ $status != 0 ]]; then echo "Preparation failed; disposable fixture retained: $root" >&2; fi
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT TERM HUP
mkdir "$root/data" "$root/sources" "$root/dist" "$root/next" "$root/feed"
staging_extract_pinned_distribution "$root" "$archive"
# The shared bounded tree manifest compares regular bytes, executable bits and
# exact contained relative symlinks. Load only the exact reviewed helper file,
# not a searched module or a user-controlled import path.
staging_framework_manifest() {
  python3 -I -S -B - "$script_root/sparkle_target_digest.py" "$1" <<'PY'
import hashlib,importlib.util,json,pathlib,sys
source=pathlib.Path(sys.argv[1])
if not source.is_file() or source.is_symlink() or source.resolve(strict=True)!=source:
    raise ValueError("Expected exact staging manifest helper")
spec=importlib.util.spec_from_file_location("livewall_staging_target_digest",source)
if spec is None or spec.loader is None:
    raise ValueError("Expected exact staging manifest helper")
module=importlib.util.module_from_spec(spec)
sys.modules[spec.name]=module
spec.loader.exec_module(module)
manifest=module.bundle_manifest(pathlib.Path(sys.argv[2]))
if not manifest:
    raise ValueError("Empty staging framework")
print(hashlib.sha256(json.dumps(manifest,sort_keys=True,separators=(',',':'),ensure_ascii=True).encode('ascii')).hexdigest())
PY
}
vendor_manifest="$(staging_framework_manifest "$root/dist/Sparkle.framework")"
[[ $vendor_manifest =~ ^[0-9a-f]{64}$ ]] || exit 1
[[ "$(staging_private_stamp "$root" "$root")" == "$root_stamp" && ! -e $key && ! -L $key ]] || exit 1
public_key=$(/usr/bin/swift -e 'import Foundation; import CryptoKit; let key=Curve25519.Signing.PrivateKey(); try Data(key.rawRepresentation.base64EncodedString().utf8).write(to:URL(fileURLWithPath:CommandLine.arguments[1]),options:.withoutOverwriting); print(key.publicKey.rawRepresentation.base64EncodedString())' "$key")
# Successful creation under umask 077 must already be a private regular file.
# If generation or identity is uncertain, retain rather than chmod/remove it.
[[ "$(staging_private_stamp "$root" "$root")" == "$root_stamp" ]] || exit 1
key_stamp="$(staging_ephemeral_key_stamp "$root")" || exit 1
feed="http://127.0.0.1:$port/appcast.xml"
python3 - "$root/.livewall-staging.json" "$nonce" "$bundle_id" "$feed" "$public_key" "$offer_policy" <<'PY'
import json,sys,pathlib,os,struct,zlib
p,nonce,bid,feed,pub,policy=sys.argv[1:]
root=pathlib.Path(p).parent; data=root/'data'; sources=root/'sources'
r,d,s=(os.stat(x,follow_symlinks=False) for x in (root,data,sources))
marker={'protocol':2,'nonce':nonce,'bundle_id':bid,'feed':feed,'public_key':pub,'data':'data','socket':'ipc.sock','sources':'sources','root_dev':r.st_dev,'root_ino':r.st_ino,'data_dev':d.st_dev,'data_ino':d.st_ino,'sources_dev':s.st_dev,'sources_ino':s.st_ino,'from_build':9001,'target_build':9002}
if policy == 'fresh-archive-v1': marker['offer_policy']=policy
elif policy != 'baseline': raise ValueError('Unknown staging offer policy')
with open(p,'x') as out: json.dump(marker,out,separators=(',',':'),sort_keys=True)
# This new, sealed synthetic fixture has an explicit empty v1 manifest.
# Never infer emptiness from missing library bytes in an ordinary profile.
with (data/'library.json').open('x') as out: json.dump({'v':1,'items':[],'folders':[],'placement':{}},out,separators=(',',':'))
settings={'copy_added_files':True,'open_library_at_launch':True,'language':'en','auto_rotate':False,'launch_at_login':False,'optimize_on_import':False,'hotkeys':{k:None for k in ('next','previous','pause','mute','random','volume_up','volume_down','lock')},'muted':True,'volume':0,'scenes':{'engine_folder':None,'steam_account':None,'listen':False}}
with (data/'settings.json').open('x') as out: json.dump(settings,out,separators=(',',':'))
def chunk(kind,payload): return struct.pack('>I',len(payload))+kind+payload+struct.pack('>I',zlib.crc32(kind+payload)&0xffffffff)
for i in range(3):
    rgb=bytearray()
    for y in range(36):
        rgb.append(0)
        for x in range(64): rgb.extend(((x*4+i*43)%256,(y*7+i*83)%256,(x+y+i*53)%256))
    png=b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',64,36,8,2,0,0,0))+chunk(b'IDAT',zlib.compress(rgb))+chunk(b'IEND',b'')
    with (sources/f'Fixture-{i+1:02}.png').open('xb') as out: out.write(png)
PY
chmod 600 "$root/.livewall-staging.json"
make_bundle() {
  local target=$1 build=$2 version=$3
  mkdir -p "$target/Contents/MacOS" "$target/Contents/Frameworks" "$target/Contents/Resources"
  cp "$host" "$target/Contents/MacOS/LiveWallStaging"
  chmod 700 "$target/Contents/MacOS/LiveWallStaging"
  cp "$root/.livewall-staging.json" "$target/Contents/Resources/QA-staging.json"
  printf '%s' "$build" > "$target/Contents/Resources/QA-build"
  /usr/bin/ditto "$root/dist/Sparkle.framework" "$target/Contents/Frameworks/Sparkle.framework"
  /usr/bin/codesign --verify --deep --strict "$target/Contents/Frameworks/Sparkle.framework"
  cp "$root/dist/LICENSE" "$target/Contents/Resources/Sparkle-LICENSE.txt"
  cp "$repo/LICENSE" "$repo/COPYRIGHT.md" "$target/Contents/Resources/"
  cp -R "$repo/resources/en.lproj" "$repo/resources/ru.lproj" "$target/Contents/Resources/"
  iconutil -c icns "$repo/resources/AppIcon.iconset" -o "$target/Contents/Resources/AppIcon.icns"
  python3 - "$target/Contents/Info.plist" "$bundle_id" "$feed" "$public_key" "$build" "$version" <<'PY'
import plistlib,sys
path,bid,feed,pub,build,version=sys.argv[1:]
p={'CFBundleIdentifier':bid,'CFBundleExecutable':'LiveWallStaging','CFBundleName':'LiveWall Staging QA','CFBundleDisplayName':'LiveWall Staging QA','CFBundlePackageType':'APPL','CFBundleIconFile':'AppIcon','CFBundleVersion':build,'CFBundleShortVersionString':version,'LSMinimumSystemVersion':'15.0','LiveWallStagingProtocol':2,'SUFeedURL':feed,'SUPublicEDKey':pub,'SUSignedFeedFailureExpirationInterval':0,'NSAppTransportSecurity':{'NSAllowsLocalNetworking':True}}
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
  [[ $(staging_framework_manifest "$target/Contents/Frameworks/Sparkle.framework") == "$vendor_manifest" ]] || { echo 'Copied staging framework differs from the pinned distribution.' >&2; return 1; }
  cmp -s "$root/.livewall-staging.json" "$target/Contents/Resources/QA-staging.json"
}
make_bundle "$app" 9001 9.0.1
make_bundle "$next" 9002 9.0.2
# Actual final signed executable and ARM64 code directory identify the exact
# target, not a mutable version string or a pre-sign binary hash.
identity() {
  local target=$1 cdhash sha
  cdhash=$(/usr/bin/codesign -d --arch arm64 --verbose=4 "$target" 2>&1 | /usr/bin/awk -F= '/^CDHash=/{print $2}')
  sha=$(shasum -a 256 "$target/Contents/MacOS/LiveWallStaging" | awk '{print $1}')
  [[ $cdhash =~ ^[0-9a-f]{40}$ && $sha =~ ^[0-9a-f]{64}$ ]] || return 1
  printf '%s %s\n' "$cdhash" "$sha"
}
read -r old_cdhash old_sha <<< "$(identity "$app")"
[[ $old_cdhash =~ ^[0-9a-f]{40}$ && $old_sha =~ ^[0-9a-f]{64}$ ]] || { echo 'Old signed staging identity unavailable.' >&2; exit 1; }
zip="$root/feed/update.zip"
/usr/bin/ditto -c -k --sequesterRsrc --keepParent "$next" "$zip"
chmod 600 "$zip"
proof=$(python3 "$script_root/sparkle_target_digest.py" --app "$next" --archive "$zip" --bundle-id "$bundle_id" --executable LiveWallStaging --build 9002)
read -r target_cdhash target_sha archive_sha <<< "$(python3 -c 'import json,sys; p=json.loads(sys.argv[1]); print(p["bundleCDHash"],p["executableSHA256"],p["archiveSHA256"])' "$proof")"
[[ $target_cdhash =~ ^[0-9a-f]{40}$ && $target_sha =~ ^[0-9a-f]{64}$ && $archive_sha =~ ^[0-9a-f]{64}$ && $(shasum -a 256 "$zip" | awk '{print $1}') == "$archive_sha" && $old_cdhash != "$target_cdhash" && $old_sha != "$target_sha" ]] || { echo 'Signed builds are invalid or not distinct.' >&2; exit 1; }
# Prove the *actual* archive's entire nested signature after safe extraction
# of this just-generated verified ZIP, not merely its source main executable.
# Retain the private extracted evidence and never launch it.
[[ "$(staging_private_stamp "$root" "$root")" == "$root_stamp" ]] || exit 1
mkdir "$root/archive-proof"
proof_stamp="$(staging_private_stamp "$root" "$root/archive-proof")" || exit 1
staging_extract_archive_proof "$root" "$root_stamp" "$proof_stamp" "$archive_sha"
extracted="$root/archive-proof/LiveWallStaging.app"
codesign --verify --deep --strict "$extracted"
[[ $(staging_framework_manifest "$extracted/Contents/Frameworks/Sparkle.framework") == "$vendor_manifest" &&
   $(staging_framework_manifest "$root/dist/Sparkle.framework") == "$vendor_manifest" ]] || { echo 'Extracted or pinned staging framework changed.' >&2; exit 1; }
extracted_proof=$(python3 "$script_root/sparkle_target_digest.py" --app "$extracted" --archive "$zip" --bundle-id "$bundle_id" --executable LiveWallStaging --build 9002)
[[ $extracted_proof == "$proof" ]] || { echo 'Extracted target proof differs.' >&2; exit 1; }
cmp -s "$root/.livewall-staging.json" "$extracted/Contents/Resources/QA-staging.json"
[[ $(cat "$extracted/Contents/Resources/QA-build") == 9002 ]] || exit 1
staging_proof_current "$root" "$root_stamp" "$proof_stamp" || exit 1
signer="$root/dist/bin/sign_update"
sig=$("$signer" --ed-key-file - -p "$zip" < "$key")
"$signer" --verify --ed-key-file - "$zip" "$sig" < "$key" >/dev/null
[[ $(shasum -a 256 "$zip" | awk '{print $1}') == "$archive_sha" ]] || { echo 'Verified target archive changed during signing.' >&2; exit 1; }
xml="$root/feed/appcast.xml"
python3 - "$xml" "$bundle_id" "$port" "$zip" "$sig" "$target_cdhash" "$target_sha" "$archive_sha" "$offer_policy" <<'PY'
import pathlib,sys,xml.etree.ElementTree as ET
path,bid,port,zip_path,sig,cdhash,sha,archive_sha,policy=sys.argv[1:]; ns='http://www.andymatuschak.org/xml-namespaces/sparkle'; lw='https://github.com/BelHetile/LiveWall/xml-namespaces/livewall'; ET.register_namespace('sparkle',ns); ET.register_namespace('livewall',lw)
def sp(k): return f'{{{ns}}}{k}'
r=ET.Element('rss',{'version':'2.0'}); c=ET.SubElement(r,'channel'); ET.SubElement(c,'title').text='Isolated full-product staging'; ET.SubElement(c,sp('bundleIdentifier')).text=bid
i=ET.SubElement(c,'item'); ET.SubElement(i,'title').text='Staging fixture 9002'; ET.SubElement(i,sp('version')).text='9002'; ET.SubElement(i,sp('shortVersionString')).text='9.0.2'; ET.SubElement(i,'description',{sp('format'):'plain-text'}).text='Disposable local full-product staging fixture.'
ET.SubElement(i,f'{{{lw}}}bundleCDHash').text=cdhash; ET.SubElement(i,f'{{{lw}}}executableSHA256').text=sha
if policy == 'fresh-archive-v1': ET.SubElement(i,f'{{{lw}}}archiveSHA256').text=archive_sha
elif policy != 'baseline': raise ValueError('Unknown staging offer policy')
ET.SubElement(i,'enclosure',{'url':f'http://127.0.0.1:{port}/update.zip','length':str(pathlib.Path(zip_path).stat().st_size),'type':'application/octet-stream',sp('edSignature'):sig}); ET.ElementTree(r).write(path,encoding='utf-8',xml_declaration=True)
PY
"$signer" --ed-key-file - "$xml" < "$key" >/dev/null
"$signer" --verify --ed-key-file - "$xml" < "$key" >/dev/null
chmod 600 "$xml"
if ! staging_remove_ephemeral_key "$root" "$root_stamp" "$key_stamp"; then
  key_stamp=
  echo 'Ephemeral test signer identity uncertain; fixture retained.' >&2
  exit 1
fi
key_stamp=
python3 - "$root" "$old_cdhash" "$old_sha" "$target_cdhash" "$target_sha" <<'PY'
import hashlib,json,pathlib,sys
root=pathlib.Path(sys.argv[1]); old_cd,old_sha,target_cd,target_sha=sys.argv[2:]
def sha(path): return hashlib.sha256(path.read_bytes()).hexdigest()
with (root/'offer-evidence.json').open('x') as f: json.dump({'protocol':2,'marker_sha256':sha(root/'.livewall-staging.json'),'appcast_sha256':sha(root/'feed'/'appcast.xml'),'archive_sha256':sha(root/'feed'/'update.zip'),'from_build':9001,'target_build':9002,'old_cdhash':old_cd,'old_sha256':old_sha,'target_cdhash':target_cd,'target_sha256':target_sha},f,separators=(',',':'),sort_keys=True)
PY
python3 "$script_root/qa-full-staging-feed.py" --verify "$root"
shasum -a 256 "$root/.livewall-staging.json" "$zip" "$xml"
printf 'Prepared offline-only disposable fixture %s\nValidated signed bundles and exact target digest in loopback appcast. No server, app or updater launched.\n' "$root"
