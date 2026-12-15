# Contributing to ScreenGlow

Thank you for helping. ScreenGlow is maintained by [Patternity](https://github.com/Patternity).

## Reporting bugs and hardware results

Open a [GitHub issue](https://github.com/Patternity/ScreenGlow/issues) with:

- the ScreenGlow version (`screenglow-cli --update-self-test` prints it) and where you got it;
- your operating system, desktop session (X11 or Windows version) and GPU;
- the light model and whether it worked, partly worked or failed;
- the steps you took and the relevant part of the log (see the README for its location).

Reports that a light works are as useful as reports that it does not. Remove Bluetooth addresses and
other personal details from logs before posting them. Report security problems privately as described
in [SECURITY.md](SECURITY.md).

## Pull requests

- Discuss larger changes in an issue first, especially new device protocols, configuration format
  changes and anything that touches the update or release signing code.
- Keep changes focused, with tests. Code, comments, commit messages and documentation are in English.
- Before opening a pull request, run:

  ```sh
  cargo fmt --all -- --check
  cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
  cargo test --locked --workspace
  ```

  GitHub Actions runs the same checks on Linux, Windows and macOS for every push and pull request
  ([ci.yml](.github/workflows/ci.yml)). It keeps test builds for two weeks and never releases anything.

- New lights are added as hardware drivers; follow
  [docs/HARDWARE_DRIVER_DEVELOPMENT.md](docs/HARDWARE_DRIVER_DEVELOPMENT.md).
- Tests must not require real hardware. Use the emulated lights and isolated profiles
  (`--config-root <dir> --no-bluetooth`).
- New dependencies must use a license compatible with `GPL-3.0-only` and be pinned in `Cargo.lock`.

## Contribution licensing

ScreenGlow is licensed under `GPL-3.0-only`. Patternity may in the future also offer separately
negotiated commercial licenses for code whose copyright it holds. Before Patternity accepts external
contributions intended to be included under such dual licensing, it will publish the contribution
licensing terms that apply (for example a contributor license agreement). Until then, contributions are
accepted under `GPL-3.0-only` only, and contributors keep the copyright of their contributions. A pull
request may be held until the applicable terms are published.

## Official builds

Anyone may build and distribute ScreenGlow under the GPL. Only releases published in
[Patternity/ScreenGlow](https://github.com/Patternity/ScreenGlow/releases) and signed with the release key
listed in [RELEASE_PROCESS.md](RELEASE_PROCESS.md) are official. Please do not present other builds as
official or endorsed by Patternity.
