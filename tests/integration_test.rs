// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]

use bootloader_installation::{parse_efibootmgr, BootloaderKind};

#[test]
fn classify_and_parse_efibootmgr_entries() {
    // Arrange
    let out =
        "BootCurrent: 0001\nBoot0001* SigmaOS\tHD(1,GPT,abc)/File(\\EFI\\sigmaos\\grubx64.efi)\n";

    // Act
    let entries = parse_efibootmgr(out).expect("parse efibootmgr");

    // Assert
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "Boot0001");
    assert_eq!(
        BootloaderKind::classify_efi_path("\\EFI\\sigmaos\\grubx64.efi"),
        BootloaderKind::Grub
    );
}
