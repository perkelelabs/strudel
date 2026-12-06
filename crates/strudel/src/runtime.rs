use crate::guest_bridge::{start_guest_bridge, write_tools_image, GuestBridgeHandle};
use crate::host::{locate_qemu_binary, locate_template_assets, runtime_root, save_registry};
use crate::provision::{provision_vm, repatch_opencore_qcow2};
use crate::qmp::{connect_qmp, QmpHandle};
use crate::rfb_client::{connect_rfb, LiveDisplay, RfbHandle, RfbInput};
use crate::usb_bridge::{start_usb_camera_bridge, start_usb_mic_bridge, UsbBridgeHandle};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use strudel_core::config::VmConfig;
use strudel_core::qemu::{build_qemu_args, QmpCommand};
use strudel_core::state::{Effect, Event};

pub struct RuntimeManager {
    event_tx: Sender<Event>,
    live_display: Arc<LiveDisplay>,
    on_frame: Arc<dyn Fn() + Send + Sync>,
    children: Arc<Mutex<HashMap<String, Child>>>,
    qmp: HashMap<String, QmpHandle>,
    rfb: HashMap<String, RfbHandle>,
    usb: HashMap<String, UsbBridgeHandle>,
    mic: HashMap<String, UsbBridgeHandle>,
    guest: HashMap<String, GuestBridgeHandle>,
}

impl RuntimeManager {
    pub fn new(
        event_tx: Sender<Event>,
        live_display: Arc<LiveDisplay>,
        on_frame: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let _ = fs::create_dir_all(runtime_root());
        Self {
            event_tx,
            live_display,
            on_frame,
            children: Arc::new(Mutex::new(HashMap::new())),
            qmp: HashMap::new(),
            rfb: HashMap::new(),
            usb: HashMap::new(),
            mic: HashMap::new(),
            guest: HashMap::new(),
        }
    }

    pub fn set_host_clipboard(&self, vm_id: &str, text: String) {
        if let Some(bridge) = self.guest.get(vm_id) {
            bridge.set_host_clipboard(text);
        }
    }

    pub fn send_input(&self, vm_id: &str, input: RfbInput) {
        if let Some(handle) = self.rfb.get(vm_id) {
            let _ = handle.input_tx.send(input);
        }
    }

    pub fn send_special_keys(&self, vm_id: &str, qcodes: Vec<String>) {
        if let Some(qmp) = self.qmp.get(vm_id) {
            qmp.send(QmpCommand::SendKey(qcodes));
        }
    }

