//! Module: upload common privilege escalation enumeration scripts.

use crate::core::App;
use crate::error::Result;
use crate::modules::{upload_url, urls, wrong_os, Module};
use crate::session::Os;

/// Upload privesc enumeration tools for the target OS.
pub struct UploadPrivescScripts;

impl Module for UploadPrivescScripts {
    fn name(&self) -> &'static str {
        "upload_privesc_scripts"
    }

    fn category(&self) -> &'static str {
        "Privilege Escalation"
    }

    fn description(&self) -> &'static str {
        "Upload linpeas, lse, deepce, pspy on Unix, or winpeas, powerup, privesccheck, fullpowers, enablealltokenprivs on Windows"
    }

    fn run(&self, app: &mut App, session_id: u32, args: &str) -> Result<()> {
        let Some(meta) = app.session_meta(session_id) else {
            return Ok(());
        };
        let requested: Vec<String> = if args.trim().is_empty() {
            match meta.os {
                Some(Os::Unix) => vec![
                    "linpeas".to_string(),
                    "lse".to_string(),
                    "deepce".to_string(),
                    "pspy".to_string(),
                ],
                Some(Os::Windows) => vec![
                    "winpeas".to_string(),
                    "winpeas_bat".to_string(),
                    "powerup".to_string(),
                    "privesccheck".to_string(),
                    "fullpowers".to_string(),
                    "enablealltokenprivs".to_string(),
                ],
                None => Vec::new(),
            }
        } else {
            args.split_whitespace().map(|s| s.to_string()).collect()
        };
        match meta.os {
            Some(Os::Unix) => {
                for tool in requested {
                    let key = match tool.as_str() {
                        "linpeas" => Some("linpeas"),
                        "lse" => Some("lse"),
                        "deepce" => Some("deepce"),
                        "pspy" => {
                            if meta.arch == "x86_64" {
                                Some("pspy64")
                            } else if meta.arch == "i386" || meta.arch == "i686" {
                                Some("pspy32")
                            } else {
                                app.logger.error("pspy: No compatible binary architecture");
                                None
                            }
                        }
                        other => {
                            if matches!(
                                other,
                                "winpeas"
                                    | "winpeas_bat"
                                    | "powerup"
                                    | "privesccheck"
                                    | "fullpowers"
                                    | "enablealltokenprivs"
                            ) {
                                app.logger
                                    .warn(&format!("{other} is not available on Unix targets"));
                            } else {
                                app.logger.error(&format!("Unknown tool: {other}"));
                            }
                            None
                        }
                    };
                    if let Some(key) = key {
                        if let Some(url) = urls::url(key) {
                            upload_url(app, session_id, url, None);
                        }
                    }
                }
                Ok(())
            }
            Some(Os::Windows) => {
                for tool in requested {
                    let key = match tool.as_str() {
                        "winpeas" => Some("winpeas_any"),
                        "winpeas_bat" => Some("winpeas_bat"),
                        "powerup" => Some("powerup"),
                        "privesccheck" => Some("privesccheck"),
                        "fullpowers" => Some("fullpowers"),
                        "enablealltokenprivs" => Some("enablealltokenprivs"),
                        _ => {
                            app.logger.error(&format!("Unknown tool: {tool}"));
                            None
                        }
                    };
                    if let Some(key) = key {
                        if let Some(url) = urls::url(key) {
                            upload_url(app, session_id, url, None);
                        }
                    }
                }
                Ok(())
            }
            None => wrong_os(app, "supported"),
        }
    }
}
