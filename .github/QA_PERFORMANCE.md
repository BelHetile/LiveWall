# Native performance regression checks (optimization candidate)

## Setup and method

- Apple Silicon MacBook Pro, macOS 27.2.1 / 26B131, one desktop surface. Optimization candidate built and ad-hoc signed in the isolated `feat/workshop-liquid-glass-qa` checkout (base `1d1a0cf`, candidate executable SHA-256 `db483107efff157e61e707b8698ee60ba47abd4a3a4caf21bf011de6674d366b`). The pre-existing installed application was not run, overwritten or modified.
- Disposable profiles and distinct IPC sockets. Same synthetic 480×300 PNG, silent 1920×1080 30 fps HEVC and 3840×2160 60 fps HEVC files as the pre-optimization run; also imported a synthetic 320×200 GIF, a self-contained local HTML animation, and a minimal local scene. No real library or authenticated Steam session opened. Public Workshop metadata and preview images only.
- One sample per second using `ps -p PID -o %cpu=,rss=`; CPU is the native process percentage (one core ≈ 100%) and RSS is KiB / 1024 = MiB. Medians and ranges, not whole-device CPU/GPU usage, total memory footprint, device watts, or battery drain. WebKit/graphics/helper process memory is not included. Other builds and automated tests ended before sampling; short sequential sessions, allocator caches and different public results remain confounders. The prior baseline ran on battery; this pass ran on AC while charging, with macOS Low Power Mode active. Startup CPU includes the initial spike.
- Actual inspector playback confirmed by changing timeline values and image frames. IPC confirms desktop current item/rate/ready and power-policy reason; requested FPS is not observed/rendered FPS. No attempt to alter system power settings, unlock the screen, disconnect the network, or send account actions.

## Native measurements

Previous medians are from the separate pre-optimization `1d1a0cf` run on the same Mac and same synthetic video/image files. They are directional comparisons, **not** controlled causal performance claims because power settings, imported library size and Workshop histories differ.

| State | n | Median CPU | CPU range | Median RSS MiB | RSS range MiB | Prior median CPU / RSS MiB |
|---|---:|---:|---:|---:|---:|---:|
| Empty library, launch | 6 | 0.0% | 0.0–67.5% | 125.06 | 122.75–125.06 | 0.90% / 124.70 |
| Image inspector | 5 | 0.0% | 0.0–0.0% | 146.67 | 146.58–146.67 | 0.00% / 143.99 |
| 1080p30 inspector playing | 5 | 3.4% | 1.3–4.0% | 158.28 | 157.80–158.42 | 2.00% / 155.57 |
| 4K60 inspector playing | 5 | 4.5% | 4.3–4.8% | 163.58 | 163.55–164.20 | 2.95% / 160.16 |
| Closed library after 4K inspector | 6 | 0.0% | 0.0–0.0% | 173.59 | 173.59–174.02 | — |
| Workshop visible, settled first page | 8 | 0.0% | 0.0–0.3% | 222.27 | 222.16–222.27 | Workshop load: 2.25% / 245.45 |
| Switch from Workshop to library (same first page) | 6 | 0.0% | 0.0–0.0% | 213.03 | 213.03–213.03 | — |
| Close Workshop after new public search | 6 | 0.0% | 0.0–0.1% | 237.09 | 237.09–237.09 | Menu-bar idle after Workshop: 1.05% / 268.05 |
| Synthetic still desktop, library closed, after further browsing | 6 | 0.0% | 0.0–0.4% | 261.88 | 261.88–261.97 | 1.05% / 268.55 |
| Fresh isolated 4K applied but OS Low Power Mode prevents playback | 5 | 0.0% | 0.0–0.0% | 128.23 | 128.23–128.23 | Not comparable to playing-then-paused |

