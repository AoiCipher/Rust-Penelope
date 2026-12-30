//! Embedded Python target agent and deployment command generation.
//!
//! The agent runs on the target and wraps the shell in a PTY. It is kept in
//! Python because targets rarely provide a Rust runtime; the wire protocol is
//! identical to the upstream implementation.

use std::io::Write;

use base64::Engine;
use flate2::write::ZlibEncoder;
use flate2::Compression;

use crate::error::{Error, Result};

const MESSENGER_SRC: &str = include_str!("assets/messenger_src.py");
const STREAM_SRC: &str = include_str!("assets/stream_src.py");
const AGENT_BODY: &str = include_str!("assets/agent_body.py");

/// Python string literal for a path-like value (matches `repr()` for ASCII).
fn py_string_literal(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{}'", escaped)
}

/// Assemble the complete Python agent source.
///
/// `python3` selects the Python 3 exec statement (Python 2 uses the legacy
/// `exec ... in ...` form).
pub fn agent_source(shell: &str, sh_path: &str, net_buffer_size: usize, python3: bool) -> String {
    let exec_body = if python3 {
        "exec(cmd, globals(), locals())"
    } else {
        "exec cmd in globals(), locals()"
    };
    let body = AGENT_BODY
        .replace("__SHELL__", &py_string_literal(shell))
        .replace("__SH__", &py_string_literal(sh_path))
        .replace("__NET_BUF_SIZE__", &net_buffer_size.to_string())
        .replace("__MESSENGER__", MESSENGER_SRC)
        .replace("__STREAM__", STREAM_SRC)
        .replace("__EXEC__", exec_body);
    format!("{}\n\n{}\n\n{}", MESSENGER_SRC, STREAM_SRC, body)
}

/// Compress and base64-encode agent source for the `-c` deploy command.
pub fn compressed_agent(source: &str) -> Result<String> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(9));
    encoder
        .write_all(source.as_bytes())
        .map_err(|e| Error::Protocol(format!("zlib compression failed: {e}")))?;
    let compressed = encoder
        .finish()
        .map_err(|e| Error::Protocol(format!("zlib compression failed: {e}")))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(compressed))
}

/// Build the in-band command that deploys the agent through the target shell.
///
/// The caller prepends `export TERM=xterm-256color; export SHELL=...; ` as the
/// Python implementation does.
pub fn deploy_command(
    python_bin: &str,
    shell: &str,
    sh_path: &str,
    net_buffer_size: usize,
    python3: bool,
) -> Result<String> {
    let source = agent_source(shell, sh_path, net_buffer_size, python3);
    let payload = compressed_agent(&source)?;
    let quoted_bin = crate::util::shell_quote(python_bin);
    if python3 {
        Ok(format!(
            "{} -Wignore -c 'import base64,zlib;exec(zlib.decompress(base64.b64decode(\"{}\")))'",
            quoted_bin, payload
        ))
    } else {
        Ok(format!(
            "{} -Wignore -c 'import base64,zlib;exec zlib.decompress(base64.decodestring(\"{}\"))'",
            quoted_bin, payload
        ))
    }
}

/// Verify that the agent template has no unresolved placeholders.
pub fn template_is_resolved(source: &str) -> bool {
    !source.contains("__SHELL__")
        && !source.contains("__SH__")
        && !source.contains("__NET_BUF_SIZE__")
        && !source.contains("__MESSENGER__")
        && !source.contains("__STREAM__")
        && !source.contains("__EXEC__")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_source_contains_classes_and_substitutions() {
        let source = agent_source("/bin/bash", "/bin/sh", 32768, true);
        assert!(template_is_resolved(&source));
        assert!(source.contains("class Messenger:"));
        assert!(source.contains("class Stream:"));
        assert!(source.contains("SHELL = '/bin/bash'"));
        assert!(source.contains("NET_BUF_SIZE = 32768"));
        assert!(source.contains("os.execl('/bin/sh', \"sh\", \"-c\", cmd)"));
        assert!(source.contains("exec(cmd, globals(), locals())"));
    }

    #[test]
    fn python2_exec_statement_is_used() {
        let source = agent_source("/bin/sh", "/bin/sh", 1024, false);
        assert!(source.contains("exec cmd in globals(), locals()"));
    }

    #[test]
    fn deploy_command_round_trips_payload() {
        let cmd = deploy_command("python3", "/bin/bash", "/bin/sh", 32768, true).expect("cmd");
        assert!(cmd.starts_with("python3 -Wignore -c '"));
        let start = cmd.find("\"").expect("quote") + 1;
        let end = cmd.rfind("\"").expect("quote");
        let payload = &cmd[start..end];
        let compressed = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .expect("base64");
        let mut decoder = flate2::read::ZlibDecoder::new(&compressed[..]);
        let mut source = String::new();
        std::io::Read::read_to_string(&mut decoder, &mut source).expect("zlib");
        assert!(source.contains("class Messenger:"));
        assert!(source.contains("SHELL = '/bin/bash'"));
    }

    #[test]
    fn python2_decode_uses_decodestring() {
        let cmd = deploy_command("python", "/bin/bash", "/bin/sh", 32768, false).expect("cmd");
        assert!(cmd.contains("base64.decodestring"));
        assert!(cmd.contains("exec zlib.decompress"));
    }

    #[test]
    fn quotes_python_bin_when_needed() {
        let cmd =
            deploy_command("/opt/py thon/python3", "/bin/bash", "/bin/sh", 1, true).expect("cmd");
        assert!(cmd.starts_with("'/opt/py thon/python3' -Wignore"));
    }
}
