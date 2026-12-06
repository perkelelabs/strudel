use crate::config::SmbiosIdentity;

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// OpenCore ScanPolicy bitmask:
///   0x00000001 = OC_SCAN_FILE_SYSTEM_LOCK
///   0x00000100 = OC_SCAN_ALLOW_FS_APFS (macOS system & installer volumes)
///   0x00000200 = OC_SCAN_ALLOW_FS_HFS  (macOS Base System recovery image)
/// Excludes FAT32 ESP (`EFI`), eliminating the infinite OpenCore self-boot loop!
pub const OPENCORE_SCAN_POLICY_MACOS_ONLY: u32 = 0x0000_0301; // 769

/// Patches OpenCore `config.plist` XML by:
/// 1. Replacing the 5 SMBIOS fields inside `<key>PlatformInfo</key>` -> `<key>Generic</key>`.
/// 2. Setting `<key>ScanPolicy</key>` under `<key>Misc</key>` -> `<key>Security</key>` to `769`
///    (APFS + HFS only) so OpenCore never shows or auto-loops on its own `EFI` entry.
/// 3. Setting `<key>ShowPicker</key>` under `<key>Misc</key>` -> `<key>Boot</key>` to `<false/>`
///    so mouse movement never cancels OpenCore's timeout and macOS boots straight away.
/// 4. Setting `<key>Resolution</key>` under `<key>UEFI</key>` -> `<key>Output</key>` to the
///    configured UEFI GOP resolution (e.g. `1920x1200` or `2560x1600`).
pub fn patch_opencore_plist(
    xml: &str,
    smbios: &SmbiosIdentity,
    resolution: &str,
) -> Result<String, String> {
    let rom = smbios.rom_bytes()?;
    let rom_b64 = base64_encode(&rom);

    let platform_pos = xml
        .find("<key>PlatformInfo</key>")
        .ok_or("missing <key>PlatformInfo</key> in config.plist")?;
    let generic_rel = xml[platform_pos..]
        .find("<key>Generic</key>")
        .ok_or("missing <key>Generic</key> under PlatformInfo")?;
    let generic_pos = platform_pos + generic_rel;

    let dict_start_rel = xml[generic_pos..]
        .find("<dict>")
        .ok_or("missing <dict> under Generic")?;
    let dict_start = generic_pos + dict_start_rel;
    let dict_end_rel = xml[dict_start..]
        .find("</dict>")
        .ok_or("missing </dict> under Generic")?;
    let dict_end = dict_start + dict_end_rel + "</dict>".len();

    let mut section = xml[dict_start..dict_end].to_string();
    section = replace_plist_value(&section, "MLB", "string", &smbios.mlb)?;
    section = replace_plist_value(&section, "ROM", "data", &rom_b64)?;
    section = replace_plist_value(&section, "SystemProductName", "string", &smbios.product_name)?;
    section = replace_plist_value(&section, "SystemSerialNumber", "string", &smbios.serial)?;
    section = replace_plist_value(&section, "SystemUUID", "string", &smbios.uuid)?;

    let mut out = String::with_capacity(xml.len() + 64);
    out.push_str(&xml[..dict_start]);
    out.push_str(&section);
    out.push_str(&xml[dict_end..]);

    // Patch Misc -> Security -> ScanPolicy = 769 (APFS + HFS only)
    if let Some(sec_pos) = out.find("<key>Security</key>") {
        if let Some(d_rel) = out[sec_pos..].find("<dict>") {
            let d_start = sec_pos + d_rel;
            if let Some(d_end_rel) = out[d_start..].find("</dict>") {
                let d_end = d_start + d_end_rel + "</dict>".len();
                let sec = &out[d_start..d_end];
                if let Ok(patched_sec) = replace_plist_value(
                    sec,
                    "ScanPolicy",
                    "integer",
                    &OPENCORE_SCAN_POLICY_MACOS_ONLY.to_string(),
                ) {
                    let mut next = String::with_capacity(out.len() + 16);
                    next.push_str(&out[..d_start]);
                    next.push_str(&patched_sec);
                    next.push_str(&out[d_end..]);
                    out = next;
                }
            }
        }
    }

    // Patch Misc -> Boot -> ShowPicker = <false/> so OpenCore jumps straight into macOS
    if let Some(misc_pos) = out.find("<key>Misc</key>") {
        if let Some(boot_rel) = out[misc_pos..].find("<key>Boot</key>") {
            let boot_pos = misc_pos + boot_rel;
            if let Some(d_rel) = out[boot_pos..].find("<dict>") {
                let d_start = boot_pos + d_rel;
                if let Some(d_end_rel) = out[d_start..].find("</dict>") {
                    let d_end = d_start + d_end_rel + "</dict>".len();
                    let boot_sec = &out[d_start..d_end];
                    if let Ok(patched_boot) = replace_plist_bool(boot_sec, "ShowPicker", false) {
                        let mut next = String::with_capacity(out.len() + 16);
                        next.push_str(&out[..d_start]);
                        next.push_str(&patched_boot);
                        next.push_str(&out[d_end..]);
                        out = next;
                    }
                }
            }
        }
    }

    // Patch UEFI -> Output -> Resolution so macOS boots at crisp 1920x1200 / 2560x1600 GOP resolution
    if !resolution.trim().is_empty() {
        if let Some(uefi_pos) = out.find("<key>UEFI</key>") {
            if let Some(out_rel) = out[uefi_pos..].find("<key>Output</key>") {
                let out_pos = uefi_pos + out_rel;
                if let Some(d_rel) = out[out_pos..].find("<dict>") {
                    let d_start = out_pos + d_rel;
                    if let Some(d_end_rel) = out[d_start..].find("</dict>") {
                        let d_end = d_start + d_end_rel + "</dict>".len();
                        let output_sec = &out[d_start..d_end];
                        if let Ok(patched_out) =
                            replace_plist_value(output_sec, "Resolution", "string", resolution)
                        {
                            let mut next = String::with_capacity(out.len() + 32);
                            next.push_str(&out[..d_start]);
                            next.push_str(&patched_out);
                            next.push_str(&out[d_end..]);
                            out = next;
                        }
                    }
                }
            }
        }
    }

    Ok(out)
}

