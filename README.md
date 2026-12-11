# Zellij — integrity fork

Zellij is a terminal multiplexer, like tmux or GNU Screen: it splits one terminal window into panes and tabs and keeps your sessions running after you disconnect. This is a fork of [Zellij](https://github.com/zellij-org/zellij) that fixes correctness problems throughout the program, following [integrity engineering](https://github.com/eliask/integrity): an operation keeps its meaning and its target until it finishes, and reports what actually happened.

In this fork, a recognized paste stays separate from typing and cannot approve a Zellij plugin's permission prompt. Input queued for an earlier run of a pane's command is discarded when that command is replaced. A failed save does not leave a layout pointing to missing contents. An action that did not finish does not report success.

Panes, tabs, layouts, plugins and the web client work as in Zellij, and [Zellij's documentation](https://zellij.dev/documentation/) applies.

## What the fork changes

| Area | Behavior | Code and tests |
| --- | --- | --- |
| Paste | Pasted text stays separate from typing. It cannot answer a plugin's permission prompt, pick a nested-session action or rerun a command that has exited. A paste refused when it is queued leaves no opening paste marker behind. | [Routing](zellij-server/src/tab/mod.rs) · [Tests](zellij-server/src/tab/unit/tab_tests.rs) |
| Pane processes | Each run of a pane's command has its own identity. Input and events queued for an earlier run are dropped instead of reaching the new one. A program exiting and its output ending are tracked separately. | [Process handling](zellij-server/src/pty.rs) · [Tests](zellij-server/src/unit/pty_tests.rs) |
| Input delivery | Writes to a pane keep their order when the program reads slowly, and a slow pane does not hold up the others. A failed write reports how much was already written. An action whose outcome is not known is reported as unknown, and a timeout is not reported as a cancellation. | [Writer](zellij-server/src/pty_writer.rs) · [Writer tests](zellij-server/src/unit/pty_writer_tests.rs) · [Completion handling](zellij-server/src/route.rs) |
| Plugins | A permission grant covers the exact plugin file that was approved. Answers and results meant for a plugin instance that has since been replaced are discarded. Plugin queues and background work have limits, and work counts against them until its result is delivered. | [Permission tests](zellij-server/src/plugins/unit/permission_grant_tests.rs) · [Executor](zellij-server/src/plugins/pinned_executor.rs) · [Background work](zellij-server/src/plugins/background_operations.rs) |
| Saving and restoring sessions | Pane contents are saved before the layout that refers to them, and a failed save keeps the previous layout. A deleted or replaced session's pending saves cannot overwrite its successor. A pane restores the command its layout declared rather than whatever program happened to be running in it. | [Saving and tests](zellij-server/src/background_jobs.rs) · [Restoring](zellij-server/src/pty.rs) |
| Finding sessions | A session is reported as responsive, absent or unknown. A session that does not answer is not deleted, and its name is not reused, on that basis alone. | [Discovery and tests](zellij-utils/src/sessions.rs) · [Name claims](zellij-utils/src/session_socket_claim.rs) |
| Scrollback and rendering | Reflowing, searching and saving long histories work in bounded steps, so the interface stays responsive. When output must be dropped under overload, the pane title shows `[output cut off]` or `[history cut off]`, and a half-received escape sequence is discarded instead of being completed by later output. | [Grid tests](zellij-server/src/panes/unit/grid_tests.rs) · [Search tests](zellij-server/src/panes/unit/search_in_pane_tests.rs) · [Overload recovery](zellij-server/src/panes/terminal_pane.rs) |
| Images and links | Image decoding and caches have size limits. Kitty image transfers that name files on the host are refused before any file is opened. Link identifiers are not reused, so an existing hyperlink cannot be redirected. | [Image parser](zellij-server/src/panes/kitty_graphics/parser.rs) · [Image store tests](zellij-server/src/panes/kitty_graphics/unit/store_tests.rs) · [Links and tests](zellij-server/src/panes/link_handler.rs) |

Other changes bound clipboard helpers, downloads and browser connections, fix web input and terminal-mode recovery, and check builds and dependencies. [Commit history](https://github.com/eliask/zellij/commits/main/) · [CI workflows](.github/workflows)

## Paste

For pastes it recognizes, the fork removes ASCII control characters other than tab, line feed and carriage return, and removes paste markers inside the pasted text, with bracketed paste on or off. A pasted Ctrl+C can then no longer interrupt the program reading the paste and hand the rest to the shell. On Linux and macOS, the fork also reads the pane's current terminal settings and refuses the whole paste when they put an interrupt, quit or suspend key on a byte the paste can send, such as `%` after `stty intr %` or the ESC in the paste markers, or when they strip input to seven bits. If the settings cannot be read, only the filter applies. [Filter](zellij-utils/src/input/paste.rs) · [Settings check](zellij-server/src/os_input_output_unix.rs)

On upstream Zellij, a later pasted line ran without Enter in 320 of 360 pastes into a running `cat` and in 54 of 160 at a shell prompt. On this fork (measured at `0c60b55fb`), it ran in none. [Measurements](https://github.com/eliask/integrity/blob/master/paste/evidence/2026-12-10-filtering-sender.md) · [Results across multiplexers](https://github.com/eliask/integrity/blob/master/paste/evidence/2026-12-11-conformance.md)

The web client filters a paste in the browser, while it still knows the input is a paste. The fork does not yet show which characters it removed. Line breaks are kept, because multiline paste needs them; at a shell prompt without bracketed paste they can still submit commands.

What remains:

- Input that arrives without paste markers looks like typing and is not filtered. A closing paste marker inside the copied text can end the paste before Zellij receives all of it.
- If the program reading a paste exits before reading all of it, the next program in that pane, usually the shell, can receive the rest.
- Terminal settings can change between the check and the write, and other special characters, such as end-of-file, can still be remapped.
- A completed write means the operating system accepted the bytes, not that the program inserted or ran them.

The full fix, a paste delivered only to the program it was meant for, is described in the [paste model](https://github.com/eliask/integrity/blob/master/paste/docs/model.md).

## Other limits

Limits have visible effects: work can be refused, output can be cut off, and saved history follows retention limits. A saved session is not a full recording.

Plugins have instruction budgets, but some blocking host calls can still run past a callback's time budget. Built-in plugins are trusted. [Plugin execution](zellij-server/src/plugins/shared.rs)

With `scroll_mode_sync` enabled, returning from deep scrollback can leave the client in Scroll mode at the live prompt. [Known limitation](zellij-server/src/screen.rs)

## Build and install

Build from this repository; upstream packages and `cargo install zellij` give you upstream Zellij. You need Rust through rustup, which picks the version from the [toolchain file](rust-toolchain.toml), and [`protoc`](https://github.com/protocolbuffers/protobuf#protobuf-compiler-installation).

```sh
git clone https://github.com/eliask/zellij.git
cd zellij
cargo xtask install ~/.local/bin/zellij
```

This builds the plugins and a release binary and copies it to the path you give. The fork keeps upstream's executable name, version number and data directories, so run the same build for a session's server and all its clients, and identify a build by its commit (`git rev-parse HEAD`). Report fork-specific problems [here](https://github.com/eliask/zellij/issues).

## Tests

```sh
cargo xtask test
node --test zellij-client/assets/soft-keyboard-contract.test.mjs
```

The [workflows](.github/workflows) cover the supported platforms and features, including integration and end-to-end tests. The longer [hostile-output test](zellij-server/src/panes/unit/hostile_output_tests.rs) is opt-in. A useful report names the build, platform, expected and observed behavior, and how to reproduce it. A useful change states what it makes true, keeps ordinary use working, and tests the failure it fixes as well as success.

## Upstream and license

Maintained by [Elias Kunnas](https://github.com/eliask), building on the work of the Zellij contributors. [MIT license](LICENSE.md).
