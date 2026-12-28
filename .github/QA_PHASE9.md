# Phase 9: isolated full-product updater integration

Starting revision `03d66501bac5553f1284be24750e149c3211c372`, branch `feat/in-app-updater`. [Phase 8](QA_PHASE8.md) completed 946 normal/selected native hardware test executions, but production install and full staging startup were deliberately disabled pending isolated product proof. The preceding minimal Sparkle host test is not a full-product migration test. The actual released v2.3.0 binary still requires a separate authorized disposable OS account or guest.

## Required invariants and test plan

- **Verified capability and path containment:** separate code-sealed staging executable, exact owner-only root/data/sources/bundle/IPC identity and numeric loopback feed, no ambient environment/HOME/profile selection, aliases, symlinks, hardlinks, stale nonce reuse, outside source paths or custom storage. Same exact authorized fixture identity across new signed bundle/relaunch; no staged target proof inferred from names, version ordering alone or a successful parser. Validate old and new exact controlled manifests/settings before side effects, strict root/media identity, reject or safely merge only approved settings; missing/invalid settings fail closed or produce explicitly safe values, never activate global behavior accidentally.
- **No-effect capability and exclusive mutation fence:** all staging startup/runtime/teardown paths must have actual injected no-effect engine/system adapters, not just disabled UI controls. Strict exhaustive request and direct-action allowlist denies system wallpaper/Lock Screen/hotkeys/login/account/network/outside paths and unsafe runtime mutation. Only reviewed local fixture data operations may be admitted; successful accepted operations retain stable fixture UUID/settings/library authority. Pure/counter regressions distinguish skipped, accepted no-effect and refused actions, avoid actual OS APIs. A matching install reservation generation before extraction/terminal callback, exact clean readiness, journal and marker proof, speculatively changed/malformed target or stale completion cannot release another generation. Reopened ambiguity holds unless exact separately authorized signed target proof confirms safe recovery; never assume process restart means installer finished.
- **Signed feed target metadata:** exact custom signed appcast field parser, namespace/type/size/identity/build/root/target binding and signature policy. Unknown, omitted, duplicate, malformed, wrong namespace, replay or inconsistent target metadata refuse. Use only actual pure parser/validator and synthetic fixed vectors, not production key/feed/network. A syntactically valid field alone does not establish trusted feed or native update.
- **Evidence boundaries:** independent exhaustive deterministic route/settings/path/marker/target oracle and bounded seeded generation churn; exact source tests versus local staging signed package fixture, actual native staging update/relaunch (only separately authorized after no-effect audit), and actual old-binary v2.3.0 migration (separate guest) remain clearly distinct. Production install must remain disabled until appropriate isolation and native evidence exist.

No Phase 9 execution is claimed at this checkpoint. After all owners freeze, perform bounded strict native/portable test suite and opt-in target link checks, reproducible seeds, offline signed feed/fixture/policy checks and local non-installed package verification only under fresh power/thermal guard. No real app launch, GUI/desktop/Lock Screen/system side effects, production key/feed, credential or release work without explicit separate authorization.

## Final isolated native and offline checks

The complete corrected source snapshot (306 tracked/untracked non-ignored files, including the starting report; SHA-256 `8b6749d4ec28aa246b8210a8cb0a1ed26fbe9fe98466940f00a7f046e0767c80`) was identical before and after the final tests and staging build/fixture preparation. The only generated repository file was one Python bytecode cache from preparation, removed before the final comparison. This result is tied to the exact snapshot, not an earlier partial test run. The report below is the sole subsequent documentation change.

| Check | Result |
| --- | ---: |
| Native App library tests (including staging feature and newly added pure/temporary-file tests) | 611 passed, 2 ignored |
| Portable core | 130 passed |
| Protocol | 35 passed |
| Scene | 150 passed |
| Workshop | 21 passed |
| Workshop integration | 4 passed |
| CLI unit | 11 passed |
| CLI fake Unix-socket integration | 9 passed |
| **Normal Rust test executions** | **971 passed, 0 failed** |
| Selected actual Apple synthetic transcode, `smoke_apple_transcodes` | 1 passed (2.46 s) |
| **Total Rust executions** | **972 passed, 0 failed** |
| Strict workspace/all-target Clippy (`livewall/staging-support` and separately `livewall/test-support`) | Both passed with `-D warnings` |
| Native app integration test binaries (14) and real Scene Workshop integration | Linked only; no application E2E execution |
| `cargo fmt --all --check`, `git diff --check`, both property lists | Passed |

