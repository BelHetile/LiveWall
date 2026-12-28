# Actual isolated native library scale results

## Candidate and scope

Measured December 28, 2026 on the connected Apple Silicon Mac, exact feature source commit `cdc9c8be44b44df8a8ea0122338575e768a8cdab`, locally verified signed non-installed LiveWall 2.3.0 build 112, executable SHA-256 `7c56070fe74698ed6e1626cd4076f8e5bf688f40a046a37e6cc7d5f65970e8da`. No app was installed or updated. Protocol and existing sampler: [QA_LIBRARY_SCALE.md](QA_LIBRARY_SCALE.md), `scripts/qa-library-scale.py`.

**All six independent cohorts and twelve actual native process sample series completed**, 3,280 actual legitimate local PNG imports in total (1,640 references, 1,640 managed copies), no assignment/playback. Six freshly owner-only canonical temporary roots generated 6,520,902 bytes of synthetic 320×180 PNG originals, distinct regular single-link inodes per file. Actual imports used batches of 32 via exact isolated `lwctl library add`. The app identity, actual imported count and storage kind, canonical managed UUID/source paths and byte hashes were verified; no fabricated library, ownership files or reference fingerprints. Managed copies matched the generated source content multiset; all external fixture originals/inodes and unrelated destination sentinels remained unchanged. No outside files, network/Steam, private actual user media, wallpaper/Lock Screen assignment, login/hotkey changes or actual authentication.

The original installed app was normally Quit once under explicit authorization and fresh exact PID/socket/signature/login/awake current single-display/stable real settings/library/install/physical desktop fingerprint guards. Each synthetic app was launched and normally Quit with exact isolated profile/socket and source-verified signed binary. Battery-only run explicitly approved: 80% preflight, all 24 before/after power snapshots across twelve series 79%, same battery source, cutoff 70%, thermal-state guard nominal at every checked transition. No power source changed or sleep/wake forced. On completion exact original installed LiveWall v2.3.0 build 107 normally reopened as sole process, unchanged installed signature/executable, settings/library/physical desktop stable hashes and login enabled; only expected transient swap-state recreation. All real/synthetic guards passed. No source changes during measurements.

## Native process RSS and settled CPU

Each state: actual `qa-library-scale.py --measure --samples 5 --interval 0.8 --settle 2 --confirm-isolated --artwork-counters --allow-battery --min-battery 70`, exact candidate PID, path and socket identity before/after, strict bundle signature and same power/console guards. Effective sample series 3.276–3.296 seconds. Values are one exact main process's `ps` RSS in MiB and `%cpu` samples (median and min–max), **not** device watts, energy attribution, battery-runtime estimate, PSS, child/GPU allocation, decode bandwidth or FPS.

Both states started a fresh process in the same legitimately imported isolated profile. Hidden library startup used `open_library_at_launch=false`; after hidden sampling, legitimate isolated settings patch to true and ordinary restart opened the real native grid with requested 1100×720 content size, same default All/name ascending filter. No LibraryList or availability-masking query occurred after these startup resets or inside the timed interval: Status aggregate artwork counters only. A single import validation LibraryList before the fresh restart confirmed exact storage. "Ready" below means first observed expected visibility/counters after exact IPC readiness and guards, not time-to-first-pixel; import elapsed includes actual IPC batches and periodic guard overhead. This is actual native UI initialization/settled grid behavior, not a recently scrolled/warmed view or verified drawing of every row.

| Storage | Rows | Hidden RSS MiB median (range) | Visible RSS MiB median (range) | Hidden CPU % median (range) | Visible CPU % median (range) | Import elapsed s | Hidden / visible ready s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| reference | 128 | 124.75 (124.45–124.75) | 213.56 (213.19–213.56) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 0.689 | 0.553 / 0.935 |
| managed | 128 | 124.92 (124.66–124.92) | 152.84 (152.50–152.84) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 1.106 | 0.527 / 0.778 |
| reference | 512 | 124.98 (124.81–124.98) | 527.34 (527.00–527.34) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 4.126 | 0.531 / 1.717 |
| managed | 512 | 125.45 (125.17–125.45) | 195.95 (195.64–195.95) | 0.0 (0.0–0.0) | 0.0 (0.0–0.1) | 5.233 | 0.545 / 0.921 |
| reference | 1,000 | 126.59 (126.31–126.59) | 1154.44 (1154.02–1154.44) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 12.305 | 0.549 / 2.910 |
| managed | 1,000 | 126.25 (125.86–126.25) | 255.31 (254.95–255.31) | 0.0 (0.0–0.0) | 0.0 (0.0–0.0) | 12.952 | 0.646 / 1.100 |

## Aggregate artwork and disk counters

