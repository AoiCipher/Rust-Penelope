//! Module system: trait, registry, lifecycle hooks and shared helpers.

pub mod urls;

mod chisel;
mod cleanup;
mod ligolo;
mod linux_procmemdump;
mod linuxexploitsuggester;
mod lse;
mod meterpreter;
mod ngrok;
mod panix;
mod peass_ng;
mod traitor;
mod uac;
mod upload_ad_scripts;
mod upload_credump_scripts;
mod upload_local_exploits;
mod upload_potato;
mod upload_privesc_scripts;

use crate::core::App;
use crate::error::Result;

/// A Penelope module (one file per module, registered in `register_builtin_modules`).
pub trait Module: Send + Sync {
    /// Unique module name used by `run <name>`.
    fn name(&self) -> &'static str;
    /// Category shown by `modules`.
    fn category(&self) -> &'static str;
    /// One-line description.
    fn description(&self) -> &'static str;
    /// Whether the module can be run.
    fn enabled(&self) -> bool {
        true
    }
    /// Enable or disable the module at runtime (OSCP-safe gating).
    fn set_enabled(&mut self, _enabled: bool) {}
    /// Run when a new session finishes booting.
    fn on_session_start(&self) -> bool {
        false
    }
    /// Run on first attach.
    fn on_first_attach(&self) -> bool {
        false
    }
    /// Run when a session terminates.
    fn on_session_end(&self) -> bool {
        false
    }
    /// Run the module against a session.
    fn run(&self, app: &mut App, session_id: u32, args: &str) -> Result<()>;
}

/// Registry of available modules.
pub struct ModuleRegistry {
    modules: Vec<Box<dyn Module>>,
}

impl ModuleRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        ModuleRegistry {
            modules: Vec::new(),
        }
    }

    /// Register a module.
    pub fn register(&mut self, module: Box<dyn Module>) {
        self.modules.push(module);
    }

    /// All modules in registration order.
    pub fn all(&self) -> &[Box<dyn Module>] {
        &self.modules
    }

    /// Find a module by name.
    pub fn get(&self, name: &str) -> Option<&dyn Module> {
        self.modules
            .iter()
            .find(|m| m.name() == name)
            .map(|m| m.as_ref())
    }

    /// Find a module by name mutably (for OSCP gating and toggles).
    pub fn get_mut<'a>(&'a mut self, name: &str) -> Option<&'a mut (dyn Module + 'static)> {
        self.modules
            .iter_mut()
            .find(|m| m.name() == name)
            .map(|m| m.as_mut() as &'a mut (dyn Module + 'static))
    }

    /// Module names.
    pub fn names(&self) -> Vec<&'static str> {
        self.modules.iter().map(|m| m.name()).collect()
    }

    /// Module descriptions grouped by category.
    pub fn grouped(&self) -> Vec<(String, Vec<(String, String)>)> {
        let mut groups: Vec<(String, Vec<(String, String)>)> = Vec::new();
        for module in &self.modules {
            let category = module.category().to_string();
            let entry = (module.name().to_string(), module.description().to_string());
            if let Some(group) = groups.iter_mut().find(|(c, _)| *c == category) {
                group.1.push(entry);
            } else {
                groups.push((category, vec![entry]));
            }
        }
        groups
    }
}

impl Default for ModuleRegistry {
    fn default() -> Self {
        ModuleRegistry::new()
    }
}

