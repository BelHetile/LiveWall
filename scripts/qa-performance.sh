#!/bin/bash
# Real, isolated Mac benchmark. Never wake/unlock the Mac or change macOS power settings.
set -euo pipefail

usage() {
  cat <<'HELP'
Usage: bash scripts/qa-performance.sh --dry-run
       bash scripts/qa-performance.sh --run [--guided] [--extended]
              [--samples 3..10] [--min-battery 25..100] [--output NEW_FILE]

Without --run this script does not launch LiveWall or assign a wallpaper.
--run temporarily applies generated, silent synthetic wallpapers and verifies rollback.
--guided offers bounded, user-driven power/window/lock observations; no system changes.
--extended includes a local-only WebKit page and minimal scene (no external assets).
Defaults: 6 samples/state at ~1s intervals, stop below 60% on battery/UPS.
Run from an unlocked, awake, single-display Apple Silicon Mac with LiveWall closed.
Requires a locally built signed bundle, jq and FFmpeg with hevc_videotoolbox.
Report: a new owner-only TSV file in a temporary directory, or --output NEW_FILE.
HELP
}

mode=help guided=0 extended=0 samples=6 min_battery=60 output=''
while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --dry-run|--run) [[ $mode == help ]] || { usage >&2; exit 64; }; mode=${1#--} ;;
    --guided) guided=1 ;;
    --extended) extended=1 ;;
    --samples|--min-battery|--output)
      [[ $# -ge 2 && -n $2 ]] || { usage >&2; exit 64; }
      case "$1" in --samples) samples=$2 ;; --min-battery) min_battery=$2 ;; --output) output=$2 ;; esac
      shift ;;
    *) usage >&2; exit 64 ;;
  esac
  shift