fn replace_plist_bool(section: &str, key: &str, val: bool) -> Result<String, String> {
    let needle = format!("<key>{key}</key>");
    let key_pos = section
        .find(&needle)
        .ok_or_else(|| format!("missing key '{key}'"))?;
    let after_key = key_pos + needle.len();
    let rest = &section[after_key..];
    let true_pos = rest.find("<true/>");
    let false_pos = rest.find("<false/>");
    let (rel_start, old_len) = match (true_pos, false_pos) {
        (Some(t), Some(f)) => {
            if t < f {
                (t, "<true/>".len())
            } else {
                (f, "<false/>".len())
            }
        }
        (Some(t), None) => (t, "<true/>".len()),
        (None, Some(f)) => (f, "<false/>".len()),
        (None, None) => return Err(format!("missing bool tag after '{key}'")),
    };
    let start = after_key + rel_start;
    let replacement = if val { "<true/>" } else { "<false/>" };
    let mut out = String::with_capacity(section.len() + 8);
    out.push_str(&section[..start]);
    out.push_str(replacement);
    out.push_str(&section[start + old_len..]);
    Ok(out)
}

fn replace_plist_value(
    section: &str,
    key: &str,
    tag: &str,
    new_val: &str,
) -> Result<String, String> {
    let needle = format!("<key>{key}</key>");
    let key_pos = section
        .find(&needle)
        .ok_or_else(|| format!("missing key '{key}' in PlatformInfo/Generic"))?;
    let after_key = key_pos + needle.len();
    let open_tag = format!("<{tag}>");
    let close_tag = format!("</{tag}>");

    let open_rel = section[after_key..]
        .find(&open_tag)
        .ok_or_else(|| format!("missing {open_tag} after key '{key}'"))?;
    let val_start = after_key + open_rel + open_tag.len();
    let close_rel = section[val_start..]
        .find(&close_tag)
        .ok_or_else(|| format!("missing {close_tag} for key '{key}'"))?;
    let val_end = val_start + close_rel;

    let mut out = String::with_capacity(section.len() + new_val.len());
    out.push_str(&section[..val_start]);
    out.push_str(new_val);
    out.push_str(&section[val_end..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>Misc</key>
    <dict>
        <key>Boot</key>
        <dict>
            <key>ShowPicker</key>
            <true/>
        </dict>
        <key>Security</key>
        <dict>
            <key>ScanPolicy</key>
            <integer>0</integer>
        </dict>
    </dict>
    <key>PlatformInfo</key>
    <dict>
        <key>Automatic</key>
        <true/>
        <key>Generic</key>
        <dict>
            <key>MLB</key>
            <string>M0000000000000001</string>
            <key>ROM</key>
            <data>ESIzRFVm</data>
            <key>SystemProductName</key>
            <string>iMac19,1</string>
            <key>SystemSerialNumber</key>
            <string>W00000000001</string>
            <key>SystemUUID</key>
            <string>00000000-0000-0000-0000-000000000000</string>
        </dict>
    </dict>
    <key>UEFI</key>
    <dict>
        <key>Output</key>
        <dict>
            <key>Resolution</key>
            <string></string>
        </dict>
    </dict>
</dict>
</plist>"#;

    #[test]
    fn base64_matches_standard() {
        assert_eq!(base64_encode(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]), "ESIzRFVm");
        assert_eq!(base64_encode(&[0x3c, 0x22, 0xfb, 0xf6, 0x3c, 0xb1]), "PCL79jyx");
    }

    #[test]
    fn patches_all_smbios_fields() {
        let id = SmbiosIdentity {
            product_name: "iMac19,1".into(),
            serial: "C02YR0A9JV3Q".into(),
            mlb: "C02921108QXLNV9A8".into(),
            uuid: "A7422431-7DA8-417E-907F-86AC76DE6291".into(),
            mac_address: "3c:22:fb:f6:3c:b1".into(),
        };
        let patched = patch_opencore_plist(SAMPLE_PLIST, &id, "1920x1200").unwrap();
        assert!(patched.contains("<string>C02YR0A9JV3Q</string>"));
        assert!(patched.contains("<string>C02921108QXLNV9A8</string>"));
        assert!(patched.contains("<string>A7422431-7DA8-417E-907F-86AC76DE6291</string>"));
        assert!(patched.contains("<data>PCL79jyx</data>"));
        assert!(patched.contains("<integer>769</integer>"));
        assert!(patched.contains("<false/>"));
        assert!(patched.contains("<string>1920x1200</string>"));
        assert!(!patched.contains("W00000000001"));
    }
}
