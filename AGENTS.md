# AGENTS.md - Penelope Rust Port

This file explains the architecture, conventions and extension points for
contributors and coding agents working on this repository. The original Python
project is kept read-only in `penelope/`; `PARITY.md` tracks feature parity and
`README.md` documents user-facing behavior.

## Purpose

Provide a faithful Rust implementation of Penelope 0.21.13: reverse listeners,
bind shells, jump endpoints, SSH reverse shell mode, automatic PTY upgrade
through an embedded Python target agent, terminal relay with resize and detach
keys, session logs, file transfers, payload generation, HTTP file server,
helper modules, MCP server, rc configuration and the interactive Main Menu,
with the same CLI flags and defaults as the Python version.

The host is Rust on Linux, macOS and Windows (cfg-gated backends). The
target-side PTY agent is Python source embedded in the binary because targets
rarely provide a Rust runtime and the agent must deploy in band using only a
shell.

## Workspace layout

- `Cargo.toml` - workspace root, release profile (`opt-level = 3`,
  `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`).
- `crates/penelope-core` - library crate with all logic.
- `crates/penelope-cli` - thin binary crate; binary name `penelope`.
- `crates/penelope-core/examples/` - library usage examples (reverse, bind,
  socket reuse).
- `crates/penelope-core/tests/integration.rs` - integration tests.
- `.github/workflows/ci.yml` - CI matrix (ubuntu-latest, macos-latest,
  windows-latest): fmt check, clippy with `-D warnings`, tests, release build.
- `AGENTS.md`, `PARITY.md`, `README.md`, `LICENSE`.

## Module responsibilities (`crates/penelope-core/src`)

- `lib.rs` - crate exports, `Penelope` facade (listener, connect, adopt stream,
  start).
- `core.rs` - `App` context, poll tokens, event loop (`run`, `step`), menu
  input handling, attach/detach, session registry helpers, worker callbacks,
  module hook dispatch.
- `worker.rs` - bounded worker pool (4 workers, queue 64) for blocking work:
  URL/module downloads, archive preparation, script URL downloads, standalone
  data fetching. Results return to the loop as callbacks.
- `cli.rs` - exact CLI parsing using `lexopt`, multi-character single-dash
  option normalization, help text, validation notices.
- `config/` - `Options` defaults and validation rules (maintain, max_sessions,
  compression_level, network_buffer_size, proxy), rc parser (`rc.rs`), Python
  literal subset parser and SET option get/set (`set.rs`).
- `net/` - reverse listeners (`Listener`), bind connect, jump endpoint parsing,
  listener banners, system `ssh` launcher and SSH callback command.
- `session/` - `Session` state machine: probe/determine, boot information
  gather, upgrade trigger, relay, logging hooks, marker exec for plain shells,
  TLV agent jobs, task queue (exec, upload, download, script, spawn, change
  cwd, upgrade, portfwd request), payload buffering, attach replay buffer.
- `pty/` - embedded target Python agent (`agent.rs` + `assets/*.py`), TLV wire
  protocol (`messenger.rs`), standalone Python fallback key mapping.
- `terminal/` - input key decoder (`mod.rs`), non-blocking line editor
  (`menu/lineedit.rs`).
- `menu/` - `MenuState`, prompt, command registry (`registry.rs`), completion
  (`complete.rs`), line editor.
- `command/` - built-in commands grouped by area (`session_ops.rs`,
  `session_mgmt.rs`, `shell_mgmt.rs`, `misc.rs`) and `builtin_registry()`.
- `transfer/` - upload preparation (`upload.rs`), base64/tar extraction
  (`download.rs`), WebClient/URL fetch helpers (`url.rs`), host `open`
  (`open.rs`).
- `payloads/` - payload presets, base64 oneliners, PowerShell UTF-16LE,
  msfvenom raw lines, Metasploit settings.
- `modules/` - `Module` trait, `ModuleRegistry`, lifecycle flags, shared
  helpers, `urls.rs` (verified upstream URL table), one file per module.
- `http_server/` - event-loop HTTP file server (GET/HEAD/PUT/POST multipart,
  prefix, upload dir, path safety, request logging).
- `mcp/` - MCP HTTP server on the same event loop, JSON-RPC 2.0, tool schemas,
  constant-time bearer auth, localhost Origin check, `mcp.json` persistence
  with mode 0600, async tool completion.
- `log/` - host logger, per-session log writer (`SessionLog`) with buffered
  activation, timestamps/colors/input highlighting and the streaming escape
  sequence sanitizer.
- `platform/` - host abstraction: terminal raw mode guard and panic restore,
  terminal size, interfaces parsing (`ip addr`, `ifconfig`, `busybox`,
  Windows `ipconfig`), binary lookup, display/terminal-emulator detection.
