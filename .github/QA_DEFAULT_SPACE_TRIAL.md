# Supervised standalone default-Space trial (test-only)

The preceding [read-only proof](QA_DEFAULT_SPACE_PROBE.md) returned a coherent
candidate across six real observations. It did **not** prove the public desktop
setter, exact restoration, Lock Screen integration or release of a persisted
artifact lease. The shipping application still refuses an unverifiable raw-empty
Space identifier. This separate test-only helper does not change that policy or
ship with LiveWall. Its reviewed source reuses the exact read-only authority
reader without adding a setter to the original read-only executable.

## Safe synthetic-only validation

```sh
python3 -B scripts/qa-default-space-trial --audit
python3 -B scripts/test-qa-default-space-trial.py
# Explicitly approved compiler window, fresh safe power and nominal thermal:
python3 -B scripts/qa-default-space-trial --fixtures
```

The wrapper is safe to import on other platforms. `--fixtures` compiles the
native ARM64 helper with strict warnings, ad-hoc signs only that disposable
executable, verifies its signature and actual import/string audit, and runs pure
shared authority/config fixtures, new static-file/option/typed phase fixtures,
and a synthetic owner-directory journal suite. This suite checks two independently
generated PNGs and ImageIO metadata/decode/hash proof, exact pending-journal
persistence, exclusive first publication, stale version rejection, and refusal
to follow or overwrite a symlinked journal with an unrelated sentinel. It makes
no actual host session, wallpaper, setter, profile or app calls. The wrapper
creates only temporary build fixtures and does not use any production key.

Initial and final strict standalone native compile, actual binary audit,
ad-hoc fixture signature, and synthetic suites passed with battery 80%, nominal
thermal state and no competing build. The independent wrapper fixture tests
validate redacted output schema, phase/transition rules, generated PNGs and a
mocked end-to-end/blocked recovery flow. No actual setter was exercised by
these tests. The final independent Python wrapper suite passed all nine tests,
including exact generated-leaf cleanup and multiple tamper/alias/unknown-file/
root replacement rejection cases using only disposable synthetic directories.

## Separate actual read-only eligibility check

Only after specific authorization, an awake present operator, stable current
console and safe power, with no competing QA/build:

```sh
python3 -B scripts/qa-default-space-trial --inspect --user-present --min-battery 70
```

The installed app need not Quit for this read-only eligibility check. It
neither launches nor quits an app, creates a persistent recovery journal, or
sets wallpaper. It reports only categorical eligibility/reason, not raw user
URLs, paths, source content or fingerprints. A current installed LiveWall may
be presenting its own still, so this observation is **not** an authoritative
pre-trial original after an ordinary app Quit. A read-only eligible result is
also not evidence that the actual original was intentionally selected as a
plain static file.

Unknown original selection is a blocker for any mutating trial. The actual
operator must explicitly confirm that the original is their own knowingly
selected plain static PNG/JPEG, not a dynamic, shuffled, system-managed,
photo-library or cached wallpaper. A plausible single-frame cached thumbnail is
not sufficient. The helper also requires:

- A canonical owned singly-linked file in an ordinary Desktop, Documents,
  Downloads or Pictures subtree, not hidden/cache/photo-library/application
  storage. No symlink alias, irregular file, unavailable source or other type.
- Bounded regular static PNG/JPEG with one image, no APNG animation chunks,
  complete decodable in-memory thumbnail, exact no-follow file identity and
  source SHA-256. No image bytes, thumbnail or hash are printed or exported.
- Exact native flat static `ImageFilePath`, `Placement = FillScreen`, and
  black `BackgroundColor` configuration, with no extra opaque keys, plus
  explicit equivalent documented scaling/clipping/black fill public options.
  The full public options including a secure color archive must roundtrip.
  Unknown settings, dynamic originals, default guessing or unverified
  representability cause refusal before a setter.

This policy is intentionally restrictive. An ineligible actual original must
not be overwritten merely to continue a QA test.

### Supervised actual read-only result

