//! Module: remove files and directories uploaded during the session.

use crate::core::App;
use crate::error::Result;
use crate::modules::Module;
use crate::session::Os;

/// Delete all tracked uploaded paths on the target.
pub struct Cleanup;

impl Module for Cleanup {
    fn name(&self) -> &'static str {
        "cleanup"
    }

    fn category(&self) -> &'static str {
        "Misc"
    }

    fn description(&self) -> &'static str {
        "Remove uploaded files and directories from the target"
    }

    fn run(&self, app: &mut App, session_id: u32, _args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        if meta.uploaded_paths.is_empty() {
            app.logger
                .info("No uploaded paths tracked for this session");
            return Ok(());
        }
        for path in &meta.uploaded_paths {
            let cmd = match meta.os {
                Some(Os::Windows) => format!(
                    "cmd /Q /D /C if exist \"{0}\" (rd /s /q \"{0}\") else (del /f /q \"{0}\")",
                    path.replace('"', "")
                ),
                _ => format!("rm -rf -- {}", crate::util::shell_quote(path)),
            };
            app.session_push_exec_print(session_id, &cmd);
            app.logger.info(&format!("Deleting '{}'", path));
        }
        app.session_clear_uploaded_paths(session_id);
        Ok(())
    }
}
