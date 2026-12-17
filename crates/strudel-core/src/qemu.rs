use crate::config::{VmConfig, VmPaths};
use crate::guest_tools::{GUEST_BRIDGE_IP, GUEST_BRIDGE_PORT};
use serde_json::Value;

/// Builds the full `qemu-system-x86_64` argument vector for a Strudel macOS VM.
/// Display is exposed over a local VNC Unix socket for Strudel's embedded GTK4 RFB viewer,
/// control over a QMP Unix socket, audio over host PipeWire, a hot-pluggable
/// `usb-redir` channel on xHCI for Strudel's built-in PipeWire camera/mic USB bridge,
/// and an optional loopback `guestfwd` channel + read-only `StrudelTools.img` USB drive
/// for live macOS guest optimization and clipboard sync.
pub fn build_qemu_args(
    config: &VmConfig,
    paths: &VmPaths,
    guest_bridge_port: Option<u16>,
) -> Vec<String> {
    let mut args = Vec::new();

    // Present physical cores without fake SMT siblings (modern hybrid Intel CPUs have threads=1,
    // and fake threads=2 hurts XNU scheduler placement under host load).
    let (smp_cores, smp_threads) = (config.cpu_cores, 1);
    args.extend([
        // Ensure custom-built strudel-qemu-x86_64 finds Fedora's system ROMs (efi-virtio.rom, vgabios, kvmvapic)
        "-L".into(),
        "/usr/share/qemu".into(),
        "-L".into(),
        "/usr/share/ipxe/qemu".into(),
        "-L".into(),
        "/usr/share/seavgabios".into(),
        "-L".into(),
        "/usr/share/seabios".into(),
        "-enable-kvm".into(),
        "-m".into(),
        config.ram_mib.to_string(),
        "-cpu".into(),
        "Skylake-Client,-hle,-rtm,kvm=on,vendor=GenuineIntel,+invtsc,vmware-cpuid-freq=on,+ssse3,+sse4.2,+popcnt,+avx,+avx2,+aes,+xsave,+xsaveopt,check".into(),
        "-machine".into(),
        "q35".into(),
        "-smp".into(),
        format!(
            "{},cores={},threads={},sockets=1",
            config.cpu_cores, smp_cores, smp_threads
        ),
        "-device".into(),
        "isa-applesmc,osk=ourhardworkbythesewordsguardedpleasedontsteal(c)AppleComputerInc".into(),
        "-smbios".into(),
        "type=2".into(),
        "-drive".into(),
        format!(
            "if=pflash,format=raw,readonly=on,file={}",
            paths.ovmf_code.display()
        ),
        "-drive".into(),
        format!("if=pflash,format=raw,file={}", paths.ovmf_vars.display()),
    ]);

    // USB 3.0 xHCI controller (p2=8,p3=8 gives 8 USB2 + 8 USB3 root ports so QEMU never
    // auto-inserts a 12 Mb/s USB 1.1 hub that stalls AppleUSBXHCI during macOS Sonoma boot).
    args.extend([
        "-device".into(),
        "qemu-xhci,id=xhci,p2=8,p3=8".into(),
        "-device".into(),
        "usb-kbd,bus=xhci.0".into(),
        "-device".into(),
        "usb-tablet,bus=xhci.0".into(),
    ]);

    // PipeWire speaker audio via native macOS USB Audio
    if config.audio_enabled {
        args.extend([
            "-audiodev".into(),
            "pipewire,id=snd0".into(),
            "-device".into(),
            "usb-audio,bus=xhci.0,audiodev=snd0".into(),
        ]);
    }

    // Hot-pluggable userspace USB redirection channels on xHCI:
    //   usbredirdev0 -> Strudel Virtual UVC 1.1 Camera (PipeWire, 3072-byte single-TRB bulk)
    //   usbredirdev1 -> Strudel Virtual UAC 1.0 Microphone (PipeWire, 48 kHz mono)
    args.extend([
        "-chardev".into(),
        format!(
            "socket,id=usbredir0,server=on,wait=off,path={}",
            paths.usbredir_socket.display()
        ),
        "-device".into(),
        "usb-redir,chardev=usbredir0,id=usbredirdev0,bus=xhci.0".into(),
        "-chardev".into(),
        format!(
            "socket,id=usbredir1,server=on,wait=off,path={}",
            paths.mic_socket.display()
        ),
        "-device".into(),
        "usb-redir,chardev=usbredir1,id=usbredirdev1,bus=xhci.0".into(),
    ]);

    // Storage: SATA AHCI for OpenCore EFI (snapshot=on) & optional BaseSystem installer,
    // plus native multi-queue NVMe + Linux io_uring + writeback cache for the macOS disk
    // (macOS includes native IONVMeFamily, giving 5-10x faster disk I/O than emulated SATA).
    args.extend([
        "-device".into(),
        "ich9-ahci,id=sata".into(),
        "-drive".into(),
        format!(
            "id=OpenCoreBoot,if=none,snapshot=on,format=qcow2,file={}",
            paths.opencore_image.display()
        ),
        "-device".into(),
        "ide-hd,bus=sata.2,drive=OpenCoreBoot".into(),
        "-drive".into(),
        format!(
            "id=MacHDD,if=none,file={},format=qcow2,cache=writeback,aio=io_uring,discard=unmap",
            paths.disk_image.display()
        ),
        "-device".into(),
        "nvme,serial=STRUDELNVME01,drive=MacHDD".into(),
    ]);

    if config.attach_installer && paths.installer_image.exists() {
        args.extend([
            "-drive".into(),
            format!(
                "id=InstallMedia,if=none,snapshot=on,file={},format=raw",
                paths.installer_image.display()
            ),
            "-device".into(),
            "ide-hd,bus=sata.3,drive=InstallMedia".into(),
        ]);
    }

    if paths.tools_image.exists() {
        args.extend([
            "-drive".into(),
            format!(
                "id=StrudelTools,if=none,format=raw,readonly=on,file={}",
                paths.tools_image.display()
            ),
            "-device".into(),
            "usb-storage,bus=xhci.0,drive=StrudelTools".into(),
        ]);
    }

    // Network at explicit PCI addr 0x12 to match OpenCore DeviceProperties built-in=01 for en0.
    // Forward guest 10.0.2.100:7878 directly to Strudel's loopback guest bridge (never exposed on LAN).
    let netdev_arg = match guest_bridge_port {
        Some(port) => format!(
            "user,id=net0,guestfwd=tcp:{GUEST_BRIDGE_IP}:{GUEST_BRIDGE_PORT}-tcp:127.0.0.1:{port}"
        ),
        None => "user,id=net0".into(),
    };
    args.extend([
        "-netdev".into(),
        netdev_arg,
        "-device".into(),
        format!(
            "virtio-net-pci,netdev=net0,id=net0,bus=pcie.0,addr=0x12,mac={}",
            config.smbios.mac_address
        ),
    ]);

    // Display over local Unix-socket VNC (lossless non-adaptive raw/copyrect into GTK4) + QMP
    // 128 MiB VRAM gives macOS WindowServer plenty of backing memory for 1920x1200 / 2560x1600.
    args.extend([
        "-device".into(),
        "vmware-svga,vgamem_mb=128".into(),
        "-display".into(),
        "none".into(),
        "-vnc".into(),
        format!("unix:{},lossy=off,non-adaptive=on", paths.vnc_socket.display()),
        "-qmp".into(),
        format!(
            "unix:{},server=on,wait=off",
            paths.qmp_socket.display()
        ),
    ]);

    args
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QmpCommand {
    Capabilities,
    SystemPowerdown,
    SystemReset,
    Stop,
    Cont,
    Quit,
    QueryStatus,
    SendKey(Vec<String>),
}

impl QmpCommand {
    pub fn to_json_line(&self) -> String {
        let val = match self {
            QmpCommand::Capabilities => serde_json::json!({ "execute": "qmp_capabilities" }),
            QmpCommand::SystemPowerdown => serde_json::json!({ "execute": "system_powerdown" }),
            QmpCommand::SystemReset => serde_json::json!({ "execute": "system_reset" }),
            QmpCommand::Stop => serde_json::json!({ "execute": "stop" }),
            QmpCommand::Cont => serde_json::json!({ "execute": "cont" }),
            QmpCommand::Quit => serde_json::json!({ "execute": "quit" }),
            QmpCommand::QueryStatus => serde_json::json!({ "execute": "query-status" }),
            QmpCommand::SendKey(keys) => {
                let key_objs: Vec<Value> = keys
                    .iter()
                    .map(|k| serde_json::json!({ "type": "qcode", "data": k }))
                    .collect();
                serde_json::json!({
                    "execute": "send-key",
                    "arguments": { "keys": key_objs, "hold-time": 80 }
                })
            }
        };
        format!("{val}\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QmpMessage {
    Greeting,
    Ok(Value),
    Error(String),
    Event { name: String },
}

pub fn parse_qmp_line(line: &str) -> Result<QmpMessage, String> {
    let val: Value = serde_json::from_str(line).map_err(|e| format!("invalid QMP JSON: {e}"))?;
    if val.get("QMP").is_some() {
        return Ok(QmpMessage::Greeting);
    }
    if let Some(ret) = val.get("return") {
        return Ok(QmpMessage::Ok(ret.clone()));
    }
    if let Some(err) = val.get("error") {
        let desc = err
            .get("desc")
            .and_then(|d| d.as_str())
            .unwrap_or("unknown QMP error");
        return Ok(QmpMessage::Error(desc.to_string()));
    }
    if let Some(ev) = val.get("event").and_then(|e| e.as_str()) {
        return Ok(QmpMessage::Event {
            name: ev.to_string(),
        });
    }
    Err(format!("unrecognized QMP message: {line}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MacOsRelease;
    use crate::smbios::{generate_smbios, IMAC_19_1};
    use std::path::PathBuf;

    #[test]
    fn builds_expected_qemu_arguments() {
        let cfg = VmConfig {
            id: "sonoma".into(),
            name: "Sonoma".into(),
            release: MacOsRelease::Sonoma14,
            ram_mib: 8192,
            cpu_cores: 4,
            disk_gib: 100,
            smbios: generate_smbios(IMAC_19_1, 7),
            attach_installer: false,
            audio_enabled: true,
            camera_bridge_enabled: true,
            mic_bridge_enabled: true,
            display_resolution: "1920x1200".into(),
            guest_optimizations: crate::guest_tools::GuestOptimizations::default(),
            data_dir: PathBuf::from("/var/lib/strudel/sonoma"),
        };
        let paths = cfg.paths(
            &PathBuf::from("/run/user/1000/strudel"),
            &PathBuf::from("/usr/share/OVMF_CODE.fd"),
        );
        let args = build_qemu_args(&cfg, &paths, Some(45678));
        assert!(args.iter().any(|a| a.contains("addr=0x12")));
        assert!(args.iter().any(|a| a.contains("guestfwd=tcp:10.0.2.100:7878-tcp:127.0.0.1:45678")));
        assert!(args.iter().any(|a| a.contains("usbredirdev0")));
        assert!(args.iter().any(|a| a.contains("usbredirdev1")));
        assert!(args.iter().any(|a| a.contains("nvme,serial=STRUDELNVME01")));
        assert!(args.iter().any(|a| a.contains("aio=io_uring")));
        assert!(args.iter().any(|a| a.contains("non-adaptive=on")));
        assert!(args.iter().any(|a| a == "4,cores=4,threads=1,sockets=1"));
        assert!(args.iter().any(|a| a.contains("unix:/run/user/1000/strudel/sonoma.vnc.sock")));
        assert!(args.iter().any(|a| a.contains("unix:/run/user/1000/strudel/sonoma.qmp.sock")));
        assert!(args.iter().any(|a| a == "pipewire,id=snd0"));
    }

    #[test]
    fn qmp_codec_roundtrip() {
        let line = QmpCommand::SendKey(vec!["meta_l".into(), "alt_l".into(), "esc".into()])
            .to_json_line();
        assert!(line.contains("send-key"));
        assert!(line.contains("meta_l"));

        assert_eq!(
            parse_qmp_line(r#"{"QMP":{"version":{"qemu":{"major":11}}}}"#).unwrap(),
            QmpMessage::Greeting
        );
        assert_eq!(
            parse_qmp_line(r#"{"event":"STOP","timestamp":{"seconds":1,"microseconds":0}}"#).unwrap(),
            QmpMessage::Event { name: "STOP".into() }
        );
    }
}