- Visible/playing inspector memory and CPU did **not** improve in this sample (about 3–4 MiB more RSS for the videos; CPU 3.4% vs 2.0% and 4.5% vs 2.95%). Do not claim a playback improvement from these short runs. Closing the 4K inspector stopped its activity: all six post-close samples were 0.0% CPU. RSS did not instantly fall; process allocator and renderer memory can remain resident.
- Switching away from a settled Workshop page reduced same-session RSS 222.27 → 213.03 MiB (−9.24 MiB) with idle CPU. Closing the later query left CPU at median 0%; RSS 237.09 MiB vs prior warmed 268.05 MiB (−30.96 MiB, approximately −11.5%). The prior Workshop figure was measured during a load rather than at exactly the same settled point, so these rows do not establish matched network cost. After additional preview/settings/browsing activity, the warmed static desktop was 261.88 MiB vs prior 268.55 MiB (−6.67 MiB) and median CPU 0.0% vs 1.05%. Actual resident memory is history-dependent; no claim that every transition frees all allocated memory.

## Functional verification

| Check | Result |
|---|---|
| Real public Workshop result/thumbnail workflow | PASS. Public browse metadata loaded, initial lazy preview placeholders hydrated, detail sheet opened with author/type/size/dates/tags/views and closed without authorizing any subscription or download. Switching away and back retained browse metadata while previews were requested again. Query `waterfall` returned 2,172 results; closing with thumbnail requests in progress, reopening through the File menu restored the query/page/result count and resumed previews. No account linked or changed. Offline transport failure, redirect/host/MIME, oversize and cancellation are covered by deterministic native transport tests, not by forcibly disconnecting this computer. |
| Visible/hidden inspector | PASS for ordinary window close, zero CPU and subsequent successful reselect/play. Reopen through Settings returned the library without the former selection; selecting the synthetic video again produced playing frames and advancing time. Explicit minimize/restore was not counted as verified: AX or the automation tool appeared to raise the window again (observed timeline still advanced; an intermediate attempted-minimize sample median was 2.4% CPU and 262.48 MiB, not a confirmed hidden state). Full occlusion and long-run memory soak were not tested. |
| Adaptive FPS real settings | PASS. Russian Playback page exposed the adaptive toggle and explained 30 fps on battery / 60 on AC, scenes/web/GIF only; native video remains unchanged. Set manual 15 fps via the picker, enabled adaptive, verified the still-retained 15 fps picker was disabled. Isolated IPC returned `adaptive_fps=true`, `limited_power=false`, `scene_fps_target=60`, `gif_fps_limit=60`; on-disk settings confirmed true and manual 15. Disabling restored the enabled manual 15 picker, target 15 and GIF cap null. The automated isolated restart test covers persistence. No observed real rendered FPS or naturally battery-mode 30 FPS UI/desktop cadence measured in this session. |
| Synthetic desktop still | PASS. Applied local PNG with isolated IPC; current kind/title/one surface matched. Library closed for the sample. |
| Actual desktop animated playback and freeze-frame regression | **Blocked by macOS Low Power Mode.** Two isolated fresh applications imported the identical 4K HEVC and returned successful Apply, but `current` stayed `ready=false, rate=0, paused=false`, `status.playing=0`. Native `rules` reported `action=pause, cause=low-power`, `snapshot.low_power=true`, display awake/unlocked, no thermal/occlusion blocker; status explicitly said Low Power Mode is on. The base app intentionally pauses wallpaper playback in this OS mode, independently of adaptive FPS, and no disposable-profile override exists. Parent requested a user-controlled temporary OS toggle; no user confirmation received before cleanup. No system setting was changed. Thus 1080p/4K desktop playback, manual pause→release→resume cycles, actual local scene/web/GIF desktop rendering, and apples-to-apples 4K freeze-memory comparison were **not** run. The old reproducible fresh 4K jump from 134.59 MiB immediately paused to 259.89 MiB after release (+125.30 MiB) and warmed +125.46 MiB remain baseline observations only; do not claim that the new freeze-frame path eliminated this in live playback. |
| Battery / energy | Not measured. AC connected while charging from 57% to 68%. Previous battery telemetry was whole-machine and noisy; no app-specific watts, battery-life percentage, or per-hour extrapolation is justified. |
| Cleanup | PASS. All test app processes quit, real settings/library/installed binary SHA fingerprints unchanged, active-display wallpaper URLs and login status verified unchanged, no outstanding desktop swap state. No real application install, login item change, authentication, subscription, or OS power setting mutation; the synthetic desktop application was restored to the original wallpaper. |