The operator could not confirm whether the original wallpaper was a knowingly
selected plain static file. A separate explicitly authorized read-only
eligibility inspection was then run while the installed application remained
running, with operator present, battery 80%, nominal thermal state, current
console owner and no competing work. Strict source/compile/binary audit and
synthetic fixtures passed. Actual inspection returned only:

```json
{"status":"blocked","phase":"none","reason":"original-location-unverified","setter_semantics":"untested"}
```

The observed native/public wallpaper URL was outside the narrowly permitted
ordinary personal file location. The helper stopped before opening, hashing
or decoding the wallpaper image contents. It does not infer a dynamic vs static
wallpaper, or assert that the current live-app-observed still is the underlying
original. The installed app was left running; no Quit/reopen, setter,
recovery, OS change or persistent recovery root/journal occurred. The actual
trial remains blocked until the true underlying original is established by an
explicitly authorized ordinary app Quit/restore guard and the operator can
confirm a known plain static personal PNG/JPEG. No original selection is
changed solely to make this inspection pass.

The operator subsequently authorized a brief ordinary installed-app Quit,
read-only underlying-original inspection and ordinary reopen, specifically
excluding a setter. An initial scripting-language session guard refused login
state. A separately approved native typed public-API check established the
actual `kCGSessionLoginDoneKey` was present as a true CFBoolean, and exact
ordinary, console, graphical nonremote Security-session and unlock predicates
passed. The operator then used the same independently validated typed guard
fresh before and after the normal Quit, including one awake matching physical
display and nominal thermal checks. The exact original app was absent and its
normal swap state absent; stable real install, settings, library and physical
desktop fingerprints were unchanged. The read-only underlying inspection again
returned `original-location-unverified`, `phase: none`,
`setter_semantics: untested` and stopped before opening or hashing wallpaper
file contents. The same location category now applies to the actual underlying
wallpaper, not only the running-app observation. It is not proof of dynamic
vs static type. The original installed app was immediately reopened normally;
sole expected app identity, stable install/profile/desktop fingerprints and
login state, expected transient swap recreation, and fresh native console
checks were verified. No setter, recovery journal, wallpaper change, power
state change, forced app termination or user-data mutation occurred. The
operator still could not confirm a knowingly selected eligible static original;
the actual mutation trial was not performed.

## Separately authorized permanent static selection (not the A/B trial)

Since the actual underlying original did not meet the safe location/static
proof and the operator did not know its selection type, the owner explicitly
chose a **permanent new ordinary static wallpaper**, acknowledging that the
former unknown original could not be automatically restored. A fresh neutral
dark 2560×1600 original procedural PNG was generated in the ordinary personal
Pictures directory, exclusive no-overwrite, owner-only mode and durable parent
sync. The separately prepared private disposable one-shot utility strictly
compiled, passed its signed binary/read-only import audit and pure fixture
suite, and verified the new image's exact no-follow ownership, canonical path,
static/decoded PNG type, dimensions and source hash. That utility was not
added to the shipping application or repository.

Only after a distinct explicit authorized change and exclusive fresh guard,
the installed original application normally Quit, the typed current native
authority (same WindowServer epoch, exact sole raw-empty default User Space,
matching awake physical display), safe power (79% battery), nominal thermal,
absent swap-state and stable real install/profile/old desktop fingerprints
were independently verified. Exactly one call of the reviewed public
`NSWorkspace` setter was made, with a durable exclusive owner-only pending
intent synced beforehand and no private native setter, old wallpaper content
read or guessed restoration. The API returned true and three matching native
and public readbacks confirmed the exact new chosen target and source hash.
The confirmation was durable. Its categorical result was:

```json
{
  "status": "observed-incomplete",
  "reason": "chosen-target-but-trial-not-proven",
  "setter_called": true,
  "target_readback": true,
  "options_equal": false,
  "trial_shape_eligible": false,
  "durable_confirmation": true
}
```

