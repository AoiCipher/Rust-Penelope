//! Application context, event loop and cross-module coordination.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use mio::net::TcpStream;
use mio::{Events, Interest, Poll, Token, Waker};

use crate::config::Options;
use crate::error::{Error, Result};
use crate::http_server::{HttpConnection, HttpServer};
use crate::log::Logger;
use crate::mcp::{McpConnection, McpPending, McpServer};
use crate::menu::lineedit::{LineAction, LineEditor};
use crate::menu::registry::{CommandRegistry, Resolution};
use crate::menu::MenuState;
use crate::modules::{register_builtin_modules, ModuleRegistry};
use crate::net::Listener;
use crate::platform::{Interfaces, TerminalGuard};
use crate::session::{self, Session, SessionType, Task};
use crate::terminal::{Key, KeyDecoder};
use crate::util::{color, paint};
use crate::worker::{LoopCallback, WorkerPool};

/// Maximum number of input bytes processed per event-loop turn on Windows.
const WIN_INPUT_QUEUE: usize = 256;

/// What a poll token refers to.
#[derive(Debug, Clone)]
pub enum TokenKind {
    /// Worker pool / Windows input waker.
    Waker,
    /// Unix stdin terminal input.
    TerminalInput,
    /// Reverse shell listener.
    Listener(u32),
    /// Session socket.
    Session(u32),
    /// HTTP file server listener.
    HttpListener(u32),
    /// HTTP file server connection.
    HttpConn(u64),
    /// MCP HTTP listener.
    McpListener,
    /// MCP HTTP connection.
    McpConn(u64),
}

/// Terminal input state.
pub struct TerminalState {
    /// Raw mode guard.
    pub guard: Option<TerminalGuard>,
    /// True when raw mode is active.
    pub raw: bool,
    /// Key decoder used for menu/readline input.
    pub decoder: KeyDecoder,
    /// Escape-sequence matching buffer for PTY detach keys.
    pub escape_buf: Vec<u8>,
    /// Streaming bracketed-paste stripping state for raw sessions.
    pub paste_state: Vec<u8>,
    #[cfg(windows)]
    win_rx: Option<std::sync::mpsc::Receiver<Vec<u8>>>,
}

/// Port forwarding descriptor (local endpoint through a session).
#[derive(Debug, Clone)]
pub struct PortForward {
    /// Forwarding id.
    pub id: u32,
    /// Session used for the tunnel.
    pub session_id: u32,
    /// Local listen host.
    pub lhost: String,
    /// Local listen port.
    pub lport: u16,
    /// Remote host resolved by the target.
    pub rhost: String,
    /// Remote port.
    pub rport: u16,
}

/// Signal flags (Unix) used by the event loop.
struct SignalState {
    winch: Arc<AtomicBool>,
    interrupt: Arc<AtomicBool>,
    terminate: Arc<AtomicBool>,
}

/// The central application context. All state is owned here and passed
/// explicitly; there is no global mutable state outside the terminal restore
/// safety store.
pub struct App {
    /// Runtime options.
    pub options: Options,
    /// Host logger.
    pub logger: Logger,
    /// Poll instance.
    pub poll: Poll,
    /// Event buffer.
    pub events: Events,
    /// Waker used by workers and Windows input.
    pub waker: Arc<Waker>,
    /// Token table.
    pub tokens: HashMap<usize, TokenKind>,
    next_token: usize,
    /// Bounded worker pool.
    pub worker: WorkerPool,
    /// Reverse listeners by id.
    pub listeners: HashMap<u32, Listener>,
    /// Active sessions by id.
    pub sessions: HashMap<u32, Session>,
    /// Next listener id.
    pub next_listener_id: u32,
    /// Next session id.
    pub next_session_id: u32,
    /// File servers by id.
    pub fileservers: HashMap<u32, HttpServer>,
    /// File server connections by id.
    pub http_conns: HashMap<u64, HttpConnection>,
    /// Next file server id.
    pub next_fileserver_id: u32,
    /// MCP server, if enabled.
    pub mcp: Option<McpServer>,
    /// MCP connections by id.
    pub mcp_conns: HashMap<u64, McpConnection>,
    /// Local port forward descriptors.
    pub forwardings: HashMap<u32, PortForward>,
    /// Next forwarding id.
    pub next_forward_id: u32,
    /// Currently attached session.
    pub attached: Option<u32>,
    /// Menu state.
    pub menu: MenuState,
    /// Terminal state.
    pub terminal: TerminalState,
    /// Command registry (extensible).
    pub registry: CommandRegistry,
    /// Module registry (extensible).
    pub modules: ModuleRegistry,
    /// Cached network interfaces.
    pub interfaces_cache: Option<Interfaces>,
    /// Main loop running flag.
    pub running: bool,
    /// Whether the host terminal is interactive.
    pub interactive: bool,
    /// Connection id counter.
    pub next_conn_id: u64,
    /// Scripted input queue for tests/non-interactive runs.
    pub scripted_input: VecDeque<u8>,
    /// Signal flags (Unix registers handlers).
    signals: SignalState,
}

