# Release process and signing key management

This document covers how ScreenGlow releases are built, verified, signed and published, and how the
signing key is managed. The formats are specified in [UPDATE_PROTOCOL.md](UPDATE_PROTOCOL.md).

**Current state.** The official update repository is **`Patternity/ScreenGlow`**.
`crates/screenglow-update/release-trust.json` names it and one production release key:

| Key ID | Ed25519 public key | SHA-256 of the public key | Created |
| --- | --- | --- | --- |
| `a21451c3c500a9b5` | `8cb75307feb877b92f320ad81c62f776f08ff3f74dff6e56e4227eb05058f8cb` | `a21451c3c500a9b5b5fdc198c185df49554a7ea48d62fdfda96422ef5f8bf468` | 2026-12-15 |

The private key was generated with `screenglow-release keygen`, is held offline by the maintainer
and is never stored in the repository, in GitHub Actions or in release archives. Builds made before
v0.1.0 have no official channel and never update automatically.

## Trust model

| Stage | Where | Secrets | What a compromise can do |
| --- | --- | --- | --- |
| Build | GitHub Actions, Linux and Windows runners | none | produce bad executables, which signing must catch |
| Package | GitHub Actions | none | produce an **unsigned** manifest; applications reject unsigned releases |
| Verify | GitHub Actions, Linux and Windows | none | report a false pass; the signer verifies again |
| Draft release | GitHub Actions, tags only | `contents: write` token | create or alter a **draft**; without a trusted signature applications ignore it |
| **Sign** | **offline, maintainer machine** (default) | the release private key | sign anything: the only stage that must be trusted |
| Publish | maintainer, GitHub web UI or `gh` | maintainer account | publish a release; still useless without a valid signature |

An application installs a release only if both checks pass:

- it comes from the compiled-in official repository's `releases/download/` URLs;
- its manifest is signed by a compiled-in key.

A compromised build, package or verify job therefore cannot ship a trusted update. Neither can a
leaked workflow token or a stolen GitHub account by itself. Shipping a trusted update requires the
private key.

The optional `sign` job in `.github/workflows/release.yml` is **disabled** by default. It runs only
when the repository variable `SCREENGLOW_CI_SIGNING` is `true`, in a `release-signing` environment with
required reviewers and protected tags. That trades the offline guarantee for convenience: the
environment secret is then exposed to repository code run in that one job after a manual approval.
Prefer offline signing.

## Signing key management

### Generating the production key (once, offline)

On a trusted, preferably offline machine with this repository at a reviewed commit:

```sh
cargo build --locked --release -p screenglow-update --features release-tool --bin screenglow-release
umask 077
target/release/screenglow-release keygen --private-key /secure/media/screenglow-release.key
# prints: public key: <64 hex>   key id: <16 hex>
```

- The private key is a hex PKCS#8 Ed25519 document, written with mode 0600. It must not already exist.
- **Never** commit it, paste it into chat or tickets, put it on a CI runner, or keep it on the
  everyday development machine.
- Keep two encrypted offline copies, for example on two encrypted USB drives in different places.
- A hardware token is preferable once the tool gains such support. That is a future change.
- Record the key ID and creation date in the release log.

### Provisioning the trust anchor

This must be a reviewed commit authorized by the project owner:

```json
{ "repository": "Patternity/ScreenGlow", "keys": ["<64-hex public key>"] }
```

in `crates/screenglow-update/release-trust.json`. Every build compiled from that commit onward trusts
the key. Builds made before the commit never update automatically: users install the first trusted
build manually.

### Rotation

1. Generate a new key as above.
2. Release N adds the new public key **next to** the old one in `release-trust.json`. It is signed with
   the old key.
3. Once enough users run N or later, release N+1 and newer are signed with the new key.
4. A later release removes the old key from `release-trust.json`.

Users who skip release N cannot verify N+1. They see a signature error and must install manually.

### Revocation limitations and compromise recovery

There is no online revocation. A leaked private key remains trusted by every build that lists it until
the user installs a build that does not. Exploiting it also requires publishing in the official
repository, so protect the repository with branch and tag protection and two-factor authentication.

After a key compromise:

1. Remove or unpublish any release the attacker published, and rotate repository credentials.
2. Generate a new key **offline**. Publish a release that lists **only** the new key, signed with the
   **old** key so existing users can still install it. Its version must be higher than anything the
   attacker could have published, so choose a generous jump.
3. Announce the incident with the new key ID through a channel independent of the repository.
4. Users who already installed an attacker's release are compromised and must reinstall manually
   from a verified download.

## Failed versions, downgrades and replays

- A version whose update was rolled back goes into `state/updates/history.json`. It is never installed
  automatically again. A manual "Update & Restart" remains possible and is marked in Settings.
- Only versions **greater** than the installed one are offered. A signed manifest must carry exactly
  the tag's version, so an older, validly signed manifest re-attached to a newer tag is rejected
  (replay or downgrade).