All twelve reports had exactly five valid samples, both artwork counter snapshots, no pending thumbnail work at either settled snapshot, and current wallpaper null / playing 0. Hidden restart for every tier: 0 visible tiles, viewport, demand, retained images, estimated decoded bytes, completed or pending work. Visible settled grid: exactly 9-row viewport in every cohort; actual tile object count still equals full row count.

| Storage and tier | Tiles | Viewport | Demanded / retained / peak retained | Estimated decoded bytes | Peak pending / settled pending | Completed this measured process | Actual disk thumbnails (files / bytes) |
| --- | ---: | ---: | --- | ---: | --- | ---: | ---: |
| Reference 128 | 128 | 9 | 9 / 9 / 9 | 2,073,600 | 6 / 0 | 9 | 9 / 66,153 |
| Reference 512 | 512 | 9 | 9 / 9 / 9 | 2,073,600 | 6 / 0 | 9 | 9 / 66,153 |
| Reference 1,000 | 1,000 | 9 | 9 / 9 / 9 | 2,073,600 | 6 / 0 | 9 | 9 / 66,153 |
| Managed 128 | 128 | 9 | 12 / 12 / 12 | 2,764,800 | 0 / 0 | 0 | 128 / 936,968 |
| Managed 512 | 512 | 9 | 12 / 12 / 12 | 2,764,800 | 0 / 0 | 0 | 512 / 3,747,872 |
| Managed 1,000 | 1,000 | 9 | 12 / 12 / 12 | 2,764,800 | 0 / 0 | 0 | 1,000 / 7,319,725 |

No Stills or private media/thumbnail artifacts were present in any completed synthetic cohort. Managed wallpaper-copy bytes exactly 254,480 / 1,017,920 / 1,988,051 and copied-file counts 128 / 512 / 1,000; reference managed media bytes/files all zero. Total logical synthetic data tree bytes (includes metadata/caches, not external originals): reference 208,670 / 631,670 / 1,168,876; managed 1,288,516 / 5,148,510 / 10,053,524. All per-file media/thumbnail inventory counts observed after ordinary synthetic process shutdown, outside timed series. Managed cohorts have import-populated disk thumbnails (all rows, 0 measured-process completions); reference cohorts lazily generated the same 9 visible art files at each tier, so number of decode completions and warmed-disk status differ legitimately between storage modes. Do not treat this as a controlled equal cold-cache comparison.

## High-signal measured finding and limits

Hidden idle RSS remained roughly **125–127 MiB** and settled CPU median 0.0% at every tier. Bounded viewport artwork policy is working in actual runtime: only 9 reference / 12 managed decoded images, with peak pending maximum 6 (declared limits 128 retained, 12 pending), independent of 128→512→1,000 full library size.

But actual visible **reference** grid RSS rose from **213.56 MiB → 527.34 MiB → 1,154.44 MiB (1.13 GiB)** while retained decoded image estimate stayed fixed at about 1.98 MiB. Managed visible rose **152.84 → 195.95 → 255.31 MiB** with the same 2.64 MiB retained estimate across its tiers. Reference 1,000 visible uses about 1,027.84 MiB over its own hidden baseline; reference visible growth from 128 to 1,000 is 940.88 MiB despite no growth in actual retained thumbnails/queue. This is a credible severe UI scaling defect **outside the bounded decoded-thumbnail inventory**, occurring with actual fresh grid construction and only 9 reference assets available. Full tile count grows linearly and reference Unknown/placeholder/repeated projection work are high-priority suspects, but exact allocated component has not yet been profiled and this short bounded series does not establish a memory leak. Investigate actual native view/layer/backing allocation and visibility-driven reference projection/update/reuse, with concrete regression on this same six-cohort protocol before claiming a fix. CPU sampled at settled idle only (all medians 0.0%, max 0.1% one managed-512 sample), not initial construction/scroll CPU or actual energy impact.

The battery indicator changed from 80% at preflight to 79% before the first short series and stayed 79% in all twelve before/after reports; no attribution of this whole-device integer battery change to LiveWall, no wattage/runtime estimate. This session did not exercise actual scroll, warmed close/reopen, later-row search/list, Stage, Workshop online, active wallpaper playback, long soak, multi-display, system Lock Screen, or user-supervised sleep/AC change; previous separate QA documents cover the scenarios actually tested there. The proposed physical desktop lease/retirement trial was deferred because the installed topology reports an empty current UUID/desktop target, which cannot authorize a safe exact readback in the new ledger, and the user was away from Mac. Do not bypass that guard.

Twelve complete raw JSON sample reports with their owner-only synthetic profile roots and independent original manifests remain locally retained for reproducibility. No real user paths, identifiers, private assets or desktop URLs are included in this report; no synthetic root was deleted or altered after verification. No app, source/build or system action further performed.
