mod e2e;
mod guest_bridge;
mod host;
mod provision;
mod qmp;
mod rfb_client;
mod runtime;
mod snapshots;
mod ui;
mod usb_bridge;

use strudel_core::smbios::{generate_smbios, IMAC_19_1};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(cmd) = args.get(1).map(|s| s.as_str()) {
        match cmd {
            "doctor" => {
                let d = host::probe_host_diagnostics();
                println!("Strudel Host Diagnostics");
                println!("  /dev/kvm:     {}", if d.kvm_accessible { "ok" } else { "MISSING/NO PERM" });
                println!("  ignore_msrs:  {}", if d.ignore_msrs { "enabled" } else { "DISABLED (needed for macOS)" });
                println!(
                    "  QEMU:         {}",
                    d.qemu_version.as_deref().unwrap_or("NOT FOUND")
                );
                println!(
                    "  Cameras:      {}",
                    if d.cameras.is_empty() {
                        "none".into()
                    } else {
                        d.cameras.join(", ")
                    }
                );
                println!(
                    "  Microphones:  {}",
                    if d.microphones.is_empty() {
                        "none".into()
                    } else {
                        d.microphones.join(", ")
                    }
                );
                println!("  Boot ready:   {}", if d.is_ready_to_boot() { "YES" } else { "NO" });
                return;
            }
            "list" => {
                let reg = host::load_or_seed_registry();
                if reg.vms.is_empty() {
                    println!("No Strudel VMs configured yet.");
                } else {
                    for vm in reg.vms {
                        println!(
                            "{} ({}) - {} | {} GiB RAM | {} vCPU | Serial {} | MAC {}",
                            vm.name,
                            vm.id,
                            vm.release.display_name(),
                            vm.ram_mib / 1024,
                            vm.cpu_cores,
                            vm.smbios.serial,
                            vm.smbios.mac_address
                        );
                    }
                }
                return;
            }
            "smbios" => {
                let id = generate_smbios(IMAC_19_1, host::random_seed());
                println!("{}", serde_json::to_string_pretty(&id).unwrap());
                return;
            }
            "repatch" => {
                let vm_id = args.get(2).map(|s| s.as_str());
                if let Err(e) = e2e::run_repatch(vm_id) {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                }
                return;
            }
            "bridge" => {
                let kind = args.get(2).map(|s| s.as_str()).unwrap_or("camera");
                let vm_id = args.get(3).map(|s| s.as_str());
                let reg = host::load_or_seed_registry();
                let vm = match vm_id {
                    Some(id) => reg.vms.iter().find(|v| v.id == id),
                    None => reg.vms.first(),
                };
                let Some(vm) = vm else {
                    eprintln!("No VM found");
                    std::process::exit(1);
                };
                let paths = vm.paths(&host::runtime_root(), std::path::Path::new(""));
                let (tx, rx) = std::sync::mpsc::channel();
                let _handle = match kind {
                    "mic" => usb_bridge::start_usb_mic_bridge(
                        vm.id.clone(),
                        paths.mic_socket,
                        "CLI Mic".into(),
                        tx,
                    ),
                    _ => usb_bridge::start_usb_camera_bridge(
                        vm.id.clone(),
                        paths.usbredir_socket,
                        "CLI Camera".into(),
                        tx,
                    ),
                };
                while let Ok(ev) = rx.recv() {
                    eprintln!("[bridge:{kind}] {ev:?}");
                }
                return;
            }
            "e2e-boot" => {
                let vm_id = args.get(2).filter(|s| !s.starts_with("--")).map(|s| s.as_str());
                let out_dir = args
                    .iter()
                    .position(|a| a == "--out-dir")
                    .and_then(|i| args.get(i + 1))
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| std::path::PathBuf::from("/tmp/strudel-e2e"));
                if let Err(e) = e2e::run_e2e_boot(vm_id, &out_dir) {
                    eprintln!("E2E FAILED: {e}");
                    std::process::exit(1);
                }
                return;
            }
            "--mac" | "--fullscreen" | "-f" => {
                let vm_id = args
                    .get(2)
                    .filter(|s| !s.starts_with("--"))
                    .cloned();
                let code = ui::run_gui(ui::LaunchOptions {
                    mac_mode: true,
                    vm_id,
                });
                std::process::exit(code.into());
            }
            "--help" | "-h" => {
                println!("Strudel - Native macOS VM manager for Linux KVM");
                println!();
                println!("Usage:");
                println!("  strudel                      Launch the GTK4 / libadwaita desktop app");
                println!("  strudel --mac [vm_id]        Boot straight into fullscreen Mac Mode");
                println!("  strudel doctor               Check KVM, QEMU, PipeWire cameras & mics");
                println!("  strudel list                 List configured macOS VMs");
                println!("  strudel smbios               Generate a fresh iMac19,1 SMBIOS identity");
                println!("  strudel repatch [vm_id]      Repatch OpenCore SMBIOS & resolution");
                println!("  strudel e2e-boot [vm_id]     Run automated headless E2E boot & capture screenshots");
                return;
            }
            _ => {}
        }
    }

    let code = ui::run_gui(ui::LaunchOptions::default());
    std::process::exit(code.into());
}
