# Test-only native default-Space identity reader

The read-only standalone probe investigates the observed macOS default Space
with an **empty raw wallpaper API token** and a positive numeric CGS Space ID.
See [the previous categorical native observation](QA_PHASE7_DESKTOP_IDENTITY.md).
It does not modify the shipping application, its identity guard, the user's
wallpaper, library, settings, login items, updater, or system configuration.
It neither starts nor quits LiveWall, uses no installed IPC, reads no wallpaper
file contents, and makes no network requests.

## Commands and proof boundary

These commands are independent of Cargo/the installed app. The second and third
compile a small disposable Objective-C executable in a new owner-only temporary
directory, run an actual source and binary import/string audit, and remove that
temporary directory afterward. No production key or bundle is involved.

```sh
# Static-only; no compiler or host identity read.
scripts/qa-default-space-probe --audit
# Native compiler, symbol audit, and pure synthetic parser/option/HMAC tests.
# Does not invoke any real session, screen, topology or wallpaper reader.
scripts/qa-default-space-probe --fixtures
# Pure Python protocol/redaction/negative fixture matrix; no native compiler.
python3 -B scripts/test-qa-default-space-probe.py
```

Only after an explicit present, awake GUI operator has authorized the read,
an exclusive non-benchmark window is available, and fresh current-console,
nominal thermal, and safe power checks pass (at least 70% battery or stable
charging in this QA run):

```sh
scripts/qa-default-space-probe --run --user-present --min-battery 70
```

Do not assert `--user-present` when the user is away, locked or entering
credentials. The wrapper rechecks user/console ownership and power between
launches; the native reader checks the actual GUI session/display before and
after each read. No elevation of user identity, forced wake/unlock, or
permission workaround for an unavailable reader. A read-only probe is not a
production activation switch. Its `candidate` result, if any, always includes
`setter_semantics: "untested"`. Read-only agreement cannot verify the scope or
timing of an undocumented setter, restore behavior, cached Lock Screen pixels,
or native wallpaper behavior after reboot, logout, display disconnection, a
WindowServer restart, or topology changes.

## Native read contract

- The native helper resolves exactly three private read symbols:
  `CGSMainConnectionID`, `CGSCopyManagedDisplaySpaces`,
  `DesktopPictureCopyDisplayForSpace`. It resolves **no mutation symbols**.
  The latter is called with the actual raw empty CFString token, not a fictional
  UUID or numeric ID converted to a string.
- Public CoreGraphics/AppKit/Security reads and unprivileged process/sysctl
  metadata must establish the same ordinary graphical Security session, actual
  console/login user, boot session UUID, unique system WindowServer process and
  start epoch, one awake nonmirrored physical display with the same main,
  online, active and NSScreen identity, and matching physical display UUID.
  Inability to read any required epoch is uncertainty, not proof. The public
  `kCGSessionConsoleSetKey` identifies a hardware set, not the Security login
  session. An omitted key is represented explicitly as a typed absence in the
  authority comparison. A present value must be a nonnegative UInt32; malformed
  values and changes between absent/present or differing numbers are rejected.
  The actual matching console/login user, graphical nonremote Security session,
  physical display UUID, boot and WindowServer epoch requirements remain strict.
  The targeted, SDK-public, read-only `KERN_PROC_PID` query must return exactly
  one complete `kinfo_proc` record with the requested positive PID, exact
  `WindowServer` name, positive start seconds and valid microseconds. The
  independent `proc_pidpath` system executable check is bracketed by matching
  process records, so a recycled PID cannot silently combine different
  processes' identities. The wrapper repeats unique process enumeration,
  and the entire native authority is rechecked on both sides of each read.
  A missing/denied/partial/contradictory record is never an invented epoch.
- Parse the real CGS dictionary with no fallback. Exactly one display entry,
  one explicit User (`type=0`) Space, empty raw current/list UUID and matching
  positive independent current/list `id64`. A missing/invalid/contradictory
  type, identifier or numeric ID, a second Space/display, fallback, fullscreen,
  mirror or other topology is not accepted. The numeric ID is observational
  only; it is not passed to a native picture read as a UUID.
- Require the private picture-copy config and public NSWorkspace file URL and
  options to be available, with identical canonical regular-file path and
  metadata identity (device, inode, size and mtime). The native config must
  roundtrip as a bounded property list; public options must use documented
  keys/types with a roundtrip representation, including an independently
  secure-archived/unarchived simple component color with its original component
  values and color-space profile. Unknown/dynamic/unrepresentable options
  are refused. This checks representability, not that any hypothetical
  production setter could actually reconstruct all native wallpaper state.
- Read identical authority before and after each dual readback, three bounded
  snapshots per process and two fresh processes. Compare deterministic typed
  HMACs keyed by an ephemeral random challenge held only by the wrapper; raw
  identifiers, user paths, configuration, digest/challenge values and native
  exception descriptions never appear in the public report. Duplicated JSON
  keys, malformed/oversize output, unknown fields/reasons or unexpected exit
  status fail closed. Only categorical booleans/counts/reason codes are emitted.
  Same-launch-route evidence does not establish that a separately launched
  application belongs to the same graphical/security session; any eventual
  implementation must independently revalidate the session and topology.

The source/binary audit forbids mutation APIs and exact unexpected dynamic
symbol lookups in this reviewed helper. It is defense in depth, not a
general-purpose sandbox or a claim that arbitrary modified third-party
binaries are safe.