See [QA_RESULTS.md](QA_RESULTS.md) for the automated suite, including adaptive policy/persistence, visibility and freeze/unload tests. See [QA_NATIVE_GUI.md](QA_NATIVE_GUI.md) for the earlier full native functional run and feature regression checks.

## Targeted follow-up: actual 4K freeze/unload regression (06fe5e1)

The earlier desktop-playback blocker was resolved by the user's normal power configuration (effective Low Power Mode false). Rechecked the same optimization binary (SHA-256 above) at branch head `06fe5e1` with strict signature verification, on battery at 70% (start and finish). One fresh hidden-library QA profile, one identical silent 3840×2160 60 fps HEVC fixture, one surface, 8-second release delay, no Workshop/cache warming or competing build. Power rules initially `keep-running`, `paused_by=[]`, `limited_power=true`; native video playback was actually `playing=1`, `ready=true`, `rate=1.0`. Actual device watts or battery savings cannot be derived from an unchanged rounded battery percentage over this short run. No system configuration changed.

The same `ps` CPU/RSS sampling as above (one sample per second) gave:

| State | n | Median CPU | CPU range | Median RSS MiB | RSS range MiB |
|---|---:|---:|---:|---:|---:|
| Cycle 1 playing (includes startup) | 5 | 3.2% | 2.0–45.2% | 148.42 | 129.16–149.86 |
| Cycle 1 immediate manual pause | 4 | 0.0% | 0.0–2.2% | 134.97 | 134.95–135.17 |
| Cycle 1 released, active frozen-image node | 6 | 0.0% | 0.0–0.0% | 133.16 | 133.02–133.30 |
| Cycle 1 resumed | 5 | 3.0% | 0.0–3.1% | 148.66 | 135.27–149.56 |
| Cycle 2 playing | 5 | 4.9% | 3.4–5.4% | 148.97 | 148.92–149.17 |
| Cycle 2 immediate manual pause | 4 | 0.0% | 0.0–5.3% | 134.44 | 134.39–134.97 |
| Cycle 2 released, active frozen-image node | 6 | 0.0% | 0.0–0.0% | 133.60 | 133.45–133.70 |
| Cycle 2 resumed (mixed final sample; see note) | 5 | 3.0% | 2.2–9.4% | 147.91 | 134.80–149.66 |

**Actual regression fixed in this repeat.** The original cold profile's immediate pause 134.59 MiB → after release 259.89 MiB was a +125.30 MiB increase. The optimized candidate instead went 134.97 → 133.16 MiB (−1.81 MiB), then 134.44 → 133.60 MiB (−0.84 MiB) on the second cycle. Released RSS was approximately 126.73 MiB / 48.8% lower than the original cold released state; the former ~125 MiB increase did not recur. Every released CPU sample was 0.0%. The warmed Workshop comparison remains unmeasured on this build. Short process RSS checks are not a leak soak or total GPU memory measurement.

Both cycles verified native IPC before and after each state: same wallpaper UUID, active surface and one layer; actual video→paused video (`ready=true, rate=0, paused_by=[user]`)→image node after the timeout (`ready=false, rate=0`, current library item still video)→video on explicit resume (`ready=true, rate=1, paused_by=[]`). A freeze node and active display surface establish the replacement state; the exact visible frame pixels and playback timestamp continuity were not independently captured. The temporary file-count check used lowercase `stills` rather than the actual `Stills` directory; it cannot establish that no freeze PNG was written. The IPC image-node transition and RSS measurements remain valid. At the end of the second resume sample the Mac naturally entered display sleep/screen lock, with `rule:display-asleep`, so the last resume row is a mixed-state observation, not steady playing performance. The second resume itself reached actual ready/rate=1 before that OS event; no screen unlock or wake bypass attempted.