- The stable channel ignores GitHub prereleases, semver prerelease versions and manifests marked as
  prereleases.
- A release whose `config_format` is older than the installed one is not offered.
- **Limitation:** a freeze attack, which keeps serving the old release list, cannot be detected
  without signed timestamps. Users simply stay on their version.

## Preparing and publishing the first official release

Prerequisite: the owner authorizes creating `Patternity/ScreenGlow` and publishing.

1. **Repository.** Create `Patternity/ScreenGlow` with the history of `main`.
   - Protect `main` and tags `v*` (no force pushes; tags only from maintainers).
   - Require 2FA.
   - No build secret is needed: SGLP (`Patternity/sglp`) is a public dependency.
2. **Key and trust.** Generate the production key offline as described above. Commit `release-trust.json`
   with `"repository": "Patternity/ScreenGlow"` and the public key, after review.
3. **Version and notes.** Set `version` in the root `Cargo.toml` (`[workspace.package]`) and add
   `release/notes/<version>.md`. Commit and run the local checks:
   `cargo fmt --check`, strict Clippy for both targets, `cargo test --workspace`,
   `tools/check-reference-vectors.sh`.
4. **Tag.** `git tag -s v<version>` and push the tag. The workflow builds, tests, packages unsigned,
   verifies on Linux and Windows, and creates a **draft** release.
5. **Offline signing.** On the signing machine:

   ```sh
   gh release download v<version> -R Patternity/ScreenGlow -D release-<version>
   cd release-<version> && sha256sum -c SHA256SUMS && cd ..
   screenglow-release inspect --manifest release-<version>/ScreenGlow-<version>-manifest.json --artifacts release-<version>
   screenglow-release sign --private-key /secure/media/screenglow-release.key \
       --manifest release-<version>/ScreenGlow-<version>-manifest.json
   screenglow-release verify --public-key <public key> \
       --manifest release-<version>/ScreenGlow-<version>-manifest.json --artifacts release-<version>
   gh release upload v<version> -R Patternity/ScreenGlow release-<version>/ScreenGlow-<version>-manifest.json.sig
   ```

   Use a `screenglow-release` built from the reviewed tag on the signing machine, not one downloaded
   from CI.
6. **Acceptance.** Download the draft's Windows ZIP on native Windows and run the checklist in
   [UPDATE_ACCEPTANCE_CHECKLIST.md](docs/development/UPDATE_ACCEPTANCE_CHECKLIST.md). Run the Linux checklist as well.
7. **Publish.** Publish the draft by hand. Applications that trust the key offer it at their next check.
8. **Record.** Record the version, commit, key ID, SHA-256 values and acceptance results.

## Maintainer-built releases

A maintainer may also build the official archives on a trusted machine instead of using the CI
draft, as was done for v0.1.0:

1. Commit everything and create the signed tag `git tag -s v<version>` on that commit.
2. From the clean tree, with the production key attached only for this step, run
   `SCREENGLOW_RELEASE_KEY_FILE=<offline key> tools/package-release.sh <version> release/notes/<version>.md --output <dir>`.
   The script builds both targets, signs the manifest, verifies every archive against the key's public
   half, checks that this key is listed in `release-trust.json` and writes `SHA256SUMS` over the ZIPs,
   the manifest and its signature. Verify once more with the public key from `release-trust.json`:
   `screenglow-release verify --public-key <public key> --manifest <dir>/ScreenGlow-<version>-manifest.json --artifacts <dir>`.
3. Push the tag, create a **draft** release with `gh release create v<version> --draft --verify-tag`
   and upload the ZIPs, the manifest, its `.sig` and `SHA256SUMS`. Download the draft's assets again
   and compare their hashes before publishing.

The tag still triggers the workflow, which builds, tests and verifies the same commit on clean Linux and
Windows runners. Its draft job sees the existing release and leaves it unchanged.

## Local packaging (development)

```sh
tools/package-release.sh 0.1.0 release/notes/0.1.0.md --output /tmp/release-test
SCREENGLOW_RELEASE_KEY_FILE=/path/to/TEST.key tools/package-release.sh …   # optional test signature
```

The script does the following:

- refuses a dirty tree or a version that differs from `Cargo.toml`;
- builds Linux natively and Windows with `tools/build-windows.sh`;
- adds `README.txt`, `LICENSE.txt`, `THIRD_PARTY_NOTICES.txt` (`tools/third-party-notices.py`) and
  `BUILD_INFO.txt` to each distribution;
- writes versioned ZIPs with fixed timestamps, the manifest and `SHA256SUMS`;
- verifies everything with `screenglow-release`.

Test keys must stay outside the repository. They are never added to `release-trust.json`, and the
script warns that applications will reject such a release. Repackaging the same commit and executables
produces byte-identical archives and manifest.
