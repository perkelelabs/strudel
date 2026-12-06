use crate::config::{VmConfig, VmRegistry};
use crate::guest_tools::GuestOptimizations;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDiagnostics {
    pub has_kvm: bool,
    pub kvm_accessible: bool,
    pub ignore_msrs: bool,
    pub has_qemu: bool,
    pub qemu_version: Option<String>,
    pub has_pipewire: bool,
    pub cameras: Vec<String>,
    pub microphones: Vec<String>,
}

impl Default for HostDiagnostics {
    fn default() -> Self {
        Self {
            has_kvm: false,
            kvm_accessible: false,
            ignore_msrs: false,
            has_qemu: false,
            qemu_version: None,
            has_pipewire: false,
            cameras: Vec::new(),
            microphones: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    Blocker,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticIssue {
    pub code: &'static str,
    pub severity: DiagnosticSeverity,
    pub title: String,
    pub hint: String,
}

impl HostDiagnostics {
    pub fn issues(&self) -> Vec<DiagnosticIssue> {
        let mut list = Vec::new();
        if !self.has_kvm {
            list.push(DiagnosticIssue {
                code: "no_kvm",
                severity: DiagnosticSeverity::Blocker,
                title: "KVM device (/dev/kvm) not found".into(),
                hint: "Enable Intel VT-x / AMD-V in BIOS and load the kvm kernel module.".into(),
            });
        } else if !self.kvm_accessible {
            list.push(DiagnosticIssue {
                code: "kvm_perm",
                severity: DiagnosticSeverity::Blocker,
                title: "No permission to access /dev/kvm".into(),
                hint: "Add your user to the kvm group and re-login.".into(),
            });
        }

        if self.has_kvm && !self.ignore_msrs {
            list.push(DiagnosticIssue {
                code: "ignore_msrs",
                severity: DiagnosticSeverity::Blocker,
                title: "KVM ignore_msrs is disabled".into(),
                hint: "macOS requires kvm.ignore_msrs=1 to boot without kernel panic.".into(),
            });
        }

        if !self.has_qemu {
            list.push(DiagnosticIssue {
                code: "no_qemu",
                severity: DiagnosticSeverity::Blocker,
                title: "qemu-system-x86_64 not found".into(),
                hint: "Install QEMU x86_64 system emulator on the host.".into(),
            });
        }

        if !self.has_pipewire {
            list.push(DiagnosticIssue {
                code: "no_pipewire",
                severity: DiagnosticSeverity::Warning,
                title: "PipeWire not detected".into(),
                hint: "Audio and virtual camera bridging require PipeWire.".into(),
            });
        }

        list
    }

    pub fn is_ready_to_boot(&self) -> bool {
        !self
            .issues()
            .iter()
            .any(|i| i.severity == DiagnosticSeverity::Blocker)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmStatus {
    NeedsProvisioning,
    Provisioning { stage: String, progress_pct: u8 },
    Stopped,
    Starting,
    Running,
    Paused,
    Stopping,
    Error(String),
}

impl VmStatus {
    pub fn label(&self) -> &'static str {
        match self {
            VmStatus::NeedsProvisioning => "Setup required",
            VmStatus::Provisioning { .. } => "Preparing...",
            VmStatus::Stopped => "Stopped",
            VmStatus::Starting => "Starting...",
            VmStatus::Running => "Running",
            VmStatus::Paused => "Paused",
            VmStatus::Stopping => "Stopping...",
            VmStatus::Error(_) => "Error",
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self,
            VmStatus::Starting | VmStatus::Running | VmStatus::Paused | VmStatus::Stopping
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbBridgeStatus {
    Off,
    WaitingForGuest,
    Streaming { source_name: String },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmRuntimeState {
    pub status: VmStatus,
    pub display_connected: bool,
    pub display_size: Option<(u16, u16)>,
    pub usb_bridge: UsbBridgeStatus,
    pub mic_bridge: UsbBridgeStatus,
    pub guest_agent_connected: bool,
}

impl Default for VmRuntimeState {
    fn default() -> Self {
        Self {
            status: VmStatus::Stopped,
            display_connected: false,
            display_size: None,
            usb_bridge: UsbBridgeStatus::Off,
            mic_bridge: UsbBridgeStatus::Off,
            guest_agent_connected: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewMode {
    Gallery,
    Console { vm_id: String },
}

#[derive(Debug, Clone)]
pub struct StrudelModel {
    pub diagnostics: HostDiagnostics,
    pub registry: VmRegistry,
    pub runtime: BTreeMap<String, VmRuntimeState>,
    pub view: ViewMode,
    pub status_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    DiagnosticsUpdated(HostDiagnostics),
    AddVm { config: VmConfig, needs_provisioning: bool },
    DeleteVm { vm_id: String },
    OpenConsole { vm_id: String },
    CloseConsole,
    StartVm { vm_id: String },
    PauseToggleVm { vm_id: String },
    ShutdownVm { vm_id: String },
    ForceStopVm { vm_id: String },
    ResetVm { vm_id: String },
    ToggleInstallerMedia { vm_id: String },
    ToggleAudio { vm_id: String },
    ToggleCameraBridge { vm_id: String },
    ToggleMicBridge { vm_id: String },
    SetDisplayResolution { vm_id: String, resolution: String },
    SetGuestOptimizations { vm_id: String, optimizations: GuestOptimizations },
    RegenerateSmbios { vm_id: String, seed: u64 },
    // Runtime feedback events
    ProvisionProgress { vm_id: String, stage: String, progress_pct: u8 },
    ProvisionFinished { vm_id: String },
    ProvisionFailed { vm_id: String, error: String },
    QemuStarted { vm_id: String },
    QemuRunning { vm_id: String },
    QemuPaused { vm_id: String },
    QemuExited { vm_id: String, exit_code: Option<i32>, stderr_tail: Option<String> },
    DisplayConnected { vm_id: String, width: u16, height: u16 },
    DisplayResized { vm_id: String, width: u16, height: u16 },
    DisplayDisconnected { vm_id: String },
    UsbBridgeStateChanged { vm_id: String, status: UsbBridgeStatus },
    MicBridgeStateChanged { vm_id: String, status: UsbBridgeStatus },
    GuestAgentConnected { vm_id: String },
    GuestClipboardChanged { vm_id: String, text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    SaveRegistry(VmRegistry),
    ProvisionVm { config: VmConfig },
    DeleteVmFiles { vm_id: String },
    SpawnQemu { config: VmConfig },
    ConnectDisplay { vm_id: String },
    DisconnectDisplay { vm_id: String },
    SendQmpPowerdown { vm_id: String },
    SendQmpReset { vm_id: String },
    SendQmpPause { vm_id: String },
    SendQmpResume { vm_id: String },
    KillQemu { vm_id: String },
    StartUsbBridge { vm_id: String },
    StopUsbBridge { vm_id: String },
    StartMicBridge { vm_id: String },
    StopMicBridge { vm_id: String },
    RepatchOpenCoreSmbios { config: VmConfig },
    SyncGuestOptimizations { config: VmConfig },
    ResetNvram { config: VmConfig },
}

impl StrudelModel {
    pub fn new(diagnostics: HostDiagnostics, registry: VmRegistry) -> Self {
        let mut runtime = BTreeMap::new();
        for vm in &registry.vms {
            runtime.insert(vm.id.clone(), VmRuntimeState::default());
        }
        Self {
            diagnostics,
            registry,
            runtime,
            view: ViewMode::Gallery,
            status_message: None,
        }
    }

    pub fn vm(&self, vm_id: &str) -> Option<&VmConfig> {
        self.registry.vms.iter().find(|v| v.id == vm_id)
    }

    pub fn vm_mut(&mut self, vm_id: &str) -> Option<&mut VmConfig> {
        self.registry.vms.iter_mut().find(|v| v.id == vm_id)
    }

    pub fn vm_state(&self, vm_id: &str) -> VmRuntimeState {
        self.runtime.get(vm_id).cloned().unwrap_or_default()
    }

    pub fn reduce(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        match event {
            Event::DiagnosticsUpdated(diag) => {
                self.diagnostics = diag;
            }
            Event::AddVm {
                config,
                needs_provisioning,
            } => {
                let id = config.id.clone();
                self.registry.vms.push(config.clone());
                let mut rt = VmRuntimeState::default();
                if needs_provisioning {
                    rt.status = VmStatus::Provisioning {
                        stage: "Starting setup...".into(),
                        progress_pct: 0,
                    };
                    effects.push(Effect::ProvisionVm { config });
                } else {
                    rt.status = VmStatus::Stopped;
                }
                self.runtime.insert(id, rt);
                effects.push(Effect::SaveRegistry(self.registry.clone()));
            }
            Event::DeleteVm { vm_id } => {
                if self.vm_state(&vm_id).status.is_active() {
                    self.status_message = Some("Stop the VM before deleting it.".into());
                    return effects;
                }
                self.registry.vms.retain(|v| v.id != vm_id);
                self.runtime.remove(&vm_id);
                if matches!(&self.view, ViewMode::Console { vm_id: active } if active == &vm_id) {
                    self.view = ViewMode::Gallery;
                }
                effects.push(Effect::DeleteVmFiles { vm_id });
                effects.push(Effect::SaveRegistry(self.registry.clone()));
            }
            Event::OpenConsole { vm_id } => {
                if self.vm(&vm_id).is_some() {
                    self.view = ViewMode::Console {
                        vm_id: vm_id.clone(),
                    };
                    let st = self.vm_state(&vm_id);
                    if matches!(st.status, VmStatus::Stopped | VmStatus::Error(_)) {
                        effects.extend(self.reduce(Event::StartVm { vm_id }));
                    } else if st.status == VmStatus::Running && !st.display_connected {
                        effects.push(Effect::ConnectDisplay { vm_id });
                    }
                }
            }
            Event::CloseConsole => {
                if let ViewMode::Console { vm_id } = &self.view {
                    effects.push(Effect::DisconnectDisplay {
                        vm_id: vm_id.clone(),
                    });
                }
                self.view = ViewMode::Gallery;
            }
            Event::StartVm { vm_id } => {
                if !self.diagnostics.is_ready_to_boot() {
                    let msg = self
                        .diagnostics
                        .issues()
                        .into_iter()
                        .find(|i| i.severity == DiagnosticSeverity::Blocker)
                        .map(|i| format!("{}: {}", i.title, i.hint))
                        .unwrap_or_else(|| "Host is not ready for KVM boot.".into());
                    self.status_message = Some(msg);
                    return effects;
                }
                let Some(config) = self.vm(&vm_id).cloned() else {
                    return effects;
                };
                let rt = self.runtime.entry(vm_id.clone()).or_default();
                if rt.status.is_active() || matches!(rt.status, VmStatus::Provisioning { .. }) {
                    return effects;
                }
                rt.status = VmStatus::Starting;
                rt.display_connected = false;
                self.status_message = None;
                effects.push(Effect::SpawnQemu {
                    config: config.clone(),
                });
                if config.camera_bridge_enabled {
                    rt.usb_bridge = UsbBridgeStatus::WaitingForGuest;
                    effects.push(Effect::StartUsbBridge {
                        vm_id: vm_id.clone(),
                    });
                }
                if config.mic_bridge_enabled {
                    rt.mic_bridge = UsbBridgeStatus::WaitingForGuest;
                    effects.push(Effect::StartMicBridge { vm_id });
                }
            }
            Event::PauseToggleVm { vm_id } => {
                let st = self.vm_state(&vm_id).status;
                match st {
                    VmStatus::Running => effects.push(Effect::SendQmpPause { vm_id }),
                    VmStatus::Paused => effects.push(Effect::SendQmpResume { vm_id }),
                    _ => {}
                }
            }
            Event::ShutdownVm { vm_id } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    if matches!(rt.status, VmStatus::Running | VmStatus::Paused) {
                        rt.status = VmStatus::Stopping;
                        effects.push(Effect::SendQmpPowerdown { vm_id });
                    }
                }
            }
            Event::ForceStopVm { vm_id } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    if rt.status.is_active() {
                        rt.status = VmStatus::Stopping;
                        effects.push(Effect::StopUsbBridge {
                            vm_id: vm_id.clone(),
                        });
                        effects.push(Effect::StopMicBridge {
                            vm_id: vm_id.clone(),
                        });
                        effects.push(Effect::KillQemu { vm_id });
                    }
                }
            }
            Event::ResetVm { vm_id } => {
                if matches!(
                    self.vm_state(&vm_id).status,
                    VmStatus::Running | VmStatus::Paused
                ) {
                    effects.push(Effect::SendQmpReset { vm_id });
                }
            }
            Event::ToggleInstallerMedia { vm_id } => {
                if let Some(vm) = self.vm_mut(&vm_id) {
                    vm.attach_installer = !vm.attach_installer;
                    let cfg = vm.clone();
                    effects.push(Effect::SaveRegistry(self.registry.clone()));
                    if !cfg.attach_installer {
                        effects.push(Effect::ResetNvram { config: cfg });
                    }
                }
            }
            Event::ToggleAudio { vm_id } => {
                if let Some(vm) = self.vm_mut(&vm_id) {
                    vm.audio_enabled = !vm.audio_enabled;
                    effects.push(Effect::SaveRegistry(self.registry.clone()));
                }
            }
            Event::ToggleCameraBridge { vm_id } => {
                let enabled = if let Some(vm) = self.vm_mut(&vm_id) {
                    vm.camera_bridge_enabled = !vm.camera_bridge_enabled;
                    vm.camera_bridge_enabled
                } else {
                    return effects;
                };
                effects.push(Effect::SaveRegistry(self.registry.clone()));
                let is_active = self.vm_state(&vm_id).status.is_active();
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    if enabled && is_active {
                        rt.usb_bridge = UsbBridgeStatus::WaitingForGuest;
                        effects.push(Effect::StartUsbBridge { vm_id });
                    } else {
                        rt.usb_bridge = UsbBridgeStatus::Off;
                        effects.push(Effect::StopUsbBridge { vm_id });
                    }
                }
            }
            Event::ToggleMicBridge { vm_id } => {
                let enabled = if let Some(vm) = self.vm_mut(&vm_id) {
                    vm.mic_bridge_enabled = !vm.mic_bridge_enabled;
                    vm.mic_bridge_enabled
                } else {
                    return effects;
                };
                effects.push(Effect::SaveRegistry(self.registry.clone()));
                let is_active = self.vm_state(&vm_id).status.is_active();
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    if enabled && is_active {
                        rt.mic_bridge = UsbBridgeStatus::WaitingForGuest;
                        effects.push(Effect::StartMicBridge { vm_id });
                    } else {
                        rt.mic_bridge = UsbBridgeStatus::Off;
                        effects.push(Effect::StopMicBridge { vm_id });
                    }
                }
            }
            Event::SetDisplayResolution { vm_id, resolution } => {
                if let Some(vm) = self.vm_mut(&vm_id) {
                    if vm.display_resolution == resolution {
                        return effects;
                    }
                    vm.display_resolution = resolution;
                    let updated = vm.clone();
                    effects.push(Effect::SaveRegistry(self.registry.clone()));
                    effects.push(Effect::RepatchOpenCoreSmbios { config: updated });
                }
            }
            Event::SetGuestOptimizations {
                vm_id,
                optimizations,
            } => {
                if let Some(vm) = self.vm_mut(&vm_id) {
                    if vm.guest_optimizations == optimizations {
                        return effects;
                    }
                    vm.guest_optimizations = optimizations;
                    let updated = vm.clone();
                    effects.push(Effect::SaveRegistry(self.registry.clone()));
                    effects.push(Effect::SyncGuestOptimizations { config: updated });
                }
            }
            Event::RegenerateSmbios { vm_id, seed } => {
                if self.vm_state(&vm_id).status.is_active() {
                    self.status_message =
                        Some("Stop the VM before regenerating SMBIOS identity.".into());
                    return effects;
                }
                let updated = if let Some(vm) = self.vm_mut(&vm_id) {
                    vm.smbios = crate::smbios::generate_smbios(crate::smbios::IMAC_19_1, seed);
                    vm.clone()
                } else {
                    return effects;
                };
                effects.push(Effect::RepatchOpenCoreSmbios { config: updated });
                effects.push(Effect::SaveRegistry(self.registry.clone()));
            }
            Event::ProvisionProgress {
                vm_id,
                stage,
                progress_pct,
            } => {
                let rt = self.runtime.entry(vm_id).or_default();
                rt.status = VmStatus::Provisioning {
                    stage,
                    progress_pct: progress_pct.min(100),
                };
            }
            Event::ProvisionFinished { vm_id } => {
                let rt = self.runtime.entry(vm_id).or_default();
                rt.status = VmStatus::Stopped;
            }
            Event::ProvisionFailed { vm_id, error } => {
                let rt = self.runtime.entry(vm_id).or_default();
                rt.status = VmStatus::Error(error);
            }
            Event::QemuStarted { vm_id } => {
                let rt = self.runtime.entry(vm_id.clone()).or_default();
                rt.status = VmStatus::Running;
                if matches!(&self.view, ViewMode::Console { vm_id: active } if active == &vm_id) {
                    effects.push(Effect::ConnectDisplay { vm_id });
                }
            }
            Event::QemuRunning { vm_id } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    rt.status = VmStatus::Running;
                }
            }
            Event::QemuPaused { vm_id } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    rt.status = VmStatus::Paused;
                }
            }
            Event::QemuExited {
                vm_id,
                exit_code,
                stderr_tail,
            } => {
                let rt = self.runtime.entry(vm_id.clone()).or_default();
                let was_stopping = rt.status == VmStatus::Stopping;
                rt.display_connected = false;
                rt.guest_agent_connected = false;
                rt.usb_bridge = UsbBridgeStatus::Off;
                rt.mic_bridge = UsbBridgeStatus::Off;
                effects.push(Effect::StopUsbBridge {
                    vm_id: vm_id.clone(),
                });
                effects.push(Effect::StopMicBridge {
                    vm_id: vm_id.clone(),
                });
                effects.push(Effect::DisconnectDisplay {
                    vm_id: vm_id.clone(),
                });
                if !was_stopping && exit_code.unwrap_or(0) != 0 {
                    let detail = stderr_tail
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("QEMU exited with status {:?}", exit_code));
                    rt.status = VmStatus::Error(detail);
                } else {
                    rt.status = VmStatus::Stopped;
                }
            }
            Event::DisplayConnected {
                vm_id,
                width,
                height,
            } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    rt.display_connected = true;
                    rt.display_size = Some((width, height));
                }
            }
            Event::DisplayResized {
                vm_id,
                width,
                height,
            } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    rt.display_size = Some((width, height));
                }
            }
            Event::DisplayDisconnected { vm_id } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    rt.display_connected = false;
                }
            }
            Event::UsbBridgeStateChanged { vm_id, status } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    rt.usb_bridge = status;
                }
            }
            Event::MicBridgeStateChanged { vm_id, status } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    rt.mic_bridge = status;
                }
            }
            Event::GuestAgentConnected { vm_id } => {
                if let Some(rt) = self.runtime.get_mut(&vm_id) {
                    rt.guest_agent_connected = true;
                }
            }
            Event::GuestClipboardChanged { .. } => {
                // Handled directly by the UI layer to update the host Wayland clipboard
            }
        }
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MacOsRelease;
    use crate::smbios::{generate_smbios, IMAC_19_1};
    use std::path::PathBuf;

    fn ready_diag() -> HostDiagnostics {
        HostDiagnostics {
            has_kvm: true,
            kvm_accessible: true,
            ignore_msrs: true,
            has_qemu: true,
            qemu_version: Some("11.1.3".into()),
            has_pipewire: true,
            cameras: vec!["Built-in Front Camera".into()],
            microphones: vec!["HD Audio Microphones".into()],
        }
    }

    fn make_vm(id: &str) -> VmConfig {
        VmConfig {
            id: id.into(),
            name: "Sonoma".into(),
            release: MacOsRelease::Sonoma14,
            ram_mib: 8192,
            cpu_cores: 4,
            disk_gib: 100,
            smbios: generate_smbios(IMAC_19_1, 42),
            attach_installer: true,
            audio_enabled: true,
            camera_bridge_enabled: false,
            mic_bridge_enabled: false,
            display_resolution: "1920x1200".into(),
            guest_optimizations: GuestOptimizations::default(),
            data_dir: PathBuf::from("/tmp/strudel-test"),
        }
    }

    #[test]
    fn blocks_start_when_ignore_msrs_disabled() {
        let mut diag = ready_diag();
        diag.ignore_msrs = false;
        let mut model = StrudelModel::new(diag, VmRegistry { vms: vec![make_vm("vm1")] });
        let fx = model.reduce(Event::StartVm { vm_id: "vm1".into() });
        assert!(fx.is_empty());
        assert_eq!(model.vm_state("vm1").status, VmStatus::Stopped);
        assert!(model.status_message.as_deref().unwrap().contains("ignore_msrs"));
    }

    #[test]
    fn full_vm_lifecycle_and_console_connection() {
        let mut model = StrudelModel::new(
            ready_diag(),
            VmRegistry {
                vms: vec![make_vm("vm1")],
            },
        );

        // Opening console on stopped VM starts it automatically
        let fx = model.reduce(Event::OpenConsole { vm_id: "vm1".into() });
        assert!(fx.iter().any(|e| matches!(e, Effect::SpawnQemu { .. })));
        assert_eq!(model.vm_state("vm1").status, VmStatus::Starting);

        // QEMU comes up -> connects display since console is open
        let fx = model.reduce(Event::QemuStarted { vm_id: "vm1".into() });
        assert_eq!(model.vm_state("vm1").status, VmStatus::Running);
        assert_eq!(fx, vec![Effect::ConnectDisplay { vm_id: "vm1".into() }]);

        // Toggle camera bridge while running -> starts bridge immediately
        let fx = model.reduce(Event::ToggleCameraBridge { vm_id: "vm1".into() });
        assert!(fx.contains(&Effect::StartUsbBridge { vm_id: "vm1".into() }));
        assert_eq!(model.vm_state("vm1").usb_bridge, UsbBridgeStatus::WaitingForGuest);

        // Graceful shutdown -> clean exit -> Stopped
        let fx = model.reduce(Event::ShutdownVm { vm_id: "vm1".into() });
        assert_eq!(fx, vec![Effect::SendQmpPowerdown { vm_id: "vm1".into() }]);
        assert_eq!(model.vm_state("vm1").status, VmStatus::Stopping);

        let fx = model.reduce(Event::QemuExited {
            vm_id: "vm1".into(),
            exit_code: Some(0),
            stderr_tail: None,
        });
        assert_eq!(model.vm_state("vm1").status, VmStatus::Stopped);
        assert_eq!(model.vm_state("vm1").usb_bridge, UsbBridgeStatus::Off);
        assert!(fx.contains(&Effect::StopUsbBridge { vm_id: "vm1".into() }));
    }

    #[test]
    fn prevents_deleting_or_repatching_running_vm() {
        let mut model = StrudelModel::new(
            ready_diag(),
            VmRegistry {
                vms: vec![make_vm("vm1")],
            },
        );
        model.reduce(Event::StartVm { vm_id: "vm1".into() });
        model.reduce(Event::QemuStarted { vm_id: "vm1".into() });

        let fx = model.reduce(Event::DeleteVm { vm_id: "vm1".into() });
        assert!(fx.is_empty());
        assert!(model.vm("vm1").is_some());

        let fx = model.reduce(Event::RegenerateSmbios {
            vm_id: "vm1".into(),
            seed: 99,
        });
        assert!(fx.is_empty());
    }

    #[test]
    fn set_display_resolution_saves_and_repatches() {
        let mut model = StrudelModel::new(
            ready_diag(),
            VmRegistry {
                vms: vec![make_vm("vm1")],
            },
        );
        // Setting same resolution is a no-op
        let fx = model.reduce(Event::SetDisplayResolution {
            vm_id: "vm1".into(),
            resolution: "1920x1200".into(),
        });
        assert!(fx.is_empty());

        // Setting a new resolution updates config, saves registry, and repatches OpenCore
        let fx = model.reduce(Event::SetDisplayResolution {
            vm_id: "vm1".into(),
            resolution: "2560x1600".into(),
        });
        assert_eq!(model.vm("vm1").unwrap().display_resolution, "2560x1600");
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveRegistry(_))));
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::RepatchOpenCoreSmbios { config } if config.display_resolution == "2560x1600")));
    }

    #[test]
    fn guest_optimizations_save_sync_and_track_agent_connection() {
        let mut model = StrudelModel::new(
            ready_diag(),
            VmRegistry {
                vms: vec![make_vm("vm1")],
            },
        );
        let mut opts = GuestOptimizations::default();
        opts.dark_mode = false;
        let fx = model.reduce(Event::SetGuestOptimizations {
            vm_id: "vm1".into(),
            optimizations: opts.clone(),
        });
        assert!(!model.vm("vm1").unwrap().guest_optimizations.dark_mode);
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveRegistry(_))));
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::SyncGuestOptimizations { config } if !config.guest_optimizations.dark_mode)));

        // Same opts again is a no-op
        let fx2 = model.reduce(Event::SetGuestOptimizations {
            vm_id: "vm1".into(),
            optimizations: opts,
        });
        assert!(fx2.is_empty());

        // Agent connection flag sets on connect and clears on QEMU exit
        model.reduce(Event::GuestAgentConnected { vm_id: "vm1".into() });
        assert!(model.vm_state("vm1").guest_agent_connected);
        model.reduce(Event::QemuExited {
            vm_id: "vm1".into(),
            exit_code: Some(0),
            stderr_tail: None,
        });
        assert!(!model.vm_state("vm1").guest_agent_connected);
    }
}