- `error.rs`, `util.rs` - error type, ANSI styling, tables, quoting, random,
  timestamps, size formatting.

## Build, test and lint

```bash
cargo fmt --all
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Integration tests do not require a terminal; they drive `App::step` directly.
Unix-only code must stay behind `#[cfg(unix)]` (or `#[cfg(target_os = ...)]`),
and Windows-only code behind `#[cfg(windows)]`, so all three CI matrix targets
compile. CI runs fmt, clippy, tests and a release build on ubuntu-latest,
macos-latest and windows-latest.

## Coding standards

- No emoji anywhere in source, comments, output, docs or commit messages.
  Internal output is ASCII. Match Python text where practical.
- No `unwrap()` / `expect()` outside tests unless the invariant is proven and
  commented. Tests may use them freely.
- Public items have doc comments. Comments explain why, not what.
- No dead code, no commented-out code, no TODO without a concrete description.
- No global mutable state. All runtime state lives in `App` and is passed
  explicitly. Exception: the platform terminal restore store
  (`terminal_state::ORIGINAL` / Windows console modes) is process-global because the
  panic hook must restore the terminal when `panic = "abort"` prevents
  unwinding. It is write-once per session and documented at its definition.
- Keep changes surgical and consistent with existing patterns; run the
  smallest useful test command, and the full matrix checks before finishing.
- Session logs are private by default (base dir `~/.penelope`); MCP config is
  created with owner-only permissions (0600 on Unix).
- All remote-supplied filenames are sanitized to a basename; archive
  extraction rejects absolute paths and parent traversal (`safe_entry_path`,
  `sanitize_relative`, tar `unpack_in`).

## How to add a command

1. Implement a handler `fn(&mut App, &str) -> bool` in one of the
   `command/*.rs` files (return `true` only to stop the menu). Put
   command-specific logic in a helper on `App` or in the relevant subsystem.
2. Register it in `builtin_registry()` in `command/mod.rs` with `CommandSpec`:
   name, optional short alias, group, summary, usage, handler, optional
   completer from `menu/complete.rs`, and extra aliases.
3. No changes to core dispatch are required: `App::execute_line` resolves
   prefix/alias through `CommandRegistry` and calls the handler.
4. Add unit tests for parsing/completion and, if it touches I/O, extend
   `tests/integration.rs`.

## How to add a module

1. Create `crates/penelope-core/src/modules/<name>.rs`.
2. Implement `Module` (`name`, `category`, `description`, `run`; override
   `enabled`/`set_enabled` for OSCP gating or `on_session_start` /
   `on_first_attach` for hooks).
3. Register the module with one line in `register_builtin_modules()` in
   `modules/mod.rs`.
4. Use shared helpers: `upload_url`, `script_url`, `upload_archive` (downloads
   on the worker pool, extracts safely, uploads prepared files), or queue
   `session::Task` values through `App`. If the tool URL is new, add it to
   `modules/urls.rs` and verify it with `penelope -cu`.

## Buffers and resource limits

All buffers fed by remote or network input are bounded:

- network read chunk: `options.network_buffer_size` (default 32 KiB, capped at
  the TLV frame limit);
- TLV frame payload: 65,534 bytes; partial decoder buffer cap 4 frames;
- command capture buffer: 32 MiB (`MAX_CAPTURE`);
- session socket output queue: 32 MiB (`MAX_OUTBUF`);
- attach replay buffer: 16 KiB;
- boot log buffer before activation: 1 MiB;
- MCP request body/output: 10 MiB; MCP connection output queue 4 MiB;
- HTTP request body: 512 MiB; headers 64 KiB; response file chunk 64 KiB;
  HTTP output queue 2 MiB;
- upload preparation batch: 256 MiB; URL download limit: 256 MiB;
- worker pool: 4 workers, queue 64; Windows console input queue 256 chunks;
- line editor history: `options.histlength` (default 2000).

## Dependencies and justification

