# ScreenGlow development build manifest

## Physical sampling development build (branch `physical-sampling-correction`)

A side-by-side development build for acceptance of Physical surface sampling
([PHYSICAL_SAMPLING_CORRECTION_REPORT.md](docs/development/PHYSICAL_SAMPLING_CORRECTION_REPORT.md)). It does not
replace the main development build below: `dist/linux-x86_64`, `dist/windows-x86_64` and the
archives in `dist/` are unchanged.

| Field | Value |
| --- | --- |
| Source commit | `a8723e78c91fbad05ba11f0ac347602514645666` on branch `physical-sampling-correction` (later commits change only documentation) |
| SGLP dependency | `ca3d5cb97d9702afa3d075b64f9b6dc3dbe9ec3c` |
| Toolchain | rustc 1.97.1 (8bab26f4f 2026-07-14); cargo 1.97.1 (c980f4866 2026-06-30) |
| Profile / targets | `release`; `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc` (cargo-xwin) |
| Packaging | `tools/package-release.sh 0.1.0 release/notes/0.1.0.md --prerelease --prebuilt-linux target/release --prebuilt-windows target/x86_64-pc-windows-msvc/release`; source date 2026-12-14T19:33:09Z |
| Signature | none (unsigned development build) |
| Configuration format | 3 (adds `sampling` = `Physical`, `black_bars` = `true` when missing) |

| Artifact | Bytes | SHA-256 |
| --- | --- | --- |
| `dist/physical-sampling/ScreenGlow-0.1.0-linux-x86_64.zip` | 18388779 | `5a1faff0593f3a9005c3fe387097d7e1d0a4a6261d41ebdb65bdb0643286dc8c` |
| `dist/physical-sampling/ScreenGlow-0.1.0-windows-x86_64.zip` | 13260721 | `19e0fe79540dbaa74407d1e67314203a1e7b3430b47ae38d6cf34db91f2f6dc6` |
| `dist/physical-sampling/ScreenGlow-0.1.0-manifest.json` | 3632 | `24af9417f8d1bc7e55d1eb94c5f607f76c7ed435ed03d99303dc7b6149492384` |
| `dist/physical-sampling-linux-x86_64/screenglow` | | `aa5b55d2f55f5db7d025fba356b6994baafd5dbb90ea7c50f28e9c3aabea5239` |
| `dist/physical-sampling-linux-x86_64/screenglow-cli` | | `aa857c76a77b742a5cd6d635b1ad120f50358a20b9ca8c75ab97c77e7fb2b8ab` |
| `dist/physical-sampling-linux-x86_64/BUILD_INFO.txt` | | `fef22ff45ca2ca9392baf551a40714ae26d6c0d4c84c50c55e25dd4ea12d2eb6` |
| `dist/physical-sampling-windows-x86_64/screenglow.exe` | | `722e46f106a6ca7d114cbb84c96fedfed150532e52c6a3704788dec4c170c9e8` |
| `dist/physical-sampling-windows-x86_64/screenglow-cli.exe` | | `6e4189b1a31f81ea4980139eaa01dd5384fa15e3d984427ac2fa9613060d3660` |
| `dist/physical-sampling-windows-x86_64/BUILD_INFO.txt` | | `527a8653063d9234a6c553b6c83d6d97e3d975f36dd4185db0d887d8e43f620b` |

README, LICENSE and THIRD_PARTY_NOTICES files are identical to the main build. Each folder carries
`SHA256SUMS`, and `dist/physical-sampling/SHA256SUMS` covers the archives and the manifest.

| Check | Result |
| --- | --- |
| Archives and manifest against `SHA256SUMS`; archive hashes against the manifest | pass |
| Unpacked executables equal the built `target/` executables | pass |
| Headless 5 s engine run (Linux native; Windows under Proton 11) | exit 0 / exit 0 ([smoke](docs/results/physical-sampling-correction/smoke.txt)) |
| fmt, strict Clippy (Linux, Windows target), 312 workspace tests, 53 reference vectors, Proton test suites | pass |
| Native Windows, physical lamp | pending |

## Main development build


| Field | Value |
| --- | --- |
| Version | 0.1.0 (development) |
| Source commit | `3daa290a31f7849f82470427e4c61812ff71c88a` on branch `update-system` (later commits change only documentation) |
| SGLP dependency | `ca3d5cb97d9702afa3d075b64f9b6dc3dbe9ec3c` |
| Toolchain | rustc 1.97.1 (8bab26f4f 2026-07-14); cargo 1.97.1 (c980f4866 2026-06-30); MSRV 1.95 |
| Profile | `release` (stripped) |
| Targets | `x86_64-unknown-linux-gnu` (native), `x86_64-pc-windows-msvc` (cargo-xwin 0.24.2, Clang/LLD 18) |
| Configuration format | 3; application state schema 1; release manifest schema 1 |
| Packaging | `tools/package-release.sh 0.1.0 release/notes/0.1.0.md`; source date 2026-12-14T13:55:48Z |
| Signature | test key `cb5ef7bca41a8bc9` only (verification check); **not** a trust anchor and not shipped |

