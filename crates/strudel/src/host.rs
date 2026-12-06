use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use strudel_core::config::{MacOsRelease, SmbiosIdentity, VmConfig, VmRegistry};
use strudel_core::smbios::{generate_smbios, IMAC_19_1};
use strudel_core::state::HostDiagnostics;

pub fn data_root() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("strudel");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".local/share/strudel")
}

pub fn runtime_root() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("strudel");
        }
    }
    PathBuf::from("/tmp/strudel-runtime")
}

pub fn registry_path() -> PathBuf {
    data_root().join("registry.json")
}

/// Returns Strudel's 120 Hz patched QEMU binary if installed (`~/.local/bin/strudel-qemu-x86_64`),
/// otherwise falls back to the system `qemu-system-x86_64`.
pub fn locate_qemu_binary() -> PathBuf {
    if let Ok(env_bin) = std::env::var("STRUDEL_QEMU") {
        let p = PathBuf::from(env_bin);
        if p.exists() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("strudel-qemu-x86_64");
            if sibling.exists() {
                return sibling;
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let local = PathBuf::from(home).join(".local/bin/strudel-qemu-x86_64");
        if local.exists() {
            return local;
        }
    }
    PathBuf::from("qemu-system-x86_64")
}

/// Locates OVMF_CODE_4M.fd and template OpenCore.qcow2 / OVMF_VARS-1920x1080.fd.
/// Automatically caches templates into `~/.local/share/strudel/templates/` on first discovery
/// so Strudel becomes self-contained even if the original repo moves.
pub fn locate_template_assets() -> Option<TemplateAssets> {
    let cached_dir = data_root().join("templates");
    let cached = TemplateAssets {
        ovmf_code: cached_dir.join("OVMF_CODE_4M.fd"),
        ovmf_vars: cached_dir.join("OVMF_VARS-1920x1080.fd"),
        opencore_template: cached_dir.join("OpenCore.qcow2"),
    };
    if cached.ovmf_code.exists() && cached.ovmf_vars.exists() && cached.opencore_template.exists() {
        return Some(cached);
    }

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let candidates = [
        std::env::current_dir().ok().map(|d| d.join("OSX-KVM")),
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|p| p.join("OSX-KVM"))),
        home.as_ref().map(|h| h.join("Projects/strudel/OSX-KVM")),
        home.as_ref().map(|h| h.join("Projects/macvm/OSX-KVM")),
    ];

    for dir in candidates.into_iter().flatten() {
        let ovmf_code = dir.join("OVMF_CODE_4M.fd");
        let ovmf_vars = dir.join("OVMF_VARS-1920x1080.fd");
        let opencore = dir.join("OpenCore/OpenCore.qcow2");
        if ovmf_code.exists() && ovmf_vars.exists() && opencore.exists() {
            if fs::create_dir_all(&cached_dir).is_ok()
                && fs::copy(&ovmf_code, &cached.ovmf_code).is_ok()
                && fs::copy(&ovmf_vars, &cached.ovmf_vars).is_ok()
                && fs::copy(&opencore, &cached.opencore_template).is_ok()
            {
                return Some(cached);
            }
            return Some(TemplateAssets {
                ovmf_code,
                ovmf_vars,
                opencore_template: opencore,
            });
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct TemplateAssets {
    pub ovmf_code: PathBuf,
    pub ovmf_vars: PathBuf,
    pub opencore_template: PathBuf,
}

pub fn random_seed() -> u64 {
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        let mut buf = [0u8; 8];
        if f.read_exact(&mut buf).is_ok() {
            return u64::from_le_bytes(buf);
        }
    }
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x57ab_1234_9876_fedc)
}

pub fn probe_host_diagnostics() -> HostDiagnostics {
    let kvm_path = Path::new("/dev/kvm");
    let has_kvm = kvm_path.exists();
    let kvm_accessible = has_kvm
        && OpenOptions::new()
            .read(true)
            .write(true)
            .open(kvm_path)
            .is_ok();

    let ignore_msrs = fs::read_to_string("/sys/module/kvm/parameters/ignore_msrs")
        .map(|s| matches!(s.trim(), "Y" | "y" | "1"))
        .unwrap_or(false);

    let qemu_bin = locate_qemu_binary();
    let is_patched = qemu_bin
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n == "strudel-qemu-x86_64")
        .unwrap_or(false);
    let qemu_out = Command::new(&qemu_bin).arg("--version").output();
    let (has_qemu, qemu_version) = match qemu_out {
        Ok(o) if o.status.success() => {
            let mut line = String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if is_patched {
                line.push_str(" (Strudel 120 Hz)");
            }
            (true, Some(line))
        }
        _ => (false, None),
    };

    let (has_pipewire, cameras, microphones) = probe_pipewire();

    HostDiagnostics {
        has_kvm,
        kvm_accessible,
        ignore_msrs,
        has_qemu,
        qemu_version,
        has_pipewire,
        cameras,
        microphones,
    }
}