    pub fn shutdown_all(&mut self) {
        for (_, rfb) in self.rfb.drain() {
            rfb.stop();
        }
        for (_, usb) in self.usb.drain() {
            usb.stop();
        }
        for (_, mic) in self.mic.drain() {
            mic.stop();
        }
        for (_, g) in self.guest.drain() {
            g.stop();
        }
        if let Ok(mut map) = self.children.lock() {
            for (_, mut child) in map.drain() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    pub fn execute(&mut self, effect: Effect, default_camera: &str, default_mic: &str) {
        match effect {
            Effect::SaveRegistry(reg) => {
                if let Err(e) = save_registry(&reg) {
                    eprintln!("[strudel] failed to save registry: {e}");
                }
            }
            Effect::ProvisionVm { config } => {
                let tx = self.event_tx.clone();
                let vm_id = config.id.clone();
                thread::spawn(move || {
                    let res = provision_vm(&config, |stage, pct| {
                        let _ = tx.send(Event::ProvisionProgress {
                            vm_id: vm_id.clone(),
                            stage: stage.to_string(),
                            progress_pct: pct,
                        });
                    });
                    match res {
                        Ok(()) => {
                            let _ = tx.send(Event::ProvisionFinished { vm_id });
                        }
                        Err(err) => {
                            let _ = tx.send(Event::ProvisionFailed { vm_id, error: err });
                        }
                    }
                });
            }
            Effect::DeleteVmFiles { vm_id } => {
                // Only remove Strudel-managed directories under ~/.local/share/strudel/vms/
                let managed = crate::host::data_root().join("vms").join(&vm_id);
                if managed.exists() {
                    let _ = fs::remove_dir_all(&managed);
                }
            }
            Effect::SpawnQemu { config } => {
                self.spawn_qemu(config);
            }
            Effect::ConnectDisplay { vm_id } => {
                if let Some(prev) = self.rfb.remove(&vm_id) {
                    prev.stop();
                }
                let sock = runtime_root().join(&vm_id).with_extension("vnc.sock");
                let handle = connect_rfb(
                    vm_id.clone(),
                    sock,
                    self.event_tx.clone(),
                    Arc::clone(&self.live_display),
                    Arc::clone(&self.on_frame),
                );
                self.rfb.insert(vm_id, handle);
            }
            Effect::DisconnectDisplay { vm_id } => {
                if let Some(prev) = self.rfb.remove(&vm_id) {
                    prev.stop();
                }
            }
            Effect::SendQmpPowerdown { vm_id } => {
                if let Some(q) = self.qmp.get(&vm_id) {
                    q.send(QmpCommand::SystemPowerdown);
                }
            }
            Effect::SendQmpReset { vm_id } => {
                if let Some(q) = self.qmp.get(&vm_id) {
                    q.send(QmpCommand::SystemReset);
                }
            }
            Effect::SendQmpPause { vm_id } => {
                if let Some(q) = self.qmp.get(&vm_id) {
                    q.send(QmpCommand::Stop);
                }
            }
            Effect::SendQmpResume { vm_id } => {
                if let Some(q) = self.qmp.get(&vm_id) {
                    q.send(QmpCommand::Cont);
                }
            }
            Effect::KillQemu { vm_id } => {
                if let Some(g) = self.guest.remove(&vm_id) {
                    g.stop();
                }
                if let Some(q) = self.qmp.remove(&vm_id) {
                    q.send(QmpCommand::Quit);
                }
                if let Ok(mut map) = self.children.lock() {
                    if let Some(mut child) = map.remove(&vm_id) {
                        let _ = child.kill();
                    }
                }
            }
            Effect::StartUsbBridge { vm_id } => {
                if let Some(prev) = self.usb.remove(&vm_id) {
                    prev.stop();
                }
                let sock = runtime_root().join(&vm_id).with_extension("usb.sock");
                let handle = start_usb_camera_bridge(
                    vm_id.clone(),
                    sock,
                    default_camera.to_string(),
                    self.event_tx.clone(),
                );
                self.usb.insert(vm_id, handle);
            }
            Effect::StopUsbBridge { vm_id } => {
                if let Some(prev) = self.usb.remove(&vm_id) {
                    prev.stop();
                }
            }
            Effect::StartMicBridge { vm_id } => {
                if let Some(prev) = self.mic.remove(&vm_id) {
                    prev.stop();
                }
                let sock = runtime_root().join(&vm_id).with_extension("mic.sock");
                let handle = start_usb_mic_bridge(
                    vm_id.clone(),
                    sock,
                    default_mic.to_string(),
                    self.event_tx.clone(),
                );
                self.mic.insert(vm_id, handle);
            }
            Effect::StopMicBridge { vm_id } => {
                if let Some(prev) = self.mic.remove(&vm_id) {
                    prev.stop();
                }
            }
            Effect::RepatchOpenCoreSmbios { config } => {
                let oc = config.data_dir.join("OpenCore.qcow2");
                if oc.exists() {
                    if let Err(e) =
                        repatch_opencore_qcow2(&oc, &config.smbios, &config.display_resolution)
                    {
                        eprintln!("[strudel] OpenCore repatch failed: {e}");
                    }
                }
            }
            Effect::SyncGuestOptimizations { config } => {
                let tools_path = config.data_dir.join("StrudelTools.img");
                if let Err(e) = write_tools_image(&tools_path, &config.guest_optimizations) {
                    eprintln!("[strudel] failed updating StrudelTools.img: {e}");
                }
                if let Some(bridge) = self.guest.get(&config.id) {
                    bridge.update_optimizations(config.guest_optimizations);
                }
            }
            Effect::ResetNvram { config } => {
                if let Some(templates) = locate_template_assets() {
                    let dst = config.data_dir.join("OVMF_VARS.fd");
                    if let Err(e) = fs::copy(&templates.ovmf_vars, &dst) {
                        eprintln!("[strudel] NVRAM reset failed: {e}");
                    }
                }
            }
        }
    }

    fn spawn_qemu(&mut self, config: VmConfig) {
        let rt_dir = runtime_root();
        let _ = fs::create_dir_all(&rt_dir);
        let Some(templates) = locate_template_assets() else {
            let _ = self.event_tx.send(Event::QemuExited {
                vm_id: config.id,
                exit_code: Some(1),
                stderr_tail: Some("OVMF_CODE_4M.fd not found".into()),
            });
            return;
        };

        let paths = config.paths(&rt_dir, &templates.ovmf_code);
        // Clean stale sockets
        let _ = fs::remove_file(&paths.qmp_socket);
        let _ = fs::remove_file(&paths.vnc_socket);
        let _ = fs::remove_file(&paths.usbredir_socket);
        let _ = fs::remove_file(&paths.mic_socket);

        // Build/refresh the read-only StrudelTools.img USB drive & start the loopback guest bridge
        if let Err(e) = write_tools_image(&paths.tools_image, &config.guest_optimizations) {
            eprintln!("[strudel] warning: failed generating StrudelTools.img: {e}");
        }
        if let Some(prev) = self.guest.remove(&config.id) {
            prev.stop();
        }
        let bridge_port = start_guest_bridge(
            config.id.clone(),
            config.guest_optimizations.clone(),
            self.event_tx.clone(),
        )
        .map(|h| {
            let p = h.port();
            self.guest.insert(config.id.clone(), h);
            p
        });

        let args = build_qemu_args(&config, &paths, bridge_port);
        let qemu_bin = locate_qemu_binary();
        let spawn = Command::new(&qemu_bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();

        let mut child = match spawn {
            Ok(c) => c,
            Err(e) => {
                let _ = self.event_tx.send(Event::QemuExited {
                    vm_id: config.id,
                    exit_code: Some(1),
                    stderr_tail: Some(format!("Failed to start qemu-system-x86_64: {e}")),
                });
                return;
            }
        };

        let mut stderr = child.stderr.take();
        let vm_id = config.id.clone();

        if let Ok(mut map) = self.children.lock() {
            map.insert(vm_id.clone(), child);
        }

        let qmp = connect_qmp(vm_id.clone(), paths.qmp_socket.clone(), self.event_tx.clone());
        self.qmp.insert(vm_id.clone(), qmp);

        let _ = self.event_tx.send(Event::QemuStarted {
            vm_id: vm_id.clone(),
        });

        // Monitor QEMU exit on background thread
        let children = Arc::clone(&self.children);
        let tx = self.event_tx.clone();
        thread::spawn(move || {
            let mut err_text = String::new();
            if let Some(ref mut se) = stderr {
                let _ = se.read_to_string(&mut err_text);
            }
            let exit_code = loop {
                let polled = {
                    let mut map = children.lock().unwrap();
                    match map.get_mut(&vm_id) {
                        Some(child) => match child.try_wait() {
                            Ok(Some(st)) => {
                                map.remove(&vm_id);
                                Some(st.code())
                            }
                            Ok(None) => None,
                            Err(_) => {
                                map.remove(&vm_id);
                                Some(Some(1))
                            }
                        },
                        None => Some(Some(0)),
                    }
                };
                if let Some(code) = polled {
                    break code;
                }
                thread::sleep(Duration::from_millis(200));
            };
            let tail = err_text
                .lines()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            let _ = tx.send(Event::QemuExited {
                vm_id,
                exit_code,
                stderr_tail: if tail.is_empty() { None } else { Some(tail) },
            });
        });
    }
}