New seeded tests use the actual stage identity/profile policy, update readiness and reservation generation helpers, signed proof parser and driver flow, and disabled hotkey adapter. They cover malformed/missing/duplicate marker fields, exact source and owner identity, allowed/denied requests and atomic settings patch rules, stale generation and terminal handling, exact target digest matching, and bounded cancellation/churn. The disabled adapter tests exercise explicit pure no-authority constructors only; they are not counter evidence of a complete running product making zero native calls. Likewise, the driver oracle does not prove native Sparkle callback ordering or helper cancellation behavior.

Separate offline checks (not included in the Rust count):

- Ruby release-policy fixture: **8 tests, 144 assertions**, including canonical/fork/event/version gates and protected signing, DMG proof before signing, exact candidate proof before draft and after draft readback; actual shell behavior exercised with mocked commands. Three workflow YAML documents and 39 embedded shell blocks validated. The pure Ruby/Python probe, target-hash and DMG-policy fixtures are now in the existing read-only bounded CI jobs; no remote dispatch.
- Read-only probe parser/audit **5/5**, signed target XML policy **6/6**, manual installer/DMG policy **14/14**, local feeder policy **6/6**. The DMG checks use a synthetic mount mock; no real image was mounted. The standalone topology probe's separately compiled audited synthetic fixture test passed; actual host reader mode was not executed.
- The official pinned Sparkle 2.11.1 offline signing fixture suite passed 90 markers in its separate owner run (87 checks plus preparation/cleanup/final markers), before the last DMG-proof additions; the final DMG-policy mocks independently cover those additions. This does not constitute a real protected GitHub release. The staging prepare dry-run and exact offline real-signing preparation also passed as described below.

### Staging-only optimized package and actual offline signed fixture

The optimized ARM64 `LiveWallStaging` feature-only target built in 1m06s from the frozen source, SHA-256 `fce284a96d40f4f416c375bf57165f2c668429e3b32e6b1472e8860a78b912ea` (14,345,104 bytes). The final build/prepare guard verified AC attached at 80%, not discharging, nominal thermal state 0. No production app build, signing variable, release credential or service was used. The planned TCP port 49152 was already in use; the unrelated service was untouched, and preparation selected unused port 52191 without binding it.

The offline script made a new owner-only disposable fixture at a canonical `/private/tmp/livewall-updater-qa.*` root, with three synthetic PNGs, a separate local profile, two code-sealed app bundles using the pinned Sparkle framework, an independently extracted target archive and an authenticated loopback appcast. Both app bundles and the extracted ZIP target passed deep strict code signature verification. The target's exact proof from the archive extraction equals the target source bundle's proof. The actual ephemeral **test-only** signing seed was deleted after signing; verification found no seed, IPC socket, listener or staging process. No application was launched. The fixture-private location is retained for the separately guarded native test, not a production distribution artifact.

| Isolated signed fixture identity | Exact SHA-256 or CDHash |
| --- | --- |
| Build 9001 executable SHA-256 | `a231b308ebebb79dfa326693e0fbacbc2e8360baa922678944fa3e0dddf778a2` |
| Build 9001 ARM64 CDHash | `06a13901e5e3942d87377b9844b36aaca9536e93` |
| Build 9002 executable SHA-256 (source and independently extracted target) | `3019f5199e17f3b2e79067e20938009fc2e34a84b6db76a66ddd95d6dcfe05b2` |
| Build 9002 ARM64 CDHash | `c094ab46c8ff87a938efd33cc753a9869ee15318` |
| Fixture ZIP SHA-256 | `c7747adb31158d05b62785b188e9aeacfb19cca8e489cd2215ed57109c0cda75` |
| Signed appcast SHA-256 | `5ff4290a41672e00b7f9b61f6ea04cec460704ae52b5c6c7fcc54a6149d1b156` |
| Isolated sealed marker SHA-256 | `5e580e676803becc9d13cdabdedc505e01c40f7e1eee54d6f61a0671cc6fa480` |