impl App {
    /// Create the application context and prepare terminal/poll/worker state.
    pub fn new(options: Options) -> Result<Self> {
        let poll = Poll::new().map_err(|e| Error::Other(format!("poll create failed: {e}")))?;
        let events = Events::with_capacity(1024);
        let waker = Arc::new(
            Waker::new(poll.registry(), Token(0))
                .map_err(|e| Error::Other(format!("waker failed: {e}")))?,
        );
        let mut tokens = HashMap::new();
        tokens.insert(0usize, TokenKind::Waker);
        let logger = Logger::new(&options);
        let registry = crate::command::builtin_registry();
        let mut modules = ModuleRegistry::new();
        register_builtin_modules(&mut modules);
        if options.oscp_safe {
            crate::modules::apply_oscp_safe(&mut modules);
        }
        let menu = MenuState::new(&options);
        let interactive = crate::platform::is_stdin_tty();
        let worker = WorkerPool::new(4, Arc::clone(&waker));
        let signals = SignalState {
            winch: Arc::new(AtomicBool::new(false)),
            interrupt: Arc::new(AtomicBool::new(false)),
            terminate: Arc::new(AtomicBool::new(false)),
        };
        let mut terminal = TerminalState {
            guard: None,
            raw: false,
            decoder: KeyDecoder::new(),
            escape_buf: Vec::new(),
            paste_state: Vec::new(),
            #[cfg(windows)]
            win_rx: None,
        };
        if interactive {
            match TerminalGuard::enter_raw() {
                Ok(guard) => {
                    terminal.guard = Some(guard);
                    terminal.raw = true;
                }
                Err(e) => {
                    logger.debug(&format!("cannot enter raw mode: {e}"));
                }
            }
            #[cfg(unix)]
            {
                use std::os::fd::AsRawFd;
                let fd = std::io::stdin().as_raw_fd();
                let flags = unsafe { nix::libc::fcntl(fd, nix::libc::F_GETFL) };
                if flags >= 0 {
                    unsafe {
                        nix::libc::fcntl(fd, nix::libc::F_SETFL, flags | nix::libc::O_NONBLOCK);
                    }
                }
            }
        }
        let mut app = App {
            options,
            logger,
            poll,
            events,
            waker,
            tokens,
            next_token: 1,
            worker,
            listeners: HashMap::new(),
            sessions: HashMap::new(),
            next_listener_id: 1,
            next_session_id: 1,
            fileservers: HashMap::new(),
            http_conns: HashMap::new(),
            next_fileserver_id: 1,
            mcp: None,
            mcp_conns: HashMap::new(),
            forwardings: HashMap::new(),
            next_forward_id: 1,
            attached: None,
            menu,
            terminal,
            registry,
            modules,
            interfaces_cache: None,
            running: false,
            interactive,
            next_conn_id: 1,
            scripted_input: VecDeque::new(),
            signals,
        };
        if app.interactive {
            app.register_terminal_input();
            app.register_signals();
        }
        app.options.apply_proxy();
        if app.options.dev_mode {
            app.logger.critical("(!) THIS IS DEVELOPER MODE (!)");
        }
        Ok(app)
    }

    /// Allocate a poll token for a new readiness source.
    pub fn alloc_token(&mut self, kind: TokenKind) -> Token {
        let index = self.next_token;
        self.next_token += 1;
        self.tokens.insert(index, kind);
        Token(index)
    }

