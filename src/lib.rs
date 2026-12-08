#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-bootloader-installation: bootloader detection and install.
//!
//! Detects the active bootloader via `efibootmgr` (BootCurrent →
//! BootXXXX `File(\...)` path classification: grub/shim/systemd-boot/
//! rEFInd/other), probes for on-disk loader configs, and installs
//! GRUB or systemd-boot through the real tools (`grub-install`,
//! `kernel-install`, env-overridable). All operations fail fast on
//! backend errors; nothing is written unless the corresponding
//! install command is invoked.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug)]
pub enum BootError {
    BackendNotFound(&'static str),
    BackendFailed { tool: &'static str, stderr: String },
    Parse(String),
    NotUEFI,
}

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BackendNotFound(t) => write!(f, "{t} not found"),
            Self::BackendFailed { tool, stderr } => {
                write!(f, "{tool} failed: {}", stderr.trim())
            }
            Self::Parse(m) => write!(f, "parse error: {m}"),
            Self::NotUEFI => write!(f, "system is not booted via UEFI"),
        }
    }
}

impl std::error::Error for BootError {}

/// Which bootloader family an entry/path belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootloaderKind {
    Grub,
    SystemdBoot,
    Shim,
    RefInd,
    Other,
}

impl BootloaderKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Grub => "grub",
            Self::SystemdBoot => "systemd-boot",
            Self::Shim => "shim",
            Self::RefInd => "refind",
            Self::Other => "other",
        }
    }

    /// Classify an EFI image path (e.g. `\EFI\ubuntu\shimx64.efi`).
    pub fn classify_efi_path(path: &str) -> Self {
        let p = path.to_lowercase().replace('/', "\\");
        if p.contains("shim") || p.contains("mmx64") {
            Self::Shim
        } else if p.contains("grub") {
            Self::Grub
        } else if p.contains("systemd-boot") || p.contains("sd-boot") {
            Self::SystemdBoot
        } else if p.contains("refind") {
            Self::RefInd
        } else {
            Self::Other
        }
    }
}

/// One UEFI boot entry parsed from efibootmgr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootEntry {
    pub id: String,
    pub label: String,
    pub kind: BootloaderKind,
    /// Raw `File(\...)` payload when present.
    pub efi_path: Option<String>,
    pub active: bool,
}

/// Parse `efibootmgr` output into entries.
pub fn parse_efibootmgr(text: &str) -> Result<Vec<BootEntry>, BootError> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if !t.starts_with("Boot") || t.starts_with("BootOrder") || t.starts_with("BootCurrent") {
            continue;
        }
        // Boot0000* label\tHD(...)/File(\EFI\x.efi) opts
        let mut parts = t.splitn(2, char::is_whitespace);
        let idtok = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("");
        let (id, active) = if let Some(stripped) = idtok.strip_suffix('*') {
            (stripped.to_string(), true)
        } else {
            (idtok.to_string(), false)
        };
        if id.len() < 4 || !id[4..].chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let label_end = rest.find('\t').unwrap_or(rest.len());
        let label = rest[..label_end].trim().to_string();
        let tail = &rest[label_end..];
        let efi_path = extract_file_path(tail);
        let kind = efi_path
            .as_deref()
            .map(BootloaderKind::classify_efi_path)
            .unwrap_or(BootloaderKind::Other);
        entries.push(BootEntry {
            id,
            label,
            kind,
            efi_path,
            active,
        });
    }
    Ok(entries)
}

/// Pull the first `File(...)` payload out of an efibootmgr device path.
fn extract_file_path(tail: &str) -> Option<String> {
    let start = tail.find("File(")? + 5;
    let end = tail[start..].find(')')? + start;
    Some(tail[start..end].to_string())
}

/// Bootloader installation backend.
pub struct BootloaderInstall {
    efibootmgr: PathBuf,
    grub_install: PathBuf,
    kernel_install: PathBuf,
    /// Root filesystem prefix for config checks ("" = real /).
    root: PathBuf,
}

impl BootloaderInstall {
    pub fn new() -> Self {
        Self {
            efibootmgr: bin("SIGMAOS_EFIBOOTMGR", "efibootmgr"),
            grub_install: bin("SIGMAOS_GRUB_INSTALL", "grub-install"),
            kernel_install: bin("SIGMAOS_KERNEL_INSTALL", "kernel-install"),
            root: PathBuf::from("/"),
        }
    }