**Pending / not claimed:** complete running isolated application effect audit, native dirty-document/cancellation and real signed 9001→9002 download/install/relaunch/profile preservation and exact final-authority receipt. These require a fresh authorized bounded native window and separate process guards. Old public release migration from actual v2.3.0 remains a separate guest/profile proof; the two staged versions above are the same corrected implementation with synthetic signed build identities. Production install remains intentionally disabled. No installed application, real profile, system wallpaper/Lock Screen, production signing key, network feed or GitHub publication was changed in this validation.

## Native staging attempts and narrow corrections

1. The first signed staging launch (the exact initial fixture above) refused before App initialization or IPC creation: `running staging code does not match the verified bundle`. It did not start a listener, offer, download or install. The fixture was retained. A separately authorized tiny, signed synthetic program reproduced `SecCodeCopySigningInformation` returning `-67070` (`errSecCSInvalidFlags`) when supplied the validation-only `NoNetworkAccess` flag. The same dynamic information query with the documented information flags passed, returned the actual dynamic status and the exact nonzero 20-byte CDHash matching the strict static bundle signature; both surrounding dynamic validity checks with `NoNetworkAccess` passed. Only the invalid accessor flag was removed. Actual code identity checks, both offline dynamic validity checks, strict bundle verification, and exact CDHash comparison were retained.
2. The narrowly corrected 306-file snapshot SHA-256 `ee589a7ddfe7bb7a8cf9743633a7a9c8b90c3521ae0c21cc25b9d43333f6e0eb` passed formatting/diff, strict staging/all-target Clippy and the **971-test normal Rust suite again**, with no failures. This rerun is not a new unique coverage count; the previously selected hardware and link-only tests are not claimed rerun. The separate corrected optimized ARM64 staging binary built in 1m05s, 14,345,104 bytes, SHA-256 `1a63866ccc1da139e4e30d1f5598b0f9ef120af4e40ec3f97d7f944e6c32ea8d`. A second, new owner-only isolated fixture used unused port 52192, with independently verified deep strict signatures, exact signed target/archive proof and offline signed loopback appcast. The ephemeral test signer was absent; no feeder or staging process was started by preparation. This source snapshot was exactly unchanged through the tests/build and before the subsequent report/script updates.

| Second fixture identity | Exact SHA-256 or CDHash |
| --- | --- |
| Build 9001 executable SHA-256 | `6be2bce2cd2ad4767b7117980b9081dc85cebd8ab666c281dab284dec5e4f075` |
| Build 9001 ARM64 CDHash | `c8770458dd9c6c25e1bbfe516d09dcc3a7294196` |
| Build 9002 executable SHA-256 (source and independently extracted target) | `c4346f583af6fe17cdfd27fd5449a8f3413b7c5c074fb223dd4246c2f3bed150` |
| Build 9002 ARM64 CDHash | `bc6ff87bf50578c0b6030381d742054f716125a1` |
| Fixture ZIP SHA-256 | `cc906759d67dde29c5a39c61b525d074e84dd6f381e4f01969780389d1860666` |
| Signed appcast SHA-256 | `9a6f3ef3f18b2be6e006ec9446050a2b663f7021113288448441df24899ccc46` |
| Isolated sealed marker SHA-256 | `24ced2feb6adbaf833a59d92409e41637e4e15a6e4c4ae4a74fafed72d331b3e` |

The corrected actual native staging run subsequently reached App/IPC startup, successfully imported three synthetic managed PNGs, created a folder and two playlists, edited safe fixture settings, and exercised actual dirty-save refusal and native Retry. The clean offer requested the signed appcast (one verified GET 200) but showed `The update build could not be verified.` before ZIP download or reservation creation. No ZIP request, installation journal or completion receipt was observed. After ordinary staging Quit and feeder stop, the exact fixture's library and settings remained owner-only, and independent read-only checks confirmed the sealed marker, signed XML and ZIP hashes unchanged, with installation marker/completion receipt/IPC socket absent. The operator confirmed all eight synthetic hashes unchanged and the real installed app's existing process and stable settings/library/desktop/install fingerprints unchanged. The second fixture is retained separately; there was **no successful installation/relaunch** in this attempt.

