# ScreenGlow development build manifest

Source commit: `6130547` on branch `startup-and-storage`. Later commits change only tests and
documentation. Previous build: `ed8ed12` (moved to `dist/development-ed8ed12/`).
SGLP dependency: `ca3d5cb97d9702afa3d075b64f9b6dc3dbe9ec3c`.
Profile: `release`. Rust and Cargo: 1.97.1. Declared MSRV: 1.95. Configuration schema: 3.
Application state schema: 1.

These are installer-free builds. Unpack them anywhere and run them; settings live in the per-user
locations described in [INSTALLATION_FREE_USAGE.md](INSTALLATION_FREE_USAGE.md).

| Artifact | Target | SHA-256 |
| --- | --- | --- |
| `dist/linux-x86_64/screenglow` | x86_64-unknown-linux-gnu | `f552cca585c0d1a4a9f0f3b0d838b93df788ef3a4d459b94872f69a59fdf4506` |
| `dist/linux-x86_64/screenglow-cli` | x86_64-unknown-linux-gnu | `9786e8303445827917d41bc30f03ecf6d0f1087137cebbabaa37d5c74ff220c9` |
| `dist/windows-x86_64/screenglow.exe` | x86_64-pc-windows-msvc, GUI subsystem (2) | `3640dbc25fc67264732a09a1ff5a21d7fba14ab53a9769d0670c520f2b23334a` |
| `dist/windows-x86_64/screenglow-cli.exe` | x86_64-pc-windows-msvc, console subsystem (3) | `8d86ef3bc823dced4aa0d1344656780875607c2f74bbea5f6e1da80823861353` |
| `dist/windows-x86_64.zip` | MSVC development package (folder `ScreenGlow/`) | `ce0af06458b0194a20cd15fc64adce78256af72ec9e8c4fe3e9178e695d82a27` |

Each `dist/*/` folder carries a `README.txt` and `SHA256SUMS`.

The Windows ZIP was copied to `/home/lexx/common/ScreenGlow-windows-x86_64.zip` and verified against its
`.sha256`. Prior artifacts remain in dated or commit-labeled `dist/` directories. See
[STARTUP_AND_STORAGE_REPORT.md](STARTUP_AND_STORAGE_REPORT.md) for the validation scope. Proton runs are
software checks, not native Windows acceptance. These are development builds.