    /// Test/override constructor.
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        let mut s = Self::new();
        s.root = root.into();
        s
    }

    fn run(&self, tool: &'static str, bin: &Path, args: &[String]) -> Result<String, BootError> {
        let out = Command::new(bin)
            .args(args)
            .output()
            .map_err(|_| BootError::BackendNotFound(tool))?;
        if !out.status.success() {
            return Err(BootError::BackendFailed {
                tool,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// `efibootmgr` output, or NotUEFI when the tool/kernel refuses.
    pub fn efibootmgr(&self) -> Result<String, BootError> {
        self.run("efibootmgr", &self.efibootmgr, &[])
    }

    /// Parsed UEFI entries.
    pub fn entries(&self) -> Result<Vec<BootEntry>, BootError> {
        parse_efibootmgr(&self.efibootmgr()?)
    }

    /// The currently-booted entry (BootCurrent), if identifiable.
    pub fn current(&self) -> Result<Option<BootEntry>, BootError> {
        let text = self.efibootmgr()?;
        let cur = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("BootCurrent:"))
            .map(str::trim)
            .ok_or_else(|| BootError::Parse("no BootCurrent line".into()))?;
        let cur = cur
            .trim_end_matches(|c: char| c == '*' || c.is_whitespace())
            .to_string();
        let want = if cur.starts_with("Boot") {
            cur
        } else {
            format!("Boot{cur}")
        };
        Ok(self.entries()?.into_iter().find(|e| e.id == want))
    }

    /// Detected bootloader kind of the running system.
    pub fn active_kind(&self) -> Result<Option<BootloaderKind>, BootError> {
        Ok(self.current()?.map(|e| e.kind))
    }

    /// On-disk loader presence under the root prefix.
    pub fn on_disk(&self) -> Vec<(&'static str, bool)> {
        let r = &self.root;
        vec![
            ("grub.cfg", r.join("boot/grub/grub.cfg").exists()),
            (
                "systemd-boot loader.conf",
                r.join("boot/loader/loader.conf").exists()
                    || r.join("efi/loader/loader.conf").exists(),
            ),
            (
                "refind.conf",
                r.join("boot/EFI/refind/refind.conf").exists()
                    || r.join("efi/EFI/refind/refind.conf").exists(),
            ),
            (
                "shim",
                r.join("boot/efi/EFI/BOOT/BOOTX64.EFI").exists()
                    || r.join("efi/EFI/BOOT/BOOTX64.EFI").exists(),
            ),
        ]
    }

    /// Install GRUB for UEFI: `grub-install --target --efi-directory
    /// --bootloader-id`. Requires root in practice.
    pub fn install_grub(&self, efi_dir: &str, bootloader_id: &str) -> Result<String, BootError> {
        self.run(
            "grub-install",
            &self.grub_install,
            &[
                "--target=x86_64-efi".into(),
                format!("--efi-directory={efi_dir}"),
                format!("--bootloader-id={bootloader_id}"),
                "--recheck".into(),
            ],
        )
        .map(|_| format!("grub installed to {efi_dir} as {bootloader_id}"))
    }

    /// Install systemd-boot entries via `kernel-install add`.
    pub fn kernel_install_add(&self, kver: &str, opts: &str) -> Result<String, BootError> {
        if kver.trim().is_empty() || kver.contains(' ') {
            return Err(BootError::Parse(format!("bad kernel version {kver:?}")));
        }
        self.run(
            "kernel-install",
            &self.kernel_install,
            &["add".into(), kver.to_string(), opts.to_string()],
        )
    }

    /// `kernel-install remove`.
    pub fn kernel_install_remove(&self, kver: &str) -> Result<String, BootError> {
        if kver.trim().is_empty() || kver.contains(' ') {
            return Err(BootError::Parse(format!("bad kernel version {kver:?}")));
        }
        self.run(
            "kernel-install",
            &self.kernel_install,
            &["remove".into(), kver.to_string()],
        )
    }
}

impl Default for BootloaderInstall {
    fn default() -> Self {
        Self::new()
    }
}

fn bin(env: &str, default: &str) -> PathBuf {
    std::env::var_os(env)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(default))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EFI_OUT: &str = "\
BootCurrent: 0000
Timeout: 0 seconds
BootOrder: 0000,2001
Boot0000* ubuntu\tHD(1,GPT,abc,0x800,0x100000)/File(\\EFI\\ubuntu\\shimx64.efi) File(.x)
Boot2001* EFI USB Device\tRC
";

    #[test]
    fn test_parse_entries() {
        let es = parse_efibootmgr(EFI_OUT).unwrap();
        assert_eq!(es.len(), 2);
        assert_eq!(es[0].id, "Boot0000");
        assert!(es[0].active);
        assert_eq!(es[0].kind, BootloaderKind::Shim);
        assert_eq!(es[1].kind, BootloaderKind::Other);
    }

    #[test]
    fn test_classify_paths() {
        assert_eq!(
            BootloaderKind::classify_efi_path("\\EFI\\ubuntu\\shimx64.efi"),
            BootloaderKind::Shim
        );
        assert_eq!(
            BootloaderKind::classify_efi_path("/EFI/arch/grubx64.efi"),
            BootloaderKind::Grub
        );
        assert_eq!(
            BootloaderKind::classify_efi_path("EFI\\systemd\\systemd-bootx64.efi"),
            BootloaderKind::SystemdBoot
        );
        assert_eq!(
            BootloaderKind::classify_efi_path("EFI\\refind\\refind_x64.efi"),
            BootloaderKind::RefInd
        );
    }

    #[test]
    fn test_current_from_stub() {
        let dir = std::env::temp_dir().join(format!("sigmaos-boot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("efibootmgr");
        std::fs::write(&stub, "#!/bin/sh\nprintf '%s' \"$FAKE_EFI\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("SIGMAOS_EFIBOOTMGR", &stub);
        std::env::set_var("FAKE_EFI", EFI_OUT);
        let bi = BootloaderInstall::new();
        let cur = bi.current().unwrap().unwrap();
        assert_eq!(cur.id, "Boot0000");
        assert_eq!(bi.active_kind().unwrap(), Some(BootloaderKind::Shim));
        std::env::remove_var("SIGMAOS_EFIBOOTMGR");
        std::env::remove_var("FAKE_EFI");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_on_disk_detection() {
        let dir = std::env::temp_dir().join(format!("sigmaos-bootdisk-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("boot/grub")).unwrap();
        std::fs::write(dir.join("boot/grub/grub.cfg"), "set timeout=5\n").unwrap();
        let bi = BootloaderInstall::with_root(&dir);
        let disk = bi.on_disk();
        assert!(disk.iter().any(|(n, p)| *n == "grub.cfg" && *p));
        assert!(disk
            .iter()
            .any(|(n, p)| *n == "systemd-boot loader.conf" && !*p));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
