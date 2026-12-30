//! Module: upload the Ligolo-ng agent.

use crate::core::App;
use crate::error::Result;
use crate::modules::{upload_archive, urls, Module};
use crate::session::Os;

/// Upload Ligolo-ng agent extracted from its official archive.
pub struct Ligolo;

impl Module for Ligolo {
    fn name(&self) -> &'static str {
        "ligolo"
    }

    fn category(&self) -> &'static str {
        "Pivoting"
    }

    fn description(&self) -> &'static str {
        "Upload Ligolo-ng agent"
    }

    fn run(&self, app: &mut App, session_id: u32, _args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        match meta.os {
            Some(Os::Unix) => {
                let key = match meta.arch.as_str() {
                    "x86_64" => "ligolo_amd64",
                    "aarch64" | "arm64" => "ligolo_arm64",
                    _ => {
                        app.logger
                            .error("Ligolo-ng: No predefined binary to upload.");
                        return Ok(());
                    }
                };
                if let Some(url) = urls::url(key) {
                    upload_archive(app, session_id, url, Some("agent"), false, None);
                }
            }
            Some(Os::Windows) => {
                if meta.arch == "x64-based_PC" {
                    if let Some(url) = urls::url("ligolo_win64") {
                        upload_archive(app, session_id, url, Some("agent.exe"), false, None);
                    }
                } else {
                    app.logger
                        .error("Ligolo-ng: No predefined binary to upload.");
                }
            }
            None => {}
        }
        Ok(())
    }
}
