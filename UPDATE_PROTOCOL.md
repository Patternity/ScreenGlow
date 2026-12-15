# Update protocol, release manifest and update transaction

The implementation lives in `crates/screenglow-update` (library and `screenglow-release`) and
`crates/screenglow-app/src/updates.rs`. The release and key procedures are in
[RELEASE_PROCESS.md](RELEASE_PROCESS.md).

## Release assets

A GitHub release with tag `v<version>` (SemVer, no build metadata) carries:

| Asset | Content |
| --- | --- |
| `ScreenGlow-<version>-linux-x86_64.zip` | Linux distribution |
| `ScreenGlow-<version>-windows-x86_64.zip` | Windows distribution |
| `ScreenGlow-<version>-manifest.json` | release manifest (below) |
| `ScreenGlow-<version>-manifest.json.sig` | Ed25519 signature of the manifest's exact bytes |
| `SHA256SUMS` | convenience checksums (not trusted by the application) |

Every archive entry is `ScreenGlow/<file>` plus the `ScreenGlow/` folder entry. Distributions are flat:

- `screenglow[.exe]` (GUI subsystem on Windows) and `screenglow-cli[.exe]`;
- `README.txt`, `LICENSE.txt`, `THIRD_PARTY_NOTICES.txt` and `BUILD_INFO.txt` (version, commit, SGLP
  revision, target, toolchain, configuration format, source date).

Source archives, branches and commits are never treated as updates.

## Release manifest (schema 1)

```json
{
  "schema": 1,
  "product": "ScreenGlow",
  "version": "0.2.0",
  "prerelease": false,
  "commit": "<40 hex>",
  "sglp_revision": "<40 hex>",
  "toolchain": "rustc 1.97.1 (…)",
  "config_format": 3,
  "notes": "plain-text release notes",
  "artifacts": [{
    "os": "linux", "arch": "x86_64", "target": "x86_64-unknown-linux-gnu",
    "name": "ScreenGlow-0.2.0-linux-x86_64.zip", "size": 18280505, "sha256": "<64 lowercase hex>",
    "files": [{"path": "screenglow", "size": 22520216, "sha256": "<64 hex>", "executable": true}]
  }]
}
```

Validation rules:

- Unknown fields are rejected. The document is at most 256 KiB.
- `product` is `ScreenGlow`, `schema` is 1 and `version` is SemVer without build metadata.
- A version with a prerelease part must be marked `prerelease`.
- `config_format` is the configuration format the version writes (`screenglow_core::config::FORMAT_VERSION`).
- Artifacts:
  - one per `os`/`arch` pair; `os` is `linux`, `windows` or `macos`;
  - `name` is exactly `ScreenGlow-<version>-<os>-<arch>.zip`;
  - `size` is between 1 byte and 512 MiB, and `sha256` is 64 lowercase hex digits.
- Files:
  - between 1 and 64 per artifact, with plain names `[A-Za-z0-9._+-]` up to 128 characters;
  - no leading dot, no `..`, separators, drive letters, trailing dot or space, or Windows device names;
  - names unique case-insensitively, total at most 512 MiB;
  - both executables present and marked `executable`.

## Signature

```json
{"algorithm": "ed25519", "key_id": "<16 hex>", "signature": "<128 hex>"}
```

- `key_id` is the first 8 bytes of SHA-256 over the raw 32-byte public key. The document is at most 4 KiB.
- The signature covers the manifest file byte for byte. `screenglow-release manifest` writes canonical
  pretty JSON with a trailing newline.
- Trusted keys and the official repository are compiled from `crates/screenglow-update/release-trust.json`
  (`{"repository": "owner/name" | null, "keys": ["<64 hex>"]}`). With no repository or no key, the
  application never contacts GitHub and reports that no official update channel is configured.

## Client check

The background worker checks 20 s after start, every 12 h, and on "Check for updates":

1. `GET https://api.github.com/repos/<owner>/<repo>/releases?per_page=30` with headers:
   - `Accept: application/vnd.github+json` and `X-GitHub-Api-Version: 2022-11-28`;
   - `User-Agent: ScreenGlow/<version> (update check)`;
   - `If-None-Match` carrying the cached ETag from `cache/releases.json`.

   No token, account or personal data is sent, and nothing else is collected. A `304` reuses the cache.
   A `403`/`429` with `x-ratelimit-remaining: 0`, `x-ratelimit-reset` or `Retry-After` delays the next
   check until the reset. Other failures back off from 15 min, doubling up to 12 h.
2. Pick the newest release that is not a draft, is above the installed version, and is on the channel
   (stable excludes GitHub prereleases and SemVer prereleases). It must carry the manifest and signature.
3. Download the manifest and signature, both size-limited. Verify the signature against the trusted
   keys, then parse the manifest. The manifest version must equal the tag's version.
