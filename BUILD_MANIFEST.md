# ScreenGlow development build manifest

Source commit: `ffd7685b3daf5aa8aefcb1ada35235f59cfc1a93`
SGLP dependency: `ca3d5cb97d9702afa3d075b64f9b6dc3dbe9ec3c`
Profile: `release`. Rust and Cargo: 1.97.1. Declared MSRV: 1.95. Configuration schema: 3.

| Artifact | Target | SHA-256 |
| --- | --- | --- |
| `dist/linux-x86_64/screenglow` | x86_64-unknown-linux-gnu | `c4919141fb212db3bb950c60cb41c09468cce9c2ae56c5c1a6a6a01266d9f154` |
| `dist/linux-x86_64/screenglow-cli` | x86_64-unknown-linux-gnu | `9108031baa2f0a5723ba470078c8ea56b204f02c9a5254c97873d609638cf5a6` |
| `dist/windows-x86_64/screenglow.exe` | x86_64-pc-windows-msvc GUI | `dedf33ef63ef7a48bbcc2e1a5bc5f81d6df20e5e116e67e85b10f16ff2cb9ad5` |
| `dist/windows-x86_64/screenglow-cli.exe` | x86_64-pc-windows-msvc console | `9806fe0c9a06e0e88c1eeced48d4fb0c83e5a1a682544006bd2e6d81e21bc490` |
| `dist/windows-x86_64.zip` | MSVC development package | `5976e8a042eb1517695d88d78e908168184843ab1c2c0f9a4341f653073483d8` |

The Windows ZIP was copied to `/home/lexx/common/ScreenGlow-windows-x86_64.zip` and independently verified. Prior artifacts remain in dated/dist commit-labeled directories. See [the milestone report](DEVELOPMENT_MILESTONE_REPORT.md) for validation scope. These are development builds.
