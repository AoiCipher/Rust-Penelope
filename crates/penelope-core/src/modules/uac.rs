//! Module: run Unix-like Artifacts Collector on Linux targets.

use crate::core::App;
use crate::error::Result;
use crate::modules::{upload_archive, urls, wrong_os, Module};
use crate::session::Os;

/// Upload and run UAC on a Linux target.
pub struct Uac;

impl Module for Uac {
    fn name(&self) -> &'static str {
        "uac"
    }

    fn category(&self) -> &'static str {
        "Forensics"
    }

    fn description(&self) -> &'static str {
        "Collect forensic artifacts with Unix-like Artifacts Collector in the background"
    }

    fn run(&self, app: &mut App, session_id: u32, _args: &str) -> Result<()> {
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
        let Some(url) = urls::url("uac_linux") else {
            return Ok(());
        };
        upload_archive(app, session_id, url, None, false, Some(meta.cwd.clone()));
        let cmd = format!(
            "cd {}; ./uac -u -p ir_triage --output-format tar {}",
            crate::util::shell_quote(&format!("{}/uac-3.2.0", meta.cwd)),
            crate::util::shell_quote(&meta.cwd)
        );
        app.session_push_exec_print(session_id, &cmd);
        app.logger.info(
            "UAC output will be stored in the target's working directory (uac-%hostname%-%os%-%timestamp%)",
        );
        Ok(())
    }
}