Cleanup PASS: runner exited 0, real library/settings/swap/installed binary fingerprints and desktop/login baseline verified unchanged, no outstanding swap state, isolated profile removed, no LiveWall process remaining. Actual synthetic desktop playback occurred for under a minute. This targeted result supersedes the earlier Low Power Mode blocker for 4K freeze/unload only; 1080p desktop, actual local scene/web/GIF rendered FPS, repeated Workshop-warmed cycles, and device energy attribution still need broader validation.

## Reusable harness: deep-review signed build, first extended run

Candidate executable SHA-256 `c60b51c08cc0ba657363eb68d8b7f1a16967b6ebe8ecfc6913c2a4beefd564ee` (deep-review build based on `b6ebe61`, locally signed and verified). Actual [`qa-performance.sh`](../scripts/qa-performance.sh) `--run --extended --samples 5`, naturally awake/unlocked single-display Mac, battery 68%, effective Low Power Mode false. Generated fresh synthetic HEVC 4K60/1080p30, PNG, GIF, a minimal clear-color scene and a standalone local HTML animation; no imported personal media, external assets or authenticated services. The generated inputs follow the synthetic recipes but are not claimed bit-identical to earlier media files. One disposable profile, distinct IPC socket, silent playback, no global hotkeys. The report spanned 93.14 seconds, including fixture preparation/cleanup. Each row reflects only the LiveWall process, not GPU/WebKit/helper memory or device power.

| State | n | Median CPU | CPU range | Median RSS MiB | RSS range MiB | IPC-confirmed elapsed from action (ms) |
|---|---:|---:|---:|---:|---:|---:|
| Fresh hidden (empty profile) | 5 | 0.00% | 0.00–31.40% | 119.84 | 117.69–119.84 | startup 1,096 |
| Cold 4K desktop playing | 5 | 3.20% | 2.40–35.10% | 149.64 | 148.31–150.59 | 205 |
| Cycle 1 immediate manual pause | 4 | 0.00% | 0.00–1.00% | 135.06 | 135.06–135.06 | 146 |
| Cycle 1 released | 5 | 0.00% | 0.00–0.40% | 133.61 | 133.61–133.61 | 9,162 from pause |
| Cycle 1 resumed | 5 | 4.70% | 3.20–9.60% | 149.38 | 148.17–149.77 | 171 |
| Cycle 2 immediate manual pause | 4 | 0.00% | 0.00–0.40% | 134.34 | 134.34–134.34 | 145 |
| Cycle 2 released | 5 | 0.00% | 0.00–0.40% | 133.84 | 133.84–133.84 | 8,254 from pause |
| Cycle 2 resumed | 5 | 3.10% | 2.60–9.70% | 148.97 | 146.97–149.53 | 173 |
| Desktop 1080p30 playing | 5 | 1.00% | 0.70–10.00% | 138.11 | 137.92–152.61 | 184 |
| Desktop still (image node) | 5 | 0.00% | 0.00–1.60% | 139.48 | 139.48–139.53 | 173 |
| Fast GIF active node, adaptive target 30 | 5 | 3.70% | 0.40–7.80% | 171.44 | 146.72–175.30 | 173 |
| Minimal scene, adaptive target 30 | 5 | 0.10% | 0.00–6.30% | 184.56 | 151.86–184.56 | 175 |
| Local WebKit page | — | — | — | — | — | timeout 14,731 |
| End static (after other media) | 5 | 0.00% | 0.00–1.20% | 197.03 | 197.03–197.03 | 170 |

Latency includes IPC/guards/polling (not pure render time). No state-summary evidence indicates power-rule pause for the active-media rows; `paused_by=[]` except the two manually paused/released cycles. 4K/1080/scene current `ready=true, rate=1`, GIF active single layer with `status.playing=1` (current video-ready/rate fields false/zero by definition for GIF). The diagnostic `status.playing` was 2 in both 1080 and scene start/end rows despite only one active surface and one current node/layer; this is a count discrepancy, not evidence that two real players are drawing or of a leak. The minimal scene is not representative of a heavy multi-layer/effect scene. Actual callback cadence/compositor FPS, GPU time and local WebKit child memory remain unmeasured.

