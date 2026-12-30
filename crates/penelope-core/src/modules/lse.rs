//! Module: run linux-smart-enumeration in the background.

use crate::core::App;
use crate::error::Result;
use crate::modules::{script_url, urls, wrong_os, Module};
use crate::session::Os;

/// Run lse.sh in memory on the target.
pub struct Lse;

impl Module for Lse {
    fn name(&self) -> &'static str {
        "lse"
    }

    fn category(&self) -> &'static str {
        "Privilege Escalation"
    }

    fn description(&self) -> &'static str {
        "Run the latest version of linux-smart-enumeration in the background"
    }

    fn run(&self, app: &mut App, session_id: u32, _args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        if meta.os != Some(Os::Unix) {
            return wrong_os(app, "Unix");
        }
        if let Some(url) = urls::url("lse") {
            script_url(app, session_id, url);
        }
        Ok(())
    }
}
