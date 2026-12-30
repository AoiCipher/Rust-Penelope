//! Module: dump process memory with linux_procmemdump.sh.

use crate::core::App;
use crate::error::Result;
use crate::modules::{upload_url, urls, wrong_os, Module};
use crate::session::Os;

/// Upload the procmemdump script and run it against a PID.
pub struct LinuxProcMemDump;

impl Module for LinuxProcMemDump {
    fn name(&self) -> &'static str {
        "linux_procmemdump"
    }

    fn category(&self) -> &'static str {
        "Forensics"
    }

    fn description(&self) -> &'static str {
        "Dump process memory in the background (requires root)"
    }

    fn run(&self, app: &mut App, session_id: u32, args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        if meta.os != Some(Os::Unix) {
            return wrong_os(app, "Unix");
        }
        if meta.system != "Linux" {
            app.logger.error(&format!(
                "This module runs only on Linux, not on {}.",
                meta.system
            ));
            return Ok(());
        }
        let Some(url) = urls::url("linux_procmemdump") else {
            return Ok(());
        };
        upload_url(app, session_id, url, Some(meta.cwd.clone()));
        let pid = args.trim();
        if pid.is_empty() {
            app.logger
                .warn("Provide the PID as a module argument: run linux_procmemdump <PID>");
            return Ok(());
        }
        if !pid.chars().all(|c| c.is_ascii_digit()) {
            app.logger.error("Invalid PID");
            return Ok(());
        }
        let cmd = format!(
            "{} -p {} -s -d {}",
            crate::util::shell_quote(&format!("{}/linux_procmemdump.sh", meta.cwd)),
            pid,
            crate::util::shell_quote(&meta.cwd)
        );
        app.session_push_exec_print(session_id, &cmd);
        app.logger.info(&format!(
            "Strings of the process dump will be stored at {}/{}/",
            meta.cwd, pid
        ));
        Ok(())
    }
}
