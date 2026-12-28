#!/bin/bash
# Real, local Sparkle update QA with a disposable minimal host (never LiveWall).
set -euo pipefail
umask 077
usage() {
  cat <<'HELP'
Usage: scripts/qa-sparkle.sh --dry-run HOST_BINARY SPARKLE_TAR_XZ
       scripts/qa-sparkle.sh --serve CASE HOST_BINARY SPARKLE_TAR_XZ
Cases: valid, cancel, current, downgrade, tampered, wrong-key, unsigned,
       bad-feed, wrong-id, offline.
Build the minimal example first: cargo build --locked --release -p livewall
  --features test-support --example updater_qa_host
Provide its binary and the official pinned Sparkle 2.11.1 tar.xz. No download.
--serve creates and launches a unique signed QA app from /private/tmp. Only
that app may update itself; its signed test feed and archive are local loopback.
Use its actual Check for Updates / native dialog / Quit QA buttons. Return to
this terminal and press Enter AFTER the QA app and its update dialogs have quit.
The server is limited to 240 seconds of interaction. Never run on a locked or
sleeping display. Neither production LiveWall nor its profile is accessed.
HELP
}
case "${1:-}" in
  --help|-h|'') usage; exit 0 ;;
  --dry-run) [[ $# == 3 ]] || { usage >&2; exit 64; }; mode=dry; case_name=valid; host=$2; archive=$3 ;;
  --serve) [[ $# == 4 ]] || { usage >&2; exit 64; }; mode=serve; case_name=$2; host=$3; archive=$4 ;;
  *) usage >&2; exit 64 ;;
esac
case "$case_name" in valid|cancel|current|downgrade|tampered|wrong-key|unsigned|bad-feed|wrong-id|offline) ;; *) usage >&2; exit 64 ;; esac
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || { echo 'Requires Apple Silicon macOS.' >&2; exit 1; }
script_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "$script_root/sparkle.sh"
[[ -f $host && ! -L $host && -x $host && $(basename "$host") == updater_qa_host ]] || { echo 'Expected compiled test-support example updater_qa_host.' >&2; exit 1; }
[[ " $(lipo -archs "$host") " == *" arm64 "* ]] || exit 1
sparkle_verify_archive "$archive"
if [[ $mode == dry ]]; then echo "Preflight passed: native QA example, pinned Sparkle $SPARKLE_VERSION archive. No files written or app launched."; exit 0; fi
awake() {
  [[ $(stat -f %Su /dev/console) == "$(id -un)" ]] && /usr/bin/osascript -l JavaScript <<'JXA' | /usr/bin/grep -qx true
ObjC.import('CoreGraphics'); ObjC.import('Foundation'); ObjC.import('AppKit');
var raw=$.CGSessionCopyCurrentDictionary(); if (!raw) throw Error('No current GUI session');
var d=ObjC.castRefToObject(raw), get=k=>{var v=d.objectForKey(k);return v&&!v.isNil()?ObjC.unwrap(v):null;};
Boolean(get('kCGSSessionOnConsoleKey') && get('kCGSessionLoginDoneKey') && !get('CGSSessionScreenIsLocked') && !$.CGDisplayIsAsleep($.CGMainDisplayID()) && $.NSScreen.screens.count>0)
JXA
}
awake || { echo 'Current GUI session unavailable, locked or asleep.' >&2; exit 1; }
# Only one QA host per login session; do not query or stop the installed app.
rc=0; pgrep -u "$(id -u)" -f '(^|/)LiveWallUpdaterQA([[:space:]]|$)' >/dev/null || rc=$?
[[ $rc == 1 ]] || { echo 'Existing QA host or inconclusive process check.' >&2; exit 1; }
raw=$(pmset -g batt)
pct=$(printf '%s\n' "$raw" | sed -nE 's/.*[^0-9]([0-9]{1,3})%;.*/\1/p' | head -n 1)
[[ $raw == *"'AC Power'"* || ( $pct =~ ^[0-9]+$ && $pct -ge 60 ) ]] || { echo 'Battery below 60% or unknown power source.' >&2; exit 1; }
root=$(mktemp -d /private/tmp/livewall-updater-qa.XXXXXXXX)
[[ $root == /private/tmp/livewall-updater-qa.* && -d $root && ! -L $root && $(cd "$root" && pwd -P) == "$root" ]] || exit 1
nonce=${root##*.}; bundle_id="io.github.belhetile.livewall.qa.updater.$nonce"
app="$root/LiveWallUpdaterQA.app"; next="$root/next/LiveWallUpdaterQA.app"
server_pid=''; finished=0; initial_info=''; marker_sha=''
cleanup() {
  local result=$? rc=0 active=''
  trap - EXIT
  if [[ -n $server_pid ]]; then kill -TERM "$server_pid" 2>/dev/null || true; wait "$server_pid" 2>/dev/null || true; fi
  # Only the unique disposable app was launched. Do not terminate an updater
  # mid-install; retain its private root if it hasn't quit or state is uncertain.
  active=$(pgrep -u "$(id -u)" -f '(^|/)LiveWallUpdaterQA([[:space:]]|$)' 2>/dev/null) || rc=$?
  if [[ $rc != 1 || -n $active ]]; then
    echo "QA app still running or process status uncertain; quit it normally. Private fixture retained: $root" >&2
    exit 1
  fi
  # Finish only after the transient, unique QA Sparkle helper also exits.
  # If its process identity cannot be checked, keep the exact private fixture.
  rc=0; active=$(pgrep -u "$(id -u)" -f "$root/|$bundle_id" 2>/dev/null) || rc=$?
  if [[ $rc != 1 || -n $active ]]; then
    echo "QA-specific process still present or status uncertain; private fixture retained: $root" >&2
    exit 1
  fi
  # Print only synthetic evidence, never private signing material or user data.
  if [[ -f $root/state/launches.tsv ]]; then cat "$root/state/launches.tsv"; fi
  if [[ -f $app/Contents/Info.plist ]]; then
    local installed_build actual_marker actual_info expected_build=9001 expected_info=$initial_info
    installed_build=$(/usr/libexec/PlistBuddy -c 'Print CFBundleVersion' "$app/Contents/Info.plist") || result=1
    actual_marker=$(shasum -a 256 "$root/state/marker.txt" | awk '{print $1}') || result=1
    actual_info=$(shasum -a 256 "$app/Contents/Info.plist" | awk '{print $1}') || result=1
    echo "Final build: $installed_build"
    codesign --verify --deep --strict "$app" || result=1
    echo "Marker SHA256: $actual_marker"
    echo "Info SHA256: $actual_info"
    if [[ $finished == 1 ]]; then
      if [[ $case_name == valid ]]; then
        expected_build=9002
        expected_info=$(shasum -a 256 "$next/Contents/Info.plist" | awk '{print $1}') || result=1
        grep -Eq '^9002[[:space:]][0-9]+[[:space:]]launch[[:space:]]Ok\(\)' "$root/state/launches.tsv" || result=1
      fi
      [[ $installed_build == "$expected_build" && $actual_marker == "$marker_sha" && $actual_info == "$expected_info" ]] || result=1
      grep -Eq '^[0-9]+[[:space:]][0-9]+[[:space:]]check_result[[:space:]]Ok\(\)' "$root/state/launches.tsv" || result=1
      grep -Eq '^/appcast.xml[[:space:]](200|503)$' "$root/state/http.tsv" || result=1
      [[ $result == 0 ]] && echo 'Expected fixture-state assertions passed; evaluate the native dialog separately.'
    fi
  fi
  if [[ -f $root/state/http.tsv ]]; then cat "$root/state/http.tsv"; fi
  # Only exact per-run QA preferences/cache. Never delete generic Sparkle or
  # real LiveWall paths. Test keys exist exclusively beneath the private root.
  defaults delete "$bundle_id" >/dev/null 2>&1 || true
  local pref="$HOME/Library/Preferences/$bundle_id.plist" item
  if [[ -f $pref && ! -L $pref ]]; then rm -f -- "$pref"; fi
  for item in "$HOME/Library/Caches/$bundle_id" "$HOME/Library/HTTPStorages/$bundle_id" \
      "$HOME/Library/WebKit/$bundle_id" "$HOME/Library/Saved Application State/$bundle_id.savedState"; do
    if [[ -d $item && ! -L $item && $(cd "$item" && pwd -P) == "$item" ]]; then rm -rf -- "$item"; fi
  done
  if [[ -d $root && ! -L $root && $(cd "$root" && pwd -P) == "$root" ]]; then rm -rf -- "$root"; else result=1; fi
  [[ $finished == 1 ]] || result=1
  exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT TERM HUP
mkdir "$root/state" "$root/feed" "$root/dist" "$root/next"
printf 'isolated QA state survives relaunch\n' > "$root/state/marker.txt"
marker_sha=$(shasum -a 256 "$root/state/marker.txt" | awk '{print $1}')
echo "Initial marker SHA256: $marker_sha"
tar -xf "$archive" -C "$root/dist"
sparkle_validate_distribution "$root/dist"
# Generate ephemeral keys, not using the login keychain or real signing keys.
public_key=$(/usr/bin/swift -e 'import Foundation; import CryptoKit; let key=Curve25519.Signing.PrivateKey(); try Data(key.rawRepresentation.base64EncodedString().utf8).write(to:URL(fileURLWithPath:CommandLine.arguments[1]),options:.withoutOverwriting); print(key.publicKey.rawRepresentation.base64EncodedString())' "$root/key")
chmod 600 "$root/key"
# A bounded local HTTP responder. No directory listing, traversal, redirects,
# external connections, private key or state serving.
python3 - "$root" "$case_name" <<'PY' &
import http.server, pathlib, sys, shutil, socketserver
root=pathlib.Path(sys.argv[1]); case=sys.argv[2]
class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_): pass
    def do_GET(self):
        name={'/appcast.xml':'appcast.xml','/update.zip':'update.zip'}.get(self.path)
        status=503 if case=='offline' else 200 if name and (root/'feed'/name).is_file() else 404
        with (root/'state/http.tsv').open('a') as log: log.write(f'{self.path if name else "other"}\t{status}\n')
        if status!=200: self.send_error(status); return
        path=root/'feed'/name; self.send_response(200)
        self.send_header('Content-Type','application/rss+xml' if name.endswith('.xml') else 'application/zip')
        self.send_header('Content-Length',str(path.stat().st_size)); self.end_headers()
        with path.open('rb') as f: shutil.copyfileobj(f,self.wfile)
class Server(http.server.ThreadingHTTPServer):
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name='127.0.0.1'; self.server_port=self.server_address[1]
with Server(('127.0.0.1',0),Handler) as server:
    (root/'port').write_text(str(server.server_port)); server.serve_forever()
PY
server_pid=$!
for _ in {1..100}; do [[ -s $root/port ]] && break; kill -0 "$server_pid"; sleep .1; done
port=$(cat "$root/port"); [[ $port =~ ^[0-9]+$ && $port -gt 0 ]] || exit 1
feed="http://127.0.0.1:$port/appcast.xml"
make_bundle() {
  local target=$1 build=$2 version=$3
  mkdir -p "$target/Contents/MacOS" "$target/Contents/Frameworks" "$target/Contents/Resources"
  cp "$host" "$target/Contents/MacOS/LiveWallUpdaterQA"
  printf '%s\n' "$build" > "$target/Contents/Resources/QA-build"
  /usr/bin/ditto "$root/dist/Sparkle.framework" "$target/Contents/Frameworks/Sparkle.framework"
  cp "$root/dist/LICENSE" "$target/Contents/Resources/Sparkle-LICENSE.txt"
  python3 - "$target/Contents/Info.plist" "$bundle_id" "$feed" "$public_key" "$build" "$version" <<'PY'
import plistlib,sys
path,bid,feed,pub,build,version=sys.argv[1:]
p={'CFBundleIdentifier':bid,'CFBundleExecutable':'LiveWallUpdaterQA','CFBundleName':'LiveWall Updater QA','CFBundleDisplayName':'LiveWall Updater QA','CFBundlePackageType':'APPL','CFBundleVersion':build,'CFBundleShortVersionString':version,'LSMinimumSystemVersion':'15.0','SUFeedURL':feed,'SUPublicEDKey':pub,'SUSignedFeedFailureExpirationInterval':0,'NSAppTransportSecurity':{'NSAllowsLocalNetworking':True}}
for key in ('SUVerifyUpdateBeforeExtraction','SURequireSignedFeed','SURequireFeedBundleIdentifier'): p[key]=True
for key in ('SUAllowsKeyRotationBeforeExtraction','SUAllowsPackageUpdates','SUEnableJavaScript','SUEnableAutomaticChecks','SUAllowsAutomaticUpdates','SUAutomaticallyUpdate','SUEnableSystemProfiling'): p[key]=False
with open(path,'wb') as f: plistlib.dump(p,f)
PY
  if ! otool -l "$target/Contents/MacOS/LiveWallUpdaterQA" | grep -F 'path @executable_path/../Frameworks ' >/dev/null; then
    install_name_tool -add_rpath '@executable_path/../Frameworks' "$target/Contents/MacOS/LiveWallUpdaterQA"
  fi
  codesign --force --sign - "$target"
  codesign --verify --deep --strict "$target"
}
make_bundle "$app" 9001 9.0.1
build=9002; version=9.0.2
case "$case_name" in current) build=9001; version=9.0.1 ;; downgrade) build=9000; version=9.0.0 ;; esac
make_bundle "$next" "$build" "$version"
zip="$root/feed/update.zip"
/usr/bin/ditto -c -k --sequesterRsrc --keepParent "$next" "$zip"
signer="$root/dist/bin/sign_update"
sig=$("$signer" --ed-key-file - -p "$zip" < "$root/key")
"$signer" --verify --ed-key-file - "$zip" "$sig" < "$root/key" >/dev/null
if [[ $case_name == wrong-key ]]; then
  /usr/bin/swift -e 'import Foundation; import CryptoKit; let key=Curve25519.Signing.PrivateKey(); try Data(key.rawRepresentation.base64EncodedString().utf8).write(to:URL(fileURLWithPath:CommandLine.arguments[1]),options:.withoutOverwriting)' "$root/wrong-key"
  sig=$("$signer" --ed-key-file - -p "$zip" < "$root/wrong-key")