**Actual freeze regression and corrected file evidence:** in both repeats, manual pause retained the active ready video node at rate zero, timeout changed the same active wallpaper to a one-layer image node with ready=false/rate=0, then resume restored actual video ready/rate=1. In this reusable harness, the exact-case `Stills` and `private/Stills` inventory was independently checked. There was one existing persistent still file, and the same count and combined relative-filename/content SHA-256 digest (`abb29a522491d0ac4b0f4ea9673c52770a03ef9a6739a1df27e815ff735d8bbe`) before and after **both** release cycles. No additional persistent freeze file was observed. The earlier ~125 MiB release jump did not recur; RSS changed 135.06→133.61 and 134.34→133.84 MiB in successive cycles. This is additional confirmation, not evidence about long-term GPU allocation or frame pixels.

**Adaptive power target:** `limited_power=true` and `adaptive_fps=true` returned requested `scene_fps_target=30` and `gif_fps_limit=30`; disabling returned manual 15 and GIF cap null. Native video cadence was not re-encoded as part of the FPS control. Earlier AC target 60/GIF cap 60 was verified in the prior native settings run; this session is battery-only, not a simultaneous controlled AC-vs-battery comparison.

**Historical first WebKit attempt FAILED:** the local synthetic `project.json` referred to `index.html` with only inline CSS/JavaScript and a Content Security Policy denying all external resource/network access. Import/apply returned success and the active node/layer was recorded, but readiness remained false, rate=0, `keep-running`, `paused_by=[]`, no OS low-power/lock/display-sleep/thermal/occlusion blocker. The QA-window Unified Log reported `Ignoring request to load this main resource because it is outside the sandbox` from WebKit and the app's `cannot show the page` diagnostic. This is a genuine playback failure, not a performance row or an FPS pass. Subsequent static media still applied normally. The first runner version also incorrectly exited zero on this timeout due Bash 3 compound-test/errexit behavior; the report retained the failure/timeout state and the script now explicitly treats unexpected readiness failure as nonzero. A targeted corrected-build WebKit retest is recorded separately if available.

Cleanup PASS for the first extended attempt: isolated process terminated normally; active desktop URL, real settings/library/swap/installed binary fingerprints and login status verified unchanged; no outstanding swap state, no test process, profile removed. Rounded battery was 68% in the cleanup report (67% shortly afterward); this is whole-device context, not an app-specific energy or %/hour estimate. Manual AC/LPM/fullscreen/lock/display sleep-wake states were not exercised in this attempt; user-controlled, safe observations are listed in [QA_PERFORMANCE_PROTOCOL.md](QA_PERFORMANCE_PROTOCOL.md).

### Targeted WebKit canonical-root fix, actual PASS and naturally occurring AC Low Power state

Signed corrected executable SHA-256 `a73abe434873c67df44e484bd8a8429a20fc531f2eebad56062f64c886730d35`. Used a temporary targeted runner derived from the same harness (identical local HTML and `/tmp` disposable-profile layout, same media recipe, skipped already verified full 4K cycle to limit battery). The initially awake/unlocked single-display Mac was at 66% battery, `low_power=false`; no user/system settings changed by the runner. Exact same Web wallpaper now reached actual playback in 829 ms. Both first and settled sample series reported `status.playing=1`, `current.kind=web, ready=true, rate=1`, an active ready surface and one current web node/layer, `paused_by=[]`, `keep-running`, adaptive battery target 30/GIF cap 30. A QA-window Unified Log check found zero matching prior `outside the sandbox`/`cannot show the page` diagnostics. This is native application readiness/playback evidence; the JavaScript callback/presentation FPS and WebKit child/GPU memory were not independently measured.

