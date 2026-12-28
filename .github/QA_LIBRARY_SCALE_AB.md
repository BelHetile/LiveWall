# Phase 7 actual native library A/B results

## Candidate, bounded protocol, restoration

The [Phase 6 baseline](QA_LIBRARY_SCALE_RESULTS.md) remains unchanged. This repeated real native measurement uses exact verified ARM64 LiveWall 2.3.0 build 114, source commit `c9ec65229c93cabaaea4aa4acdd16209794be28f` (current isolated checkout `393b0ca803bc8dcd7492c7b3af614c2347216608` adds packaging evidence only), executable SHA-256 `ef1b1d510010939986a0b16e8136f73ab3df83502e57e5df4dea3eb136c96d07`, prior strict package verification discussed in [QA_PHASE7.md](QA_PHASE7.md). No installation/update or production updater credentials/feed.

**6/6 completed independent cohorts; all 12/12 native process sample series, 3,280 legitimate local PNG imports, exact original app restoration PASS.** Six fresh owner-only synthetic profile/source roots, reference and managed 128/512/1,000-row tiers in the same order as baseline. Same deterministic 320×180 PNG fixture generator (6,520,902 original bytes total, distinct regular single-link inodes), same 32-file legitimate CLI batches, no reused old profile/artwork, same settings and requested native grid content size 1100×720, default All/name ascending. No real wallpaper/Lock Screen assignment, login/hotkey changes, real private media, Steam/account action, user-data rewrite or GUI gesture. One legitimate LibraryList verifies imports **before** the ordinary fresh-process restart; no LibraryList or availability-masking query in the measured fresh startup/viewport intervals. Current wallpaper null and playing 0 throughout synthetic states. Original source identities and hashes, managed copy content multiset, unrelated sentinel and exact synthetic storage kind checked, all PASS.

One explicitly approved guarded exclusive session (ordinary original Quit through exact restored original, **139.165 seconds**). Fresh verified original process/socket/signature and enabled login, separate settings/library/install/physical desktop fingerprints, alternate installation absence, awake/current/unlocked single-display console, battery power 80% with nominal thermal state, explicit 70% cutoff. Battery source never changed; all 24 before/after power snapshots across 12 timed series **80%, Battery Power**, nominal thermal state at every guarded transition. No power source changes or forced sleep/wake. Exact original installed LiveWall 2.3.0 build 107 normally reopened as sole process; unchanged strict bundle/executable, settings/library/physical desktop fingerprints, enabled login, alternate installation absence; only normal transient swap-state recreation. Every guard and ordinary exact synthetic app shutdown passed. No residual synthetic process, socket or swap state. No source modification during actual measurements.

## Actual main process RSS, CPU, and readiness

Same sampler as baseline: `qa-library-scale.py --measure --samples 5 --interval 0.8 --settle 2 --confirm-isolated --artwork-counters --allow-battery --min-battery 70`. Before/after exact candidate PID/path/socket/profile/bundle and power/console guards. Each hidden/visible measurement fresh process, same legitimately imported profile, hidden startup and visible startup through isolated setting and ordinary restart. Sample series elapsed 3.269–3.285 s; five valid samples per state. `ps` RSS MiB and %CPU medians with observed min–max range. This is native main process resident memory and settled CPU, not PSS, GPU/child memory, device watts, attributed battery drain, FPS, first-pixel timing, or transient import/construction/scroll CPU. Readiness is observed expected visibility/counters after exact IPC readiness and guards, not full visual drawing.

| Storage | Rows | Hidden RSS MiB median (range) | Visible RSS MiB median (range) | Hidden CPU % median (range) | Visible CPU % median (range) | Import elapsed s | Hidden / visible ready s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| reference | 128 | 127.00 (126.69–127.00) | 148.83 (148.47–148.83) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 0.693 | 0.567 / 0.780 |
| managed | 128 | 126.95 (126.56–126.95) | 142.92 (142.69–142.92) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 1.138 | 0.549 / 0.739 |
| reference | 512 | 127.22 (126.89–127.22) | 148.97 (148.62–148.97) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 4.226 | 0.556 / 0.770 |
| managed | 512 | 127.27 (126.98–127.27) | 143.63 (143.31–143.63) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 5.292 | 0.547 / 0.823 |
| reference | 1,000 | 128.67 (128.31–128.67) | 149.83 (149.39–149.83) | 0.0 (0.0–0.0) | 0.0 (0.0–0.1) | 12.389 | 0.553 / 0.799 |
| managed | 1,000 | 128.11 (127.83–128.11) | 144.05 (143.70–144.05) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 13.051 | 0.621 / 0.836 |

## Direct A/B, build 112 → 114

