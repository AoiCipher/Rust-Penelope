# Penelope (Rust port)

A Rust port of [Penelope](https://github.com/brightio/penelope), the shell handler
for penetration testers and CTF players. It listens for reverse shells, connects
to bind shells, upgrades Unix-like shells to PTY through an embedded Python
agent, relays the terminal, logs sessions, transfers files, serves files over
HTTP, exposes sessions to MCP clients, and ships the same helper modules as the
original tool.

Original project: Penelope, Copyright (c) 2021-2026 @brightio
(<https://github.com/brightio/penelope>), licensed under GPL-3.0-or-later.
This Rust port is a derivative work and is licensed under the same terms.

> DISCLAIMER: Penelope is intended for authorized security testing, research
> and educational purposes only. Do not use it against systems without
> explicit permission.

The original Python project is kept untouched in `penelope/` as a read-only
reference. The source reference for this port is `penelope/penelope.py` at git
HEAD (version 0.21.13); the working tree copy of `penelope/` does not contain
`penelope.py`, so it was read from `git show HEAD:penelope.py`.

## Install and build

Requirements: Rust 1.85+ (tested with Rust 1.101).

```bash
cargo build --release
# binary: target/release/penelope (target/release/penelope.exe on Windows)
```

Host platforms:

- Linux: supported (primary target).
- macOS: supported by the same `cfg(unix)` backend.
- Windows: supported host build through `cfg(windows)` console APIs.

Windows and Unix targets are both supported as remote shells. Target-side PTY
upgrade runs a Python agent embedded in the Rust binary; targets do not need a
Rust runtime.

## Usage

Reverse listeners (default `0.0.0.0:4444`):

```bash
penelope
penelope -p 5555
penelope -p 4444,5555
penelope -i eth0 -p 5555
penelope -a                    # print payloads when listeners start
```

Bind shells:

```bash
penelope -c target -p 3333
```

Reverse shell through SSH (spawns the system `ssh` binary):

```bash
penelope ssh user@target
penelope -p 5555 ssh user@target
penelope -i eth0 -p 5555 -- ssh -l user -p 2222 target
```

HTTP file server:

```bash
penelope -s file.txt
penelope -s /path/to/dir
penelope -s a.sh b.elf notes.txt
penelope -s . -p 80
penelope -s secret.txt -prefix xk9
penelope -s -u -ud /tmp/loot
```

MCP server (local HTTP, bearer token, persisted in `~/.penelope/mcp.json` with
mode 0600):

```bash
penelope --mcp
penelope --mcp --mcp-host 127.0.0.1 --mcp-port 9000 --mcp-token secret
```

Other modes: `-M` starts in the Main Menu, `-l` lists interfaces, `-v` prints
the version, `-cu` checks the health of all hardcoded module URLs, `--no-disk`
keeps all state in an ephemeral directory (tmpfs on Linux when available),
`-O` enables OSCP-safe mode (disables `meterpreter`, `traitor`, `ngrok`), and
`-N` simulates missing target binaries.

Full option list:

```
-p/--ports, -i/--interface, -c/--connect, -j/--jump, -a/--payloads,
-l/--interfaces, -h/--help, -L/--no-log, -T/--no-timestamps,
-CT/--no-colored-timestamps, -M/--menu, -m/--maintain, -S/--single-session,
-ms/--max-sessions, -C/--no-attach, -U/--no-upgrade, --keep-bracketed-paste,
-H/--keep-history, -O/--oscp-safe, --no-disk, -s/--serve, -prefix/--url-prefix,
-u/--upload, -ud/--upload-dir, --mcp, --mcp-host, --mcp-port, --mcp-token,
-N/--no-bins, -v/--version, -d/--debug, -dd/--dev-mode, -cu/--check-urls
```

## Detach keys and Main Menu

| Session type | Detach key |
|---|---|
| PTY (Python agent) | `F12` (configurable with `options.escape` in `peneloperc`) |
| Readline | `Ctrl-D` |
| Raw | `Ctrl-C` |

The Main Menu supports TAB completion, prefix resolution and short aliases
(for example `i 1` for `interact 1`, `.` for `dir`, `q` for `exit`), `help`,
`help <command>`, `help -a`, `history` (and `!N` recall), `SET`, `reload`,
`DEBUG`, `modules`, `run <module>`, and `exit`/`quit`/`q`/`Ctrl-D`.

Commands: `run`, `upload`, `download`, `open`, `maintain`, `spawn`, `upgrade`,
`exec`, `script`, `portfwd`, `sessions`, `use`, `interact`, `kill`, `dir|.`,
`listeners` (view/add/stop), `payloads`, `connect`, `Interfaces`, `help`,
`modules`, `history`, `cd`, `lcd`, `reset`, `reload`, `SET`, `DEBUG`, `exit`.

## Session logs

- Base directory: `~/.penelope` (or the ephemeral `--no-disk` directory).
- Per-session logs: `~/.penelope/sessions/<host>~<ip>-<system>-<arch>/<timestamp>-<user>.log`.
- Timestamps: `YYYY-MM-DD HH:MM:SS: `, colored magenta unless `-CT`.
- `-T` disables timestamps, `-L` disables session logs.
- Target history is disabled by default (`HISTFILE=/dev/null`); `-H` keeps it.
- Alternate-buffer escape sequences (for example from `nano`) are stripped from
  logs by a streaming sanitizer (`log/sanitize` in `src/log/mod.rs`), fixing the
  upstream known issue. Printable text and line breaks are preserved.

## rc file

`~/.penelope/peneloperc` is created with mode 0600 if missing. The loader
refuses files not owned by the current user/root or group/world writable.
Examples supported by the parser:

```python
options.default_listener_port = 9999
options.ports = 80,443,445,4444
options.interface = 'tun0'
options.upload_random_suffix = True
options.download_folder = '.'
options.escape = {'sequence': b'\x10', 'key': 'Ctrl+P'}
paint._colors['blue'] = 136
```

Python class-based custom `Module` definitions in the rc file are not executed
without an embedded Python runtime; this is a documented parity gap. Use the
Rust `Module` trait and registry to add modules (see `AGENTS.md`).

## Modules

`modules` lists them, `run <module> [args]` runs them against the selected
session. Nothing is bundled; each module downloads the tool from its official
upstream repository at run time on the operator machine and transfers it to the
target. All 49 hardcoded URLs return HTTP 200 as of the last `penelope -cu`
run on this repository.

Included: `upload_privesc_scripts`, `peass_ng`, `lse`,
`linuxexploitsuggester`, `traitor`, `upload_local_exploits`, `upload_potato`,
`upload_credump_scripts`, `upload_ad_scripts`, `ligolo`, `chisel`, `ngrok`,
`uac`, `linux_procmemdump`, `panix`, `meterpreter`, `cleanup`.

Differences from the Python modules:

- `ngrok` and `linux_procmemdump` take their interactive values as module
  arguments (`run ngrok <authtoken> <tcp_port>`,
  `run linux_procmemdump <PID>`) instead of prompting in the middle of the
  event loop.
- `meterpreter` invokes `msfvenom` synchronously when the command is issued.
- Archive-based modules extract the archived files locally and upload each
  extracted file (safe extraction rules apply).

## Library API

Add a dependency on `penelope-core` and use the facade:

```rust
use penelope_core::{Options, Penelope};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = Options::new(false)?;          // false = persistent base dir
    let mut penelope = Penelope::new(options)?;
    penelope.listener("0.0.0.0", Some(4444))?;   // equivalent to Listener()
    // penelope.connect("127.0.0.1", 5555)?;     // equivalent to Connect()
    // penelope.adopt_stream(socket, "ip", 0)?;  // equivalent to Session(sock, ip, port)
    penelope.start()?;                           // blocking Main Menu
    Ok(())
}
```

Runnable examples mirroring `penelope/extras/exploit_examples`:

```bash
cargo run -p penelope-core --example exploit_reverse
cargo run -p penelope-core --example exploit_bind
cargo run -p penelope-core --example exploit_socket_reuse
```

The underlying `App` context is public for embedders that need to drive one
event-loop step at a time (`App::step`), for example in tests. All state lives
in the context struct passed explicitly; the only process-global state is the
terminal restore store needed by the panic hook (`panic = "abort"`).

## Architecture and limits

- One `mio` readiness event loop drives listeners, sessions, HTTP file server
  and MCP HTTP server; no thread per byte pump.
- Blocking work (URL/module downloads, archive packing, script downloads) runs
  on a bounded worker pool (4 workers, queue of 64).
- Bounded buffers: 32 KiB network read buffer, 65,534-byte TLV payload limit,
  32 MiB command capture, 32 MiB per-socket output queue, 10 MiB MCP request
  and output limits, 512 MiB HTTP upload limit, 64 KiB HTTP header limit, 2 MiB
  HTTP response chunk queue, 16 KiB attach replay buffer, 1 MiB boot log buffer,
  and a bounded Windows console input queue.
- Windows hosts use one dedicated console input reader thread because console
  input is not a pollable socket; it posts into a bounded channel and wakes the
  poller through a `mio::Waker`.

## Resource measurements

Measured on this Windows x86_64 machine (Rust 1.101, release profile):

| Metric | Rust port |
|---|---|
| Release binary size (`target/release/penelope.exe`) | 4,255,232 bytes (4.1 MiB) |
| Idle RSS, reverse listener mode (`penelope -p 44455`) | ~6.6 MB working set (private ~1.3 MB) |
| Idle RSS, HTTP file server mode (`penelope -s file -p 48080`) | ~6.8 MB working set (private ~1.6 MB) |

Python baseline: the Python version requires a Unix-like host (it imports
`pwd`, `termios`, `tty`). No Unix host or WSL distribution is available on this
Windows machine, so the side-by-side Python numbers are not recorded here and
must be measured on Linux/macOS (the README will be updated with those numbers
when measured there).

## What is not yet ported or differs

See `PARITY.md` for the complete, itemized checklist. Main gaps in this build:

- Standalone Python fallback download/extract for targets without Python is not
  implemented; if remote Python is unavailable the session falls back to
  Readline mode.
- `portfwd` local port forwarding is not implemented (the command parses and
  reports that forwarding is unavailable).
- Windows target upload/folder transfer is not implemented; Windows downloads
  support a single file through PowerShell.
- `options.upload_random_suffix` is parsed but not applied to uploaded names.
- Auto-maintain respawns on session death is not fully wired (it runs on boot
  and via the `maintain` command).
- Module `on_session_end` hook dispatch is not wired (no built-in module uses
  it). `on_session_start` and `on_first_attach` are dispatched.
- The Python class-based custom modules in `peneloperc` cannot run; Rust
  modules are registered at compile time.
- `DEBUG` opens a fixed state-inspection console instead of a full Python
  interpreter.
- Output is ASCII-only by design: no emoji are emitted anywhere, and the
  `emojis` option is retained only for configuration compatibility.
- `paint._colors` overrides in the rc file are accepted for compatibility but
  the built-in palette is kept.
- The menu uses a non-blocking in-process line editor rather than GNU readline;
  history and TAB completion are supported, remote path completion is minimal.
- RTT/jitter signal sampling is not implemented (the `sessions` table omits the
  signal column).
- The target-side agent remains Python (embedded, compressed and deployed in
  band) so that no Rust runtime is required on targets.
- Python `--no-disk` behavior on macOS/Windows is approximated with a temp dir
  (not true RAM), with the same warning.

Not implemented future work (extension points documented in `AGENTS.md`):
encryption, remote port forwarding, socks/http proxy, team server, HTTPS/DNS
agents.

## Security considerations

- **Terminal escape sequences:** Penelope forwards terminal output from remote
  systems directly to your terminal emulator. Malicious remote processes may
  use terminal escape sequences to manipulate the screen, create misleading
  links, or interact with features such as the clipboard. This is inherent to
  any tool that relays a remote shell to your local terminal. Use a terminal
  with appropriate security settings.
- **Session logs:** logs may contain credentials, tokens and sensitive output.
  Store them securely and use `-L` when logging is not required.
- **Unencrypted connections:** reverse and bind shell connections are not
  encrypted.
- **MCP server:** grants full control over active sessions to any client with
  the bearer token. It binds to `127.0.0.1` by default, compares tokens in
  constant time, restricts localhost Origin headers, and stores the config with
  mode 0600 on Unix.
- **File server:** upload filenames are reduced to a basename (no traversal),
  and served paths are canonicalized inside the served item.

## Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Local verification performed on Windows: 105 unit tests, 4 integration tests
(listener relay/logging/kill, bind shell boot, HTTP file server GET/PUT/POST
and traversal checks, MCP auth/initialize/tools/list/GET-405), clippy with
`-D warnings`, formatting, release build, manual HTTP server and MCP checks with
`curl`, and `penelope -cu` (49/49 URLs HTTP 200). Linux/macOS checks run through
the CI matrix in `.github/workflows/ci.yml`; Unix-only terminal/PTY manual
checks require a Linux/macOS host.

## License

GPL-3.0-or-later. See `LICENSE`. Penelope is developed by brightio; this Rust
port keeps the attribution and license terms.
