# Software update system report

Branch `update-system`; application code at `3daa290`. Nothing has been pushed, merged into `main`
or published. Specifications: [UPDATE_PROTOCOL.md](../../UPDATE_PROTOCOL.md). Procedures and key management:
[RELEASE_PROCESS.md](../../RELEASE_PROCESS.md). Native checks: [UPDATE_ACCEPTANCE_CHECKLIST.md](UPDATE_ACCEPTANCE_CHECKLIST.md).
Builds: [BUILD_MANIFEST.md](DEVELOPMENT_BUILD_MANIFEST.md).

## Implemented

- **Provider.** GitHub Releases API: no token, ETag conditional requests, rate-limit and `Retry-After`
  handling, timeouts, exponential backoff, HTTPS only, downloads limited to the official repository's
  `releases/download/` URLs. Behind a `Provider` trait with fixtures in tests.
- **Selection.** SemVer releases above the installed version. The stable channel excludes drafts and
  prereleases. Platform and architecture detection. Signed release notes.
- **Integrity and authenticity.** An Ed25519 manifest (ring) with archive and per-file SHA-256 and
  size, platform, target and configuration format. Strict manifest validation. Replay and downgrade
  rejection (the manifest version must equal the tag's). Untrusted keys rejected.
  - Compiled-in trust is `release-trust.json`. **It is empty: no repository and no key**, so updates
    fail closed. The proposed official repository `Patternity/screenglow` is documented only.
- **Download and staging.** A `.part` file within the signed size, a free-space precheck, SHA-256
  before the rename, reuse of a verified archive. Strict extraction (traversal, links, encryption,
  bombs, unlisted and missing files).
- **Transactional updater.** A copy of the running executable outside the program folder.
  - It waits for the instance lock (devices already released), checks writability and space, snapshots
    `config.json` and `state.json`, and copies and verifies the new files.
  - It swaps them with the intent recorded before every rename, self-tests the new CLI, and restarts
    with confirmation or installs on quit.
  - It rolls back with configuration compatibility, recovers interrupted transactions at the next start,
    records failed versions (never retried automatically), and cleans up the updater copy and old
    downloads.
- **Settings → Software Updates.** Installed and latest versions, check now, automatic checks (default
  on), automatic installation (default off; on quit only, never a restart), channel, notes, progress,
  Update & Restart, errors. A one-time notice for a new version. A read-only folder falls back to a
  manual update.
- **Release engineering.**
  - `screenglow-release`: keygen, public-key, package, manifest, inspect, sign, verify.
  - `tools/package-release.sh` for reproducible versioned ZIPs with `LICENSE.txt` (MIT, "The ScreenGlow
    contributors"), `THIRD_PARTY_NOTICES.txt` and `BUILD_INFO.txt`, plus the manifest and `SHA256SUMS`.
  - `.github/workflows/release.yml` separates build, unsigned package, independent verify (Linux and
    Windows), draft, and an optional protected signing stage that is off by default. Offline signing is
    the default.

## Packaging results (test key, not a trust anchor)

- Linux and Windows archives were built, signed with test key `cb5ef7bca41a8bc9` and verified.
- An independent Python check confirmed every archive and file SHA-256, 0755 and 0644 modes, PE
  subsystems 2 and 3, MIT license, notices (266 and 208 packages) and provenance (commit, SGLP
  revision, target, toolchain).
- Repackaging was byte-identical.
- A wrong key, a changed manifest byte and a changed archive byte were all rejected.
- Evidence: `docs/results/update-system/`.

## Test results

- Workspace: 269 passed, 0 failed, 3 ignored (opt-in). fmt and strict Clippy pass for Linux and the
  Windows target, and all 53 reference vectors match.
- Covered:
  - no update; new stable; prerelease filtering; downgrade and replay;
  - wrong platform; size mismatch; incompatible configuration; invalid checksum; invalid and untrusted
    signature;
  - malicious archives; interrupted, cancelled and oversized downloads; insufficient space;
  - read-only folder; successful update; self-test failure; crash before confirmation; unconfirmed
    start; install on quit;
  - interruption at **every** swap step (11 points) and during the copy, always recovering a working
    version;
  - configuration compatibility and edit preservation on rollback;
  - preservation of credentials, autostart entry, power intent and user files;
  - updater waiting for the instance lock; launches refused while an updater works;
  - foreign transaction files.
- Real processes (Linux): a headless restart that confirms, a self-test rollback, install on quit,
  a busy updater, a foreign file.
- **Proton 11 (not native Windows):**
  - 36 update-library tests;
  - the packaged-release pipeline;
  - the real Windows release updater: success, and rollback on a broken CLI.
  - These found and fixed a real Windows defect: `FlushFileBuffers` on a read-only handle.
  - SGLP credential and loopback tests still fail under Wine by design (Wine ignores protected ACLs;
    the requirement is kept).

## Known limitations

- **No production key and no official repository.** Updates are disabled until the owner authorizes
  `Patternity/screenglow` and an offline key ([RELEASE_PROCESS.md](../../RELEASE_PROCESS.md)).
- **No online key revocation, no freeze-attack detection.** Compromise recovery is documented.
- **Windows executables are not Authenticode-signed.** SmartScreen or Defender prompts are possible
  and need native observation.
- **Debug-build tests are slow:** the updater process tests copy and flush roughly 400 MB debug
  executables.
- **A Unix activation socket longer than 108 bytes** disables only window activation. This is
  unchanged from the startup work.

## Remaining before the first public release

1. Owner authorization:
   - create `Patternity/screenglow` with branch and tag protection and 2FA;
   - add the `SGLP_DEPLOY_KEY` secret;
   - generate the offline production key and commit `release-trust.json`.
2. Native Windows acceptance and Linux desktop acceptance (checklist), including one real test-channel
   update.
3. Merge `update-system` (and `startup-and-storage`) into `main` after review.
4. Tag, CI draft, offline signing and verification, manual publication.
