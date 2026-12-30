//! Module: set up a TCP tunnel through ngrok (disabled in OSCP-safe mode).

use std::sync::atomic::{AtomicBool, Ordering};

use crate::core::App;
use crate::error::Result;
use crate::modules::{upload_archive, urls, wrong_os, Module};
use crate::session::Os;

/// Upload ngrok and print the command to start a tunnel.
pub struct Ngrok {
    enabled: AtomicBool,
}

impl Ngrok {
    /// Create an enabled module instance.
    pub fn new() -> Self {
        Ngrok {
            enabled: AtomicBool::new(true),
        }
    }
}

impl Default for Ngrok {
    fn default() -> Self {
        Ngrok::new()
    }
}

impl Module for Ngrok {
    fn name(&self) -> &'static str {
        "ngrok"
    }

    fn category(&self) -> &'static str {
        "Pivoting"
    }

    fn description(&self) -> &'static str {
        "Set up a TCP tunnel through ngrok"
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    fn run(&self, app: &mut App, session_id: u32, args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        if meta.os != Some(Os::Unix) || meta.system != "Linux" {
            return wrong_os(app, "Linux");
        }
        if meta.arch != "x86_64" {
            app.logger.error(&format!(
                "No prebuilt ngrok binary for arch '{}'",
                meta.arch
            ));
            return Ok(());
        }
        let Some(url) = urls::url("ngrok_linux") else {
            return Ok(());
        };
        upload_archive(app, session_id, url, Some("ngrok"), false, None);
        // The Python module prompts for an authtoken and TCP port. In this port
        // they can be passed as module arguments: `run ngrok <token> <port>`.
        let parts: Vec<&str> = args.split_whitespace().collect();
        if parts.len() >= 2 {
            let token = parts[0];
            let port = parts[1];
            let cmd = format!(
                "./ngrok config add-authtoken {} && ./ngrok tcp {} --log=stdout",
                crate::util::shell_quote(token),
                crate::util::shell_quote(port)
            );
            app.session_push_exec_print(session_id, &cmd);
        } else {
            app.logger
                .warn("Provide arguments: run ngrok <authtoken> <tcp_port>");
        }
        Ok(())
    }
}