done
[[ $samples =~ ^[0-9]{1,2}$ && $min_battery =~ ^[0-9]{1,3}$ ]] || { usage >&2; exit 64; }
samples=$((10#$samples)); min_battery=$((10#$min_battery))
(( samples >= 3 && samples <= 10 && min_battery >= 25 && min_battery <= 100 )) || { usage >&2; exit 64; }
if [[ $mode == help ]]; then usage; exit 0; fi
[[ $guided == 0 || $mode != run || -t 0 ]] || { echo '--guided requires a terminal.' >&2; exit 64; }
[[ -z $output || $output == /* ]] || output="$PWD/$output"
cd "$(dirname "$0")/.."
root=$PWD
bundle="$root/build/LiveWall.app"
bin="$bundle/Contents/MacOS"
real_data="$HOME/Library/Application Support/LiveWall"

# Read only these public, non-identifying session flags. The lock flag may be
# absent on a logged-in, unlocked console; console/login and display checks must pass.
session_state() {
  /usr/bin/osascript -l JavaScript <<'JXA'
ObjC.import('CoreGraphics'); ObjC.import('Foundation'); ObjC.import('AppKit');
var raw = $.CGSessionCopyCurrentDictionary();
if (!raw) throw Error('No current GUI session');
var d = ObjC.castRefToObject(raw);
var get = function (key) { var v = d.objectForKey(key); return v && !v.isNil() ? ObjC.unwrap(v) : null; };
var main = $.CGMainDisplayID();
if (!main) throw Error('No main display');
JSON.stringify({console:get('kCGSSessionOnConsoleKey'),login:get('kCGSessionLoginDoneKey'),
  locked:get('CGSSessionScreenIsLocked'),asleep:Boolean($.CGDisplayIsAsleep(main)),displays:Number($.NSScreen.screens.count)});
JXA
}
awake() {
  [[ "$(stat -f %Su /dev/console)" == "$(id -un)" ]] &&
    session_state | jq -e '(.console == true or .console == 1) and (.login == true or .login == 1) and (.locked == null or .locked == false or .locked == 0) and .asleep == false and .displays == 1' >/dev/null
}
no_livewall() {
  local rc=0
  pgrep -u "$(id -u)" -x LiveWall >/dev/null || rc=$?
  [[ $rc == 1 ]] || { echo "Existing LiveWall or process check inconclusive (pgrep=$rc); refusing launch." >&2; return 1; }
}
# Never report pmset's remaining-time estimate as app energy or battery drain.
power_state() {
  local raw supply pct
  raw=$(pmset -g batt) || return 1
  case "$raw" in *"'Battery Power'"*) supply=battery ;; *"'AC Power'"*) supply=ac ;; *"'UPS Power'"*) supply=ups ;; *) return 1 ;; esac
  pct=$(printf '%s\n' "$raw" | sed -nE 's/.*[^0-9]([0-9]{1,3})%;.*/\1/p' | head -n 1)
  if [[ ! $pct =~ ^[0-9]{1,3}$ ]]; then [[ $supply == ac ]] || return 1; pct=NA; fi
  printf '%s %s\n' "$supply" "$pct"
}
power_safe() {
  local value supply pct
  value=$(power_state) || { echo 'Cannot read power source/charge.' >&2; return 1; }
  read -r supply pct <<<"$value"
  if [[ $supply != ac ]] && (( 10#$pct < min_battery )); then
    echo "Battery/UPS below ${min_battery}%: safely stop." >&2; return 1
  fi
  printf '%s %s\n' "$supply" "$pct"
}
preflight() {
  local bad=0
  [[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || { echo 'Requires Apple Silicon macOS.' >&2; return 1; }
  (( $(sw_vers -productVersion | cut -d. -f1) >= 15 )) || { echo 'Requires macOS 15+.' >&2; return 1; }
  for cmd in jq ffmpeg; do command -v "$cmd" >/dev/null || { echo "Missing $cmd (install independently, no automatic downloads)." >&2; bad=1; }; done
  [[ -x $bin/LiveWall && -x $bin/lwctl ]] && codesign --verify --deep --strict "$bundle" >/dev/null 2>&1 || { echo 'Missing or invalid signed build; run scripts/build.sh without --install.' >&2; bad=1; }
  no_livewall || bad=1
  [[ ! -e $real_data/swap-state.json && ! -L $real_data/swap-state.json ]] || { echo 'The regular app has pending desktop restoration; test refused.' >&2; bad=1; }
  awake || { echo 'Desktop is locked/asleep/unavailable, not the current console user, or not single-display; test refused.' >&2; bad=1; }
  power_safe || bad=1
  [[ $bad == 0 ]]
}
if [[ $mode == dry-run ]]; then
  echo 'Dry run: read-only preflight; no output file, app launch, wallpaper or fixture generation.'
  preflight && { echo 'Ready for --run after explicit approval.'; exit 0; }
  echo 'Blocked: resolve preflight checks before --run.' >&2; exit 1
fi
preflight

umask 077
if [[ -z $output ]]; then output="$(mktemp -d /tmp/lwperf-results.XXXXXXXX)/report.tsv"; fi
# Noclobber opens the report descriptor atomically: never overwrite an existing report/file.
[[ ! -e $output && ! -L $output ]] || { echo 'Report path already exists.' >&2; exit 1; }
set -C
exec 3> "$output"
set +C
printf 'Report: %s\n' "$output"
now_ms() { /usr/bin/perl -MTime::HiRes=time -e 'printf "%.0f\n", time()*1000'; }
record() {
  local type=$1 label=$2 stamp; shift 2
  stamp=$(now_ms) || exit 1
  { printf '%s\t%s\t%s' "$type" "$stamp" "$label"; printf '\t%s' "$@"; printf '\n'; } >&3 || exit 1
}
record meta schema 'LiveWall QA performance/1'
record meta commit "$(git rev-parse --short HEAD)"
record meta binary-sha256 "$(shasum -a 256 "$bin/LiveWall" | awk '{print $1}')"
record meta platform "$(sw_vers -productVersion) arm64"
record meta sample-method 'ps %cpu (one core=100%), rss KiB; ~1s interval; filtered IPC before/after'
record meta sample-count "$samples"
record meta power-cutoff "$min_battery"
record meta baseline-no-app "$(power_state)" 'CPU/RSS not applicable'

profile=$(mktemp -d /tmp/lwperf.XXXXXXXX)
export LIVEWALL_DATA_DIR="$profile/data" LIVEWALL_SOCKET="$profile/ipc.sock" LW_UI_WINDOW_FILE="$profile/window-id"
unset LW_UI_SETTINGS LW_UI_SCOPE LW_UI_FOLDER LW_UI_SEARCH LW_UI_SELECT LW_UI_SIZE LIVEWALL_TEST_UNLOCKED LIVEWALL_BREW LIVEWALL_BREW_RECORD
pid='' before_desktop='' before_user='' before_login='' web_id=''
# No Apple Events, wallpaper bytes, or raw user URLs in the report. Compare only hashes.
desktop_fingerprint() {
  /usr/bin/osascript -l JavaScript <<'JXA' | /usr/bin/shasum -a 256
ObjC.import('AppKit');
var screens = $.NSScreen.screens, result = [];
for (var i = 0; i < screens.count; i++) {
  var screen = screens.objectAtIndex(i);
  var id = ObjC.unwrap(screen.deviceDescription.objectForKey('NSScreenNumber').stringValue);
  var url = $.NSWorkspace.sharedWorkspace.desktopImageURLForScreen(screen);
  result.push([id, url.isNil() ? null : ObjC.unwrap(url.absoluteString)]);
}
if (!result.length || result.some(function (item) { return !item[1]; })) throw Error('Could not read all wallpaper URLs');
JSON.stringify(result.sort());
JXA
}
user_fingerprint() {
  local path digest
  for path in "$real_data/settings.json" "$real_data/library.json" "$real_data/swap-state.json" \
      "/Applications/LiveWall.app/Contents/MacOS/LiveWall" "$HOME/Applications/LiveWall.app/Contents/MacOS/LiveWall"; do
    if [[ -f $path ]]; then digest=$(shasum -a 256 "$path" | awk '{print $1}') || return 1; printf '%s\n' "$digest"; else printf '%s\n' absent; fi
  done | shasum -a 256
}
# lwctl itself has a socket timeout. A shorter process-local alarm bounds harness operations.
bounded() { /usr/bin/perl -e 'alarm shift @ARGV; exec @ARGV or die "exec failed: $!\n"' "$@"; }
ctl() { bounded 12 "$bin/lwctl" --json "$@"; }
data() { ctl "$@" | jq -ce 'select(.status == "ok") | .data'; }
login_status() { data login-item get | jq -er '.status'; }
only_own_app() { [[ -n $pid ]] && [[ "$(pgrep -u "$(id -u)" -x LiveWall)" == "$pid" ]]; }
stop_app() {
  [[ -n $pid ]] || return 0
  if kill -0 "$pid" 2>/dev/null; then
    # Do not signal a different process if the child has exited and its PID was reused.
    jobs -p | grep -Fxq "$pid" || { echo 'Cannot prove child ownership.' >&2; return 1; }
    kill -TERM "$pid" 2>/dev/null || true
    for _ in {1..100}; do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
    if kill -0 "$pid" 2>/dev/null; then echo 'Test app did not quit normally; retain the profile.' >&2; return 1; fi
  fi
  wait "$pid" 2>/dev/null || true
  pid=''
}
finish() {
  local result=$? after cleanup_ok=1
  trap - EXIT INT TERM
  set +e
  # A local web page can create a WebKit store keyed by the synthetic item UUID.
  # Request normal removal of that test item; never manipulate WebKit system files.
  if [[ -n $web_id ]]; then
    if only_own_app && data library remove "$web_id" | jq -e '.removed == 1' >/dev/null; then sleep 4; else echo 'Local page cleanup could not be verified.' >&2; cleanup_ok=0; fi
  fi
  # An unexpected app exit cannot count as a verified login baseline comparison.
  if [[ -n $before_login ]]; then
    if ! only_own_app || ! after=$(login_status) || [[ $after != "$before_login" ]]; then echo 'Login verification failed or unavailable.' >&2; cleanup_ok=0; fi
  elif [[ -n $pid ]]; then
    echo 'Login baseline not captured.' >&2; cleanup_ok=0
  fi
  stop_app || cleanup_ok=0
  if [[ -n $before_desktop ]]; then
    after=$(desktop_fingerprint) && [[ $after == "$before_desktop" ]] || { echo 'Desktop restoration not verified.' >&2; cleanup_ok=0; }
  fi
  if [[ -n $before_user ]]; then
    after=$(user_fingerprint) && [[ $after == "$before_user" ]] || { echo 'Real-profile/install fingerprint check failed.' >&2; cleanup_ok=0; }
  fi
  if [[ -e $LIVEWALL_DATA_DIR/swap-state.json || -L $LIVEWALL_DATA_DIR/swap-state.json ]]; then echo 'Outstanding test swap state.' >&2; cleanup_ok=0; fi
  no_livewall || cleanup_ok=0
  if [[ $cleanup_ok == 1 && ( $result == 0 || $result == 75 ) && $profile == /tmp/lwperf.???????? && ! -L $profile ]]; then
    rm -rf -- "$profile" || cleanup_ok=0
  else
    echo "Retained owner-only QA profile for diagnosis/restoration: $profile" >&2
  fi
  [[ $cleanup_ok == 1 ]] || result=1
  record cleanup result "$result" "rollback-verified=$cleanup_ok" "$(power_state || echo unknown)"
  echo "Report saved: $output"; exit "$result"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Hard limits are checked at phase boundaries; individual tools and guided input are bounded.
# Natural system sleep can suspend this process; no wake assertion is taken.
deadline=$((SECONDS + 300 + 300 * guided))
check_runtime() {
  local allow_locked=${1:-0}
  (( SECONDS < deadline )) || { echo 'Benchmark time limit reached.' >&2; exit 75; }
  only_own_app || { echo 'Expected isolated LiveWall is absent or another instance started.' >&2; exit 1; }
  power_safe >/dev/null || exit 75
  if [[ $allow_locked == 0 ]]; then awake || { echo 'Desktop no longer awake/unlocked/current; stopping.' >&2; exit 75; }; fi
}

# Hardware-only, bounded synthetic input generation. Neither remote URLs nor user media are accepted.
material="$profile/fixtures"
mkdir -p "$material" "$LIVEWALL_DATA_DIR"
encoders=$(ffmpeg -hide_banner -encoders 2>/dev/null)
grep -q hevc_videotoolbox <<<"$encoders" || { echo 'Hardware HEVC encoder required; no software fallback.' >&2; exit 1; }
ff() { bounded 45 ffmpeg -nostdin -hide_banner -loglevel error -n "$@"; }
ff -f lavfi -i testsrc2=size=3840x2160:rate=60 -t 1 -an -c:v hevc_videotoolbox -b:v 4000k -pix_fmt yuv420p -tag:v hvc1 "$material/4k60.mp4"
ff -f lavfi -i testsrc2=size=1920x1080:rate=30 -t 3 -an -c:v hevc_videotoolbox -b:v 1500k -pix_fmt yuv420p -tag:v hvc1 "$material/1080p30.mp4"
ff -f lavfi -i testsrc2=size=480x300:rate=1 -frames:v 1 "$material/still.png"
ff -f lavfi -i testsrc2=size=320x240:rate=50 -t 1 -an -loop 0 "$material/fast.gif"
for f in 4k60.mp4 1080p30.mp4 still.png fast.gif; do record fixture "$f" "$(shasum -a 256 "$material/$f" | awk '{print $1}')"; done
if [[ $extended == 1 ]]; then
  mkdir -p "$material/web" "$material/scene" "$material/engine/shaders" "$material/engine/materials/util"
  printf '%s\n' '{"type":"web","file":"index.html","title":"QA-local-web"}' > "$material/web/project.json"
  cat > "$material/web/index.html" <<'HTML'
<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'none'">
<title>QA synthetic local animation</title><style>body{background:#18273e;color:white;font:50px monospace}#dot{position:absolute;background:#c387bf;width:70px;height:70px;top:50vh;border-radius:50%}</style>
<p id="reading">Starting local animation</p><div id="dot"></div><script>
let count=0,last=0,fps='pending',measured=0;window.wallpaperPropertyListener={applyGeneralProperties(v){if(v.fps)fps=v.fps;}};
function loop(t){if(!last)last=t;count++;if(t-last>=1000){measured=(count*1000/(t-last)).toFixed(1);last=t;count=0;}document.getElementById('reading').textContent='Target '+fps+' | callbacks/s '+measured;document.getElementById('dot').style.transform='translateX('+Math.round(30+280*(1+Math.sin(t/600)))+'px)';requestAnimationFrame(loop);}requestAnimationFrame(loop);
</script>
HTML
  printf '%s\n' '{"type":"scene","file":"scene.json","title":"QA-local-scene"}' > "$material/scene/project.json"
  printf '%s\n' '{"general":{"clearcolor":"1 0.5 0","orthogonalprojection":{"width":1280,"height":720}},"objects":[]}' > "$material/scene/scene.json"
  touch "$material/engine/shaders/common.h" "$material/engine/materials/util/white.tex"
fi
# Seed a fresh disposable manifest explicitly before settings; never overwrite it.
(set -o noclobber; printf '%s\n' '{"v":1,"items":[],"folders":[],"placement":{}}' > "$LIVEWALL_DATA_DIR/library.json")
# Disable default global hotkeys and all audio; no external permission/installer requested.
cat > "$LIVEWALL_DATA_DIR/settings.json" <<'JSON'
{"open_library_at_launch":false,"dock_icon":false,"muted":true,"volume":0,"optimize_on_import":false,"pause_when_focused":false,"pause_when_maximized":false,"pause_when_fullscreen":false,"pause_when_hot":true,"stop_after_seconds":8,"auto_rotate":false,"adaptive_fps":false,"scenes":{"listen":false,"fps_limit":15},"hotkeys":{"next":null,"previous":null,"pause":null,"mute":null,"random":null,"volume_up":null,"volume_down":null,"lock":null}}
JSON
# Re-check after generation and capture the independent baseline immediately before launch.
preflight
before_user=$(user_fingerprint)
before_desktop=$(desktop_fingerprint)
no_livewall; awake
start=$(now_ms)
"$bin/LiveWall" >> "$profile/app.log" 2>&1 & pid=$!
startup_deadline=$((SECONDS+20)); ready=0
while (( SECONDS < startup_deadline )); do
  kill -0 "$pid" 2>/dev/null || { echo 'Test app exited at startup.' >&2; exit 1; }
  if [[ -S $LIVEWALL_SOCKET && -s $LW_UI_WINDOW_FILE ]] && bounded 2 "$bin/lwctl" --json status | jq -e '.status == "ok"' >/dev/null; then ready=1; break; fi
  sleep .1
done
[[ $ready == 1 ]] || { echo 'Startup/IPC readiness failed.' >&2; exit 1; }
record timing startup "$(( $(now_ms) - start ))" ready
before_login=$(login_status)
data settings get | jq -e '.open_library_at_launch == false and .muted == true and .scenes.listen == false and (.hotkeys | all(.[]; . == null))' >/dev/null

# Strip foreground/running app IDs, Space/window identifiers, paths and pause reason text.
state() {
  local s c r w
  s=$(data status) && c=$(data current) && r=$(data rules) && w=$(data windows) || return 1
  jq -cn --argjson s "$s" --argjson c "$c" --argjson r "$r" --argjson w "$w" '
    {status:{playing:$s.playing,paused:$s.paused,surfaces:$s.surfaces,app_nap_token:$s.app_nap_token,
      paused_by:[$s.paused_by[]? | if contains("app:") then "app-rule" else . end]},
     current:{kind:$c.kind,ready:$c.ready,rate:$c.rate},
     rules:{action:$r.action.action,cause:(if ($r.action.cause|type)=="object" or (($r.action.cause // "")|tostring|contains("app:")) then "app-rule" else $r.action.cause end),
       limited_power:$r.limited_power,adaptive_fps:$r.adaptive_fps,scene_fps_target:$r.scene_fps_target,gif_fps_limit:$r.gif_fps_limit,
       low_power:$r.snapshot.low_power,thermal_hot:$r.snapshot.thermal_hot,fullscreen:$r.snapshot.fullscreen,coverage:$r.snapshot.coverage,
       occluded:$r.snapshot.occluded,display_asleep:$r.snapshot.display_asleep,screen_locked:$r.snapshot.screen_locked,screensaver:$r.snapshot.screensaver,geometry_polling:$r.geometry_polling},
     active_windows:[$w.windows[]?|select(.active)|{ready,rate}],nodes:[$w.nodes[]?|{kind,layers,current:(.item==$c.item)}]}'
}
summary() {
  awk '{ a[NR]=$1; b[NR]=$2/1024; n=NR }
    function sort(v,n, i,j,x){for(i=2;i<=n;i++){x=v[i];j=i-1;while(j>0&&v[j]>x){v[j+1]=v[j];j--}v[j+1]=x}}
    END{if(!n)exit 1;sort(a,n);sort(b,n);i=int((n+1)/2);j=int((n+2)/2);printf "%d\t%.2f\t%.2f\t%.2f\t%.2f\t%.2f\t%.2f",n,(a[i]+a[j])/2,a[1],a[n],(b[i]+b[j])/2,b[1],b[n]}' "$1"
}
sample_state() {
  local label=$1 n=$2 watch=${3:-0} i cpu rss stat out snapshot power start_snapshot
  check_runtime "$watch"
  snapshot=$(state) || exit 1; power=$(power_state) || exit 1
  record state "$label-start" "$power" "$snapshot"
  start_snapshot=$snapshot
  : > "$profile/samples"
  for ((i=1;i<=n;i++)); do
    (( SECONDS < deadline )) || exit 75
    only_own_app || exit 1
    stat=$(ps -p "$pid" -o %cpu=,rss=) || exit 1
    read -r cpu rss <<< "$stat"
    [[ $cpu =~ ^[0-9]+([.][0-9]+)?$ && $rss =~ ^[0-9]+$ ]] || exit 1
    printf '%s\t%s\n' "$cpu" "$rss" >> "$profile/samples"
    record sample "$label" "$i" "$cpu" "$rss"
    if [[ $watch == 1 ]]; then
      power_safe >/dev/null || exit 75
      snapshot=$(state) || exit 1; power=$(power_state) || exit 1
      record state "$label-watch-$i" "$power" "$snapshot"
    fi
    (( i == n )) || sleep 1
  done
  out=$(summary "$profile/samples") || exit 1
  record summary "$label" "$out"
  printf '%s: n/CPU median/min/max/RSS MiB median/min/max: %s\n' "$label" "$out"
  snapshot=$(state) || exit 1; power=$(power_state) || exit 1
  record state "$label-end" "$power" "$snapshot"
  if [[ $watch == 1 ]]; then
    record evidence "$label" transition-watch-not-steady
  elif ! jq -en --argjson a "$start_snapshot" --argjson b "$snapshot" '[$a.status.playing,$a.current.ready,$a.current.rate,$a.rules.action,$a.rules.cause,$a.rules.limited_power] == [$b.status.playing,$b.current.ready,$b.current.rate,$b.rules.action,$b.rules.cause,$b.rules.limited_power]' >/dev/null; then
    record evidence "$label" mixed-start-end-state
  fi
  check_runtime
}
await_state() {
  local kind=$1 id=$2 start=$3 label=$4 c w s until
  check_runtime
  until=$((SECONDS+15))
  while (( SECONDS < until && SECONDS < deadline )); do
    only_own_app || return 1
    c=$(data current) || return 1
    case "$kind" in
      playing)
        if jq -e --arg id "$id" '.item==$id and .ready==true and .rate>0 and .paused==false' <<< "$c" >/dev/null; then
          s=$(data status) || return 1; w=$(data windows) || return 1
          if jq -e '.playing>0' <<<"$s" >/dev/null && jq -e --arg id "$id" 'any(.windows[]; .item==$id and .active and .ready and .rate>0)' <<<"$w" >/dev/null; then
            record timing "$label" "$(( $(now_ms)-start ))" ready; return 0
          fi
        fi ;;
      paused) jq -e --arg id "$id" '.item==$id and .paused==true and .rate==0 and .ready==true' <<< "$c" >/dev/null && { record timing "$label" "$(( $(now_ms)-start ))" ready; return 0; } ;;
      released|image|gif)
        w=$(data windows) || return 1; s=$(data status) || return 1
        if [[ $kind == released ]]; then
          jq -e --arg id "$id" '.item==$id and .paused==true and .rate==0 and .ready==false' <<< "$c" >/dev/null &&
          jq -e --arg id "$id" 'any(.nodes[]; .item==$id and .kind=="image" and .layers>0) and any(.windows[]; .item==$id and .active)' <<< "$w" >/dev/null && { record timing "$label" "$(( $(now_ms)-start ))" ready; return 0; }
        elif jq -e --arg id "$id" --arg kind "$kind" 'any(.nodes[]; .item==$id and .kind==$kind and .layers>0) and any(.windows[]; .item==$id and .active)' <<< "$w" >/dev/null && { [[ $kind == image ]] || jq -e '.playing>0' <<< "$s" >/dev/null; }; then
          record timing "$label" "$(( $(now_ms)-start ))" active-node; return 0
        fi ;;
    esac
    # Do not wait 12s to 'fix' a legitimate OS pause. The released/paused waits are manual.
    if [[ $kind == playing || $kind == gif ]]; then
      if data rules | jq -e '.action.action != "keep-running"' >/dev/null; then
        record timing "$label" "$(( $(now_ms)-start ))" policy-blocked; return 2
      fi
    fi
    sleep .25
  done
  record timing "$label" "$(( $(now_ms)-start ))" timeout
  return 1
}
getid() { data library add "$1" | jq -er '.results[0].id | select(type=="string")'; }
apply_sample() {
  local label=$1 kind=$2 id=$3 start rc=0
  check_runtime
  start=$(now_ms) || return 1
  data apply --item "$id" --target default --transition none | jq -e --arg id "$id" ' .applied == $id ' >/dev/null || return 1
  await_state "$kind" "$id" "$start" "$label" || rc=$?
  if [[ $rc == 0 ]]; then sample_state "$label" "$samples"; return 0; fi
  if [[ $rc == 2 ]]; then sample_state "$label-policy-paused" "$samples"; return 2; fi
  local snapshot power; snapshot=$(state) || return 1; power=$(power_state) || return 1
  record state "$label-not-ready" "$power" "$snapshot"
  echo "$label failed to reach active state." >&2; return 1
}
require_pass_or_policy_block() {
  local rc=$1 label=$2
  case "$rc" in
    0|2) return 0 ;;
    *) record evidence "$label" unexpected-readiness-failure; echo "Stopping after failing $label; isolated diagnostic profile retained if needed." >&2; exit 1 ;;
  esac
}
still_inventory() {
  local dir count=0 path digest inventory_hash
  : >"$profile/still-inventory" || return 1
  for dir in "$LIVEWALL_DATA_DIR/Stills" "$LIVEWALL_DATA_DIR/private/Stills"; do
    if [[ -d $dir ]]; then
      find "$dir" -type f -print0 >"$profile/still-found" || return 1
      while IFS= read -r -d '' path; do
        digest=$(shasum -a 256 "$path" | awk '{print $1}') || return 1
        printf '%s\t%s\n' "${path#"$LIVEWALL_DATA_DIR/"}" "$digest" >>"$profile/still-inventory" || return 1
        count=$((count+1))
      done <"$profile/still-found"
    fi
  done
  inventory_hash=$(LC_ALL=C sort "$profile/still-inventory" | shasum -a 256 | awk '{print $1}') || return 1
  printf '%s\t%s\n' "$count" "$inventory_hash"
}

sample_state fresh-hidden "$samples"
id4=$(getid "$material/4k60.mp4")
fixture=$(data library list | jq -ce '.items | select(length==1) | .[0] | select(.kind=="video" and .width==3840 and .height==2160 and .playable) | {kind,width,height,codec,playable}')
record meta cold-fixture "$fixture"
# First import of a fresh profile: compare 4K memory without warmed UI/media caches.
rc=0; apply_sample cold-4k-playing playing "$id4" || rc=$?
if [[ $rc == 0 ]]; then
  for cycle in 1 2; do
    check_runtime; start=$(now_ms); data pause >/dev/null
    await_state paused "$id4" "$start" "cycle-$cycle-pause"
    sample_state "cycle-$cycle-paused" 4
    inventory=$(still_inventory) || exit 1
    record cache "cycle-$cycle-before-release-still-inventory" "$inventory"
    await_state released "$id4" "$start" "cycle-$cycle-release"
    sample_state "cycle-$cycle-released" "$samples"
    inventory=$(still_inventory) || exit 1
    record cache "cycle-$cycle-after-release-still-inventory" "$inventory"
    start=$(now_ms); data resume >/dev/null
    await_state playing "$id4" "$start" "cycle-$cycle-resume"
    sample_state "cycle-$cycle-resumed" "$samples"
  done
else require_pass_or_policy_block "$rc" cold-4k-playing; fi
id1080=$(getid "$material/1080p30.mp4"); idstill=$(getid "$material/still.png"); idgif=$(getid "$material/fast.gif")
rc=0; apply_sample desktop-1080p playing "$id1080" || rc=$?; require_pass_or_policy_block "$rc" desktop-1080p
apply_sample desktop-still image "$idstill"
data settings set '{"adaptive_fps":true,"scenes":{"fps_limit":15}}' >/dev/null
snapshot=$(state); power=$(power_state)
record state adaptive-requested "$power" "$snapshot"
rc=0; apply_sample desktop-gif gif "$idgif" || rc=$?; require_pass_or_policy_block "$rc" desktop-gif
if [[ $extended == 1 ]]; then
  data settings set "$(jq -cn --arg folder "$material/engine" '{scenes:{engine_folder:$folder}}')" >/dev/null
  idscene=$(getid "$material/scene"); web_id=$(getid "$material/web")
  rc=0; apply_sample local-scene playing "$idscene" || rc=$?; require_pass_or_policy_block "$rc" local-scene
  rc=0; apply_sample local-web playing "$web_id" || rc=$?; require_pass_or_policy_block "$rc" local-web
fi
data settings set '{"adaptive_fps":false}' >/dev/null
snapshot=$(state); power=$(power_state)
record state adaptive-manual-restored "$power" "$snapshot"
apply_sample end-static image "$idstill"

if [[ $guided == 1 ]]; then
  echo 'Guided: operate ONLY the disposable LiveWall window. Never link Steam, download, change login/hotkeys/privacy or authorize OS permissions.'
  echo 'sample LABEL (steady state), watch LABEL (up to 25 samples while YOU switch power, cover/uncover, fullscreen, lock/sleep/wake), video, 1080, still, gif, scene/web (extended only), pause, resume, adaptive-on/off, cover-on, fullscreen-on, focus-on, rules-off, done.'
  echo 'Return to the original display/Space and awake console before finishing. If still locked/asleep at watch end, benchmark quits normally. 45s input timeout.'
  while (( SECONDS < deadline )) && IFS=' ' read -r -t 45 -p 'QA> ' command label extra; do
    check_runtime
    if [[ -n $extra ]]; then echo 'Unknown arguments.'; continue; fi
    case "$command" in
      sample|watch)
        [[ $label =~ ^[a-zA-Z0-9_-]{1,40}$ ]] || { echo 'Use a short non-personal label.'; continue; }
        if [[ $command == watch ]]; then sample_state "guided-$label" 25 1; else sample_state "guided-$label" "$samples"; fi ;;
      video|1080|gif|scene|web)
        case "$command" in
          video) id=$id4; kind=playing ;;
          1080) id=$id1080; kind=playing ;;
          gif) id=$idgif; kind=gif ;;
          scene) [[ $extended == 1 ]] || { echo 'Use --extended for scene/web.'; continue; }; id=$idscene; kind=playing ;;
          web) [[ $extended == 1 ]] || { echo 'Use --extended for scene/web.'; continue; }; id=$web_id; kind=playing ;;
        esac
        data resume >/dev/null
        rc=0; apply_sample "guided-$command" "$kind" "$id" || rc=$?; require_pass_or_policy_block "$rc" "guided-$command" ;;
      still) apply_sample guided-still image "$idstill" ;;
      pause) data pause >/dev/null ;;
      resume) data resume >/dev/null ;;
      adaptive-on) data settings set '{"adaptive_fps":true}' >/dev/null ;;
      adaptive-off) data settings set '{"adaptive_fps":false}' >/dev/null ;;
      cover-on) data settings set '{"pause_when_maximized":true,"pause_when_fullscreen":false,"pause_when_focused":false}' >/dev/null ;;
      fullscreen-on) data settings set '{"pause_when_maximized":false,"pause_when_fullscreen":true,"pause_when_focused":false}' >/dev/null ;;
      focus-on) data settings set '{"pause_when_maximized":false,"pause_when_fullscreen":false,"pause_when_focused":true}' >/dev/null ;;
      rules-off) data settings set '{"pause_when_maximized":false,"pause_when_fullscreen":false,"pause_when_focused":false}' >/dev/null ;;
      done) break ;;
      *) echo 'Unknown command.' ;;
    esac
  done
fi
record meta result 'completed (policy-blocked states are not playback passes)'
