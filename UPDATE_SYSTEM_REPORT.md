# Software update system (work in progress)

Status at commit `10a07bb` on branch `update-system`. Nothing has been pushed or published.

## Done

- `crates/screenglow-update` provides:
  - an Ed25519 signed release manifest (ring) with per-artifact and per-file SHA-256;
  - semver channel selection that filters drafts and prereleases and prevents downgrades;
  - a GitHub Releases provider: no token, ETag conditional requests, rate-limit handling, HTTPS only, downloads limited to the official repository;
  - strict ZIP extraction that rejects traversal, symlinks, encryption, unlisted files and size bombs;
  - free-space and writability checks;
  - exponential backoff;
  - the transactional updater with a self-test, restart confirmation, rollback with configuration compatibility, recovery after interruption and a failed-version history;
  - the `screenglow-release` tool (feature `release-tool`) for keygen, package, manifest, sign and verify.
- Trust configuration: `crates/screenglow-update/release-trust.json`. The repository and public keys are intentionally empty until the project owner sets them, so this build reports "no official update channel".
- The application has:
  - **Settings → Software Updates**, with defaults: checks on, automatic installation off, stable channel;
  - a background worker;
  - "Update & Restart";
  - opt-in install on quit (only on a user quit, never with a restart);
  - an updater copy started after devices are released;
  - the internal options `--apply-update`, `--update-confirm` and `--update-self-test`;
  - updater-lock handling and recovery at startup.
- Release engineering:
  - `tools/package-release.sh`;
  - `tools/third-party-notices.py`;
  - `tools/dist/README-*.txt`;
  - `LICENSE` (MIT, as `Cargo.toml` declares; confirm the copyright line);
  - `release/notes/0.1.0.md`;
  - `.github/workflows/release.yml`, which creates draft releases only.
- Windows cross-builds need `libclang-common-18-dev` in `~/.local/share/screenglow-cross` (added) for ring.
- Verification:
  - fmt;
  - strict Clippy on Linux and Windows;
  - 261 workspace tests plus 4 real-process updater tests;
  - 53 reference vectors matched.

## Remaining

- Run `tools/package-release.sh` end to end. Only a throwaway test key was generated, in the scratchpad.
- Linux and Windows development builds in `dist/`, `BUILD_MANIFEST.md`, README and ARCHITECTURE updates.
- `RELEASE_PROCESS.md`, update protocol documentation, and a native acceptance checklist.
- Proton runs of the Windows update tests.
- Needs a real GitHub release: the official repository and key, a draft release from CI, and a live check, download and update.
- Needs native Windows: replacing and restarting the executables, foreground restart, credential ACLs after an update, and the HKCU autostart staying valid.