Read-only review of the pinned Sparkle 2.11.1 **implementation** (not the misleading public header comment) confirmed that its `SUAppcastAttributeFormat` resolves to `sparkle:format`, whereas the second fixture used `sparkle:descriptionFormat`. Corrected only the isolated generator and feeder validation/test fixtures to require the actual `sparkle:format="plain-text"` form; the strict refusal of non-plain-text or unexpected description content was not relaxed. All six mocked feeder tests passed, including refusal of unqualified `format`, the misleading `sparkle:descriptionFormat`, wrong format and wrong content. Shell syntax and offline dry-run passed. These findings do not establish that the correction will be sufficient for a native install; a fresh signed disposable fixture and a separately guarded actual run remain necessary.

3. The actual-parser format correction and stage-only sanitized categorical logging (no change to any rejection predicate) were then frozen. The 306-file snapshot SHA-256 `94dbd4a9e456bd0d3dac3b62208fd9ae1e580fe3f14ff811801119ce689267c5` passed strict staging/all-target Clippy, formatting/diff, all 12 focused native updater tests, all six mocked feeder tests, shell syntax and dry-run. The focused rerun is not added to the earlier unique/full-suite count. The optimized feature-only ARM64 binary built in 1m05s; SHA-256 `81fc0266fb8b15b6d47859c2d6817c0746324d5f4a3c998ebdc0541949c758fb`, 14,345,104 bytes. The third fresh disposable fixture used unbound port 52193, with actual offline EdDSA signing plus independently extracted signed target verification and all three deep strict code signature validations, ephemeral test seed removed. The exact source snapshot was unchanged throughout tests/build/prepare, AC attached 80%, nominal thermal state 0. Both earlier fixtures were retained unchanged.

| Third fixture identity | Exact SHA-256 or CDHash |
| --- | --- |
| Build 9001 executable SHA-256 | `1b3b804cf2dd6ec5c0069511bab8691b8d163b0510249ef0a6cda3956f1a2f47` |
| Build 9001 ARM64 CDHash | `79e612abd2b968222b7b79b4733040974fc64d3d` |
| Build 9002 executable SHA-256 (source and independently extracted target) | `2b1d53d7d929ec19cd75ce5c392cdb7489662c029d87ce4d75e4d84f63ce1d06` |
| Build 9002 ARM64 CDHash | `528294d96c8d0b099e3defa2c36db3791b55ec7a` |
| Fixture ZIP SHA-256 | `08cec4f5cef5062230cc7954ac345646d1345d31b13a613863e3085e1c6e5469` |
| Signed appcast SHA-256 | `cfece427da29b963146a313d6354204f7490b9d6a0846b373aff99b5de5f9c8b` |
| Isolated sealed marker SHA-256 | `8c902e32501a421b94730b305853b4b7e84a4c83c63611fd4f0b9d50f852f0a0` |

The third actual isolated native startup and seeding passed (three public managed fixtures, two-item playlist, safe settings, clean persistence). The newly unique application required a separate Computer Use approval; the approval timed out after 386 seconds: `Computer Use was not approved to use LiveWall Staging QA`. Thus there was **no third native feed request, offer, ZIP download, installation reservation or completion receipt**. The operator normally quit only the exact stage via its isolated IPC, verified no staging process/socket, no listener, all eight fixture hashes unchanged, and the original installed process and stable settings/library/desktop/install fingerprints unchanged. Independent sparse read-only observations and final guard confirm no installation marker or completion receipt, IPC socket absent, and unchanged sealed marker/ZIP/appcast. The clean seeded third fixture is retained for a future explicitly approved native GUI test; no permission bypass, production updater activation, or installation success is claimed.

## Actual signed full-product staging update: passed