## Phase8 verification

At Phase8 base `a8c5ce65380f7f5a52b30b1815c1df2ffe1a1cdd`, the static source
audit passed, all five independent Python fixture tests passed, and the actual
standalone Apple Silicon Objective-C compile with `-Wall -Wextra -Werror`,
Mach-O import/string audit and native pure fixtures passed. The native fixtures
exercise the same strict topology parser used by the real reader (including
positive raw-empty identity, missing/zero/negative/floating/boolean/mismatched
IDs, wrong display, invalid kind, duplicate/additional identities), documented
options and color/config roundtrips, and deterministic keyed comparison.
An initially unavailable libc zeroization declaration was replaced with
portable volatile byte clearing; the subsequent strict compile and fixture
run succeeded. No actual user-session/native wallpaper read was performed by
the fixture invocation, and no setter or Lock Screen test was performed.
The read-only host probe requires the separate supervised gate above.

## Supervised read-only host verification

A separately approved run with the actual GUI operator present, battery 80%,
nominal thermal state, matching console owner, and no competing build or staging
process initially returned `gui-session-unverified`. A second narrowly scoped,
read-only public-API boolean diagnostic established the exact missing field:
`kCGSessionConsoleSetKey` was absent. The ordinary effective UID, matching
console owner, Quartz GUI session dictionary, on-console status, completed
login and matching user, no explicit lock flag, and a distinct nonzero,
graphical, nonroot, nonremote Security session all passed. It did not read the
wallpaper or any raw session values into the report.

The pinned CoreGraphics SDK describes the console-set number as a UInt32 set of
hardware composing a console. The probe now represents this missing hardware
field as a typed absence, rather than inventing an ID, and validates present
values strictly. New native pure fixtures check absent, zero, UInt32 maximum,
invalid types/ranges, and stable/different typed digests. Source audit, all five
Python fixtures, and the actual strict native compile, binary audit and native
fixture run passed.

One fresh approved corrected read-only invocation, again with battery 80%,
nominal thermal state, matching console owner and no competing work, advanced
past GUI-session and boot verification but returned
`windowserver-epoch-unverified` (`setter_semantics: untested`). The required
unprivileged WindowServer identity/start-epoch proof was unavailable. The
probe stopped **before display/topology and native/public wallpaper reads**;
no substitute authority, relaxed epoch guard, retry, setter, application launch
or quit, wallpaper change, user data or system configuration change occurred.
No raw IDs, paths, configurations or keyed digests were printed. A subsequent,
separately approved standalone read-only boolean/status diagnostic identified
why the epoch could not be established: the unique WindowServer process was
found and `proc_pidpath` verified its exact expected system executable class,
but both `proc_name` and `proc_pidinfo(PROC_PIDTBSDINFO)` returned permission
denial. Thus the original libproc-based epoch path was blocked. No user-identity
elevation, raw process metadata output or wallpaper access occurred in that
separate diagnostic.

A final separately authorized public-API read-only diagnostic verified the
alternative targeted `KERN_PROC_PID` SDK contract on the same awake console:
the full process record, exact requested PID, expected process name and valid
start epoch all passed. It did not enumerate process metadata beyond the
selected WindowServer and did not output any raw identity or read the wallpaper.
The probe now uses that public process query, retains the independently verified
system executable path, and brackets the path proof with matching process
records. Native synthetic fixtures cover exact/partial/oversize records,
wrong/zero PID, null data, wrong/unterminated name, zero/negative seconds,
negative/out-of-range microseconds and changed epoch identity. The source
and actual Mach-O imports audit requires the public query and path reader.
Five Python protocol fixtures, strict native compile, actual binary audit
and native pure fixtures passed.

One fresh approved final read-only run with battery 80%, nominal thermal state,
matching current console owner and no competing work returned:

```json
{
  "status": "candidate",
  "setter_semantics": "untested",
  "launches": 2,
  "samples_per_launch": 3,
  "same_epoch_across_launches": true,
  "coherent_native_default_identity": true,
  "dual_readback_equal": true,
  "native_config_roundtrip": true,
  "public_options_roundtrip": true,
  "same_readback_across_launches": true
}
```

This is six matching actual, read-only observations across two launches of
an independently checked sole User Space with raw-empty native token, exact
session/display/process epoch, matching private/public wallpaper-file metadata,
and representable native configuration/public options. No raw fields or
HMAC values were emitted. It establishes a **read-only identity candidate**,
not permission or proof of a setter, exact original-state restoration,
Lock Screen integration, or safe release of a durable lease. The installed
application and shipping guards were unchanged; there was no setter, actual
wallpaper change, app launch/quit, system lock, real user-data or configuration
change. Separate authorization and a guarded synthetic trial are still needed.

## Remaining release block

The read-only host probe has now returned `candidate`; a separate scoped
synthetic A → B → original trial is still required with the user explicitly present
and authorizing temporary wallpaper changes. Use only a signed isolated test
candidate and disposable generated images, preserve the actual original full
native configuration and public options/URL, require durable lease-before-call,
same exact session-bound authority with affirmative latest readback and no
superseded unknown leases, and verify exact original rollback and the real
profile/install were unchanged. Do not trial a dynamic/opaque original whose
complete state cannot be restored by the proposed route; an isolated test
account is preferable. No general raw-empty, multi-Space or Lock Screen
compatibility or cached-pixel erasure can be inferred from this reader.
