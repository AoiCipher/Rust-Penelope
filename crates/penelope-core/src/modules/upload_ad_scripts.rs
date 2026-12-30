//! Module: upload Active Directory tooling.

use crate::core::App;
use crate::error::Result;
use crate::modules::{upload_archive, upload_url, urls, wrong_os, Module};
use crate::session::Os;

/// Upload PowerView, SharpHound, GhostPack and adPEAS.
pub struct UploadAdScripts;

impl Module for UploadAdScripts {
    fn name(&self) -> &'static str {
        "upload_ad_scripts"
    }

    fn category(&self) -> &'static str {
        "Active Directory"
    }

    fn description(&self) -> &'static str {
        "Upload PowerView, SharpHound, GhostPack, adPEAS"
    }

    fn run(&self, app: &mut App, session_id: u32, args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        if meta.os != Some(Os::Windows) {
            return wrong_os(app, "Windows");
        }
        let requested: Vec<String> = if args.trim().is_empty() {
            vec![
                "powerview".to_string(),
                "sharphound".to_string(),
                "ghostpack".to_string(),
                "adpeas".to_string(),
            ]
        } else {
            args.split_whitespace()
                .map(|s| s.to_ascii_lowercase())
                .collect()
        };
        for tool in requested {
            match tool.as_str() {
                "powerview" => {
                    if let Some(url) = urls::url("powerview") {
                        upload_url(app, session_id, url, None);
                    }
                }
                "sharphound" => {
                    if let Some(url) = urls::url("sharphound") {
                        upload_archive(app, session_id, url, None, false, None);
                    }
                }
                "ghostpack" => {
                    if let Some(url) = urls::url("ghostpack") {
                        upload_archive(app, session_id, url, None, true, None);
                    }
                }
                "adpeas" => {
                    if let Some(url) = urls::url("adpeas") {
                        upload_url(app, session_id, url, None);
                    }
                }
                other => app.logger.error(&format!("Unknown tool: {other}")),
            }
        }
        Ok(())
    }
}