These are installer-free builds: unpack them anywhere ([INSTALLATION_FREE_USAGE.md](INSTALLATION_FREE_USAGE.md)).
The previous build (`4cda97d`) moved to `dist/development-4cda97d/`.

## Release archives

| Artifact | Bytes | SHA-256 |
| --- | --- | --- |
| `dist/ScreenGlow-0.1.0-linux-x86_64.zip` | 18287174 | `fc3842a9bc97f69ea48ffea591373b83d87de9ec824b02353ebd42a86a864c9a` |
| `dist/ScreenGlow-0.1.0-windows-x86_64.zip` | 13148386 | `3b797ccf76c018a4745ebf663db1c9d1ee5cf928546e3d59374c9b4b711bdb86` |
| `dist/ScreenGlow-0.1.0-manifest.json` | 3633 | `8dc5ac18027f775ee67e2fbe13c6a24fa67f76ad8277f79a8cdf59f3f63d9785` |

The Windows archive was also copied to `/home/lexx/common/ScreenGlow-windows-x86_64.zip` and verified
against its `.sha256`.

## Unpacked distributions

| File | SHA-256 |
| --- | --- |
| `dist/linux-x86_64/screenglow` | `b45dccc4602fe2762c14cdee03a61f99840bbbda29b1e84c8138dbd48ae9a2fd` |
| `dist/linux-x86_64/screenglow-cli` | `f8f1c6d770ec8d1eca8b2de7983301283c6d0ebd21b5de3282b4ef352fd39b6e` |
| `dist/linux-x86_64/BUILD_INFO.txt` | `e1e1d4b03ae5be354cf4e6d258f92bb671aa736c01eebdc08543742f413a88ce` |
| `dist/linux-x86_64/THIRD_PARTY_NOTICES.txt` | `65b06114cbdc6e3fb4255072c8f76acfb998f3ce40ee591a717ad34f3649dc4e` |
| `dist/linux-x86_64/README.txt` | `0d744c14d9540988a927e834219dde7f181f28db8cf42a598b5c308c7c5b1d79` |
| `dist/windows-x86_64/screenglow.exe` (GUI subsystem 2) | `4b08af492a2b4278e6f6d4ec0c10d072d8b7587d31e1082dcea4d07acf4e466e` |
| `dist/windows-x86_64/screenglow-cli.exe` (console subsystem 3) | `ab706c888beecf41f27a0a3e4d46a9b63c4a3837497f356f41717974603eaadd` |
| `dist/windows-x86_64/BUILD_INFO.txt` | `25e79c426dec87dc6da24b68eff206de00596d9a05edf69ab71db04151ecadc5` |
| `dist/windows-x86_64/THIRD_PARTY_NOTICES.txt` | `0fe2bb0c31f4bd6489c99b175291d0ac1473e6416520aa3f720ec129f46a7778` |
| `dist/windows-x86_64/README.txt` | `2e334a135bb3d23e1baa7f979cc03c905aec0e49e00bcdc9e2f71596ca47986d` |
| `LICENSE.txt` (both) | `520cce5eda3cb1ae01a85d955d686d6674455c69c8bd7d193421fb2b6e3d5852` |

Each folder carries `SHA256SUMS`.

## Verification status

| Check | Result |
| --- | --- |
| Archive and per-file SHA-256 against the manifest, independent Python check | pass ([inspection](docs/results/update-system/release-inspection.txt)) |
| Manifest signature (test key), wrong key, changed manifest byte, changed archive byte | valid; rejected; rejected; rejected ([packaging](docs/results/update-system/packaging.txt)) |
| Reproducible packaging of the same commit and executables | byte-identical archives and manifest |
| Client pipeline over HTTP against the packaged release (Linux and Proton) | pass |
| Windows release updater under Wine: success, and rollback on a broken CLI | pass ([Proton](docs/results/update-system/windows-proton.txt)); **not** native acceptance |
| fmt, strict Clippy (Linux, Windows target), 269 tests, 53 reference vectors | pass ([log](docs/results/update-system/final-verification.txt)) |
| Native Windows, real GitHub release | pending ([checklist](docs/development/UPDATE_ACCEPTANCE_CHECKLIST.md)) |
