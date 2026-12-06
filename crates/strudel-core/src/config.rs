use crate::guest_tools::GuestOptimizations;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MacOsRelease {
    Ventura13,
    Sonoma14,
    Sequoia15,
}

impl MacOsRelease {
    pub fn all() -> &'static [MacOsRelease] {
        &[
            MacOsRelease::Sonoma14,
            MacOsRelease::Ventura13,
            MacOsRelease::Sequoia15,
        ]
    }

    pub fn display_name(self) -> &'static str {
        match self {
            MacOsRelease::Ventura13 => "macOS 13 Ventura",
            MacOsRelease::Sonoma14 => "macOS 14 Sonoma (Recommended)",
            MacOsRelease::Sequoia15 => "macOS 15 Sequoia",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            MacOsRelease::Ventura13 => "ventura",
            MacOsRelease::Sonoma14 => "sonoma",
            MacOsRelease::Sequoia15 => "sequoia",
        }
    }

    pub fn board_id(self) -> &'static str {
        match self {
            MacOsRelease::Ventura13 => "Mac-4B682C642B45593E",
            MacOsRelease::Sonoma14 => "Mac-827FAC58A8FDFA22",
            MacOsRelease::Sequoia15 => "Mac-7BA5B2D9E42DDD94",
        }
    }

    pub fn recovery_os_type(self) -> &'static str {
        match self {
            MacOsRelease::Ventura13 => "latest",
            MacOsRelease::Sonoma14 => "default",
            MacOsRelease::Sequoia15 => "default",
        }
    }

    pub fn facetime_note(self) -> &'static str {
        match self {
            MacOsRelease::Sonoma14 => "Best compatibility with Apple ID and FaceTime on KVM.",
            MacOsRelease::Ventura13 => "Good Apple ID compatibility on KVM; older OS release.",
            MacOsRelease::Sequoia15 => {
                "Strict VM checks may block Apple ID and FaceTime login on KVM."
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmbiosIdentity {
    pub product_name: String,
    pub serial: String,
    pub mlb: String,
    pub uuid: String,
    pub mac_address: String,
}

impl SmbiosIdentity {
    pub fn rom_bytes(&self) -> Result<[u8; 6], String> {
        let parts: Vec<&str> = self.mac_address.split(':').collect();
        if parts.len() != 6 {
            return Err(format!("invalid MAC address: {}", self.mac_address));
        }
        let mut out = [0u8; 6];
        for (i, part) in parts.iter().enumerate() {
            out[i] = u8::from_str_radix(part, 16)
                .map_err(|_| format!("invalid hex byte '{part}' in MAC {}", self.mac_address))?;
        }
        Ok(out)
    }
}

pub const DEFAULT_DISPLAY_RESOLUTION: &str = "1920x1200";

pub const DISPLAY_RESOLUTIONS: &[(&str, &str)] = &[
    ("1920x1200", "1920x1200 (16:10 Sharp - Recommended)"),
    ("2560x1600", "2560x1600 (16:10 Ultra Sharp)"),
    ("1920x1080", "1920x1080 (16:9 Full HD)"),
    ("1680x1050", "1680x1050 (16:10)"),
    ("1440x900", "1440x900 (16:10)"),
    ("1280x800", "1280x800 (16:10 Compact)"),
];

fn default_display_resolution() -> String {
    DEFAULT_DISPLAY_RESOLUTION.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmConfig {
    pub id: String,
    pub name: String,
    pub release: MacOsRelease,
    pub ram_mib: u32,
    pub cpu_cores: u32,
    pub disk_gib: u32,
    pub smbios: SmbiosIdentity,
    pub attach_installer: bool,
    pub audio_enabled: bool,
    pub camera_bridge_enabled: bool,
    #[serde(default)]
    pub mic_bridge_enabled: bool,
    #[serde(default = "default_display_resolution")]
    pub display_resolution: String,
    #[serde(default)]
    pub guest_optimizations: GuestOptimizations,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmPaths {
    pub data_dir: PathBuf,
    pub disk_image: PathBuf,
    pub opencore_image: PathBuf,
    pub ovmf_code: PathBuf,
    pub ovmf_vars: PathBuf,
    pub installer_image: PathBuf,
    pub tools_image: PathBuf,
    pub thumbnail_image: PathBuf,
    pub qmp_socket: PathBuf,
    pub vnc_socket: PathBuf,
    pub usbredir_socket: PathBuf,
    pub mic_socket: PathBuf,
}

impl VmConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("VM name cannot be empty".into());
        }
        if self.ram_mib < 4096 {
            return Err("macOS requires at least 4096 MiB of RAM".into());
        }
        if !matches!(self.cpu_cores, 2 | 4 | 8 | 16) {
            return Err("CPU cores must be a power of two (2, 4, 8, or 16)".into());
        }
        if self.disk_gib < 40 {
            return Err("Disk size must be at least 40 GiB".into());
        }
        self.smbios.rom_bytes()?;
        Ok(())
    }

    pub fn paths(&self, runtime_dir: &Path, ovmf_code: &Path) -> VmPaths {
        let sock_prefix = runtime_dir.join(&self.id);
        VmPaths {
            data_dir: self.data_dir.clone(),
            disk_image: self.data_dir.join("mac_hdd_ng.img"),
            opencore_image: self.data_dir.join("OpenCore.qcow2"),
            ovmf_code: ovmf_code.to_path_buf(),
            ovmf_vars: self.data_dir.join("OVMF_VARS.fd"),
            installer_image: self.data_dir.join("BaseSystem.img"),
            tools_image: self.data_dir.join("StrudelTools.img"),
            thumbnail_image: self.data_dir.join("thumbnail.png"),
            qmp_socket: sock_prefix.with_extension("qmp.sock"),
            vnc_socket: sock_prefix.with_extension("vnc.sock"),
            usbredir_socket: sock_prefix.with_extension("usb.sock"),
            mic_socket: sock_prefix.with_extension("mic.sock"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmRegistry {
    pub vms: Vec<VmConfig>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_vm() -> VmConfig {
        VmConfig {
            id: "sonoma-1".into(),
            name: "Sonoma FaceTime".into(),
            release: MacOsRelease::Sonoma14,
            ram_mib: 8192,
            cpu_cores: 4,
            disk_gib: 100,
            smbios: SmbiosIdentity {
                product_name: "iMac19,1".into(),
                serial: "C02YR0A9JV3Q".into(),
                mlb: "C02921108QXLNV9A8".into(),
                uuid: "A7422431-7DA8-417E-907F-86AC76DE6291".into(),
                mac_address: "3c:22:fb:f6:3c:b1".into(),
            },
            attach_installer: true,
            audio_enabled: true,
            camera_bridge_enabled: false,
            mic_bridge_enabled: false,
            display_resolution: DEFAULT_DISPLAY_RESOLUTION.into(),
            guest_optimizations: GuestOptimizations::default(),
            data_dir: PathBuf::from("/tmp/vm1"),
        }
    }

    #[test]
    fn valid_config_passes() {
        let vm = sample_vm();
        assert!(vm.validate().is_ok());
        assert_eq!(vm.smbios.rom_bytes().unwrap(), [0x3c, 0x22, 0xfb, 0xf6, 0x3c, 0xb1]);
    }

    #[test]
    fn rejects_non_power_of_two_cores() {
        let mut vm = sample_vm();
        vm.cpu_cores = 3;
        assert!(vm.validate().is_err());
    }

    #[test]
    fn rejects_low_ram() {
        let mut vm = sample_vm();
        vm.ram_mib = 2048;
        assert!(vm.validate().is_err());
    }

    #[test]
    fn registry_json_roundtrip() {
        let reg = VmRegistry { vms: vec![sample_vm()] };
        let json = serde_json::to_string_pretty(&reg).unwrap();
        let parsed: VmRegistry = serde_json::from_str(&json).unwrap();
        assert_eq!(reg, parsed);
    }
}
