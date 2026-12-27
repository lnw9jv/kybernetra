# UI toolkit: GPUI with GPUI Kit

**Status:** Adopted for the M1 macOS prototype on 2026-12-18. The native
check passed on macOS 27.3. Revisit the license section before the
first Linux build.

**Decision:** Build the window on `gpui-kit = "=1.0.0"`, which brings
`gpui` 0.3.0. Do not depend on `gpui` directly. The application core
(`kybernetra`) stays free of GPUI. Only `app/` (`kybernetra-app`) uses it.

## Versions and setup

| Item | Value |
| --- | --- |
| `gpui-kit`, `gpui-component`, `gpui-base` | 1.0.0 (Apache-2.0), published 2026-12-14 |
| `gpui`, `gpui_platform` | 0.3.0 (Apache-2.0), published 2026-12-09. The kit pins `=0.3.0`. |
| Kit features | Defaults: `gpui-pre`, `component`, `assets`, `x11`, `web-threads`. Tests add `test-support`. |
| Shaders | `gpui_platform/runtime_shaders`, enabled by the kit. Shaders compile at startup, so `metal`/`metallib` are not needed at build time. |
| Rust | 1.100.1, pinned in `rust-toolchain.toml`. `gpui-macros` 0.3.0 uses `str::trim_prefix`, which is stable only since 1.100.0, and neither crate declares `rust-version`. `app/Cargo.toml` sets `rust-version = "1.100"`. |
| Machine | Apple M4 (10 cores), macOS 27.3, Xcode 27.3 selected. `xcrun -find metallib` fails here, so the build relies on `runtime_shaders`. |

The active dependency graph contains exactly one `gpui v0.3.0`.
`gpui-fast` 0.1.23 appears in `Cargo.lock` but is not in the normal graph.

## Comparison

Both builds are debug builds from an empty target directory with
`--offline`, run one after the other on the same machine. The GPUI-only
baseline is a hello-world window using `gpui` and `gpui_platform` `=0.3.0`
with the features `font-kit` and `runtime_shaders`. Package counts cover
third-party packages in the normal graph for the host target and exclude
the root crates.

| | Kit app (`kybernetra-app`) | GPUI only | Kit vs. GPUI only |
| --- | --- | --- | --- |
| Third-party packages | 383 | 270 | +113 (+41.9%) |
| Clean debug build | 84.0 s | 45.6 s | 1.84× |
| Debug binary | 120 MB | 52 MB | 2.3× |

### Licenses

Each package is counted once, by its declared license expression.

| License expression | Kit app | GPUI only |
| --- | --- | --- |
| MIT and/or Apache-2.0 only | 303 | 204 |
| MIT or Apache-2.0 offered among other permissive choices | 44 | 35 |
| Unicode-3.0 | 22 | 22 |
| BSD-3-Clause | 4 | 4 |
| Zlib | 2 | 2 |
| Permissive `AND` combinations (MIT/Apache-2.0 with Unicode-3.0 or BSD-3-Clause) | 2 | 1 |
| 0BSD | 2 | 0 |
| BSD-2-Clause | 1 | 1 |
| BSL-1.0 | 1 | 0 |
| CC0-1.0 | 1 | 0 |
| **MPL-2.0** (`option-ext` 0.2.0) | 1 | 1 |
| Missing license field | 0 | 0 |
| GPL, AGPL, or LGPL | 0 | 0 |

### `option-ext` (MPL-2.0)

Two paths bring `option-ext` into the dependency graph:
- `dirs-sys` 0.5.0 ← `dirs` 6.0.0 ← `zed-font-kit` 0.3.0 ← `gpui_platform_macos`, which is part of GPUI itself
- `dirs` ← `shellexpand` ← `rust-embed-impl`, a proc-macro used by the kit's assets

On macOS, none of its code reaches the binary:
- The only module in `dirs-sys` that uses `option_ext` is `xdg_user_dirs`. It is compiled only under `#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]`.
- `nm` finds zero `option_ext` symbols in both `target/debug/kybernetra-app` and the GPUI-only binary.

Result for the decision rule: no copyleft or unknown-license code reaches
the macOS binary, with or without the kit.

On Linux, `xdg_user_dirs` compiles and links `option-ext`. Both options
would carry it there, because the path through `zed-font-kit` belongs to
GPUI. MPL-2.0 is file-level copyleft. Shipping the crate unmodified
requires making its source available. Confirm that obligation before the
first Linux release.

Commands used:

```sh
cargo tree -p kybernetra-app -e normal --prefix none -f '{p}|{l}' | sed 's/ (\*)//' | sort -u
cargo tree -p kybernetra-app -e normal -i option-ext
nm target/debug/kybernetra-app | grep -c option_ext
CARGO_TARGET_DIR=<empty dir> /usr/bin/time -p cargo build -p kybernetra-app --offline
```

## Why the kit

Compared with GPUI alone, the kit adds 113 packages (+41.9%), and the
clean debug build takes 1.84 times as long. In exchange, it provides an
IME-capable single-line `Input` with selection, clipboard, and key
bindings, plus a `Root` that manages overlays and focus restoration.
Without the kit, Kybernetra would need its own text input before the
picker and Notes field could work, which is the largest avoidable cost in
M1. On macOS, neither option brings in copyleft code.

Revisit the decision if any of these happens:
- The kit stops pinning a GPUI version compatible with the one we need.
- A copyleft or unknown license reaches a shipped binary.
- Incremental build times become a problem.

## Native check

2026-12-18 · macOS 27.3 (26C62) · gpui-kit 1.0.0

Launched with `KUBECONFIG` unset. Native UI automation used a temporary
macOS app bundle containing a byte-identical copy of the Cargo debug binary.

| Check | Result |
| --- | --- |
| Startup | Pass. The header showed staging / payments / deployments. Shift+semicolon opened the picker before any click. |
| Keyboard | Pass. Typing `:cm` with English input and pressing Enter showed checkout-config and ledger-config in staging/payments. |
| Mouse | Pass. Clicking Deployments in the sidebar restored checkout and ledger. Clicking ConfigMaps in the picker restored the config rows. |
| Escape | Pass. Cancel kept Deployments selected. Right-clicking the empty result for `zzz` then pressing Escape also preserved the current view. |
| Notes | Pass. Shift+semicolon with English input inserted a literal colon and left ConfigMaps selected. |
| Arrows | Pass. Down highlighted Deployments and Up highlighted ConfigMaps. The view remained Deployments. |
| Close | Pass. On a fresh launch the macOS close button ended the launched process with exit code 0. |

Additional observations: Command+W left the window open. The Notes placeholder
was clipped. With Thai input, the C and M keys produced `แท`, so the English
alias was verified after switching input sources.

## Glass and Reduce Transparency

2026-12-26. The window uses GPUI's `Blurred` background, which blurs only what
is behind the window. `app` names `objc2-app-kit` 0.3.2 directly, on macOS only,
because GPUI does not tell whether Reduce Transparency is on. GPUI already builds
that version. Keep the two in step when the kit is updated.