| State | n | Median CPU | CPU range | Median RSS MiB | RSS range MiB | Observed policy / timing |
|---|---:|---:|---:|---:|---:|---|
| Fresh hidden (empty profile) | 3 | 0.60% | 0.00–42.70% | 119.75 | 117.52–119.75 | startup 1,005 ms |
| Local WebKit page initially playing | 5 | 2.70% | 2.30–9.70% | 196.00 | 195.70–196.00 | actual ready in 829 ms |
| Local WebKit page settled | 5 | 4.10% | 2.30–4.10% | 194.22 | 194.20–195.75 | ready/rate=1 throughout |
| 4K video desktop after Web, playing | 5 | 3.00% | 2.60–42.90% | 181.23 | 180.23–182.19 | ready in 214 ms |
| 4K during battery→AC observation | 25 | 2.50% | 1.50–5.90% | 182.12 | 181.91–182.27 | all observed samples still battery; transition watch, not steady-state comparison |
| Covered-desktop option enabled (actual AC + Low Power) | 5 | 0.00% | 0.00–0.30% | 148.73 | 148.73–148.78 | **Low Power**, not coverage cause |
| AC + Low Power, optional coverage/focus/fullscreen rules disabled | 5 | 0.00% | 0.00–0.20% | 148.67 | 148.67–148.67 | `rule:low-power`, playing=0, rate=0, active image node, actual adaptive target 60/GIF cap 60 |

The 25-observation battery window stayed `limited_power=true,target30` while the one active video node played, even though a later independent `pmset` read momentarily showed AC attached while discharging. Subsequently the application and source reading agreed on AC (`limited_power=false`), Low Power Mode independently became true, and optional test coverage policy was enabled: despite coverage 1.0, the actual policy cause was `low-power`, not `coverage`. Disabling the optional test coverage policy retained the actual OS Low Power freeze and 0% median CPU. No attempt was made to change macOS settings; an active AC-normal (Low Power off) desktop comparison and a true coverage-only pause remain unmeasured. User-controlled explicit fullscreen/lock/display-sleep/wake sequences did not occur. Opening the isolated Settings window was observed but the guided input timed out before its attempted sample; no corresponding measurement or GUI pass is claimed.

After switching Web→4K with `--transition none`, `status.playing=2` remained during all 25 observations although the engine report showed one current active/ready video node and one layer. This supports a stale status-count discrepancy beyond a short visual overlap, not evidence of two retained players or a memory leak. It is recorded for the status-count correction's focused retest.

Cleanup PASS at 66% AC (subsequent read charging): no remaining process, temporary isolated profile removed, test swap absent, original wallpaper URLs/login status and real-profile/installed binary fingerprints matched. The actual elapsed/power reading is whole-device context, not battery drain attribution. Prior failed WebKit attempt preserved above; this exact targeted native retest supersedes that failure for the corrected build.

### Final status-count build: AC-normal playback, coverage and native GUI checks

Signed executable SHA-256 `7b1fbdb8c020159e4de36dbdca937b5ab568a5ef7e1e2dc43f25c836037c770c`. Targeted runner with the same disposable-profile/power/rollback guards, fresh synthetic media, naturally awake console on AC charging 69–73%, effective Low Power Mode false. It skipped redundant full freeze cycles and tested the corrected transition/status path, actual coverage rule and selected GUI regressions. All steady series below used five samples except fresh hidden (three); timing values are inclusive IPC/polling measurements. Earlier battery and AC Low Power tests remain separate histories, not controlled device-energy comparisons.