A separate categorical analysis of the already recorded new-target proof,
without another system wallpaper read or setter, explains the refusal. All
three known public keys were present with no unknown public keys; requested
scaling and clipping matched exactly. Opaque-black color components and color
model matched, but the exact ICC color-profile representation differed. The
native config contained all three expected known keys plus two unknown keys;
its placement was not the strict expected FillScreen value, and three black
background color values were numeric zeros but not all integer values. No raw
IDs, paths, digests, unknown keys or private configuration were printed. These
observations verify one publicly assigned target for this physical default
Space, not a fully reproducible native original configuration. The strict
A/B original model was therefore **not** relaxed, and no A/B or attempted
unknown-original restoration occurred.

The original installed application was reopened normally. Its sole expected
identity, stable install/settings/library/login and expected transient swap,
and fresh checked native authority were verified. The regular app reapplied
its prior runtime desktop fingerprint on reopening, distinct from the chosen
static fingerprint observed while it was stopped. The new generated personal
file is retained, and the private proof is retained. The currently visible
desktop after reopen is not claimed to be the new chosen static image, nor is
an underlying future restoration asserted from this evidence. No additional
setter or A/B was performed. This does not establish Lock Screen,
multiple-display, cross-session or release-wide behavior.

## Narrow receipt-qualified known-static baseline mode

A separate test-only mode can investigate exact public-route restoration
without interpreting the unknown private native keys or relaxing the ordinary
strict original eligibility rules. It is not available for arbitrary static
wallpaper files or the former unknown original. It is restricted to the exact
previously generated personal PNG at the known selection location, and the
actual durable verified one-shot receipt that assigned that PNG. The separate
operator must explicitly accept the exact-state restoration test risk even
though the known image itself was successfully selected previously.

The validated private receipt manifest is owner-only and binds exact SHA-256
hashes of the original one-shot executable, its durable pending and confirmed
records, and the generated PNG. The manifest is verified as the exact
operator-approved record; neither the private receipt token nor its raw
identifiers/configuration/digests are part of the repository report. Native
qualification reopens each exact named regular single-link owner-only leaf
without following aliases, validates manifest hashes, exact receipt shapes,
matching original authority and source identity, a successful one-shot API
return with exact chosen target, same full actual native configuration and
normalized documented public options, exact URL and chosen source hash/stamp.
The receipt source must be the fixed known personal static PNG, not a
substituted path. An owner-only private qualifier (token and manifest hash) is
persisted in the trial journal for repeated validation on every action and
recovery. Same-UID filesystem replacement between checks is not an OS
sandbox guarantee.

Separate file-only preparation (no native current session or wallpaper read):

```sh
python3 -B scripts/qa-default-space-trial --verify-known-receipt   --known-static-receipt TOKEN
```

This mode strictly compiled and passed actual binary audit, shared and added
pure receipt fixtures (changed authority, opaque native field, public options,
URL, source fingerprint and invalid receipt), and synthetic journal fixtures.
All eleven independent Python wrapper tests also passed, including receipt
routing and explicit-risk/invalid-token rejection before helper execution.
The actual existing private one-shot receipt plus exact new generated file
also passed file-only validation under an idle compiler window, battery 78%
and nominal thermal state. No current system desktop was read by that check,
and no actual A/B setter or restore occurred.

After a **new explicitly authorized ordinary original Quit** with fresh exact
guards, inspect the actual underlying wallpaper without any setter:

```sh
python3 -B scripts/qa-default-space-trial --inspect-known --known-static-receipt TOKEN   --user-present --original-quit-verified --min-battery 70
```

The actual current full typed native configuration (including every unknown
field), normalized public options, exact URL, no-follow source hash/stamp and
full current graphical/boot/WindowServer/physical/default-Space authority
must match the previously captured receipt exactly. A current runtime
wallpaper, changed field/profile, different URL/source or changed epoch is
refused before any setter. A passing baseline inspection still does not
authorize or prove an A/B trial. Under separate explicit root/operator go
and the same fresh authority, the known-static trial is:

