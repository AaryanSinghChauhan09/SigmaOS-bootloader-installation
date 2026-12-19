// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]
//! SigmaOS-bootloader-installation — bootloader CLI.
//!
//! Commands:
//!   bootloader status              Detected + on-disk loaders
//!   bootloader entries             List UEFI boot entries
//!   bootloader current             Currently-booted entry
//!   bootloader install-grub EFI_DIR [ID]   Install GRUB (root)
//!   bootloader kinstall ADD KVER OPTS      kernel-install add
//!   bootloader kremove KVER                kernel-install remove
//!
//! Backends: efibootmgr, grub-install, kernel-install — all
//! env-overridable (SIGMAOS_EFIBOOTMGR, SIGMAOS_GRUB_INSTALL,
//! SIGMAOS_KERNEL_INSTALL).

use std::process::ExitCode;

use bootloader_installation::BootloaderInstall;

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-bootloader-installation: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: sigmaos-bootloader-installation <command>\n\
         \n\
         commands:\n\
         \x20 status\n\
         \x20 entries\n\
         \x20 current\n\
         \x20 install-grub EFI_DIR [BOOTLOADER_ID]\n\
         \x20 kinstall ADD KVER OPTS\n\
         \x20 kremove KVER";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        help();
    }
    let bi = BootloaderInstall::new();
    match args[0].as_str() {
        "status" => {
            match bi.active_kind() {
                Ok(Some(k)) => println!("active bootloader: {}", k.name()),
                Ok(None) => println!("active bootloader: unknown"),
                Err(e) => println!("active bootloader: error ({e})"),
            }
            for (name, present) in bi.on_disk() {
                println!("on-disk {name}: {}", if present { "yes" } else { "no" });
            }
            ExitCode::SUCCESS
        }
        "entries" => match bi.entries() {
            Ok(es) => {
                for e in es {
                    println!(
                        "{}{} {} [{}] {}",
                        e.id,
                        if e.active { "*" } else { " " },
                        e.label,
                        e.kind.name(),
                        e.efi_path.as_deref().unwrap_or("-")
                    );
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "current" => match bi.current() {
            Ok(Some(e)) => {
                println!("{} {} [{}]", e.id, e.label, e.kind.name());
                ExitCode::SUCCESS
            }
            Ok(None) => fail("current entry not found in efibootmgr output"),
            Err(e) => fail(e),
        },
        "install-grub" => {
            let Some(dir) = args.get(1) else { usage() };
            let id = args.get(2).map(String::as_str).unwrap_or("sigmaos");
            match bi.install_grub(dir, id) {
                Ok(msg) => {
                    println!("{msg}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "kinstall" => {
            let Some(kver) = args.get(2) else { usage() };
            let opts = args.get(3).map(String::as_str).unwrap_or("");
            match bi.kernel_install_add(kver, opts) {
                Ok(out) => {
                    print!("{out}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "kremove" => {
            let Some(kver) = args.get(1) else { usage() };
            match bi.kernel_install_remove(kver) {
                Ok(out) => {
                    print!("{out}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        _ => usage(),
    }
}