- `lexopt`: tiny CLI parser; multi-character single-dash options are normalized
  to long names first (argparse-compatible flags without clap's weight).
- `mio`: readiness event loop (epoll/kqueue/IOCP) for TCP listeners/sessions,
  HTTP/MCP servers, waker. Unix stdin is registered via `SourceFd`.
- `nix` (`cfg(unix)`): termios raw mode, ioctl terminal size, poll/read for
  interactive prompts, `SUDO_USER` home lookup.
- `signal-hook` (`cfg(unix)`): async-safe SIGWINCH/SIGINT/SIGTERM/SIGHUP flags.
- `windows-sys` (`cfg(windows)`): console mode, terminal size, std handles.
- `ureq` + rustls (2.12, feature `tls`): HTTPS downloads for modules, URL
  transfers and `--check-urls`; no OpenSSL. A minimal FTP client is hand-rolled.
- `flate2`, `tar`, `zip`: gzip/zlib (agent payload, tar.gz archives), tar
  creation/extraction, zip extraction; safe extraction rules enforced.
- `base64`: oneliners, agent payload, PowerShell UTF-16LE, transfers.
- `serde`, `serde_json`: MCP JSON-RPC, mcp.json persistence.
- `getrandom`: OS CSPRNG for MCP tokens and probe randomization.
- `subtle`: constant-time MCP bearer token comparison.
- `percent-encoding`: HTTP URL path decoding.
- `glob`: local glob expansion for uploads and path completion.
- `socket2`: listener bind with SO_REUSEADDR and non-blocking configuration.
- `regex`: probe/marker/pattern matching and text extraction.
- `time`: local timestamp formatting for logs and names.
- `tempfile` (dev only): tests.

No heavier frameworks (no tokio, no clap, no web framework, no SSH crate; SSH
mode spawns the system `ssh` binary like Python).

## Extension points for future work

Not implemented (listed in PARITY as future work): encryption, remote port
forwarding, socks/http proxy, team server, HTTPS/DNS agents.

- Transport changes belong in `net/` (new listener/connect types) plus a
  `TokenKind` and dispatch arm in `core.rs`; sessions already frame data
  through `Session::process_incoming`, so an encrypted transport can wrap the
  socket read/write there.
- Reverse port forwarding can reuse `AgentJob`/stream multiplexing in
  `session/` and the `forwardings` registry in `core.rs`; the existing
  `portfwd` command parses both arrow directions and rejects reverse with a
  clear message.
- A SOCKS/HTTP proxy can be added as another listener type in `net/` and a
  queue of `Task` values; HTTP dialing already lives in `transfer/url.rs`.
- Team server and DNS/HTTPS agents fit as new modules or new `TokenKind`
  listeners without touching command dispatch.
- Extension seams: `CommandRegistry` (menu commands), `ModuleRegistry`
  (modules/lifecycle hooks), `App::worker` callbacks, and the `Task` queue.

## References

Sources consulted while porting:

- Upstream Penelope repository and source (brightio/penelope), local files
  `penelope/penelope.py` (git HEAD, 0.21.13), `penelope/README.md`,
  `penelope/pyproject.toml`, `penelope/extras/peneloperc`,
  `penelope/extras/exploit_examples/`, `penelope/extras/manual_tty_upgrade.sh`,
  `penelope/.github/`:
  <https://github.com/brightio/penelope>
- GNU GPL-3.0 license text: `penelope/LICENSE` (copied to root `LICENSE`).
- ureq documentation (v3 API reviewed, v2.12.1 API used):
  <https://docs.rs/ureq/3.6.1/ureq/> and crate feature metadata for
  `ureq 2.12.1` (rustls + webpki-roots, no OpenSSL).
- Crate metadata checked with `cargo search`/`cargo info`:
  <https://crates.io/crates/ureq>, <https://crates.io/crates/mio>,
  <https://crates.io/crates/zip>, <https://crates.io/crates/nix>,
  <https://crates.io/crates/windows-sys>.
- Module upstream URLs: mirrored from the Python `URLS` table and verified at
  runtime with `penelope -cu` (49 URLs, all HTTP 200 on the last run). Upstream
  repositories referenced there include peass-ng/PEASS-ng,
  diego-treitos/linux-smart-enumeration, The-Z-Labs/linux-exploit-suggester,
  liamg/traitor, stealthcopter/deepce, DominicBreuker/pspy, PowerShellMafia/
  PowerSploit, itm4n/PrivescCheck, itm4n/FullPowers, itm4n/PrintSpoofer,
  fashionproof/EnableAllTokenPrivs, gentilkiwi/mimikatz, AlessandroZ/LaZagne,
  SnaffCon/Snaffler, djhohnstein/SharpWeb, SpecterOps/SharpHound,
  r3motecontrol/Ghostpack-CompiledBinaries, 61106960/adPEAS, nicocha30/
  ligolo-ng, jpillora/chisel, bin.equinox.io (ngrok), tclahr/uac, Aegrah/PANIX,
  V4bel/dirtyfrag, AlexisAhmed/CVE-2022-0847-DirtyPipe-Exploits,
  BeichenDream/GodPotato, tylerdotrar/SigmaPotato, astral-sh/
  python-build-standalone, antonioCoco/ConPtyShell, andrew-d/static-binaries.
- MCP protocol behavior mirrored from the Python `MCPServer` implementation
  (protocol versions 2025-06-18, 2025-03-26, 2024-11-05; JSON-RPC 2.0;
  tools/list, tools/call, notifications).
