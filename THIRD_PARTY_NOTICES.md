# Third-party software

ScreenGlow's own source code is licensed under the GNU General Public License version 3 only
(`GPL-3.0-only`, see [LICENSE](LICENSE)). This repository contains no copied third-party source
code. Third-party components are Rust packages resolved by Cargo and one font file; each keeps its
own copyright and license.

## Where the dependencies come from

- Packages from [crates.io](https://crates.io), pinned with checksums in [Cargo.lock](Cargo.lock).
- The ScreenGlow Lighting Protocol crates (`sglp-core`, `sglp-server`, `sglp-client`,
  `sglp-discovery`, `sglp-transport`) from [Patternity/sglp](https://github.com/Patternity/sglp),
  pinned to an exact Git revision in [Cargo.toml](Cargo.toml). SGLP is licensed under
  `MIT OR Apache-2.0`; ScreenGlow does not change that license.

`cargo vendor --locked` downloads the complete source of every dependency at the pinned versions.

## Licenses

All runtime dependencies use licenses compatible with `GPL-3.0-only`: MIT, Apache-2.0, BSD-2-Clause,
BSD-3-Clause, ISC, Zlib, BSL-1.0, Unicode-3.0, Unlicense, CC0-1.0, MIT-0, 0BSD and
CDLA-Permissive-2.0 (Mozilla's root certificates in `webpki-roots`). Where a package offers a
choice, ScreenGlow uses it under a compatible option, for example Apache-2.0 for `self_cell`
(`Apache-2.0 OR GPL-2.0-only`).

The user interface embeds the fonts bundled with egui (`epaint_default_fonts`): Ubuntu Light
(Ubuntu Font Licence 1.0), Hack (MIT, with Bitstream Vera and DejaVu notices), Noto Emoji
(SIL Open Font License 1.1) and emoji-icon-font (MIT). The lettering of the canvas is
[Jost](https://github.com/indestructible-type/Jost) (SIL Open Font License 1.1, unmodified variable font in
[crates/screenglow-app/fonts](crates/screenglow-app/fonts) together with its license). The fonts remain under
their own licenses.

## Notices in binary distributions

Every release archive contains `LICENSE.txt` (the GPL), `THIRD_PARTY_NOTICES.txt` and
`BUILD_INFO.txt`. `tools/third-party-notices.py` writes the notices file for each build target
from Cargo's resolved dependency graph. It lists every runtime package with its license expression
and includes the license and copyright texts the packages ship, including the font licenses.