```sh
# TEMPORARY REAL WALLPAPER CHANGE, only under separate explicit approval.
python3 -B scripts/qa-default-space-trial --run --known-static-receipt TOKEN   --owner-known-static-test-confirmed --user-present --original-quit-verified   --original-static-confirmed --min-battery 70
```

This distinct mode captures the actual raw documented public options of the
known-static baseline (including secure color archive), rather than reusing the
originally requested options that macOS normalized. For A/B it requires exact
same-authority dual target path/content and matching actual normalized public
options, recording the entire observed native property list at each target;
it does not predict undocumented native fields for changed image paths. The
final original restore must reproduce the **entire** typed native property
list, actual public options/profile, exact URL and source hash/stamp of the
validated chosen baseline. A target path match alone is insufficient. If
options differ, the trial stops and permits only exact-authority, confirmed
synthetic-target rollback within the separately approved scope. If full
original restoration fails, retain private evidence and synthetic files;
never claim exact original restored, never release a lease or guess an
unrelated wallpaper. The known chosen image itself may be restored under
separate explicit authorization only if the current exact target proof and
scope permit it. No retry or previous-session adoption. Explicit recovery of
this mode also requires the same receipt and owner-known-static test assent,
not the ordinary strict mode. The production guard and standard strict
original policy remain unchanged.

### Actual supervised receipt-qualified A/B and exact original restore: PASS

After explicit separate owner approval of the known-static exact-state
restoration risk and a fresh exclusive operator window, the installed original
app normally Quit. Its expected swap-state was absent, exact stable real
install/settings/library/login guards passed, underlying chosen static physical
readback matched, native same-epoch sole awake physical default Space authority
was verified, and battery was 78% with nominal thermal state. A standalone
read-only `--inspect-known` then returned `status: ok, phase: none,
setter_semantics: untested` with the exact receipt-qualified full underlying
native config (including the unknown fields), actual normalized public options
and color profile, chosen URL/source hash/stamp and complete session-bound
authority all equal. Only after a distinct precise mutation authorization was
one bounded A/B/restore run invoked. It returned:

```json
{
  "status": "ok",
  "phase": "restored",
  "reason": "none",
  "recovery_retained": false,
  "setter_semantics": "single-screen-trial"
}
```

This success requires both actual public target assignments to have returned
true, durable pending state before each call, matching same-authority dual
native/public target path, exact generated source identity/hash and actual
public options, and restoration of the entire typed native original property
list, actual public options/profile, exact known chosen original URL and
source hash/stamp. A separate final native read-only reconfirmation passed
before cleanup of only the verified synthetic QA leaves. No recovery root
remained. This is actual native public-setter evidence on the tested sole
ordinary raw-empty default Space, not a simulation or intended-setter report.

The exclusive operator then independently confirmed the exact restored chosen
physical desktop fingerprint before ordinary app reopen. The original installed
app normally reopened as the sole exact process, stable strict install,
settings/library and login state with expected transient swap recreation, and
fresh native authority; battery 77%. Its prior runtime desktop fingerprint
returned after launching it, so no claim is made that the new underlying chosen
static is visible while the user app actively runs. The known chosen personal
source and private initial one-shot receipt are retained. The former unknown
original was intentionally replaced earlier under separate owner consent and
was not restored or inferred. No additional setters, other displays, Lock
Screen, sleep/wake, cross-reboot/session or real user-data changes were tested.

The ordinary shipping app's raw-empty guard is not changed by this test-only
success. Production integration must qualify a typed current default-Space
session/epoch and a safely known original, maintain durable leases and exact
restore obligations, and refuse uncertain cases; this proof does not authorize
reconstruction of arbitrary unknown/dynamic original state or establish
multi-Space/display, Lock Screen or cross-session safety.

## Ordinary strict A/B mutation gate (not executed)