| State | n | Median CPU | CPU range | Median RSS MiB | RSS range MiB | IPC readiness / note |
|---|---:|---:|---:|---:|---:|---|
| Fresh hidden | 3 | 0.70% | 0.00–31.20% | 119.98 | 118.23–119.98 | startup 1,092 ms |
| Local WebKit page initially playing | 5 | 4.40% | 3.40–7.60% | 197.02 | 196.64–197.05 | ready 844 ms |
| Local WebKit page settled | 5 | 3.30% | 2.90–3.50% | 194.92 | 194.92–196.64 | actual web ready/rate1 |
| Web→4K (`--transition none`) | 5 | 3.20% | 2.80–45.00% | 181.86 | 180.88–182.81 | ready 218 ms |
| Web→4K settled after 4 additional seconds | 5 | 2.50% | 1.70–2.80% | 182.33 | 182.23–182.44 | `playing=1`, one active/current node/layer |
| Minimal scene | 5 | 0.20% | 0.00–4.90% | 189.55 | 173.16–189.56 | ready 183 ms |
| Minimal scene settled | 5 | 0.30% | 0.20–0.30% | 189.25 | 189.25–189.25 | `playing=1`, one active/current node/layer |
| AC normal 4K desktop after other media | 5 | 3.40% | 3.20–31.40% | 204.92 | 203.95–205.84 | ready 199 ms; requested adaptive 60/GIF cap 60 |
| Actual coverage-only rule pause | 5 | 0.40% | 0.00–0.90% | 190.41 | 190.16–190.47 | `coverage=1.0`, cause `coverage`, playing0/rate0, ready=true, geometry polling true |
| Coverage option disabled again (same wallpaper) | 5 | 2.60% | 1.80–3.30% | 205.03 | 204.55–205.23 | `keep-running`, `playing=1`, rate1/ready=true |
| Library open, 4K desktop still playing | 5 | 2.40% | 1.40–4.00% | 259.50 | 259.48–259.53 | actual native window open; earlier hidden 205.03 MiB after coverage off, allocator history differs |

**Stale `playing` count corrected:** after actual Web→4K instant switch and minimal scene switch, settled IPC reported exactly `playing=1`, one active window with ready=true/rate1 and one current video/scene node with one layer. The earlier stale count of two did not recur. Actual AC normal playback and adaptive target 60/GIF cap 60 were verified with `limited_power=false`, `low_power=false`, no pause reason. Turning **only the isolated app's optional coverage preference** on with coverage 1.0 produced actual cause `coverage` (not Low Power), paused the video and preserved its ready frame; switching that preference off restored actual playing. This is practical real coverage/rule evidence; independent occlusion, further cutoff-delayed coverage release, fullscreen, thermal, manually initiated lock/wake and multiple-display states were not tested. No OS settings changed by the runner. Prior natural display sleep/lock was correctly reported at the end of the earlier 4K run, but it does not supply a steady-state lock/wake benchmark. GPU/true FPS/app watts still not attributed.

**Focused native GUI regression:**

- Mixed import tested one duplicate copy, text named `.mp4`, unsupported `.txt`, absent `.png`: two imported/two skipped. Duplicate same-title images appeared as two playable library entries. The text `.mp4` entered the library as a nonplayable placeholder (`playable=false, needs_optimize=true, width=0, height=0`); inspector offered Optimize, not Apply. Deleted only that synthetic app item via confirmation (library 8→7) successfully. This was not a crash, but accepting an invalid video as a nonplayable optimization candidate is residual behavior; actual rotation with that placeholder present and optimization failure handling were not separately click-tested in this final short run.
- Right-clicked the synthetic `1080p30` card → Move to → New Folder; the dialog explicitly named `1080p30` and prevented private destination selection while locked. Created `QA-moved`, sidebar count 1 and same selected wallpaper's inspector folder confirmed assignment. Right-clicked that folder → Rename; `QA-renamed` count 1 and inspector still pointed to the renamed folder. No private unlock or folder/account mutation outside the isolated profile.
- Real public Workshop query `waterfall`, type Video narrowed to 973 results at test time; selected `QA-renamed` public destination and advanced to page 2 of 33 with updated video results. No Download/Steam/account action. The bounded prompt expired during this GUI pass; locale-switch retention, further category/sort permutations, stale query race, folder deletion confirmation, and post-Workshop hidden-window measurement were not manually completed on this last build (earlier GUI and deterministic tests are separately documented). No pass claimed for those rows.

Final cleanup PASS: guided input timed out normally, test app exited 0, owner-only report retained, original desktop/login/real settings/library/swap/installed binary fingerprints matched, temporary profile removed, no residual LiveWall process. Whole Mac remained on AC charging; no app-specific energy or battery-life extrapolation.
