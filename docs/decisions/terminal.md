# Terminal: libghostty-vt

**Status:** Adopted for M5 and released to real clusters on 2026-12-26; see the
[release check](#release-check). From "Confirmed from headers" on, this is the M1
experiment, superseded 2026-12-25: cells drawn one by one line up, and the lab
became the `terminal/` crate. Before that: defer exec (2026-12-19). Continue
with the resource browser.

## Release check

Done by hand on 2026-12-26 in the debug app on macOS 27.3, against two disposable
k3s v1.37.4 clusters, A and B, that logged every `pods/exec` request in their
audit logs. Each had a Pod `m5/box`, told apart by an environment variable.

| Check | Result |
| --- | --- |
| Switch contexts during a session | A terminal on A went on answering as A while Resources was on B. With one on each, keys typed by turns reached only the one shown. Each audit log had one exec, and neither moved |
| Replace the Pod | The session ended with code 137. Enter said "Replaced", and the audit log shows no new exec |
| Close the tab | One warning, then the exec was complete in the audit log within 2 seconds |
| Eight terminals, then close the window | The ninth was refused. One warning for all; after the second click the app quit and all eight were complete |
| The Roles in the README, as printed | With the viewer Role alone: access denied, naming `pods/exec`. With the terminal Role as well: opened |

Found and fixed on the way: Enter after an end cleared the last screen even when
no new session opened. It now goes only once one has.

Known limits: closing leaves the shell running in the container. A paste that a
program does not read, of about 16 MB, or of 5 MB over 40 KB/s, counts as a lost
connection after a minute; kubectl gave up at 5 MB. Not tried: Japanese input,
cloud load balancers, a cluster behind a proxy.

## Confirmed from headers

These facts come from the installed libghostty-vt 1.1.0 prefix
(`target/libghostty-vt/1.1.0`, built from the official release tarball with
SHA-256 `e6bc7f12…e570` and Zig 0.17.1). They were checked on 2026-12-18.

| Question | Answer | Where |
| --- | --- | --- |
| Static link flags | `Libs: ${libdir}/libghostty-vt.a` and `Cflags: -I${includedir} -DGHOSTTY_STATIC`. `Libs.private` is empty, so no `-lc++` is needed. | `lib/pkgconfig/libghostty-vt-static.pc` |
| Does `ghostty_terminal_paste` use `write_pty`? | Yes. "Output streams through the write_pty callback in chunks." It returns `GHOSTTY_INVALID_VALUE` when no callback is installed. It also needs `GhosttyPaste.mimes` and a `GhosttyMimeReader` that writes the text through a `GhosttyWriter`. | `paste.h`, `io.h` |
| Simpler paste path | `ghostty_paste_is_safe(data, len)` and `ghostty_paste_encode(data, len, bracketed, buf, cap, &written)`. Read `bracketed` with `ghostty_terminal_get(t, GHOSTTY_TERMINAL_DATA_MODE, &GhosttyTerminalModeConfig { mode, value })`, a frozen layout. | `paste.h`, `terminal.h` |
| Wide-cell state | Read the raw cell (`ROW_CELLS_DATA_RAW`), then `ghostty_cell_get(cell, GHOSTTY_CELL_DATA_WIDE, &wide)`. Values: `NARROW`=0, `WIDE`=1, `SPACER_TAIL`=2 ("do not render"), `SPACER_HEAD`=3. | `screen.h` |
| Cell colors | `ROW_CELLS_DATA_FG_COLOR` and `BG_COLOR` return a resolved `GhosttyColorRgb`. `GHOSTTY_NO_VALUE` means the default color. | `render.h` |
| Cell text | `ROW_CELLS_DATA_GRAPHEMES_UTF8` writes into `GhosttyBuffer { ptr, cap, len }`. It returns `GHOSTTY_OUT_OF_SPACE` with the needed `len`. (`GRAPHEMES_BUF` uses `GhosttyCodepointBuffer` for codepoints.) | `render.h`, `types.h` |
| Runtime version | `const char *ghostty_version(void)`. The header macros are `GHOSTTY_VT_VERSION_MAJOR/MINOR/PATCH` = 1/1/0. | `build_info.h`, `version.h` |

## Scope notes for the results

- Paste uses `ghostty_paste_is_safe` and `ghostty_paste_encode`, not
  `ghostty_terminal_paste`. Results cover that path only. Kitty paste events
  (mode 5522) and the confirm-then-`allow_unsafe` flow are not exercised.
- `echo` is a synthetic line discipline, not a pty. It erases one or two
  columns on Backspace using the cell under the cursor during pending wrap or the preceding cell otherwise, and drops CSI,
  SS3, and string sequences (OSC, DCS, SOS, PM, APC).

## Native decision

On arm64 macOS 27.3 (26C62), Rust 1.100.1, GPUI 0.3.0 and GPUI Kit
1.0.0, the terminal grid and visible glyph positions diverged. The experiment
requires every check to pass. Keep libghostty-vt 1.1.0 out of the app until
the renderer aligns fallback glyphs and Japanese input is verified.

Launched with KUBECONFIG unset and synthetic data only. For macOS accessibility
controls, copied the debug lab executable into a temporary app bundle.
No cluster, shell or PTY was connected.

| Check | Result | Evidence |
| --- | --- | --- |
| Rendering | Fail | Colors, bold, frame, Thai, CJK and emoji were legible. The column-20 marker appeared around pixel 346 for ASCII, 323 for CJK and 355 for emoji in the same window. |
| Thai | Pass | Thai keyboard input echoed สวัสดี and Enter advanced the cursor. |
| Japanese Romaji | Unverified | Switching input sources produced Latin and Thai. Could not exercise Japanese preedit, conversion and commit. Simulated composition tests alone cannot establish a native pass. |
| Keys | Pass for echo | Backspace removed one character, Ctrl-C displayed its caret notation, Cmd-V pasted once and Cmd-Q added no text. Cmd-Q did not quit the lab. |
| Paste | Pass | A single line appeared once. A multiline paste produced a refusal banner. |
| Resize | Pass | Dragging narrower wrapped a 120-character line onto two rows. Zooming larger restored one row without a crash. |
| Close | Pass | In a fresh run the last window's close button exited with code 0. The first two runs were stopped manually and excluded from this result. |
| Cost | Measured | See below. |

The VT test measures a two-column ZWJ emoji with grapheme mode 2027
enabled. This does not guarantee that a shaped GPUI row advances by the
same number of pixels. Test explicit cell positioning before adoption.
Multiline input is rejected even in bracketed paste mode because the safety
check precedes encoding. Synthetic Backspace does not reverse-wrap at column zero.

## Build cost

A ReleaseFast build with Zig 0.17.1 took 155.72 seconds wall time from
freshly extracted sources with fresh local and global caches, including
lazy dependency downloads. Rust compilation overlapped this single run.
Debug executables measured 126,715,480 bytes for the lab and 128,399,888
for kybernetra-app. Their different features prevent attributing the delta
to the library alone.

Additional external packages from the locked normal and build trees
(`cargo tree -e normal,build --prefix none --no-dedupe`, unique name/version
pairs compared with the app), with licenses from installed manifests:

| Package | License |
| --- | --- |
| bindgen 0.73.2 | BSD-3-Clause |
| cexpr 0.6.0 | Apache-2.0 OR MIT |
| clang-sys 1.9.1 | Apache-2.0 |
| libloading 0.8.9 | ISC |
| minimal-lexical 0.2.1 | MIT OR Apache-2.0 |
| nom 7.1.3 | MIT |
| pkg-config 0.3.34 | MIT OR Apache-2.0 |
| prettyplease 0.3.0 | MIT OR Apache-2.0 |

## Alternatives and M5

The third-party ghostty-vt crate 0.9.0 targets 1.0.1. Direct bindings let
the lab exercise the pinned 1.1.0 headers. The xcframework would add Apple
packaging work. Dynamic linking required resolving a dylib at launch and
failed without an rpath in the initial build. The lab uses the static archive.

Before M5, repeat the failed and unverified checks. Decide how to handle
background colors, selection, scrollback and sustained output performance.
Replace synthetic echo with a real PTY-backed Kubernetes exec stream, forward
terminal replies and resize events, and close streams on teardown. Display
the fixed cluster, namespace, Pod and container before connecting.
