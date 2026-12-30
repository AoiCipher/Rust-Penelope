//! Official upstream tool URLs used by modules and `--check-urls`.

use std::collections::BTreeMap;

/// Look up a URL by key.
pub fn url(key: &str) -> Option<&'static str> {
    map().get(key).copied()
}

/// All hardcoded URLs keyed by name (mirrors the Python `URLS` dict).
pub fn map() -> BTreeMap<&'static str, &'static str> {
    let mut m = BTreeMap::new();
    m.insert("python_linux_x86_64_glibc", "https://github.com/astral-sh/python-build-standalone/releases/download/20260610/cpython-3.13.14+20260610-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz");
    m.insert("python_linux_x86_64_musl", "https://github.com/astral-sh/python-build-standalone/releases/download/20260610/cpython-3.13.14+20260610-x86_64-unknown-linux-musl-install_only_stripped.tar.gz");
    m.insert("python_linux_aarch64_glibc", "https://github.com/astral-sh/python-build-standalone/releases/download/20260610/cpython-3.13.14+20260610-aarch64-unknown-linux-gnu-install_only_stripped.tar.gz");
    m.insert("python_linux_aarch64_musl", "https://github.com/astral-sh/python-build-standalone/releases/download/20260610/cpython-3.13.14+20260610-aarch64-unknown-linux-musl-install_only_stripped.tar.gz");
    m.insert("python_macos_x86_64", "https://github.com/astral-sh/python-build-standalone/releases/download/20260610/cpython-3.13.14+20260610-x86_64-apple-darwin-install_only_stripped.tar.gz");
    m.insert("python_macos_aarch64", "https://github.com/astral-sh/python-build-standalone/releases/download/20260610/cpython-3.13.14+20260610-aarch64-apple-darwin-install_only_stripped.tar.gz");
    m.insert(
        "linpeas",
        "https://github.com/peass-ng/PEASS-ng/releases/latest/download/linpeas.sh",
    );
    m.insert(
        "winpeas_bat",
        "https://github.com/peass-ng/PEASS-ng/releases/latest/download/winPEAS.bat",
    );
    m.insert(
        "winpeas_any",
        "https://github.com/peass-ng/PEASS-ng/releases/latest/download/winPEASany.exe",
    );
    m.insert("ncat", "https://raw.githubusercontent.com/andrew-d/static-binaries/master/binaries/linux/x86_64/ncat");
    m.insert(
        "lse",
        "https://raw.githubusercontent.com/diego-treitos/linux-smart-enumeration/master/lse.sh",
    );
    m.insert("powerup", "https://raw.githubusercontent.com/PowerShellMafia/PowerSploit/refs/heads/master/Privesc/PowerUp.ps1");
    m.insert(
        "deepce",
        "https://raw.githubusercontent.com/stealthcopter/deepce/refs/heads/main/deepce.sh",
    );
    m.insert(
        "privesccheck",
        "https://github.com/itm4n/PrivescCheck/releases/latest/download/PrivescCheck.ps1",
    );
    m.insert("les", "https://raw.githubusercontent.com/The-Z-Labs/linux-exploit-suggester/refs/heads/master/linux-exploit-suggester.sh");
    m.insert(
        "ngrok_linux",
        "https://bin.equinox.io/c/bNyj1mQVY4c/ngrok-v3-stable-linux-amd64.tgz",
    );
    m.insert(
        "uac_linux",
        "https://github.com/tclahr/uac/releases/download/v3.2.0/uac-3.2.0.tar.gz",
    );
    m.insert("linux_procmemdump", "https://raw.githubusercontent.com/tclahr/uac/refs/heads/main/bin/linux/linux_procmemdump.sh");
    m.insert(
        "traitor_386",
        "https://github.com/liamg/traitor/releases/latest/download/traitor-386",
    );
    m.insert(
        "traitor_amd64",
        "https://github.com/liamg/traitor/releases/latest/download/traitor-amd64",
    );
    m.insert(
        "traitor_arm64",
        "https://github.com/liamg/traitor/releases/latest/download/traitor-arm64",
    );
    m.insert(
        "pspy32",
        "https://github.com/DominicBreuker/pspy/releases/latest/download/pspy32",
    );
    m.insert(
        "pspy64",
        "https://github.com/DominicBreuker/pspy/releases/latest/download/pspy64",
    );
    m.insert(
        "panix",
        "https://github.com/Aegrah/PANIX/releases/latest/download/panix.sh",
    );
    m.insert(
        "chisel_386",
        "https://github.com/jpillora/chisel/releases/download/v1.11.3/chisel_1.11.3_linux_386.gz",
    );
    m.insert(
        "chisel_amd64",
        "https://github.com/jpillora/chisel/releases/download/v1.11.3/chisel_1.11.3_linux_amd64.gz",
    );
    m.insert(
        "chisel_arm64",
        "https://github.com/jpillora/chisel/releases/download/v1.11.3/chisel_1.11.3_linux_arm64.gz",
    );
    m.insert("chisel_win386", "https://github.com/jpillora/chisel/releases/download/v1.11.3/chisel_1.11.3_windows_386.zip");
    m.insert("chisel_winamd64", "https://github.com/jpillora/chisel/releases/download/v1.11.3/chisel_1.11.3_windows_amd64.zip");
    m.insert("ligolo_amd64", "https://github.com/nicocha30/ligolo-ng/releases/download/v0.8.3/ligolo-ng_agent_0.8.3_linux_amd64.tar.gz");
    m.insert("ligolo_arm64", "https://github.com/nicocha30/ligolo-ng/releases/download/v0.8.3/ligolo-ng_agent_0.8.3_linux_arm64.tar.gz");
    m.insert("ligolo_win64", "https://github.com/nicocha30/ligolo-ng/releases/download/v0.8.3/ligolo-ng_agent_0.8.3_windows_amd64.zip");
    m.insert(
        "snaffler",
        "https://github.com/SnaffCon/Snaffler/releases/latest/download/Snaffler.exe",
    );
    m.insert(
        "lazagne",
        "https://github.com/AlessandroZ/LaZagne/releases/latest/download/LaZagne.exe",
    );
    m.insert(
        "mimikatz",
        "https://github.com/gentilkiwi/mimikatz/releases/latest/download/mimikatz_trunk.zip",
    );
    m.insert("sharphound", "https://github.com/SpecterOps/SharpHound/releases/download/v2.13.0/SharpHound_v2.13.0_windows_x86.zip");
    m.insert("powerview", "https://raw.githubusercontent.com/PowerShellMafia/PowerSploit/refs/heads/master/Recon/PowerView.ps1");
    m.insert(
        "sharpweb",
        "https://github.com/djhohnstein/SharpWeb/releases/download/v1.2/SharpWeb.exe",
    );
    m.insert("ghostpack", "https://codeload.github.com/r3motecontrol/Ghostpack-CompiledBinaries/zip/20a5f0a81456358b2bdc9846774949a7fb25acd8");
    m.insert(
        "adpeas",
        "https://raw.githubusercontent.com/61106960/adPEAS/main/adPEAS.ps1",
    );
    m.insert("conptyshell", "https://raw.githubusercontent.com/antonioCoco/ConPtyShell/refs/heads/master/Invoke-ConPtyShell.ps1");
    m.insert(
        "godpotato",
        "https://github.com/BeichenDream/GodPotato/releases/download/V1.20/GodPotato-NET4.exe",
    );
    m.insert(
        "sigmapotato",
        "https://github.com/tylerdotrar/SigmaPotato/releases/download/v1.2.6/SigmaPotato.exe",
    );
    m.insert(
        "printspoofer64",
        "https://github.com/itm4n/PrintSpoofer/releases/download/v1.0/PrintSpoofer64.exe",
    );
    m.insert(
        "printspoofer32",
        "https://github.com/itm4n/PrintSpoofer/releases/download/v1.0/PrintSpoofer32.exe",
    );
    m.insert(
        "dirtyfrag",
        "https://raw.githubusercontent.com/V4bel/dirtyfrag/refs/heads/master/exp.c",
    );
    m.insert("dirtypipe_zip", "https://github.com/AlexisAhmed/CVE-2022-0847-DirtyPipe-Exploits/archive/refs/heads/main.zip");
    m.insert(
        "fullpowers",
        "https://github.com/itm4n/FullPowers/releases/download/v0.1/FullPowers.exe",
    );
    m.insert("enablealltokenprivs", "https://raw.githubusercontent.com/fashionproof/EnableAllTokenPrivs/3f108e80d6c460a2e554b18e9d3391d976b93ed2/EnableAllTokenPrivs.ps1");
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conptyshell_url_exists() {
        assert!(url("conptyshell").unwrap_or("").contains("ConPtyShell"));
    }

    #[test]
    fn python_standalone_urls_exist() {
        for key in [
            "python_linux_x86_64_glibc",
            "python_linux_x86_64_musl",
            "python_linux_aarch64_glibc",
            "python_linux_aarch64_musl",
            "python_macos_x86_64",
            "python_macos_aarch64",
        ] {
            assert!(url(key).is_some(), "missing {key}");
        }
    }
}
