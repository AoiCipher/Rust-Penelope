//! Module: upload the Chisel tunneling binary.

use crate::core::App;
use crate::error::Result;
use crate::modules::{upload_archive, urls, Module};
use crate::session::Os;

/// Upload Chisel for the target architecture.
pub struct Chisel;

impl Module for Chisel {
    fn name(&self) -> &'static str {
        "chisel"
    }

    fn category(&self) -> &'static str {
        "Pivoting"
    }

    fn description(&self) -> &'static str {
        "Upload Chisel"
    }

    fn run(&self, app: &mut App, session_id: u32, _args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        match meta.os {
            Some(Os::Unix) => {
                let key = match meta.arch.as_str() {
                    "x86_64" => "chisel_amd64",
                    "i386" | "i686" => "chisel_386",
                    "aarch64" | "arm64" => "chisel_arm64",
                    _ => {
                        app.logger.error("Chisel: No predefined binary to upload.");
                        return Ok(());
                    }
                };
                if let Some(url) = urls::url(key) {
                    upload_archive(app, session_id, url, Some("chisel"), false, None);
                }
            }
            Some(Os::Windows) => {
                let key = match meta.arch.as_str() {
                    "x64-based_PC" => "chisel_winamd64",
                    "x86-based_PC" => "chisel_win386",
                    _ => {
                        app.logger.error("Chisel: No predefined binary to upload.");
                        return Ok(());
                    }
                };
                if let Some(url) = urls::url(key) {
                    upload_archive(app, session_id, url, Some("chisel.exe"), false, None);
                }
            }
            None => {}
        }
        Ok(())
    }
}
