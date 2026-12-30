# Signed in-app updates (Sparkle 2)

LiveWall packages the official Sparkle **2.11.1** framework, including its
upstream license and third-party notices. `scripts/sparkle.sh prepare` obtains
the fixed [upstream release](https://github.com/sparkle-project/Sparkle/releases/tag/2.11.1),
checks the SHA-256 from the [official release assets](https://github.com/sparkle-project/Sparkle/releases/expanded_assets/2.11.1),
and validates the framework and signing tool. The framework's symlinks, original
nested signatures and universal binary are kept intact in the application.
The host is signed separately and the complete bundle is verified recursively.
Use `LIVEWALL_SPARKLE_ARCHIVE=/path/to/Sparkle-2.11.1.tar.xz` for an offline build;
the same checksum is mandatory. The ordinary build caches the verified archive
below the ignored `build/` directory, not in Git.

## Maintainer setup (required before publishing signed updates)

The default build includes Sparkle but leaves in-app updating **disabled**. No
production key or production appcast is checked into this repository.

1. On a trusted maintainer Mac, use the verified upstream `bin/generate_keys`
   tool with a dedicated LiveWall account to provision a modern EdDSA signing
   key. Follow the [official key setup](https://sparkle-project.org/documentation/)
   and protect the offline backup. Use the `-x` export option only in a private
   location when provisioning the release signer. Do not generate a new key
   every release, use a test key in production, paste a private key into shell
   arguments, or commit any private material.
2. Set up a protected GitHub Actions environment named `sparkle-release`, with
   required maintainer approval, no administrator bypass and deployment restricted
   to trusted release tags. Configure tag creation for maintainers only, prevent
   release tag changes/deletion, and protect main history. After verifying the
   offline encrypted backup and protections, store the exported canonical base64
   modern **private seed** in that environment's secret
   `LIVEWALL_SPARKLE_PRIVATE_KEY`. Never use a repository-wide signing secret.
3. Only after the protected environment secret is configured, set the repository
   variable `LIVEWALL_SPARKLE_PUBLIC_KEY` to the matching canonical base64-encoded
   public key (32 decoded bytes). The signed release build embeds **only this
   public key**. Do not publish until the signer and protections are verified.
   No GitHub permissions or settings are configured by the build.

The canonical `BelHetile/LiveWall` workflow refuses official publication
without the configured public key or its matching private seed, including
before the first signed release. There is no unsigned fallback. A configured
key, an appcast signature or a successful package build alone is **not** proof
that the production updater is ready. `crates/app/src/updater/activation.rs`
contains the single runtime activation gate, currently disabled until native
negative cancellation/final-authorization and isolated old-version migration
checks are completed, the owner-visible production recovery workflow is
implemented and verified, and the maintainer explicitly approves activation.
Production schema 4 records initial consent, late attempt, and observed
eligibility or refusal under the existing owner and document fence. These are
audit checkpoints, not proof of native reply delivery or helper settlement.
On every reopened production reservation (including an exact installed target),
changes remain disabled; no startup path automatically clears it. Only a
local Settings review of an exact schema-4 observed-eligibility reservation
can lead to an explicit owner-confirmed removal after fresh current signed
target, owner, profile, document, journal and restoration-debt checks. It is
a practical recovery decision under the trusted release publisher, pinned
Sparkle and cooperative owner-lock/data-fence assumptions, not proof of
historical reply delivery, helper settlement or absence of a lost refusal.
Legacy, initial, attempted, durably refused or currently unverifiable markers
remain held. Only the exact update marker may be removed, never user data or
debt. The current process remains inert even after confirmed removal; the
owner must quit and reopen normally. An uncertain removal does not mint a
new marker or silently resume. The separately isolated schema-2 staging
protocol does not authorize production recovery.
`scripts/assert-production-updater.sh` compiles an assertion of that same pure
function without launching the app. A canonical official release must pass
this assertion in both the read-only build job and in the protected signer on
the exact verified tracked tag checkout before the signing secret is exposed.
Do not create an immutable release tag before the activation evidence and this
assertion are ready. Neither the workflow nor the key variable enables the gate.
Only a stable version **tag push** can publish an official release; manual dispatch
with an empty version remains a read-only test build with updating disabled.
The optional legacy unsigned upload job is restricted to noncanonical forks.
The signing key is supplied via standard input to the
pinned Sparkle `sign_update` utility; CryptoKit derives the public key from the
seed and the generator checks it against the packaged application's key before
signing. No production keychain or plaintext key file is used by CI. The
private-seed environment secret is scoped to the tag-only signing step, not the
compilation, tests, upload artifacts or app bundle.

## Publishing

The production appcast is the fixed HTTPS URL:

```
https://github.com/BelHetile/LiveWall/releases/latest/download/appcast.xml
```

This uses the existing GitHub Releases service; no GitHub Pages deployment or
additional hosting permission is assumed. The signed appcast contains one stable
release item, the exact version-pinned ZIP URL, archive length and EdDSA
signature, internal build number and display version, minimum macOS 15,
Apple Silicon requirement, and the LiveWall bundle identifier. Each new item
also includes the exact ARM64 target's lowercase `livewall:bundleCDHash`
(40 hexadecimal characters) and `livewall:executableSHA256` (64), in the
`https://github.com/BelHetile/LiveWall/xml-namespaces/livewall` namespace.
The checked helper computes these from the strictly verified, signed bundle
and matching ZIP executable and Info.plist; it rechecks the full archive
SHA-256 through signing. The identities, app ID and build are inside the
EdDSA-signed feed, never unsigned sidecar metadata or caller-provided hashes.
Earlier authentic signed feeds without either target field are accepted only
as a prior-feed migration policy; partial, duplicated, misplaced or malformed
identity fields fail publication. A short signed description links to the full
release notes; JavaScript and package installers are disabled.

* Before tagging, verify the production activation evidence, the explicit
  runtime gate decision, `bash scripts/assert-production-updater.sh`, exact
  package and isolated upgrade checks. Do not run that assertion as a product
  launch or bypass it with a build variable. Fork-only legacy releases and
  unconfigured manual test builds remain unchanged and do not require activation.
  Bump the workspace and lockfile version, add release notes, and tag a validated
  commit on main (`vMAJOR.MINOR.PATCH`). The app's numeric `CFBundleVersion` is
  the full-history commit count in CI; never decrease it, rewrite history, or
  reuse a version tag. Sparkle compares that build number, not just the display
  version. The signing job requires the new version and build to increase over
  the prior stable release and verifies the previous signed appcast when present.
* The native build and regression job has read-only repository permissions,
  does not persist checkout credentials, and uploads `LiveWall-macOS.zip`,
  `LiveWall.dmg`, `SHA256SUMS.txt` and notes. Only separate publication jobs
  have repository write permission. For official releases, a separate
  `sparkle-release` approval-gated job checks the exact tag, main ancestry,
  archive hashes, extracted bundle identity/signature/architecture and prior
  stable release. Before receiving the signing seed, it independently enforces
  the production bundle allowlist: only `LiveWall`, `lwctl`, expected plist/icon,
  localizations, notices, code-signature resource and the exact checksum-pinned
  upstream Sparkle tree (including its required signed helpers), never staging,
  fixtures, QA scripts/data, signing tools or credential files. It compares
  intended localized/licensed resources to their checkout bytes and refuses
  unexpected plist keys or the staging executable marker. The ordinary package
  regression checks the same inventory. It then mounts the exact DMG
  read-only, refuses any root payload other than the real LiveWall.app and
  literal `Applications` symlink to `/Applications` (never traversed), verifies
  its code signature, target identity, build, `lwctl` and
  bounded complete application tree against the verified ZIP, then detaches
  only that image. It signs and verifies the exact ZIP and appcast using the
  official tool. It rechecks both artifact hashes and the signed appcast
  identity/hash against the prior verification before uploading a **draft**,
  downloads and compares every
  asset, and publishes as latest only once the complete draft is verified. It
  refuses to overwrite an existing release or feed. Inspect any retained failed
  draft before manually resolving it; do not retry an asset replacement over a
  published signed release. The four published binary-release assets are the
  ZIP, DMG, SHA-256 manifest and signed appcast. GitHub's automatic source-code
  archives are separate repository source downloads, not the application bundle;
  they may include source tests and development tooling, never signing secrets.
* The earlier 2.3.0 build predates Sparkle. The fresh-only installer does not
  upgrade existing installations. A separately verified recovery and migration
  procedure is required before replacement. Only a correctly configured and
  activated signed release can then check for later in-app updates. Legacy
  unsigned fork releases do not enable the official updater.

The app requires a signed feed bound to its bundle identifier and verifies each
archive signature **before extraction**. Signed-feed verification failures never
expire; key rotation and package updates are disabled. Automatic checks start
off, silent install is disallowed, and system profiling is disabled. A user
can opt into checking for updates but always approves installation in Sparkle's
native UI. The signed archive is necessary even for ad-hoc-signed LiveWall
builds; Developer ID signing/notarization remains a separate distribution
prerequisite if desired. If the private key is lost, users need a verified
manual reinstall with a new key; changing the old appcast alone cannot make
existing installations trust a different key. Immutable Git tags protect the
source reference, not necessarily the GitHub release asset settings. Signed
clients reject altered feeds and archives; publication of an old signed feed
or removal of assets can still withhold an update. Neither authorizes
downgrading an installed newer build.

## Offline regression fixtures

`scripts/test-sparkle.sh --fixtures-only` tests generation/verification without
launching or upgrading the production app. The fixture keys are public RFC
Ed25519 vectors and never deployed. A normal `scripts/test-sparkle.sh` also
checks the built application's framework, signature, runpath and security plist.
Use the separate QA host for interactive updater experiments with disposable
bundles and a local test feed. Never run update-install fixtures against the
real installed LiveWall or user library.

References: [Sparkle setup](https://sparkle-project.org/documentation/),
[security customization](https://sparkle-project.org/documentation/customization/),
[publishing](https://sparkle-project.org/documentation/publishing/), and the
[pinned Sparkle source release](https://github.com/sparkle-project/Sparkle/releases/tag/2.11.1).
