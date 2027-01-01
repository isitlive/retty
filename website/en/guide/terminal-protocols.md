# Terminal Protocols, Graphics & Perf

Retty includes a zero-UI `retty-vt` parser that responds strictly to the standard control sequences received on each PTY—**never hardcoding behavior by process name**.

---

## Modern Terminal Protocol Support

| Protocol / Extension | Details |
| --- | --- |
| **Kitty keyboard protocol** | Supports disambiguate (`1`), report all keys (`8`), and report associated text (`16`) with separate 32-level stacks for primary and alternate screens; distinguishes `Shift+Enter` (`CSI 13;2u`), `Alt+Enter`, `Ctrl+Enter`, and `Enter` (`CR`) |
| **`modifyOtherKeys`** | Preserves Level 1/2 semantics when Kitty disambiguation is inactive |
| **OSC 8 hyperlinks** | Supports HTTP(S) URLs up to `8192 B` with structured cell spans in daemon frames; clicking remote loopback links triggers automatic port forwarding |
| **OSC 133 command blocks** | Tracks shell-emitted `A/B/C/D` prompt/command/output boundaries and exit codes (up to 128 blocks) for block jumping and clean command/output copy |
| **OSC 10 / 11 / 2031 theme** | Answers batched fg/bg/cursor palette queries and pushes light/dark updates when `2031` is enabled |
| **OSC 52 clipboard** | Supports writes up to `1 MiB` with monotonic sequence numbers preventing duplicate copies on reconnect; ignores clipboard read queries (`?`) for safety |
| **OSC 7501 / 9;4 / 9 / 777 / 99** | Parses typed program states (`working`, `blocked`, `done`, `error`, `idle`, `clear`) into tab badges and non-intrusive alerts |
| **DEC 2026 synchronized output** | Freezes visible frames until the end marker (`250 ms` fallback timeout) to eliminate TUI tearing; adds `16 ms` primary-screen redraw debounce when unsynchronized |
| **DEC 2027 grapheme clusters** | Handles combining marks, flags, variation selectors, and ZWJ emoji up to `22 B/cell` when enabled |
| **Soft-wrap reflow & IME preedit** | Reflows logical lines on column resize, joins soft wraps while preserving hard newlines on copy, and renders IME/dictation preedit inline without polluting scrollback |

Startup and probe sequences have been verified against **Claude Code**, **Codex CLI**, and **Antigravity CLI**, alongside key/paste audits against **Gemini CLI**, **Copilot CLI**, and **OpenCode**.

### Configurable Terminal Preferences

Available under **Settings → Appearance** and **More preferences**, applying consistently to local PTYs and remote Protocol `23` daemons:

- **Scrollback depth (`scrollback_lines`)**: default `4,000` lines, configurable from `500` to `100,000` (passed to remote hosts via Protocol `21+` `Request::Create { scrollback }`).
- **Scroll speed (`scroll_lines`)**: `1–20` lines per wheel notch (default `3`); synthetic TUI mouse/alternate-scroll steps are capped at 200 per event to prevent floods.
- **Scroll to bottom on input (`scroll_on_input`)**: enabled by default across keyboard input, IME commits, and pastes.
- **Typography & cursor**: `line_height` (`1.00–2.00`, default `1.56`, re-measuring PTY rows immediately), cursor shape (`block` / `bar` / `underline`), and cursor blink.
- **Keys & selection**: `Option as Meta` (default on; turning it off suppresses Alt on plain text keys while preserving `Alt+Enter`, `Alt+Arrows`, and `Alt+Backspace`), modifier-click links (`link_open_with_modifier`), and double-click `word_chars`.
- **Focused bell & paste safety**: focused-terminal bells route through `NotifyCore` (visual pulse + optional shared-throttle chime); **middle-click paste is intentionally omitted** to avoid accidental command injection.

### OSC 133 Command Block Actions

When your shell emits `OSC 133` markers:

- **Jump previous / next block**: macOS `⌘ ↑ / ⌘ ↓` · Linux / Windows `Ctrl Alt ↑ / Ctrl Alt ↓`
- **Copy command / output**: macOS `⇧⌥⌘ C` / `⇧⌥⌘ O` · Linux / Windows `Ctrl Shift Alt C` / `Ctrl Shift Alt O`
- Without a manual selection, copy targets the most recently executed command rather than an empty prompt; you can also right-click inside the terminal for the block menu.

---

## Inline Graphics Compatibility

Retty natively supports three inline image protocols, isolated across primary and alternate screens, anchored across configurable scrollback, clipped cleanly at split edges, and restored in reconnect snapshots:

| Protocol | Formats & transfer | Sizing & deletion |
| --- | --- | --- |
| **Kitty Graphics** | Direct Base64 RGB (`f=24`), RGBA (`f=32`), PNG (`f=100`); `o=z` compression & `m=0/1` chunking; `a=T` / `a=t` / `a=p` & `C=1` | Real cell metrics; `a=d` (`d=a/A/i/I`); LRU cache up to 1,024 IDs / `4 MiB` RGBA |
| **iTerm2 (`OSC 1337`)** | Single-shot `File=...;inline=1` (PNG / JPEG) with pre-decode size check | Cell, `px`, `auto`, and `preserveAspectRatio`; overwrites same anchor and clears on erase |
| **SIXEL** | Single-shot DCS bitmaps (256-color palette, RGB/HLS, repeat runs, raster dims, `P2=1` transparency) | Pixel-to-cell sizing with row advance; overwrites same anchor and clears on erase |

- **Resource caps**: `2 MiB` per control sequence, `4096 px` per axis (`1,048,576` total pixels), up to 32 placements / `4 MiB` RGBA total (LRU eviction). Malformed payloads are dropped cleanly without disrupting subsequent text.
- **Out of scope**: Kitty animations / file or shared-memory transfers / Unicode placeholders, iTerm2 file downloads (`inline=0`) / percentage sizes, SIXEL animations.

---

## High-Load Performance Budget & Baseline

`DrainBudget` bounds per-frame VT parsing (`32 KiB` total across direct terminals, `16 KiB` per visible pane, `2 KiB` per background tab, round-robin) so multi-tab output floods keep interactive latency low and memory bounded.

Measured on Linux `x86_64` (Core i9-13900HX, `1280 × 800`, `release` build, continuous CJK + `OSC 8` output while timing Enter-to-visible-result):

| Mode | Input p50 | Input p95 | Input p99 | Max frame | Process RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Direct local PTY** | `5.41 ms` | `5.56 ms` | `5.76 ms` | `2.47 ms` | `52.5 MiB` |
| **Local hosted daemon** | `17.05 ms` | `18.43 ms` | `19.51 ms` | `2.90 ms` | `56.3 MiB` |
| **Loopback SSH** | `17.21 ms` | `18.40 ms` | `18.59 ms` | `3.83 ms` | `54.1 MiB` |

Under a simulated `60 ms` RTT, `2 MiB/s` cap, and concurrent `64 MiB` download, shell echo stays at `p50 / p95 / p99 = 90.5 / 108.3 / 109.7 ms`. Reproduce locally with `python3 scripts/test-terminal-performance.py`.