elif [[ $case_name == unsigned ]]; then sig='';
elif [[ $case_name == tampered ]]; then
  python3 - "$zip" <<'PY'
import pathlib,sys
p=pathlib.Path(sys.argv[1]); b=bytearray(p.read_bytes()); b[len(b)//2]^=1; p.write_bytes(b)
PY
fi
xml="$root/feed/appcast.xml"
python3 - "$xml" "$bundle_id" "$case_name" "$build" "$version" "$port" "$zip" "$sig" <<'PY'
import pathlib,sys,xml.etree.ElementTree as ET
path,bid,case,build,version,port,zip_path,sig=sys.argv[1:]; ns='http://www.andymatuschak.org/xml-namespaces/sparkle'; ET.register_namespace('sparkle',ns)
def sp(k): return f'{{{ns}}}{k}'
r=ET.Element('rss',{'version':'2.0'}); c=ET.SubElement(r,'channel'); ET.SubElement(c,'title').text='Isolated Sparkle QA'; ET.SubElement(c,sp('bundleIdentifier')).text=bid if case!='wrong-id' else bid+'.wrong'
i=ET.SubElement(c,'item'); ET.SubElement(i,'title').text=f'QA build {build}'; ET.SubElement(i,sp('version')).text=build; ET.SubElement(i,sp('shortVersionString')).text=version; ET.SubElement(i,'description').text='Local disposable test bundle only.'
e={'url':f'http://127.0.0.1:{port}/update.zip','length':str(pathlib.Path(zip_path).stat().st_size),'type':'application/octet-stream'}
if sig: e[sp('edSignature')]=sig
ET.SubElement(i,'enclosure',e); ET.ElementTree(r).write(path,encoding='utf-8',xml_declaration=True)
PY
"$signer" --ed-key-file - "$xml" < "$root/key" >/dev/null
"$signer" --verify --ed-key-file - "$xml" < "$root/key" >/dev/null
if [[ $case_name == bad-feed ]]; then
  python3 - "$xml" <<'PYBAD'
import pathlib,sys
p=pathlib.Path(sys.argv[1]); data=p.read_bytes(); changed=data.replace(b'Isolated Sparkle QA',b'Altered Sparkle QA',1); assert changed != data; p.write_bytes(changed)
PYBAD
fi
# Remove ephemeral signing material before launching Sparkle.
rm -f -- "$root/key" "$root/wrong-key"
echo "Case: $case_name. QA bundle: $app"
echo "Bundle ID: $bundle_id. Initial build: 9001, offered build: $build. Local port: $port"
initial_info=$(shasum -a 256 "$app/Contents/Info.plist" | awk '{print $1}')
echo "Initial Info SHA256: $initial_info"
awake || { echo 'GUI unavailable; refusing to launch.' >&2; exit 1; }
/usr/bin/open -n "$app"
echo 'Use the QA window and Sparkle dialogs; Quit QA, then press Enter here (240s limit).'
if read -r -t 240 _; then finished=1; else echo 'Timed out; see cleanup warning if QA app is still running.' >&2; fi
