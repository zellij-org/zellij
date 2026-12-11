# Copyright and licenses

Unless listed below, everything in this repository is
Copyright (c) 2020 Zellij contributors and licensed under the MIT license in
[LICENSE.md](LICENSE.md). This includes:

- the Zellij logo and icons: `assets/logo.png`, `assets/logo.svg`, `assets/logo128.ico`,
  `assets/demo.gif`, `zellij-utils/assets/icons/*`, `zellij-client/assets/favicon.ico`,
  `zellij-client/assets/icon-192.png` and the installer images in `wix/`
- the default plugins in `default-plugins/` and `zellij-tile/`, which carry their own copy of the
  same MIT license
- the built-in themes in `zellij-utils/assets/themes/`. Many are named after, and use the colors
  of, well-known color schemes (for example Dracula, Nord, Gruvbox, Catppuccin, Solarized, Tokyo
  Night). The files only contain color values written for Zellij; no code or files from those
  projects are included.
- the sixel test images `src/tests/fixtures/sixel-image-*.six`

`assets/sponsors/` contains logos of Zellij sponsors. They are trademarks of their owners and are
only used on the project website and README; they are not needed to build or run Zellij.

## Code and files from other projects

Every file below carries its full license text, either at the top of the file or in a license file
next to it.

| Path | Origin | Copyright | License | License text |
| --- | --- | --- | --- | --- |
| `zellij-utils/src/vendored/termwiz/` | [termwiz](https://github.com/wezterm/wezterm/tree/main/termwiz), part of WezTerm, with Zellij changes | 2018 Wez Furlong | MIT | `zellij-utils/src/vendored/termwiz/LICENSE.md` |
| `zellij-utils/src/common_path.rs` | [common-path](https://crates.io/crates/common-path) 1.0.0 | 2018 Paul Woolcock | MIT | top of the file |
| `zellij-server/src/panes/alacritty_functions.rs` | [Alacritty](https://github.com/alacritty/alacritty) | 2020 The Alacritty Project | Apache-2.0 | top of the file |
| `version_number` in `zellij-utils/src/shared.rs` | [Alacritty](https://github.com/alacritty/alacritty) | 2020 The Alacritty Project | Apache-2.0 | above the function; full text in `zellij-server/src/panes/alacritty_functions.rs` |
| `zellij-client/assets/xterm.js`, `zellij-client/assets/xterm.css` | [@xterm/xterm](https://github.com/xtermjs/xterm.js) 5.5.0 | 2014-2019 The xterm.js authors; 2012-2013 Christopher Jeffrey | MIT | top of each file |
| `zellij-client/assets/addon-fit.js` | [@xterm/addon-fit](https://github.com/xtermjs/xterm.js) 0.10.0 | 2019 The xterm.js authors | MIT | top of the file |
| `zellij-client/assets/addon-clipboard.js` | [@xterm/addon-clipboard](https://github.com/xtermjs/xterm.js) 0.1.0 | 2023 The xterm.js authors | MIT | top of the file |
| `zellij-client/assets/addon-clipboard.js` (bundled inside it) | [js-base64](https://github.com/dankogai/js-base64) 3.7.7 | 2014 Dan Kogai | BSD-3-Clause | top of the file |
| `zellij-client/assets/addon-web-links.js` | [@xterm/addon-web-links](https://github.com/xtermjs/xterm.js) 0.11.0 | 2017 The xterm.js authors | MIT | top of the file |
| `zellij-client/assets/addon-webgl.js` | [@xterm/addon-webgl](https://github.com/xtermjs/xterm.js) 0.18.0 | 2018 The xterm.js authors | MIT | top of the file |
| `zellij-terminal/assets/fonts/IosevkaTerm-*.ttf` | [Iosevka](https://github.com/be5invis/Iosevka) 34.8.1, cut down | 2015-2026 Renzhi Li | OFL-1.1 | `zellij-terminal/assets/fonts/LICENSE.md` |
| `zellij-terminal/assets/fonts/NotoSansMonoCJK-Regular.otf` | [Noto CJK](https://github.com/notofonts/noto-cjk), cut down | 2014-2021 Adobe | OFL-1.1 | `zellij-terminal/assets/fonts/LICENSE-NotoSansMonoCJK.md` |
| `zellij-terminal/assets/fonts/NotoColorEmoji.ttf` | [Noto Emoji](https://github.com/googlefonts/noto-emoji) | 2022 Google Inc. | OFL-1.1 | `zellij-terminal/assets/fonts/LICENSE-NotoColorEmoji.md` |
| `zellij-terminal/assets/fonts/SymbolsNerdFontMono-Regular.ttf` | [Nerd Fonts](https://github.com/ryanoasis/nerd-fonts) 3.5.1, symbols only | 2014 Ryan L McIntyre, plus the authors of the icon sets it contains | MIT, plus the icon set licenses | `zellij-terminal/assets/fonts/LICENSE-SymbolsNerdFont.md` and `zellij-terminal/assets/fonts/LICENSE-SymbolsNerdFont-IconSets.md` |

The fonts are copies of the upstream releases, cut down to fewer characters by
`zellij-terminal/assets/fonts/regenerate.sh`. `NotoColorEmoji.ttf` is optional: the build works
without it.

### Icon sets inside the Nerd Fonts symbols font

The full license text of each set is in
`zellij-terminal/assets/fonts/LICENSE-SymbolsNerdFont-IconSets.md`.

| Icon set | Copyright | License |
| --- | --- | --- |
| Codicons | Microsoft Corporation | CC-BY-4.0 |
| Devicons | 2015 konpa | MIT |
| extraglyphs (from Hack) | 2018 Source Foundry Authors; 2003 Bitstream, Inc. | MIT AND Bitstream-Vera |
| Font Awesome | Fonticons, Inc. | CC-BY-4.0 (icons), OFL-1.1 (fonts) |
| Font Awesome Extension | 2017 André Luiz Gava | MIT |
| Font Logos | none, dedicated to the public domain by Lukas W | Unlicense |
| Material Design Icons | Pictogrammers | Apache-2.0 |
| Octicons | 2023 GitHub Inc. | MIT |
| Seti UI and Nerd Fonts originals | 2014 Jesse Weed | MIT |
| Pomicons | 2021 Gabriele Lana, Reserved Font Name Pomicons | OFL-1.1 |
| Powerline Extra Symbols | 2016 Ryan L McIntyre | MIT |
| Powerline Symbols | 2013 Kim Silkebækken and other contributors | MIT |
| IEC Power Symbols | 2013 Joe Loughry | MIT |
| Weather Icons | Erik Flowers; icon designs originally by Lukas Bischoff | OFL-1.1 |

## Test fixtures

`src/tests/fixtures/` contains recordings of terminal sessions used only by tests. They are not
built into Zellij. They are Zellij contributors' own work under the main MIT license, but some
show the screen output of other programs (for example bash, fish, vim, Emacs, htop, git, fzf and
vttest), which may include short pieces of those programs' text. `emacs_longbuf_tutorial` shows
part of the GNU Emacs tutorial, Copyright (C) Free Software Foundation, Inc., GPL-3.0-or-later.

## Generated files

These files are generated from sources in this repository and are covered by the main MIT license:

| Path | Generated from | Command |
| --- | --- | --- |
| `zellij-utils/assets/prost/` | `zellij-utils/src/plugin_api/*.proto` | `cargo x proto`, or build with the `regenerate_protobuf` feature |
| `zellij-utils/assets/prost_ipc/` | `zellij-utils/src/client_server_contract/*.proto` | `cargo x proto`, or build with the `regenerate_protobuf` feature |
| `zellij-utils/assets/prost_web_server/` | `zellij-utils/src/web_server_contract/*.proto` | `cargo x proto`, or build with the `regenerate_protobuf` feature |
| `zellij-utils/assets/prost_nested_session/` | `zellij-utils/src/nested_session_contract/*.proto` | `cargo x proto`, or build with the `regenerate_protobuf` feature |
| `zellij-utils/assets/plugins/*.wasm` | `default-plugins/*` | `cargo x build --release --plugins-only` |
| `zellij-client/assets/app.js` | the other `.js` files in `zellij-client/assets/` | `cargo x assets`, or build with the `regenerate_web_assets` feature |
| `zellij-client/assets/integrity.json` and the `integrity` values in `zellij-client/assets/index.html` | the files in `zellij-client/assets/` | `cargo x assets`, or build with the `regenerate_web_assets` feature |
| `zellij-terminal/fixtures/goldens/` and `zellij-server/src/unit/goldens/` | test output | the tests in those crates |
| `**/snapshots/*.snap` | test output | `cargo x test` |
| `zellij.1` and `zellij-*.1` man pages | the command-line definitions | `zellij setup --generate-man-pages DIR` or `cargo x manpage` |