fn probe_pipewire() -> (bool, Vec<String>, Vec<String>) {
    let Ok(out) = Command::new("wpctl").arg("status").output() else {
        return (false, Vec::new(), Vec::new());
    };
    if !out.status.success() {
        return (false, Vec::new(), Vec::new());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut section = "";
    let mut subsection = "";
    let mut cameras = Vec::new();
    let mut microphones = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "Audio" {
            section = "Audio";
            subsection = "";
            continue;
        }
        if trimmed == "Video" {
            section = "Video";
            subsection = "";
            continue;
        }
        if trimmed == "Settings" {
            section = "Settings";
            subsection = "";
            continue;
        }
        if trimmed.contains("Sources:") {
            subsection = "Sources";
            continue;
        }
        if trimmed.contains("Sinks:")
            || trimmed.contains("Devices:")
            || trimmed.contains("Filters:")
            || trimmed.contains("Streams:")
        {
            subsection = "";
            continue;
        }
        if subsection == "Sources" {
            if let Some(name) = parse_wpctl_source_name(trimmed) {
                if section == "Video" {
                    cameras.push(name);
                } else if section == "Audio" {
                    microphones.push(name);
                }
            }
        }
    }

    (true, cameras, microphones)
}

fn parse_wpctl_source_name(line: &str) -> Option<String> {
    // Example: "│  *  117. Built-in Front Camera" or "│  *   89. Core Ultra ... [vol: 1.00]"
    let cleaned = line.trim_start_matches(['│', '├', '└', '─', ' ', '*']);
    let dot_pos = cleaned.find('.')?;
    let id_part = cleaned[..dot_pos].trim();
    if id_part.is_empty() || !id_part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let rest = cleaned[dot_pos + 1..].trim();
    let name = rest.split('[').next().unwrap_or(rest).trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

pub fn load_or_seed_registry() -> VmRegistry {
    let path = registry_path();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(reg) = serde_json::from_str::<VmRegistry>(&raw) {
            if !reg.vms.is_empty() {
                return reg;
            }
        }
    }

    // Auto-import pre-existing macOS Sonoma VM from ./work if present
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let seed_candidates = [
        std::env::current_dir().ok().map(|d| d.join("work")),
        home.as_ref().map(|h| h.join("Projects/strudel/work")),
        home.as_ref().map(|h| h.join("Projects/macvm/work")),
    ];

    for work_dir in seed_candidates.into_iter().flatten() {
        if work_dir.join("OpenCore.qcow2").exists() && work_dir.join("mac_hdd_ng.img").exists() {
            let smbios = load_seed_smbios(&work_dir.join("smbios.json"))
                .unwrap_or_else(|| generate_smbios(IMAC_19_1, random_seed()));
            let vm = VmConfig {
                id: "sonoma-facetime".into(),
                name: "macOS Sonoma".into(),
                release: MacOsRelease::Sonoma14,
                ram_mib: 12288,
                cpu_cores: 8,
                disk_gib: 100,
                smbios,
                attach_installer: work_dir.join("BaseSystem.img").exists(),
                audio_enabled: true,
                camera_bridge_enabled: false,
                mic_bridge_enabled: false,
                display_resolution: strudel_core::config::DEFAULT_DISPLAY_RESOLUTION.into(),
                guest_optimizations: Default::default(),
                data_dir: work_dir,
            };
            let reg = VmRegistry { vms: vec![vm] };
            let _ = save_registry(&reg);
            return reg;
        }
    }

    VmRegistry::default()
}

fn load_seed_smbios(path: &Path) -> Option<SmbiosIdentity> {
    let raw = fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    Some(SmbiosIdentity {
        product_name: val.get("SystemProductName")?.as_str()?.to_string(),
        serial: val.get("SystemSerialNumber")?.as_str()?.to_string(),
        mlb: val.get("MLB")?.as_str()?.to_string(),
        uuid: val.get("SystemUUID")?.as_str()?.to_string(),
        mac_address: val.get("MAC")?.as_str()?.to_string(),
    })
}

pub fn save_registry(reg: &VmRegistry) -> Result<(), String> {
    let root = data_root();
    fs::create_dir_all(&root).map_err(|e| format!("failed to create {}: {e}", root.display()))?;
    let json = serde_json::to_string_pretty(reg)
        .map_err(|e| format!("failed to serialize registry: {e}"))?;
    fs::write(registry_path(), json).map_err(|e| format!("failed to write registry: {e}"))
}

/// Requests elevation via `pkexec` to enable `kvm.ignore_msrs=1` immediately.
pub fn enable_kvm_ignore_msrs_via_pkexec() -> Result<(), String> {
    let status = Command::new("pkexec")
        .args([
            "sh",
            "-c",
            "modprobe kvm && echo 1 > /sys/module/kvm/parameters/ignore_msrs && echo 0 > /sys/module/kvm/parameters/report_ignored_msrs",
        ])
        .status()
        .map_err(|e| format!("failed to run pkexec: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("pkexec exited with status {status}"))
    }
}
