# Security policy

## Supported versions

Security fixes are made for the latest release only.

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub's
[private vulnerability reporting](https://github.com/Patternity/ScreenGlow/security/advisories/new)
for this repository. Do not open a public issue for a security problem.

Include the affected version, your platform, a description of the impact and the steps to reproduce.
We will acknowledge the report, keep you informed and credit you in the advisory unless you prefer
otherwise.

## Areas of particular interest

- The software update path: release manifest signatures, archive extraction, file replacement and
  rollback ([UPDATE_PROTOCOL.md](UPDATE_PROTOCOL.md)).
- The embedded SGLP listener: authentication, the loopback-only binding and per-application permissions.
- Handling of configuration files and credentials in the per-user storage folders.

## Release signing

Official update manifests are signed with an Ed25519 release key that is kept offline. The key ID and
public key are listed in [RELEASE_PROCESS.md](RELEASE_PROCESS.md) and compiled into the application from
[`crates/screenglow-update/release-trust.json`](crates/screenglow-update/release-trust.json). The
application installs an update only if the manifest verifies against a compiled-in key and every
downloaded file matches its SHA-256 hash.
