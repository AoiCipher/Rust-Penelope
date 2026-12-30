//! PTY upgrade support: target agent, wire protocol and standalone fallbacks.

pub mod agent;
pub mod messenger;

use crate::modules::urls;

/// Choose the standalone Python archive key for a target system/arch/libc.
pub fn standalone_key(system: &str, arch: &str, libc: &str) -> Option<&'static str> {
    match (system, arch, libc) {
        ("Linux", "x86_64", "glibc") => Some("python_linux_x86_64_glibc"),
        ("Linux", "x86_64", "musl") => Some("python_linux_x86_64_musl"),
        ("Linux", "aarch64", "glibc") => Some("python_linux_aarch64_glibc"),
        ("Linux", "aarch64", "musl") => Some("python_linux_aarch64_musl"),
        ("Darwin", "x86_64", _) => Some("python_macos_x86_64"),
        ("Darwin", "arm64", _) => Some("python_macos_aarch64"),
        _ => None,
    }
}

/// Whether a standalone Python fallback exists for the given target.
pub fn standalone_supported(system: &str, arch: &str, libc: &str) -> bool {
    standalone_key(system, arch, libc)
        .and_then(urls::url)
        .is_some()
}

/// Build the shell command that extracts a standalone Python archive and
/// reports the python3 path.
pub fn standalone_extract_command(archive_path: &str) -> String {
    let q = crate::util::shell_quote(archive_path);
    format!(
        "D=\"$(dirname {q})\" && tar -xzf {q} -C \"$D\" 2>/dev/null && rm -f {q} && \"$D/python/bin/python3\" -c \"import sys;print(sys.executable)\" 2>/dev/null"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_keys_cover_supported_targets() {
        assert_eq!(
            standalone_key("Linux", "x86_64", "glibc"),
            Some("python_linux_x86_64_glibc")
        );
        assert_eq!(
            standalone_key("Darwin", "arm64", "glibc"),
            Some("python_macos_aarch64")
        );
        assert_eq!(standalone_key("Linux", "riscv64", "glibc"), None);
    }

    #[test]
    fn standalone_urls_exist_for_keys() {
        for (system, arch, libc) in [
            ("Linux", "x86_64", "glibc"),
            ("Linux", "x86_64", "musl"),
            ("Linux", "aarch64", "glibc"),
            ("Linux", "aarch64", "musl"),
            ("Darwin", "x86_64", "glibc"),
            ("Darwin", "arm64", "glibc"),
        ] {
            assert!(
                standalone_supported(system, arch, libc),
                "{system}/{arch}/{libc}"
            );
        }
    }

    #[test]
    fn extract_command_quotes_path() {
        let cmd = standalone_extract_command("/tmp/py archive.tgz");
        assert!(cmd.contains("'/tmp/py archive.tgz'"));
        assert!(cmd.contains("$D/python/bin/python3"));
    }
}