/// Register all built-in modules. To add a new module: create
/// `modules/<name>.rs`, implement `Module`, and add one `register` line here.
pub fn register_builtin_modules(registry: &mut ModuleRegistry) {
    registry.register(Box::new(upload_privesc_scripts::UploadPrivescScripts));
    registry.register(Box::new(peass_ng::PeassNg));
    registry.register(Box::new(lse::Lse));
    registry.register(Box::new(linuxexploitsuggester::LinuxExploitSuggester));
    registry.register(Box::new(traitor::Traitor::new()));
    registry.register(Box::new(upload_local_exploits::UploadLocalExploits));
    registry.register(Box::new(upload_potato::UploadPotato));
    registry.register(Box::new(upload_credump_scripts::UploadCredumpScripts));
    registry.register(Box::new(upload_ad_scripts::UploadAdScripts));
    registry.register(Box::new(ligolo::Ligolo));
    registry.register(Box::new(chisel::Chisel));
    registry.register(Box::new(ngrok::Ngrok::new()));
    registry.register(Box::new(uac::Uac));
    registry.register(Box::new(linux_procmemdump::LinuxProcMemDump));
    registry.register(Box::new(panix::Panix));
    registry.register(Box::new(meterpreter::Meterpreter::new()));
    registry.register(Box::new(cleanup::Cleanup));
}

/// Apply OSCP-safe mode: disable meterpreter, traitor and ngrok.
pub fn apply_oscp_safe(registry: &mut ModuleRegistry) {
    for name in ["meterpreter", "traitor", "ngrok"] {
        if let Some(module) = registry.get_mut(name) {
            module.set_enabled(false);
        }
    }
}

/// Session facts modules inspect.
#[derive(Debug, Clone)]
pub struct SessionMeta {
    /// Target OS.
    pub os: Option<crate::session::Os>,
    /// OS name (Linux/Darwin/...).
    pub system: String,
    /// Target architecture.
    pub arch: String,
    /// Remote working directory used for transfers.
    pub cwd: String,
    /// Uploaded remote paths tracked for cleanup.
    pub uploaded_paths: Vec<String>,
}

/// Queue an upload of one URL to the target.
pub fn upload_url(app: &mut App, session_id: u32, url: &str, remote: Option<String>) {
    app.session_push_upload(session_id, vec![url.to_string()], remote);
}

/// Queue execution of a remote script URL.
pub fn script_url(app: &mut App, session_id: u32, url: &str) {
    app.session_push_script_url(session_id, url.to_string());
}

/// Queue download+extraction of an archive member, then upload to the target.
pub fn upload_archive(
    app: &mut App,
    session_id: u32,
    url: &str,
    member: Option<&str>,
    flatten: bool,
    remote: Option<String>,
) {
    app.session_upload_archive(
        session_id,
        url.to_string(),
        member.map(|m| m.to_string()),
        flatten,
        remote,
    );
}

/// Print an error message for modules restricted to one target OS.
pub fn wrong_os(app: &mut App, wanted: &str) -> Result<()> {
    app.logger
        .error(&format!("This module runs only on {} shells", wanted));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_modules_register_all_names() {
        let mut registry = ModuleRegistry::new();
        register_builtin_modules(&mut registry);
        let names = registry.names();
        for expected in [
            "upload_privesc_scripts",
            "peass_ng",
            "lse",
            "linuxexploitsuggester",
            "traitor",
            "upload_local_exploits",
            "upload_potato",
            "upload_credump_scripts",
            "upload_ad_scripts",
            "ligolo",
            "chisel",
            "ngrok",
            "uac",
            "linux_procmemdump",
            "panix",
            "meterpreter",
            "cleanup",
        ] {
            assert!(names.contains(&expected), "missing module {expected}");
        }
        assert_eq!(names.len(), 17);
    }

    #[test]
    fn oscp_safe_disables_gated_modules() {
        let mut registry = ModuleRegistry::new();
        register_builtin_modules(&mut registry);
        for name in ["meterpreter", "traitor", "ngrok"] {
            assert!(registry.get(name).map(|m| m.enabled()).unwrap_or(false));
        }
        apply_oscp_safe(&mut registry);
        for name in ["meterpreter", "traitor", "ngrok"] {
            assert!(!registry.get(name).map(|m| m.enabled()).unwrap_or(true));
        }
        assert!(registry
            .get("cleanup")
            .map(|m| m.enabled())
            .unwrap_or(false));
    }
}
