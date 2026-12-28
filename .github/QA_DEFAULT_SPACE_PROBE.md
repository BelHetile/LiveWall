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
  Inability to read any required epoch is uncertainty, not proof.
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

## Remaining release block

Even if the read-only host probe later returns `candidate`, a separate scoped
synthetic A → B → original trial is required with the user explicitly present
and authorizing temporary wallpaper changes. Use only a signed isolated test
candidate and disposable generated images, preserve the actual original full
native configuration and public options/URL, require durable lease-before-call,
same exact session-bound authority with affirmative latest readback and no
superseded unknown leases, and verify exact original rollback and the real
profile/install were unchanged. Do not trial a dynamic/opaque original whose
complete state cannot be restored by the proposed route; an isolated test
account is preferable. No general raw-empty, multi-Space or Lock Screen
compatibility or cached-pixel erasure can be inferred from this reader.