Do not invoke these commands without separate, specific user authorization for
temporary wallpaper changes, the user actually present/awake and agreeing not
to change Space/display/session/power or start the regular app during the trial.
A separate operator first verifies the exact installed app, ordinary app Quit
and actual underlying original restoration, real profile/install/login
fingerprints, absence of any unresolved original swap-state and competing app.
No force quit, sudo, forced sleep/wake/unlock, or automatic original-app
restart is part of this helper. The authoritative original is captured only
after that verified ordinary Quit. Unexpected pre/post-Quit original changes
require explicit operator resolution, not an assumed baseline.

The actual run requires all three confirmation flags. These flags document
specific authorization; they are not an authorization mechanism by themselves.

```sh
# TEMPORARY REAL WALLPAPER CHANGE, only under the separate supervised consent.
python3 -B scripts/qa-default-space-trial --run --user-present \
  --original-quit-verified --original-static-confirmed --min-battery 70
```

The wrapper rechecks user/console, safe power (at least 70% battery or stable
charging), nominal thermal, exact unique WindowServer and no LiveWall/staging
or competing compiler before every native action. The native helper also
checks thermal immediately before the single reviewed public
`NSWorkspace.setDesktopImageURL:forScreen:options:error:` call. Its exact
strong session/boot/WindowServer start epoch/physical display UUID, awake
single-display topology and sole raw-empty numeric User Space authority must
match before and after each read/assignment; no private mutation API or
invented UUID. It uses only two synthetic distinct static PNG files under a
fresh canonical owner-only `~/.cache/lw-default-space-trial.<token>` root.

A bounded full original native property list, semantic normalized public
options, securely archived original raw color/options, exact original file URL,
source byte hash/identity, authority and both synthetic source proofs are
saved **privately** in its owner-only durable journal. Each generation's
pending intent is persisted by exact descriptor-relative exclusive/atomic
publication, file sync and parent-directory sync before a setter. A durable
pending record is reread and verified immediately before the call. The
current last full typed readback and all known source proofs must still match.
The readback waits only a bounded time for three matching actual observations
of each expected target. Requested or API-returned success alone is never
confirmation. On a correct A and B the native configuration is checked,
not solely its image URL; full typed original configuration, options, exact
URL and source identity/hash must match after restoration.

If a target is actually observed but the API result or full expected target
configuration differs, stop the A/B trial. An exact same-authority observed
synthetic target may permit the separately authorized exact original rollback,
but the trial is then `restored-incomplete`, never a pass. An unresolved
pending, changed identity, unexpected wallpaper, invalid original proof,
failed journal or unknown readback is not retried automatically. Retain the
private proof and synthetic images; never delete a possibly active fixture or
overwrite an unrelated user wallpaper. Exact rollback plus another read-only
final recheck is required before cleanup of only verified generated QA leaves.
Same-UID filesystem replacement between checks is not an OS sandbox guarantee.
An original app restart and final actual profile/install verification belong
to the external supervised operator **after** exact restoration is proven.

If explicitly approved later, the synthetic nonpersonal `recovery_token`
reported by a retained trial permits a distinct recovery invocation:

```sh
# Real wallpaper restoration can occur; separate fresh operator authorization.
python3 -B scripts/qa-default-space-trial --recover TOKEN --user-present \
  --original-quit-verified --original-static-confirmed --min-battery 70
```

Recovery must verify the exact same boot/graphical session/WindowServer epoch,
physical display, sole native raw-empty default Space, source proofs and current
stable latest pending target. It will not adopt a previous session, guess across
reboots/Space/display changes, or replace a different user-selected wallpaper.
If blocked, retain the journal/fixtures and return control to the user for
supervised recovery. No claim is made that an external crash, OS cache behavior
or manual restoration can always be repaired by this tool.

An actual fully verified `restored` trial establishes only the tested public
single-screen current-default-Space route with exact restoration on that
supervised topology. It does not establish general production setter safety,
cross-reboot restore, Lock Screen behavior, multi-display/multi-Space, privacy
cache erasure or acceptable release-wide behavior. The separate receipt-qualified
actual trial above succeeded; the ordinary original-eligibility mode remains
synthetic-only and has not been used to assign an arbitrary user original.