| Storage | Rows | Visible RSS before → after MiB | Visible RSS decrease | Actual mounted tiles before → after | Visible ready before → after s |
| --- | ---: | ---: | ---: | ---: | ---: |
| reference | 128 | 213.56 → 148.83 | 30.3% | 128 → 12 | 0.935 → 0.780 |
| managed | 128 | 152.84 → 142.92 | 6.5% | 128 → 12 | 0.778 → 0.739 |
| reference | 512 | 527.34 → 148.97 | 71.8% | 512 → 12 | 1.717 → 0.770 |
| managed | 512 | 195.95 → 143.63 | 26.7% | 512 → 12 | 0.921 → 0.823 |
| reference | 1,000 | 1,154.44 → 149.83 | **87.0% (1,004.61 MiB less)** | 1,000 → 12 | 2.910 → 0.799 |
| managed | 1,000 | 255.31 → 144.05 | **43.6% (111.26 MiB less)** | 1,000 → 12 | 1.100 → 0.836 |

The measured severe initial reference-grid memory scaling has been addressed **for this repeated scenario**: prior 128→1,000 visible reference growth 940.88 MiB, now 1.00 MiB; managed 128→1,000 prior growth 102.47 MiB, now 1.13 MiB. All six measured visible medians are 142.92–149.83 MiB; 12 native mounted tiles regardless of logical library size (actual viewport nine), including one adjacent row. Hidden 126.95–128.67 MiB, modestly higher than earlier 124.75–126.59 MiB. Reference 1,000 visible readiness reduced about 72.5% in this single repeated series; actual import elapsed remains broadly comparable (0.693–13.051 s). Not a statistically controlled multi-run significance claim or attribution to one exact internal heap component; viewport virtualization plus narrow reference completion routing were both changed. CPU medians already 0.0% in both short settled idle series, thus no measurable settled CPU reduction or battery-time claim from this sample.

## Actual counters and disk evidence

Hidden fresh processes: all 0 native tiles, viewport, demand, retained images/estimated bytes, completed/pending work. Visible settled processes at all tiers: 12 native tiles, nine viewport. No pending thumbnail work at either timed snapshot. Reference demand/retained/peak retained nine, estimated decoded 2,073,600 bytes; peak pending eight (baseline six), settled zero; nine actual completions (same as baseline). Managed demand/retained/peak retained 12, 2,764,800 estimated decoded bytes; pending/peak pending/completed zero (same as baseline). Declared cap 128 mounted/retained and 12 pending passed, all image/queue counters actual native aggregate diagnostics.

| Storage | Rows | Actual mounted / viewport | Demanded / retained | Peak pending / settled pending | Actual disk thumbnails (files / bytes) | Managed wallpaper files / bytes | Total synthetic data tree bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| reference | 128 | 12 / 9 | 9 / 9 | 8 / 0 | 9 / 66,153 | 0 / 0 | 208,930 |
| managed | 128 | 12 / 9 | 12 / 12 | 0 / 0 | 128 / 936,968 | 128 / 254,480 | 1,288,518 |
| reference | 512 | 12 / 9 | 9 / 9 | 8 / 0 | 9 / 66,153 | 0 / 0 | 630,496 |
| managed | 512 | 12 / 9 | 12 / 12 | 0 / 0 | 512 / 3,747,872 | 512 / 1,017,920 | 5,148,510 |
| reference | 1,000 | 12 / 9 | 9 / 9 | 8 / 0 | 9 / 66,153 | 0 / 0 | 1,168,898 |
| managed | 1,000 | 12 / 9 | 12 / 12 | 0 / 0 | 1,000 / 7,319,725 | 1,000 / 1,988,051 | 10,053,518 |

Disk inventories verified after ordinary synthetic process shutdown, outside timed series. No Stills or private media/thumbnail artifacts; only normal zero-byte private-directory marker. Reference generated nine lazy thumbnails at each tier, managed had all import-populated thumbnails (disk warmth differs by intended storage mode, same as baseline). Neither storage policy made or removed foreign/source originals; no outside aliases or unrelated sentinel changes. No claims of identical cold-cache behavior between storage modes. Raw twelve full JSON reports, independent manifest/profile roots and owner-only combined operator result retained; combined JSONL SHA-256 `c526b959a8c96a099095cc18ea1ce813ffcc736ab827708ff34cd85600bca073`.

## Remaining boundaries

No manual scroll, keyboard/selection, native accessibility, list/Stage/Workshop, long warmed reopen/close soak, active wallpaper playback, child/GPU/OS memory breakdown, energy attribution, device power switching, multi-display or actual native system wallpaper/Lock Screen retirement test in this A/B session. Exact source pure/layout/ownership regressions and package evidence separately recorded. This one fresh-grid bounded A/B supports a substantial measured regression improvement, not proof of no leak in all states. Physical default-Space identity/readback remains blocked; no bypass/physical assignment during this run. Battery whole-device integer indicator was consistently 80%; no app-specific charge estimate from that observation.