After explicit approval for the exact isolated GUI, the previously clean seeded third fixture was reopened under its original staging root and exact signed identity, with AC attached at 80% and nominal thermal state. The original installed app remained running throughout; no real user profile, desktop assignment, Lock Screen, login item or global hotkey was changed. The actual Sparkle UI offered version 9.0.2 (build 9002) over installed staging 9.0.1 (build 9001) and displayed the corrected plain-text description. The operator explicitly accepted the legitimate update and final Install and Relaunch choice. This time the native download, installation and automatic new-process startup succeeded.

An independent bounded, read-only monitor held the exact owner-only synthetic root/data/source directory descriptors, checked their identities against the sealed marker, and observed all of these actual durable transitions, without making UI, IPC or network requests:

| Actual event or evidence | Result |
| --- | --- |
| Authentic loopback requests | Exactly one GET `/appcast.xml` 200 and one GET `/update.zip` 200; no HEAD or refused requests |
| Initial durable reservation | Schema 2, `final_authorized=false`, exact old and target signed CDHash/executable identities, fixture binding and current document proof |
| Final install authority | `final_authorized=true`, same reservation generation, exact same binding and document proof |
| New process | Automatically relaunched from the isolated bundle, build 9002, PID 8875 (old build 9001 PID 8785), exact expected executable digest and ARM64 CDHash, deep strict signature verified |
| Recovery state | The install marker was absent after exact target verification; owner-only, single-link `staging-completion.json` confirmed `verified_target_cleared=true` and exact target build, CDHash, executable SHA-256, PID |
| Completion receipt digest | `23b3b1d533085280eb3034c08b9561ac2c13f142b4067f1f178d6e4160e61150` (0600, 215 bytes) |
| Library SHA-256 before reservation, at both marker states and immediately after completion | `71dda024776591788c341a58b6f9aaf393cb6cb7af2d5c9774d695e5c8c9ba0e` (exactly unchanged) |
| Settings SHA-256 at all the same points | `ab745ba4cb148f1e8957ae5f9fec79e971e99d8459dcbd4613291a2f94363264` (exactly unchanged) |

The reservation generation stayed identical across both marker states (SHA-256 of its identifier `01a24ef749333590c8797b55a408d882faea79777ef4b536f54451a4d775ca19`), and the monitor explicitly matched its recorded documents to the current file hashes at each state and after exact completion. Its 0.841 s observation window captured the final transition and receipt; that is **not** an end-to-end update-duration measurement. Automatic relaunch was not inferred from a missing process or a changed version string: the receipt, new process, target binary identity and durable recovery check were all verified.

The operator independently compared all eight pre-update raw fixture files (library/settings, three original synthetic PNGs and three managed PNG copies) and the decoded library/playlist/settings views after relaunch: exact equality. An actual permitted post-relaunch rename succeeded without a recovery hold, and persistence was clean. That deliberate later edit changed only the library digest to `3967f87522c3c943473977a15cb58e2bb3b692583f4871447d556df47b96370b`; settings remained unchanged. This provides direct evidence that the final mutation reservation was released only after the verified new target startup, not merely that the new UI opened. The native status confirmed no desktop/current/surfaces or AppNap operation in this staging run. The operator normally quit only the isolated staging process, stopped only its own bounded feeder, and verified no QA residual PIDs or staging socket/marker/swap. Independent post-cleanup inspection verified the same target signature and executable, completion receipt retained, and final library/settings hashes. The original installed app remained the same PID 92182; operator verification confirmed exact original installed signature and stable settings/library/physical desktop fingerprints, with its expected swap state still present and battery/thermal guard unchanged.

**Scope conclusion:** this is a successful actual **full-product isolated staging** signed update with automatic relaunch, durable reservation/target proof, exact synthetic library/settings/source preservation and a successful post-update mutation. It follows the separately successful dirty-save refusal/Retry and the two earlier diagnosed failures. It does not establish a full production update, migration from the actual released v2.3.0 binary, actual OS wallpaper/Lock Screen or multi-display behavior, all native cancellation/fault states, production signing/release readiness, or app-specific energy usage. Production install remains intentionally disabled pending the separate production integration/release requirements; no production key, feed, user profile or GitHub publication was involved.