    /// Register terminal input and signal flags.
    fn register_terminal_input(&mut self) {
        #[cfg(unix)]
        {
            use mio::unix::SourceFd;
            let token = self.alloc_token(TokenKind::TerminalInput);
            let _ = self
                .poll
                .registry()
                .register(&mut SourceFd(&0), token, Interest::READABLE);
        }
        #[cfg(windows)]
        {
            use std::io::Read;
            use std::sync::mpsc::sync_channel;
            let (tx, rx) = sync_channel::<Vec<u8>>(WIN_INPUT_QUEUE);
            let waker = Arc::clone(&self.waker);
            let _ = std::thread::Builder::new()
                .name("penelope-console-input".to_string())
                .spawn(move || {
                    let mut stdin = std::io::stdin();
                    let mut buf = [0u8; 1024];
                    loop {
                        match stdin.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if tx.send(buf[..n].to_vec()).is_err() {
                                    break;
                                }
                                let _ = waker.wake();
                            }
                        }
                    }
                });
            self.terminal.win_rx = Some(rx);
        }
    }

    #[cfg(unix)]
    fn register_signals(&mut self) {
        use signal_hook::flag;
        let _ = flag::register(
            signal_hook::consts::SIGWINCH,
            Arc::clone(&self.signals.winch),
        );
        let _ = flag::register(
            signal_hook::consts::SIGINT,
            Arc::clone(&self.signals.interrupt),
        );
        for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
            let _ = flag::register(sig, Arc::clone(&self.signals.terminate));
        }
    }

    #[cfg(not(unix))]
    fn register_signals(&mut self) {}

    /// Leave interactive mode (restore terminal, stop reading menu input).
    pub fn set_noninteractive(&mut self) {
        if let Some(mut guard) = self.terminal.guard.take() {
            guard.restore();
        }
        self.terminal.raw = false;
        self.interactive = false;
    }

    /// Network interfaces (cached).
    pub fn interfaces(&mut self) -> Interfaces {
        if self.interfaces_cache.is_none() {
            self.interfaces_cache = Some(Interfaces::discover());
        }
        self.interfaces_cache.clone().unwrap_or_default()
    }

    // ---------------------------------------------------------------------
    // Listeners and sessions
    // ---------------------------------------------------------------------

    /// Add a reverse shell listener. Returns the listener id.
    pub fn add_listener(
        &mut self,
        host: &str,
        port: Option<u16>,
        jump: Vec<String>,
    ) -> Result<u32> {
        let ifaces = self.interfaces();
        let translated = ifaces.translate(if host.is_empty() { "0.0.0.0" } else { host });
        let port = port
            .filter(|p| *p != 0)
            .unwrap_or(self.options.default_listener_port);
        let id = self.next_listener_id;
        self.next_listener_id += 1;
        let token = self.alloc_token(TokenKind::Listener(id));
        let mut listener = Listener::bind(id, token, &translated, port, jump)?;
        if let Ok(addr) = listener.socket.local_addr() {
            listener.port = addr.port();
        }
        self.poll
            .registry()
            .register(&mut listener.socket, token, Interest::READABLE)
            .map_err(|e| Error::Net(format!("poll register failed: {e}")))?;
        self.logger
            .info(&crate::net::listener_banner(&listener, &ifaces));
        if self.options.payloads {
            let text = listener.payloads(None, crate::payloads::TargetOs::Both, &ifaces);
            print!("{}", text);
            let _ = std::io::stdout().flush();
        }
        self.listeners.insert(id, listener);
        Ok(id)
    }

    /// Stop (remove) a listener by id.
    pub fn stop_listener(&mut self, id: u32) {
        if let Some(listener) = self.listeners.remove(&id) {
            self.logger.warn(&format!(
                "Stopping TCPListener({}:{})",
                listener.host, listener.port
            ));
        }
    }

    /// Handle a ready listener: accept pending connections.
    fn accept_on_listener(&mut self, listener_id: u32) {
        let mut accepted = Vec::new();
        if let Some(listener) = self.listeners.get_mut(&listener_id) {
            loop {
                match listener.socket.accept() {
                    Ok((stream, peer)) => accepted.push((stream, peer, listener.port)),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
        }
        for (stream, peer, listener_port) in accepted {
            if self.options.max_sessions <= 0
                || self
                    .sessions
                    .values()
                    .filter(|s| s.peer_ip == peer.ip().to_string())
                    .count()
                    >= self.options.max_sessions as usize
            {
                self.logger.debug(&format!(
                    "Rejected {}: max sessions per host ({}) reached",
                    peer.ip(),
                    self.options.max_sessions
                ));
                continue;
            }
            let local = stream.local_addr().ok();
            if let Err(e) = self.spawn_session(
                stream,
                peer,
                local,
                Some(listener_id),
                "reverse",
                Some(listener_port),
            ) {
                self.logger.error(&format!("session setup failed: {e}"));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_session(
        &mut self,
        mut stream: TcpStream,
        peer: SocketAddr,
        local: Option<SocketAddr>,
        listener_id: Option<u32>,
        source: &'static str,
        listener_port: Option<u16>,
    ) -> Result<u32> {
        let _ = stream.set_nodelay(true);
        let id = self.next_session_id;
        self.next_session_id += 1;
        let token = self.alloc_token(TokenKind::Session(id));
        self.poll
            .registry()
            .register(&mut stream, token, Interest::READABLE)
            .map_err(|e| Error::Net(format!("session register failed: {e}")))?;
        let local_host = local
            .map(|a| a.ip().to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string());
        let local_port = local.map(|a| a.port()).or(listener_port).unwrap_or(0);
        let mut session = Session::new(
            id,
            token,
            stream,
            peer.ip().to_string(),
            peer.port(),
            local_host,
            local_port,
            listener_id,
            source,
            &self.options,
        );
        session.begin(self);
        self.sessions.insert(id, session);
        Ok(id)
    }

    /// Connect out to a bind shell on `host:port`.
    pub fn connect_bind_shell(&mut self, host: &str, port: Option<u16>) -> Result<u32> {
        let port = port
            .filter(|p| *p != 0)
            .unwrap_or(self.options.default_bindshell_port);
        let stream = crate::net::connect_bind(host, port, Duration::from_secs(8))?;
        let peer = match stream.peer_addr() {
            Ok(addr) => addr,
            Err(_) => crate::net::resolve_addr(host, port)?,
        };
        let local = stream.local_addr().ok();
        self.logger
            .info(&format!("Connecting to bind shell on {}:{}", host, port));
        self.spawn_session(stream, peer, local, None, "bind", None)
    }

    /// Adopt an already connected standard library stream (library API).
    pub fn adopt_stream(
        &mut self,
        stream: std::net::TcpStream,
        peer_ip: &str,
        peer_port: u16,
    ) -> Result<u32> {
        stream.set_nonblocking(true)?;
        let peer = SocketAddr::new(
            peer_ip
                .parse::<std::net::IpAddr>()
                .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
            peer_port,
        );
        let local = stream.local_addr().ok();
        let mio_stream = TcpStream::from_std(stream);
        self.spawn_session(mio_stream, peer, local, None, "bind", None)
    }

    /// Called by a session when its boot sequence finishes.
    pub fn on_session_ready(&mut self, id: u32) {
        let Some(snapshot) = self.sessions.get(&id) else {
            return;
        };
        let source = snapshot.source;
        let listener_id = snapshot.listener_id;
        let host_name = snapshot.name.clone();
        let session_type = snapshot.session_type;
        if self.options.single_session {
            if let Some(lid) = listener_id {
                self.stop_listener(lid);
            }
        }
        self.run_module_hook(true, false, id);
        // Maintain: spawn additional shells if below the configured count.
        if self.options.maintain > 1 {
            let count = self
                .sessions
                .values()
                .filter(|s| s.name == host_name)
                .count() as i64;
            if count < self.options.maintain {
                if let Some(session) = self.sessions.get_mut(&id) {
                    session.push_spawn(None, None);
                }
            }
        }

        let _ = (source, session_type);
        if self.attached.is_none() && !self.options.no_attach {
            if self.options.maintain > 1 {
                let count = self
                    .sessions
                    .values()
                    .filter(|s| s.name == host_name)
                    .count() as i64;
                if count >= self.options.maintain {
                    self.attach_session(id);
                }
            } else {
                self.attach_session(id);
            }
        }
        if self.interactive && self.attached.is_none() {
            self.menu.update_prompt();
            self.redraw_prompt();
        }
    }

    /// Run lifecycle module hooks (on_session_start / on_first_attach).
    pub fn run_module_hook(&mut self, on_start: bool, on_first_attach: bool, session_id: u32) {
        let modules = std::mem::take(&mut self.modules);
        let names: Vec<String> = modules
            .all()
            .iter()
            .filter(|m| {
                m.enabled()
                    && ((on_start && m.on_session_start())
                        || (on_first_attach && m.on_first_attach()))
            })
            .map(|m| m.name().to_string())
            .collect();
        for name in names {
            if let Some(module) = modules.get(&name) {
                if let Err(e) = module.run(self, session_id, "") {
                    self.logger.error(&format!("module hook failed: {e}"));
                }
            }
        }
        self.modules = modules;
    }

    /// Attach the terminal to a session.
    pub fn attach_session(&mut self, id: u32) -> bool {
        if self.attached.is_some() {
            return false;
        }
        let Some(session) = self.sessions.get(&id) else {
            return false;
        };
        let session_type = session.session_type;
        let escape_key = if session_type == SessionType::Pty {
            self.options.escape.key.clone()
        } else if session_type == SessionType::Readline {
            "Ctrl-D".to_string()
        } else {
            "Ctrl-C".to_string()
        };
        let log_path = session.log.path().map(|p| p.display().to_string());
        let last_lines: Vec<u8> = session.last_lines.iter().copied().collect();
        self.menu.editor.clear_line();
        self.logger.info(&format!(
            "Interacting with session [{}] - {} - Menu key {} <==",
            id,
            paint(session_type.as_str(), color::CYAN),
            paint(&escape_key, color::MAGENTA)
        ));
        if let Some(path) = log_path {
            self.logger.info(&format!("Session log: {}", path));
        }
        let run_first = self
            .sessions
            .get(&id)
            .map(|s| !s.first_attach_done)
            .unwrap_or(false);
        if run_first {
            if let Some(session) = self.sessions.get_mut(&id) {
                session.first_attach_done = true;
            }
            self.run_module_hook(false, true, id);
        }
        self.attached = Some(id);
        self.menu.set_selected(None);
        self.terminal.escape_buf.clear();
        self.terminal.paste_state.clear();
        self.terminal.decoder.reset();
        self.write_attached_raw(&last_lines);
        if session_type == SessionType::Pty {
            if let Some(session) = self.sessions.get_mut(&id) {
                session.on_host_resize();
            }
        }
        true
    }

    /// Detach the terminal from the currently attached session.
    pub fn detach_session(&mut self) {
        let Some(id) = self.attached.take() else {
            return;
        };
        self.terminal.escape_buf.clear();
        self.terminal.paste_state.clear();
        self.terminal.decoder.reset();
        let _ = std::io::stdout().write_all(b"\r\n");
        let _ = std::io::stdout().flush();
        if self.sessions.contains_key(&id) {
            self.logger.warn("Session detached");
            self.menu.set_selected(Some(id));
        } else if self.options.single_session && self.sessions.is_empty() {
            self.logger
                .info("Penelope exited due to Single Session mode");
            self.request_stop();
            return;
        } else {
            self.menu.set_selected(None);
        }
        self.menu.update_prompt();
        self.redraw_prompt();
    }

    /// Write raw bytes to stdout when attached.
    pub fn write_attached_raw(&mut self, data: &[u8]) {
        let mut out = std::io::stdout();
        let _ = out.write_all(data);
        let _ = out.flush();
    }

    /// Print the menu prompt (unless attached).
    pub fn redraw_prompt(&mut self) {
        if self.attached.is_some() || !self.interactive {
            return;
        }
        self.menu.editor.redraw();
    }

    /// Take a session out of the map for processing.
    fn take_session(&mut self, id: u32) -> Option<Session> {
        self.sessions.remove(&id)
    }

    /// Put a session back or finalize it when closed.
    fn put_session(&mut self, id: u32, mut session: Session) {
        if session.closed {
            session.shutdown();
            let _ = self.poll.registry().deregister(&mut session.socket);
            self.on_session_closed(id, session);
        } else {
            let _ = self.tokens.get(&session.token.0).cloned();
            // Ensure readable interest plus writable interest when needed.
            let wants_write = !session.outbuf.is_empty();
            if wants_write != session.write_interest {
                let interest = if wants_write {
                    Interest::READABLE | Interest::WRITABLE
                } else {
                    Interest::READABLE
                };
                if self
                    .poll
                    .registry()
                    .reregister(&mut session.socket, session.token, interest)
                    .is_ok()
                {
                    session.write_interest = wants_write;
                }
            }
            self.sessions.insert(id, session);
        }
    }

    fn on_session_closed(&mut self, id: u32, _session: Session) {
        if self.attached == Some(id) {
            self.attached = None;
            let _ = std::io::stdout().write_all(b"\r\n");
            self.logger.warn("Session detached (connection closed)");
            self.menu.set_selected(None);
            self.menu.update_prompt();
        }
        self.logger.warn(&format!("Session {} closed", id));
        if self.menu.selected == Some(id) {
            self.menu.set_selected(None);
        }
        if self.options.single_session && self.sessions.is_empty() {
            self.logger
                .info("Penelope exited due to Single Session mode");
            self.request_stop();
        }
    }

    /// Advance session timers and tasks.
    fn tick_sessions(&mut self) {
        let ids: Vec<u32> = self.sessions.keys().copied().collect();
        for id in ids {
            if let Some(mut session) = self.take_session(id) {
                session.tick(self);
                self.put_session(id, session);
            }
        }
    }

    // ---------------------------------------------------------------------
    // Terminal input
    // ---------------------------------------------------------------------

    /// Feed terminal bytes into the menu or attached session.
    pub fn feed_terminal_input(&mut self, bytes: &[u8]) {
        if let Some(id) = self.attached {
            self.handle_attached_input(id, bytes);
        } else {
            self.handle_menu_input(bytes);
        }
    }

    fn handle_menu_input(&mut self, bytes: &[u8]) {
        let keys = self.terminal.decoder.feed(bytes);
        if keys.is_empty() {
            return;
        }
        let mut editor = std::mem::take(&mut self.menu.editor);
        let mut action = LineAction::Continue;
        for key in keys {
            let mut completer = |text: &str| crate::menu::complete::complete_line(self, text);
            action = editor.handle_key(key, &mut completer);
            if action != LineAction::Continue {
                break;
            }
        }
        self.menu.editor = editor;
        match action {
            LineAction::Continue => {}
            LineAction::Submit(line) => {
                self.menu.editor.push_history(&line);
                self.menu.save_history();
                self.execute_line(&line);
                self.menu.update_prompt();
                self.redraw_prompt();
            }
            LineAction::Interrupt => {
                let _ = write!(std::io::stdout(), "^C\r\n");
                let _ = std::io::stdout().flush();
                self.redraw_prompt();
            }
            LineAction::Eof => {
                self.execute_line("EOF");
                self.menu.update_prompt();
                self.redraw_prompt();
            }
        }
    }

    fn handle_attached_input(&mut self, id: u32, bytes: &[u8]) {
        let Some(session) = self.sessions.get(&id) else {
            self.attached = None;
            return;
        };
        let session_type = session.session_type;
        match session_type {
            SessionType::Readline => {
                let keys = self.terminal.decoder.feed(bytes);
                for key in keys {
                    match key {
                        Key::CtrlD => {
                            self.detach_session();
                            return;
                        }
                        Key::CtrlC => {
                            self.with_session(id, |app, session| {
                                session.send_terminal_input(app, b"\x03", true);
                            });
                            let _ = std::io::stdout().write_all(b"^C\r\n");
                            return;
                        }
                        _ => {}
                    }
                }
                let mut editor = LineEditor::new();
                let text = String::from_utf8_lossy(bytes).into_owned();
                // Simple line send for Readline sessions: the terminal is in
                // raw mode so we decode keys ourselves.
                let _ = &mut editor;
                self.readline_key_dispatch(id, &text);
            }
            SessionType::Pty | SessionType::Raw => {
                let escape = self.options.escape.sequence.clone();
                self.terminal.escape_buf.extend_from_slice(bytes);
                // Match the detach sequence only when the buffer is exactly (or
                // ends with) the configured escape sequence.
                if !escape.is_empty() && self.terminal.escape_buf == escape {
                    self.terminal.escape_buf.clear();
                    self.detach_session();
                    return;
                }
                if !escape.is_empty()
                    && self.terminal.escape_buf.len() < escape.len()
                    && escape.starts_with(&self.terminal.escape_buf)
                {
                    return;
                }
                let data = std::mem::take(&mut self.terminal.escape_buf);
                if session_type == SessionType::Raw {
                    if data.contains(&0x03) {
                        self.detach_session();
                        return;
                    }
                    let filtered = if self.options.keep_bracketed_paste {
                        data
                    } else {
                        self.strip_bracketed_paste(&data)
                    };
                    if filtered.is_empty() {
                        return;
                    }
                    self.with_session(id, |app, session| {
                        session.send_terminal_input(app, &filtered, true);
                    });
                } else {
                    self.with_session(id, |app, session| {
                        session.send_terminal_input(app, &data, false);
                    });
                }
            }
        }
    }

    fn readline_key_dispatch(&mut self, id: u32, text: &str) {
        // Best effort: treat bytes as a line when Enter is present.
        if let Some((line, _)) = text.split_once(['\r', '\n']) {
            if let Some(session) = self.sessions.get_mut(&id) {
                session.send_line(line);
            }
            let _ = write!(std::io::stdout(), "{line}\r\n");
            let _ = std::io::stdout().flush();
        } else if !text.is_empty() {
            let bytes = text.as_bytes().to_vec();
            self.with_session(id, |app, session| {
                session.send_terminal_input(app, &bytes, true);
            });
        }
    }

    fn strip_bracketed_paste(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        let mut combined = std::mem::take(&mut self.terminal.paste_state);
        combined.extend_from_slice(data);
        let mut index = 0usize;
        while index < combined.len() {
            if combined[index..].starts_with(b"\x1b[200~")
                || combined[index..].starts_with(b"\x1b[201~")
            {
                index += 6;
            } else {
                out.push(combined[index]);
                index += 1;
            }
        }
        let keep_from = out.len().saturating_sub(5);
        let tail = out[keep_from..].to_vec();
        if tail.len() == 5 && (b"\x1b[200~".starts_with(&tail) || b"\x1b[201~".starts_with(&tail)) {
            self.terminal.paste_state = tail;
            out.truncate(keep_from);
        }
        out
    }

    // ---------------------------------------------------------------------
    // Menu execution
    // ---------------------------------------------------------------------

    /// Execute one menu line (also used by tests and library callers).
    pub fn execute_line(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(rest) = trimmed.strip_prefix('!') {
            let recalled = rest
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|n| self.menu.editor.history().get(n.saturating_sub(1)).cloned());
            match recalled {
                Some(cmd) => {
                    let cmd_clone = cmd.clone();
                    self.execute_line(&cmd_clone);
                }
                None => self.logger.cmdlog_error("Invalid command number"),
            }
            return;
        }
        let (word, args) = match trimmed.split_once(' ') {
            Some((w, a)) => (w, a.trim()),
            None => (trimmed, ""),
        };
        let resolved = self.registry.resolve(word);
        let name = match resolved {
            Resolution::Found(name) => name,
            Resolution::NotFound => {
                if word == "EOF" {
                    name_for_eof(self, args);
                    return;
                }
                self.logger.cmdlog_warning(&format!(
                    "No such command: '{}'. Issue 'help' for all available commands",
                    trimmed
                ));
                return;
            }
            Resolution::Ambiguous(matches) => {
                self.logger.cmdlog_warning(&format!(
                    "Ambiguous command. Can mean any of: {:?}",
                    matches
                ));
                return;
            }
        };
        let Some(spec) = self.registry.find(name) else {
            return;
        };
        let handler = spec.handler;
        self.menu.lastcmd = trimmed.to_string();
        let stop = handler(self, args);
        if stop || self.menu.stop {
            self.request_stop();
        }
    }

    /// Request a clean shutdown.
    pub fn request_stop(&mut self) {
        self.menu.stop = true;
        self.running = false;
    }

    /// Kill everything and clean up (mirrors Core.stop()).
    pub fn shutdown(&mut self) {
        self.options.maintain = 0;
        if !self.sessions.is_empty() {
            self.logger.warn("Killing sessions...");
            let ids: Vec<u32> = self.sessions.keys().copied().collect();
            for id in ids {
                if let Some(mut session) = self.sessions.remove(&id) {
                    session.shutdown();
                }
            }
        }
        let listener_ids: Vec<u32> = self.listeners.keys().copied().collect();
        for id in listener_ids {
            if let Some(listener) = self.listeners.remove(&id) {
                drop(listener);
                self.logger.warn(&format!("Stopping listener {}", id));
            }
        }
        let server_ids: Vec<u32> = self.fileservers.keys().copied().collect();
        for id in server_ids {
            if let Some(server) = self.fileservers.remove(&id) {
                self.logger
                    .warn(&format!("Shutting down Fileserver #{}", server.id));
            }
        }
        for (_, conn) in self.http_conns.drain() {
            drop(conn);
        }
        if let Some(mcp) = self.mcp.take() {
            self.logger
                .warn(&format!("Shutting down MCP server on {}", mcp.url()));
        }
        if let Some(mut guard) = self.terminal.guard.take() {
            guard.restore();
        }
        self.terminal.raw = false;
        self.menu.save_history();
    }

    // ---------------------------------------------------------------------
    // Event loop
    // ---------------------------------------------------------------------

    /// Run the event loop until stopped.
    pub fn run(&mut self) -> Result<()> {
        self.running = true;
        self.menu.active = true;
        if self.interactive && self.attached.is_none() {
            self.redraw_prompt();
        }
        while self.running && !self.menu.stop {
            let timeout = Some(Duration::from_millis(200));
            if let Err(e) = self.poll.poll(&mut self.events, timeout) {
                if e.kind() == std::io::ErrorKind::Interrupted {
                    self.check_signals();
                    continue;
                }
                return Err(Error::Other(format!("poll failed: {e}")));
            }
            let ready: Vec<(Token, bool, bool)> = self
                .events
                .iter()
                .map(|e| (e.token(), e.is_readable(), e.is_writable()))
                .collect();
            for (token, readable, writable) in ready {
                self.dispatch_token(token, readable, writable);
                if !self.running {
                    break;
                }
            }
            self.check_signals();
            self.drain_workers();
            self.drain_windows_input();
            self.tick_sessions();
            if self.running && self.interactive && self.attached.is_none() {
                // Keep signal/worker processing responsive without redrawing.
            }
        }
        Ok(())
    }

    /// Run one non-blocking event-loop iteration (used by tests and embedders).
    pub fn step(&mut self, timeout: Duration) {
        if self.poll.poll(&mut self.events, Some(timeout)).is_err() {
            return;
        }
        let ready: Vec<(Token, bool, bool)> = self
            .events
            .iter()
            .map(|e| (e.token(), e.is_readable(), e.is_writable()))
            .collect();
        for (token, readable, writable) in ready {
            self.dispatch_token(token, readable, writable);
        }
        self.check_signals();
        self.drain_workers();
        self.drain_windows_input();
        self.tick_sessions();
    }

    fn dispatch_token(&mut self, token: Token, readable: bool, writable: bool) {
        let Some(kind) = self.tokens.get(&token.0).cloned() else {
            return;
        };
        match kind {
            TokenKind::Waker => {
                self.drain_workers();
            }
            TokenKind::TerminalInput => self.read_unix_stdin(),
            TokenKind::Listener(id) => {
                if readable {
                    self.accept_on_listener(id);
                }
            }
            TokenKind::Session(id) => self.dispatch_session(id, readable, writable),
            TokenKind::HttpListener(id) => {
                if readable {
                    self.http_accept(id);
                }
            }
            TokenKind::HttpConn(conn_id) => self.http_event(conn_id, readable, writable),
            TokenKind::McpListener => {
                if readable {
                    self.mcp_accept();
                }
            }
            TokenKind::McpConn(conn_id) => self.mcp_event(conn_id, readable, writable),
        }
    }

    fn dispatch_session(&mut self, id: u32, readable: bool, writable: bool) {
        if let Some(mut session) = self.take_session(id) {
            if readable {
                session.on_readable(self);
            }
            if writable && !session.closed {
                session.flush_outbuf();
            }
            self.put_session(id, session);
        }
    }

    fn drain_workers(&mut self) {
        let callbacks: Vec<LoopCallback> = self.worker.drain();
        for callback in callbacks {
            callback(self);
        }
    }

    #[cfg(unix)]
    fn read_unix_stdin(&mut self) {
        let mut buf = [0u8; 8192];
        let mut data = Vec::new();
        loop {
            match nix::unistd::read(0, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    data.extend_from_slice(&buf[..n]);
                    if n < buf.len() {
                        break;
                    }
                }
                Err(nix::errno::Errno::EAGAIN) => break,
                Err(_) => break,
            }
        }
        if !data.is_empty() {
            self.feed_terminal_input(&data);
        }
    }

    #[cfg(not(unix))]
    fn read_unix_stdin(&mut self) {}

    #[cfg(windows)]
    fn drain_windows_input(&mut self) {
        let mut chunks = Vec::new();
        if let Some(rx) = self.terminal.win_rx.as_ref() {
            while let Ok(chunk) = rx.try_recv() {
                chunks.push(chunk);
                if chunks.len() >= WIN_INPUT_QUEUE {
                    break;
                }
            }
        }
        for chunk in chunks {
            self.feed_terminal_input(&chunk);
        }
    }

    #[cfg(not(windows))]
    fn drain_windows_input(&mut self) {}

    fn check_signals(&mut self) {
        if self.signals.terminate.swap(false, Ordering::Relaxed) {
            self.request_stop();
        }
        if self.signals.winch.swap(false, Ordering::Relaxed) {
            if let Some(id) = self.attached {
                if let Some(session) = self.sessions.get_mut(&id) {
                    session.on_host_resize();
                }
            }
        }
        if self.signals.interrupt.swap(false, Ordering::Relaxed) {
            if self.attached.is_some() {
                self.detach_session();
            } else if self.options.serve || !self.interactive {
                self.request_stop();
            } else {
                let _ = write!(std::io::stdout(), "^C\r\n");
                let _ = std::io::stdout().flush();
                self.redraw_prompt();
            }
        }
    }

    // ---------------------------------------------------------------------
    // Helpers used by sessions and modules
    // ---------------------------------------------------------------------

    /// Queue a task on a session (used by worker callbacks).
    pub fn queue_session_task(&mut self, session_id: u32, task: Task) {
        if let Some(session) = self.sessions.get_mut(&session_id) {
            if matches!(task, Task::UploadPrepared { .. }) {
                session.clear_upload_prep();
            }
            session.push_task(task);
        }
    }

    /// Run a closure with a session temporarily taken out of the registry.
    pub fn with_session<F: FnOnce(&mut App, &mut Session)>(&mut self, id: u32, f: F) {
        if let Some(mut session) = self.sessions.remove(&id) {
            f(self, &mut session);
            self.put_session(id, session);
        }
    }

    /// Kill a session by id (menu/MCP helper).
    pub fn kill_session_by_id(&mut self, id: u32) {
        self.kill_session_now(id);
    }

    /// Clear the upload preparation flag after a worker failure.
    pub fn clear_session_upload_prep(&mut self, session_id: u32) {
        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.clear_upload_prep();
        }
    }

    /// Queue an upload on a session.
    pub fn session_push_upload(
        &mut self,
        session_id: u32,
        items: Vec<String>,
        remote: Option<String>,
    ) {
        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.push_upload(items, remote);
        }
    }

    /// Queue an exec-print command on a session.
    pub fn session_push_exec_print(&mut self, session_id: u32, cmd: &str) {
        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.push_exec_print(cmd);
        }
    }

    /// Download a script URL on the worker pool and queue it for execution.
    pub fn session_push_script_url(&mut self, session_id: u32, url: String) {
        let options = self.options.clone();
        let submitted = self.worker.submit(move || {
            let result = crate::transfer::url::fetch_url(&url, &options);
            Box::new(move |app| match result {
                Ok(downloaded) => app.queue_session_task(
                    session_id,
                    Task::Script {
                        content: downloaded.data,
                    },
                ),
                Err(e) => app.logger.error(&format!("script download failed: {e}")),
            })
        });
        if !submitted {
            self.logger
                .error("Worker queue is full; script download rejected");
        }
    }

    /// Download and extract an archive member, then queue an upload.
    pub fn session_upload_archive(
        &mut self,
        session_id: u32,
        url: String,
        member: Option<String>,
        flatten: bool,
        remote: Option<String>,
    ) {
        let options = self.options.clone();
        let submitted = self.worker.submit(move || {
            let prepared = prepare_archive_member(&url, member.as_deref(), flatten, &options);
            Box::new(move |app| match prepared {
                Ok(files) => app.queue_session_task(
                    session_id,
                    Task::UploadPrepared {
                        files,
                        remote_dir: remote,
                        mcp: None,
                    },
                ),
                Err(e) => app.logger.error(&format!("module download failed: {e}")),
            })
        });
        if !submitted {
            self.logger
                .error("Worker queue is full; module download rejected");
        }
    }

    /// Session facts for modules.
    pub fn session_meta(&self, id: u32) -> Option<crate::modules::SessionMeta> {
        let session = self.sessions.get(&id)?;
        Some(crate::modules::SessionMeta {
            os: session.os,
            system: session.system.clone(),
            arch: session.arch.clone(),
            cwd: session.cwd_cache.clone().unwrap_or_else(|| ".".to_string()),
            uploaded_paths: session.uploaded_paths.clone(),
        })
    }

    /// Local address of the session socket.
    pub fn session_local_host(&self, id: u32) -> Option<String> {
        self.sessions.get(&id).map(|s| s.local_host.clone())
    }

    /// Whether the session is a PowerShell subtype.
    pub fn session_is_psh(&self, id: u32) -> bool {
        self.sessions
            .get(&id)
            .map(|s| s.subtype == Some(session::ShellSubtype::Psh))
            .unwrap_or(false)
    }

    /// Clear tracked uploaded paths on a session.
    pub fn session_clear_uploaded_paths(&mut self, id: u32) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.uploaded_paths.clear();
        }
    }

    /// Start a local port forward through a session (not implemented yet).
    pub fn start_portfwd(
        &mut self,
        session_id: u32,
        lhost: &str,
        lport: u16,
        rhost: &str,
        rport: u16,
    ) {
        let _ = (rhost, rport);
        let id = self.next_forward_id;
        self.forwardings.insert(
            id,
            PortForward {
                id,
                session_id,
                lhost: lhost.to_string(),
                lport,
                rhost: String::new(),
                rport: 0,
            },
        );
        self.logger
            .warn("portfwd: tunneling is not available in this build; forwarding request rejected");
        self.forwardings.remove(&id);
    }

    /// Prompt the user on the terminal and read one line (blocking).
    ///
    /// Returns None when not interactive or interrupted. Used for command
    /// confirmations and interactive prompts, matching Python `ask()`.
    pub fn ask(&mut self, prompt: &str) -> Option<String> {
        if !self.interactive {
            return None;
        }
        let _ = write!(std::io::stdout(), "{}", prompt);
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        loop {
            #[cfg(unix)]
            {
                use std::os::fd::AsRawFd;
                let fd = std::io::stdin().as_raw_fd();
                let mut pfd = [nix::poll::PollFd::new(
                    unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) },
                    nix::poll::PollFlags::POLLIN,
                )];
                match nix::poll::poll(&mut pfd, -1) {
                    Ok(_) => {}
                    Err(_) => return None,
                }
                let mut byte = [0u8; 1];
                match nix::unistd::read(fd, &mut byte) {
                    Ok(0) => return None,
                    Ok(_) => {}
                    Err(_) => return None,
                }
                let b = byte[0];
                match b {
                    b'\r' | b'\n' => {
                        let _ = write!(std::io::stdout(), "\r\n");
                        let _ = std::io::stdout().flush();
                        return Some(line);
                    }
                    0x03 => {
                        let _ = write!(std::io::stdout(), "^C\r\n");
                        let _ = std::io::stdout().flush();
                        return None;
                    }
                    0x7f | 0x08 => {
                        if line.pop().is_some() {
                            let _ = write!(std::io::stdout(), "\x08 \x08");
                            let _ = std::io::stdout().flush();
                        }
                    }
                    0x20..=0x7e => {
                        line.push(b as char);
                        let _ = write!(std::io::stdout(), "{}", b as char);
                        let _ = std::io::stdout().flush();
                    }
                    _ => {}
                }
            }
            #[cfg(not(unix))]
            {
                let mut buf = [0u8; 1];
                use std::io::Read;
                match std::io::stdin().read(&mut buf) {
                    Ok(0) | Err(_) => return None,
                    Ok(_) => match buf[0] {
                        b'\r' | b'\n' => {
                            let _ = write!(std::io::stdout(), "\r\n");
                            let _ = std::io::stdout().flush();
                            return Some(line);
                        }
                        0x03 => return None,
                        0x7f | 0x08 => {
                            if line.pop().is_some() {
                                let _ = write!(std::io::stdout(), "\x08 \x08");
                                let _ = std::io::stdout().flush();
                            }
                        }
                        b if b >= 0x20 => {
                            line.push(b as char);
                            let _ = write!(std::io::stdout(), "{}", b as char);
                            let _ = std::io::stdout().flush();
                        }
                        _ => {}
                    },
                }
            }
        }
    }

    /// Complete an MCP exec request.
    pub fn mcp_complete_exec(
        &mut self,
        pending: &McpPending,
        result: std::result::Result<String, String>,
    ) {
        crate::mcp::complete_exec(self, pending, result);
    }

    /// Complete an MCP upload request.
    pub fn mcp_complete_upload(
        &mut self,
        pending: &McpPending,
        result: std::result::Result<Vec<String>, String>,
    ) {
        crate::mcp::complete_upload(self, pending, result);
    }

    /// Complete an MCP download request.
    pub fn mcp_complete_download(
        &mut self,
        pending: &McpPending,
        result: std::result::Result<Vec<String>, String>,
    ) {
        crate::mcp::complete_download(self, pending, result);
    }
}