4. Take this platform's artifact. The release asset of that name must have the signed size. A release
   with an older `config_format` is not offered. A manifest marked prerelease is not offered on stable.

Requests stay within these limits:

- **HTTPS only.** Downloads only from `https://github.com/<owner>/<repo>/releases/download/…`, with
  GitHub's HTTPS redirects to asset storage followed.
- **Timeouts:** connect 15 s; response 30 s; 30 s per read; body 1 min for metadata and 30 min for
  archives.

## Download and staging

The archive streams into `state/updates/<version>/<name>.part`:

- It is never larger than the signed size.
- Free space is checked first: twice the archive, plus the extracted size, plus 32 MiB.
- The file is renamed only when size and SHA-256 match. An interrupted or corrupt download leaves
  nothing, and a verified archive is reused.

Extraction into a fresh `state/updates/<version>/staging` accepts only the manifest's files. It
rejects:

- traversal, absolute paths, drive letters and backslashes;
- symbolic links, encrypted entries and nested folders;
- duplicates, unlisted and missing files;
- any size other than the manifest's (bytes are counted during decompression).

Every file's SHA-256 is checked, and programs get mode 0755, other files 0644. If the program folder
is not writable, Settings offers the verified download for a manual update instead.

## Update transaction

`state/updates/transaction.json` records every step and is rewritten atomically. The updater holds
`state/updates/updater.lock` while it works.

| Phase | Meaning | Next start of ScreenGlow (no updater running) |
| --- | --- | --- |
| `Prepared` | written by the app; nothing changed | discard; remove `.sg-update-new` files |
| `Replacing` | swapping files (intent recorded before each rename) | roll back |
| `Replaced` / `Installed` / `Launched` / `Confirmed` | new files in place | running version is the new one: complete; otherwise roll back |
| `Completed` / `RolledBack` / `Failed` | finished | remove the document and the snapshot |

Sequence:

1. **The application** ("Update & Restart", or quit with automatic installation):
   - writes `Prepared` (files from the manifest, profile documents, the configuration format it reads,
     restart arguments preserving lighting, tray and profile);
   - copies the running executable to `state/updates/updater/screenglow-updater[.exe]`;
   - saves the configuration and state, shuts the engine, SGLP and devices down, starts the updater
     and exits.
2. **The updater** (`--apply-update <transaction>`, only this profile's document):
   - waits up to 2 min for the instance lock;
   - checks writability and free space (files plus 16 MiB);
   - snapshots `config.json` and `state.json` into `state/updates/pre-update/`;
   - copies each new file to `<program folder>/.<name>.sg-update-new` and verifies its SHA-256 (the
     flush uses a writable handle, which Windows requires);
   - in `Replacing`, for each file: records the intent, renames the current file to
     `.<name>.sg-update-old`, renames the new one into place;
   - in `Replaced`, runs `<cli> --update-self-test [--config-root …]`. It must print
     `ScreenGlow <new version>`. Exit 3 means the configuration is from a newer format.
3. **Install on quit:** stops at `Installed`; the next start completes.
4. **Restart:** `Launched`, then starts `<gui> <restart args> --update-confirm <transaction>`. The new
   program writes `Confirmed` once its window runs, or once the engine runs in headless mode. The
   updater then removes the `.sg-update-old` files and staging (`Completed`). If the program exits
   before confirming, the updater rolls back and restarts the previous version. Without a confirmation
   within 2 min, the transaction is left for the next start.
5. **Rollback:**
   - restores every moved-aside file and removes added ones;
   - if `config.json` now has a `format_version` above what the previous version reads, moves it to
     `backups/config.rollback-from-<version>.json` and restores the snapshot (compatible edits are kept);
   - records the version as failed in `history.json`. It is never installed automatically again.

   Going back to 0.1.0, by rollback or by hand, keeps `config.json` and `state.json` as they are: both
   versions use configuration format 4. Lights of hardware drivers that 0.1.0 does not know stay in the
   room but are not operated (see [ARCHITECTURE.md](ARCHITECTURE.md)).
   `tools/check-v0.1.0-compatibility.sh` checks this with the code of that release.

Behaviour around the update:

- Only manifest-listed files are ever written in the program folder. Other files, user data,
  credentials, autostart entries and power state are not touched. The program keeps its location and
  file names, so autostart registrations stay valid.
- A launch while the updater runs waits up to 10 s, then exits ("being updated"); `--update-confirm`
  launches are exempt. Only one process ever owns the profile and its lights.
- At startup the program removes the updater copy and the downloads of the installed and older
  versions (only when no transaction is pending), and announces the last outcome once.

## Internal options

| Option | Purpose |
| --- | --- |
| `--update-self-test` | print `ScreenGlow <version>`; exit 3 if the configuration format is unsupported |
| `--apply-update FILE` | run the updater on this profile's transaction (logs to `logs/updater.log`) |
| `--update-confirm FILE` | normal start that confirms this profile's transaction |