/// Prepare archive members locally for module uploads.
fn prepare_archive_member(
    url: &str,
    member: Option<&str>,
    flatten: bool,
    options: &Options,
) -> Result<Vec<crate::session::UploadFile>> {
    use std::io::{Cursor, Read};
    let downloaded = crate::transfer::url::fetch_url(url, options)?;
    let data = downloaded.data;
    let wants_member = member.map(|m| m.to_string());
    let mut files = Vec::new();
    let member_match = |path: &str, want: &Option<String>| -> Option<String> {
        match want {
            None => Some(path.to_string()),
            Some(target) => {
                let base = path.rsplit('/').next().unwrap_or(path);
                if base == target || path == target {
                    Some(base.to_string())
                } else {
                    None
                }
            }
        }
    };
    if data.starts_with(b"PK\x03\x04") {
        let reader = Cursor::new(data);
        let mut archive = zip::ZipArchive::new(reader)
            .map_err(|e| Error::Module(format!("zip open failed: {e}")))?;
        for index in 0..archive.len() {
            let mut entry = archive
                .by_index(index)
                .map_err(|e| Error::Module(format!("zip entry failed: {e}")))?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().to_string();
            let picked = member_match(&name, &wants_member);
            let Some(picked) = picked else {
                continue;
            };
            let filename = if flatten {
                picked.rsplit('/').next().unwrap_or(&picked).to_string()
            } else {
                picked
            };
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| Error::Module(format!("zip read failed: {e}")))?;
            files.push(crate::session::UploadFile {
                filename: sanitize_relative(&filename),
                data: buf,
                is_archive: false,
            });
        }
        return Ok(files);
    }
    if data.starts_with(&[0x1f, 0x8b]) {
        // Try tar.gz first, then a single gzip-compressed binary.
        let gz = flate2::read::GzDecoder::new(&data[..]);
        let mut archive = tar::Archive::new(gz);
        let mut tar_ok = false;
        if let Ok(entries) = archive.entries() {
            for entry in entries.flatten() {
                let mut entry = entry;
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let path = entry
                    .path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let Some(picked) = member_match(&path, &wants_member) else {
                    continue;
                };
                let mut buf = Vec::new();
                if entry.read_to_end(&mut buf).is_ok() {
                    tar_ok = true;
                    let filename = if flatten {
                        picked.rsplit('/').next().unwrap_or(&picked).to_string()
                    } else {
                        picked
                    };
                    files.push(crate::session::UploadFile {
                        filename: sanitize_relative(&filename),
                        data: buf,
                        is_archive: false,
                    });
                }
            }
        }
        if tar_ok {
            return Ok(files);
        }
        // Single gzip file.
        let mut decoder = flate2::read::GzDecoder::new(&data[..]);
        let mut buf = Vec::new();
        decoder
            .read_to_end(&mut buf)
            .map_err(|e| Error::Module(format!("gzip decode failed: {e}")))?;
        let filename =
            wants_member.unwrap_or_else(|| downloaded.filename.trim_end_matches(".gz").to_string());
        files.push(crate::session::UploadFile {
            filename: sanitize_relative(&filename),
            data: buf,
            is_archive: false,
        });
        return Ok(files);
    }
    Err(Error::Module(format!(
        "unsupported archive format for {}",
        downloaded.filename
    )))
}

/// Keep only normal relative path components (no traversal, no absolute paths).
fn sanitize_relative(path: &str) -> String {
    let mut parts = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            continue;
        }
        parts.push(part.replace('\\', "_"));
    }
    if parts.is_empty() {
        "file".to_string()
    } else {
        parts.join("/")
    }
}

fn name_for_eof(app: &mut App, _args: &str) {
    if app.menu.selected.is_some() {
        app.menu.set_selected(None);
    } else {
        let _ = writeln!(std::io::stdout(), "exit");
        app.execute_line("exit");
    }
}

/// Logger extension trait-free helpers on Logger for command logging (shown
/// without file logging, matching Python `cmdlogger`).
impl Logger {
    /// Command warning (printed to stderr, informational log level).
    pub fn cmdlog_warning(&self, message: &str) {
        self.cmd(message);
    }

    /// Command error.
    pub fn cmdlog_error(&self, message: &str) {
        self.error(message);
    }
}
