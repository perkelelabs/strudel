use crate::host::{
    data_root, enable_kvm_ignore_msrs_via_pkexec, load_or_seed_registry, probe_host_diagnostics,
    random_seed,
};
use crate::rfb_client::{LiveDisplay, RfbInput};
use crate::runtime::RuntimeManager;
use crate::snapshots;
use gtk4::gdk;
use gtk4::gdk::prelude::ToplevelExt;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use strudel_core::config::{
    MacOsRelease, VmConfig, DEFAULT_DISPLAY_RESOLUTION, DISPLAY_RESOLUTIONS,
};
use strudel_core::keymap::{
    is_fullscreen_notch_hotzone, macos_rfb_scroll_button_bit, MacKeyTranslator, ScrollAccumulator,
};
use strudel_core::smbios::{generate_smbios, IMAC_19_1};
use strudel_core::state::{
    DiagnosticSeverity, Event, HostDiagnostics, StrudelModel, UsbBridgeStatus, ViewMode, VmStatus,
};

const APP_ID: &str = "com.perkelelabs.Strudel";

const APP_CSS: &str = r#"
.strudel-vm-card {
    border-radius: 14px;
    padding: 14px;
    background-color: @card_bg_color;
    box-shadow: 0 1px 3px alpha(black, 0.14);
    transition: transform 140ms ease, box-shadow 140ms ease;
}
.strudel-vm-card:hover {
    box-shadow: 0 4px 12px alpha(black, 0.22);
}
.strudel-preview-box {
    border-radius: 10px;
    background: linear-gradient(145deg, #242834, #171a22);
    min-height: 132px;
    padding: 12px;
}
.strudel-console-canvas {
    background-color: #000000;
}
.strudel-fs-hud {
    background-color: alpha(#14161c, 0.90);
    color: #f4f6fa;
    border: 1px solid alpha(white, 0.14);
    border-radius: 999px;
    padding: 4px 10px;
    box-shadow: 0 10px 30px alpha(black, 0.65);
}
.strudel-fs-hud button,
.strudel-fs-hud togglebutton,
.strudel-fs-hud menubutton > button {
    color: #f4f6fa;
    border-radius: 999px;
    min-height: 28px;
    min-width: 28px;
    padding: 2px 8px;
}
.strudel-fs-hud togglebutton:checked {
    background-color: alpha(#3584e4, 0.85);
    color: white;
}
.strudel-fs-hud-title {
    font-size: 12px;
    font-weight: 600;
    color: alpha(white, 0.78);
    padding: 0 6px;
}
.strudel-fs-hint {
    background-color: alpha(#14161c, 0.86);
    color: alpha(white, 0.92);
    border: 1px solid alpha(white, 0.14);
    border-radius: 999px;
    padding: 6px 16px;
    font-size: 12px;
    font-weight: 600;
    box-shadow: 0 8px 24px alpha(black, 0.55);
}
.strudel-pill-running {
    background-color: alpha(#2ec27e, 0.2);
    color: #2ec27e;
    border-radius: 999px;
    padding: 2px 10px;
    font-size: 12px;
    font-weight: 700;
}
.strudel-pill-stopped {
    background-color: alpha(@window_fg_color, 0.1);
    color: alpha(@window_fg_color, 0.72);
    border-radius: 999px;
    padding: 2px 10px;
    font-size: 12px;
    font-weight: 600;
}
.strudel-pill-busy {
    background-color: alpha(#e5a50a, 0.22);
    color: #e5a50a;
    border-radius: 999px;
    padding: 2px 10px;
    font-size: 12px;
    font-weight: 700;
}
.strudel-pill-error {
    background-color: alpha(#e01b24, 0.22);
    color: #f66151;
    border-radius: 999px;
    padding: 2px 10px;
    font-size: 12px;
    font-weight: 700;
}
.strudel-mac-dot-r { background-color: #ff5f56; border-radius: 999px; min-width: 9px; min-height: 9px; }
.strudel-mac-dot-y { background-color: #ffbd2e; border-radius: 999px; min-width: 9px; min-height: 9px; }
.strudel-mac-dot-g { background-color: #27c93f; border-radius: 999px; min-width: 9px; min-height: 9px; }
"#;

#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    pub mac_mode: bool,
    pub vm_id: Option<String>,
}

struct AppContext {
    model: StrudelModel,
    runtime: RuntimeManager,
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    view_stack: gtk4::Stack,
    kvm_banner: adw::Banner,
    gallery_flow: gtk4::FlowBox,
    gallery_empty: adw::StatusPage,
    gallery_scroll: gtk4::ScrolledWindow,
    console_toolbar: adw::ToolbarView,
    console_title: adw::WindowTitle,
    console_picture: gtk4::Picture,
    console_overlay_label: gtk4::Label,
    macos_cursor: Option<gdk::Cursor>,
    camera_toggle: gtk4::ToggleButton,
    mic_toggle: gtk4::ToggleButton,
    pause_button: gtk4::Button,
    fs_hud_revealer: gtk4::Revealer,
    fs_hud_title: gtk4::Label,
    fs_hud_camera_toggle: gtk4::ToggleButton,
    fs_hud_mic_toggle: gtk4::ToggleButton,
    fs_hud_power_pop: gtk4::Popover,
    fs_hint_revealer: gtk4::Revealer,
    fs_hud_show_timer: Option<glib::SourceId>,
    fs_hud_hide_timer: Option<glib::SourceId>,
    fs_hint_timer: Option<glib::SourceId>,
    latest_texture: Option<gdk::Texture>,
    last_thumb_save: std::time::Instant,
    pointer_mask: u8,
    last_pointer_pos: Option<(u16, u16)>,
    scroll_acc: ScrollAccumulator,
    key_translator: MacKeyTranslator,
    suppress_toggle_signal: bool,
}

impl AppContext {
    fn dispatch(&mut self, event: Event) {
        let default_cam = self
            .model
            .diagnostics
            .cameras
            .first()
            .cloned()
            .unwrap_or_else(|| "PipeWire Camera".into());
        let default_mic = self
            .model
            .diagnostics
            .microphones
            .first()
            .cloned()
            .unwrap_or_else(|| "PipeWire Mic".into());

        let effects = self.model.reduce(event);
        for effect in effects {
            self.runtime.execute(effect, &default_cam, &default_mic);
        }

        if let Some(msg) = self.model.status_message.take() {
            self.toast_overlay.add_toast(adw::Toast::new(&msg));
        }

        self.render();
    }

    fn release_all_keys(&mut self) {
        let released = self.key_translator.reset();
        if let ViewMode::Console { vm_id } = self.model.view.clone() {
            for ev in released {
                self.runtime.send_input(
                    &vm_id,
                    RfbInput::Key {
                        down: ev.down,
                        keysym: ev.keysym,
                        xt_scancode: ev.xt_scancode,
                    },
                );
            }
        }
    }

    fn cancel_fs_timers(&mut self) {
        if let Some(id) = self.fs_hud_show_timer.take() {
            id.remove();
        }
        if let Some(id) = self.fs_hud_hide_timer.take() {
            id.remove();
        }
        if let Some(id) = self.fs_hint_timer.take() {
            id.remove();
        }
    }

    fn render(&mut self) {
        // 1. Preflight banner
        let blockers: Vec<_> = self
            .model
            .diagnostics
            .issues()
            .into_iter()
            .filter(|i| i.severity == DiagnosticSeverity::Blocker)
            .collect();
        if let Some(first) = blockers.first() {
            self.kvm_banner
                .set_title(&format!("{} - {}", first.title, first.hint));
            if first.code == "ignore_msrs" {
                self.kvm_banner.set_button_label(Some("Enable KVM MSRs"));
            } else {
                self.kvm_banner.set_button_label(Some("Recheck"));
            }
            self.kvm_banner.set_revealed(true);
        } else {
            self.kvm_banner.set_revealed(false);
        }

        // 2. Active view
        match &self.model.view {
            ViewMode::Gallery => {
                self.view_stack.set_visible_child_name("gallery");
                self.console_picture.set_cursor_from_name(None);
                self.fs_hud_revealer.set_reveal_child(false);
                self.fs_hint_revealer.set_reveal_child(false);
                self.cancel_fs_timers();
                inhibit_window_shortcuts(&self.window, false);
                if self.window.is_fullscreen() {
                    self.window.unfullscreen();
                }
                self.render_gallery();
            }
            ViewMode::Console { vm_id } => {
                let vm_id = vm_id.clone();
                self.view_stack.set_visible_child_name("console");
                self.render_console(&vm_id);
            }
        }
    }

    fn render_gallery(&self) {
        let has_vms = !self.model.registry.vms.is_empty();
        self.gallery_empty.set_visible(!has_vms);
        self.gallery_scroll.set_visible(has_vms);
    }

    fn render_console(&mut self, vm_id: &str) {
        let Some(cfg) = self.model.vm(vm_id).cloned() else {
            return;
        };
        let rt = self.model.vm_state(vm_id);

        self.console_title.set_title(&cfg.name);
        let subtitle = match &rt.status {
            VmStatus::Running => {
                let res = rt
                    .display_size
                    .map(|(w, h)| format!("{w}x{h}"))
                    .unwrap_or_else(|| "connecting display...".into());
                let cam = match &rt.usb_bridge {
                    UsbBridgeStatus::Streaming { source_name } => format!(" | Cam: {source_name}"),
                    UsbBridgeStatus::WaitingForGuest => " | Cam: connecting...".into(),
                    UsbBridgeStatus::Error(e) => format!(" | Cam error: {e}"),
                    UsbBridgeStatus::Off => String::new(),
                };
                let mic = match &rt.mic_bridge {
                    UsbBridgeStatus::Streaming { .. } => " | Mic: active".into(),
                    UsbBridgeStatus::WaitingForGuest => " | Mic: connecting...".into(),
                    UsbBridgeStatus::Error(e) => format!(" | Mic error: {e}"),
                    UsbBridgeStatus::Off => String::new(),
                };
                let tools = if rt.guest_agent_connected {
                    " | Tools"
                } else {
                    ""
                };
                format!(
                    "{} | {}{}{}{}",
                    cfg.release.display_name(),
                    res,
                    cam,
                    mic,
                    tools
                )
            }
            VmStatus::Paused => "Paused".into(),
            VmStatus::Starting => "Starting QEMU/KVM...".into(),
            VmStatus::Stopping => "Shutting down...".into(),
            VmStatus::Error(e) => format!("Error: {e}"),
            _ => rt.status.label().into(),
        };
        self.console_title.set_subtitle(&subtitle);

        let hud_res = rt
            .display_size
            .map(|(w, h)| format!("{w}x{h}"))
            .unwrap_or_else(|| cfg.display_resolution.clone());
        self.fs_hud_title
            .set_text(&format!("{}  |  {}", cfg.name, hud_res));

        self.suppress_toggle_signal = true;
        self.camera_toggle.set_active(cfg.camera_bridge_enabled);
        self.mic_toggle.set_active(cfg.mic_bridge_enabled);
        self.fs_hud_camera_toggle
            .set_active(cfg.camera_bridge_enabled);
        self.fs_hud_mic_toggle.set_active(cfg.mic_bridge_enabled);
        self.suppress_toggle_signal = false;

        if rt.status == VmStatus::Paused {
            self.pause_button.set_icon_name("media-playback-start-symbolic");
            self.pause_button.set_tooltip_text(Some("Resume VM"));
        } else {
            self.pause_button.set_icon_name("media-playback-pause-symbolic");
            self.pause_button.set_tooltip_text(Some("Pause VM"));
        }

        if rt.display_connected {
            self.console_overlay_label.set_visible(false);
            // Render an authentic macOS black-arrow cursor directly on Wayland's 120 Hz
            // hardware cursor plane so pointer movement has 0 ms latency even during software rendering.
            self.console_picture.set_cursor(self.macos_cursor.as_ref());
        } else {
            self.console_picture.set_cursor_from_name(None);
            let overlay_text = match &rt.status {
                VmStatus::Starting => "Starting macOS...",
                VmStatus::Running => "Connecting display...",
                VmStatus::Stopping => "Shutting down macOS...",
                VmStatus::Error(e) => e.as_str(),
                _ => "VM is stopped",
            };
            self.console_overlay_label.set_text(overlay_text);
            self.console_overlay_label.set_visible(true);
        }
    }
}

fn inhibit_window_shortcuts(window: &adw::ApplicationWindow, inhibit: bool) {
    if let Some(surface) = window.surface() {
        if let Ok(toplevel) = surface.downcast::<gdk::Toplevel>() {
            if inhibit {
                toplevel.inhibit_system_shortcuts(None::<gdk::Event>);
            } else {
                toplevel.restore_system_shortcuts();
            }
        }
    }
}

pub fn run_gui(launch: LaunchOptions) -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();

    app.connect_activate(move |app| {
        load_css();
        build_main_window(app, &launch);
    });

    app.run_with_args(&["strudel"])
}

fn load_css() {
    let provider = gtk4::CssProvider::new();
    provider.load_from_string(APP_CSS);
    if let Some(display) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn build_macos_arrow_cursor() -> Option<gdk::Cursor> {
    // Classic macOS black arrow with crisp 1px white outline (24x24, hotspot at tip (2, 1))
    const ART: &[&str] = &[
        "..W.....................",
        "..WW....................",
        "..WBW...................",
        "..WBBW..................",
        "..WBBBW.................",
        "..WBBBBW................",
        "..WBBBBBW...............",
        "..WBBBBBBW..............",
        "..WBBBBBBBW.............",
        "..WBBBBBBBBW............",
        "..WBBBBBBBBBW...........",
        "..WBBBBBBBBBBW..........",
        "..WBBBBBBBBBBBW.........",
        "..WBBBBBBWWWWWWW........",
        "..WBBBWBBW..............",
        "..WBBWWBBBW.............",
        "..WBW.WBBBW.............",
        "..WW...WBBBW............",
        "..W....WBBBW............",
        "........WBBW............",
        "........WW..............",
        "........................",
        "........................",
        "........................",
    ];
    let w = 24usize;
    let h = 24usize;
    let mut rgba = vec![0u8; w * h * 4];
    for (y, row) in ART.iter().enumerate() {
        for (x, ch) in row.bytes().enumerate() {
            let off = (y * w + x) * 4;
            match ch {
                b'W' => {
                    rgba[off] = 255;
                    rgba[off + 1] = 255;
                    rgba[off + 2] = 255;
                    rgba[off + 3] = 255;
                }
                b'B' => {
                    rgba[off] = 10;
                    rgba[off + 1] = 10;
                    rgba[off + 2] = 12;
                    rgba[off + 3] = 255;
                }
                _ => {}
            }
        }
    }
    let bytes = glib::Bytes::from_owned(rgba);
    let tex = gdk::MemoryTexture::new(
        w as i32,
        h as i32,
        gdk::MemoryFormat::R8g8b8a8Premultiplied,
        &bytes,
        w * 4,
    );
    Some(gdk::Cursor::from_texture(&tex, 2, 1, None))
}

fn build_main_window(app: &adw::Application, launch: &LaunchOptions) {
    let diag = probe_host_diagnostics();
    let reg = load_or_seed_registry();
    let model = StrudelModel::new(diag, reg);

    let (event_tx, event_rx): (Sender<Event>, Receiver<Event>) = mpsc::channel();
    let live_display = LiveDisplay::new();
    let (wake_tx, wake_rx) = UnixStream::pair().expect("create RFB wakeup pipe");
    let _ = wake_tx.set_nonblocking(true);
    let _ = wake_rx.set_nonblocking(true);
    let wake_tx = Arc::new(Mutex::new(wake_tx));
    let on_frame: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Ok(mut w) = wake_tx.lock() {
            let _ = w.write(&[1u8]);
        }
    });

    let runtime = RuntimeManager::new(event_tx.clone(), Arc::clone(&live_display), on_frame);

    // Gallery view widgets
    let gallery_header = adw::HeaderBar::new();
    let new_btn = gtk4::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("New macOS Virtual Machine")
        .build();
    let diag_btn = gtk4::Button::builder()
        .icon_name("computer-symbolic")
        .tooltip_text("Host KVM & PipeWire Diagnostics")
        .build();
    gallery_header.pack_start(&new_btn);
    gallery_header.pack_end(&diag_btn);
    gallery_header.set_title_widget(Some(&adw::WindowTitle::new("Strudel", "macOS on Linux KVM")));

    let kvm_banner = adw::Banner::new("");
    kvm_banner.set_revealed(false);

    let gallery_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(16)
        .column_spacing(16)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .valign(gtk4::Align::Start)
        .max_children_per_line(4)
        .build();

    let gallery_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&gallery_flow)
        .build();

    let empty_create_btn = gtk4::Button::builder()
        .label("Create macOS Sonoma")
        .halign(gtk4::Align::Center)
        .build();
    empty_create_btn.add_css_class("suggested-action");
    empty_create_btn.add_css_class("pill");

    let gallery_empty = adw::StatusPage::builder()
        .icon_name("computer-symbolic")
        .title("Welcome to Strudel")
        .description("One click to spin up a fresh macOS 14 Sonoma virtual machine.")
        .child(&empty_create_btn)
        .vexpand(true)
        .build();

    let gallery_content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    gallery_content.append(&kvm_banner);
    gallery_content.append(&gallery_empty);
    gallery_content.append(&gallery_scroll);

    let gallery_toolbar = adw::ToolbarView::new();
    gallery_toolbar.add_top_bar(&gallery_header);
    gallery_toolbar.set_content(Some(&gallery_content));

    // Console view widgets
    let console_header = adw::HeaderBar::new();
    let back_btn = gtk4::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text("Back to Machines (VM keeps running)")
        .build();
    let console_title = adw::WindowTitle::new("Strudel", "");
    console_header.pack_start(&back_btn);
    console_header.set_title_widget(Some(&console_title));

    let camera_toggle = gtk4::ToggleButton::builder()
        .icon_name("camera-web-symbolic")
        .tooltip_text("Bridge Host PipeWire Camera to macOS (Virtual USB UVC)")
        .build();
    let mic_toggle = gtk4::ToggleButton::builder()
        .icon_name("audio-input-microphone-symbolic")
        .tooltip_text("Bridge Host PipeWire Microphone to macOS (Virtual USB UAC1)")
        .build();
    let paste_btn = gtk4::Button::builder()
        .icon_name("edit-paste-symbolic")
        .tooltip_text("Type Host Clipboard Text into macOS (Works in Password Prompts & Recovery)")
        .build();
    let pause_button = gtk4::Button::builder()
        .icon_name("media-playback-pause-symbolic")
        .tooltip_text("Pause / Resume VM")
        .build();
    let keys_btn = gtk4::MenuButton::builder()
        .icon_name("input-keyboard-symbolic")
        .tooltip_text("Send macOS Shortcut Keys")
        .build();
    let screenshot_btn = gtk4::Button::builder()
        .icon_name("camera-photo-symbolic")
        .tooltip_text("Save Screenshot to ~/Pictures")
        .build();
    let fullscreen_btn = gtk4::Button::builder()
        .icon_name("view-fullscreen-symbolic")
        .tooltip_text("Toggle Fullscreen (F11)")
        .build();
    let power_btn = gtk4::MenuButton::builder()
        .icon_name("system-shutdown-symbolic")
        .tooltip_text("Power & Machine Controls")
        .build();

    console_header.pack_end(&power_btn);
    console_header.pack_end(&fullscreen_btn);
    console_header.pack_end(&screenshot_btn);
    console_header.pack_end(&keys_btn);
    console_header.pack_end(&paste_btn);
    console_header.pack_end(&pause_button);
    console_header.pack_end(&mic_toggle);
    console_header.pack_end(&camera_toggle);

    let console_picture = gtk4::Picture::builder()
        .hexpand(true)
        .vexpand(true)
        .can_focus(true)
        .focusable(true)
        .content_fit(gtk4::ContentFit::Contain)
        .build();
    console_picture.add_css_class("strudel-console-canvas");

    let console_overlay_label = gtk4::Label::builder()
        .label("Starting macOS...")
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .build();
    console_overlay_label.add_css_class("title-2");

    let console_overlay = gtk4::Overlay::new();
    console_overlay.set_child(Some(&console_picture));
    console_overlay.add_overlay(&console_overlay_label);

    // Floating top-center Mac Mode HUD pill (hidden in fullscreen until top-center hover or Ctrl+Alt+T)
    let fs_hud_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Start)
        .build();
    fs_hud_box.add_css_class("strudel-fs-hud");
    fs_hud_box.set_cursor_from_name(Some("default"));

    let fs_hud_title = gtk4::Label::new(Some("macOS"));
    fs_hud_title.add_css_class("strudel-fs-hud-title");
    let fs_hud_camera_toggle = gtk4::ToggleButton::builder()
        .icon_name("camera-web-symbolic")
        .tooltip_text("Toggle Virtual Camera")
        .has_frame(false)
        .build();
    let fs_hud_mic_toggle = gtk4::ToggleButton::builder()
        .icon_name("audio-input-microphone-symbolic")
        .tooltip_text("Toggle Virtual Microphone")
        .has_frame(false)
        .build();
    let fs_hud_paste_btn = gtk4::Button::builder()
        .icon_name("edit-paste-symbolic")
        .tooltip_text("Type Host Clipboard into macOS")
        .has_frame(false)
        .build();
    let fs_hud_settings_btn = gtk4::Button::builder()
        .icon_name("emblem-system-symbolic")
        .tooltip_text("Display Resolution & VM Settings")
        .has_frame(false)
        .build();
    let fs_hud_power_pop = gtk4::Popover::new();
    let fs_hud_power_btn = gtk4::MenuButton::builder()
        .icon_name("system-shutdown-symbolic")
        .tooltip_text("Power Controls")
        .has_frame(false)
        .popover(&fs_hud_power_pop)
        .build();
    let fs_hud_exit_btn = gtk4::Button::builder()
        .icon_name("view-restore-symbolic")
        .tooltip_text("Exit Mac Mode (F11 or Ctrl+Alt+F)")
        .has_frame(false)
        .build();

    fs_hud_box.append(&fs_hud_title);
    fs_hud_box.append(&fs_hud_camera_toggle);
    fs_hud_box.append(&fs_hud_mic_toggle);
    fs_hud_box.append(&fs_hud_paste_btn);
    fs_hud_box.append(&fs_hud_settings_btn);
    fs_hud_box.append(&fs_hud_power_btn);
    fs_hud_box.append(&fs_hud_exit_btn);

    let fs_hud_revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideDown)
        .transition_duration(180)
        .reveal_child(false)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Start)
        .margin_top(6)
        .child(&fs_hud_box)
        .build();
    console_overlay.add_overlay(&fs_hud_revealer);

    // Subtle transient hint shown briefly when entering Mac Mode (never intercepts clicks)
    let fs_hint_label = gtk4::Label::new(Some(
        "Mac Mode  |  F11, Opt+Cmd+Enter, or top-center hover to exit",
    ));
    fs_hint_label.add_css_class("strudel-fs-hint");
    let fs_hint_revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::Crossfade)
        .transition_duration(250)
        .reveal_child(false)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::End)
        .margin_bottom(28)
        .can_target(false)
        .child(&fs_hint_label)
        .build();
    console_overlay.add_overlay(&fs_hint_revealer);

    let console_toolbar = adw::ToolbarView::new();
    console_toolbar.add_top_bar(&console_header);
    console_toolbar.set_content(Some(&console_overlay));

    let view_stack = gtk4::Stack::new();
    view_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    view_stack.add_named(&gallery_toolbar, Some("gallery"));
    view_stack.add_named(&console_toolbar, Some("console"));

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&view_stack));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Strudel")
        .default_width(1160)
        .default_height(760)
        .content(&toast_overlay)
        .build();

    let ctx = Rc::new(RefCell::new(AppContext {
        model,
        runtime,
        window: window.clone(),
        toast_overlay,
        view_stack,
        kvm_banner: kvm_banner.clone(),
        gallery_flow: gallery_flow.clone(),
        gallery_empty,
        gallery_scroll,
        console_toolbar: console_toolbar.clone(),
        console_title,
        console_picture: console_picture.clone(),
        console_overlay_label,
        macos_cursor: build_macos_arrow_cursor(),
        camera_toggle: camera_toggle.clone(),
        mic_toggle: mic_toggle.clone(),
        pause_button: pause_button.clone(),
        fs_hud_revealer: fs_hud_revealer.clone(),
        fs_hud_title,
        fs_hud_camera_toggle: fs_hud_camera_toggle.clone(),
        fs_hud_mic_toggle: fs_hud_mic_toggle.clone(),
        fs_hud_power_pop: fs_hud_power_pop.clone(),
        fs_hint_revealer: fs_hint_revealer.clone(),
        fs_hud_show_timer: None,
        fs_hud_hide_timer: None,
        fs_hint_timer: None,
        latest_texture: None,
        last_thumb_save: std::time::Instant::now(),
        pointer_mask: 0,
        last_pointer_pos: None,
        scroll_acc: ScrollAccumulator::default(),
        key_translator: MacKeyTranslator::new(),
        suppress_toggle_signal: false,
    }));

    // Build Keys & Power popovers
    setup_console_menus(&ctx, &keys_btn, &power_btn);

    // Wire up KVM banner button
    {
        let ctx = Rc::clone(&ctx);
        kvm_banner.connect_button_clicked(move |_| {
            let needs_msrs = !ctx.borrow().model.diagnostics.ignore_msrs;
            if needs_msrs {
                match enable_kvm_ignore_msrs_via_pkexec() {
                    Ok(()) => {
                        let fresh = probe_host_diagnostics();
                        ctx.borrow_mut()
                            .dispatch(Event::DiagnosticsUpdated(fresh));
                        ctx.borrow()
                            .toast_overlay
                            .add_toast(adw::Toast::new("Enabled kvm.ignore_msrs=1"));
                    }
                    Err(e) => {
                        ctx.borrow()
                            .toast_overlay
                            .add_toast(adw::Toast::new(&format!("Could not enable KVM MSRs: {e}")));
                    }
                }
            } else {
                let fresh = probe_host_diagnostics();
                ctx.borrow_mut().dispatch(Event::DiagnosticsUpdated(fresh));
            }
            rebuild_gallery_cards(&ctx);
        });
    }

    // Wire up 1-click Create macOS Sonoma button on empty screen (zero questions asked!)
    {
        let ctx = Rc::clone(&ctx);
        empty_create_btn.connect_clicked(move |_| {
            create_default_sonoma_vm(&ctx);
        });
    }

    // Wire up New VM button (1-click instant creation!)
    {
        let ctx = Rc::clone(&ctx);
        new_btn.connect_clicked(move |_| {
            create_default_sonoma_vm(&ctx);
        });
    }

    // Wire up Diagnostics button
    {
        let ctx = Rc::clone(&ctx);
        diag_btn.connect_clicked(move |_| {
            let fresh = probe_host_diagnostics();
            ctx.borrow_mut()
                .dispatch(Event::DiagnosticsUpdated(fresh.clone()));
            show_diagnostics_dialog(&ctx.borrow().window, &fresh);
        });
    }

    // Wire up Back button (also refreshes VM thumbnail before leaving console)
    {
        let ctx = Rc::clone(&ctx);
        back_btn.connect_clicked(move |_| {
            save_active_thumbnail(&ctx.borrow());
            ctx.borrow_mut().dispatch(Event::CloseConsole);
            rebuild_gallery_cards(&ctx);
        });
    }

    // Wire up Camera Bridge toggle
    {
        let ctx = Rc::clone(&ctx);
        camera_toggle.connect_toggled(move |_| {
            let active_id = {
                let c = ctx.borrow();
                if c.suppress_toggle_signal {
                    return;
                }
                match &c.model.view {
                    ViewMode::Console { vm_id } => Some(vm_id.clone()),
                    _ => None,
                }
            };
            if let Some(vm_id) = active_id {
                ctx.borrow_mut().dispatch(Event::ToggleCameraBridge { vm_id });
            }
        });
    }

    // Wire up Microphone Bridge toggle
    {
        let ctx = Rc::clone(&ctx);
        mic_toggle.connect_toggled(move |_| {
            let active_id = {
                let c = ctx.borrow();
                if c.suppress_toggle_signal {
                    return;
                }
                match &c.model.view {
                    ViewMode::Console { vm_id } => Some(vm_id.clone()),
                    _ => None,
                }
            };
            if let Some(vm_id) = active_id {
                ctx.borrow_mut().dispatch(Event::ToggleMicBridge { vm_id });
            }
        });
    }

    // Wire up Type Clipboard button
    {
        let ctx = Rc::clone(&ctx);
        paste_btn.connect_clicked(move |_| {
            if let Some(display) = gdk::Display::default() {
                let clipboard = display.clipboard();
                let ctx = Rc::clone(&ctx);
                clipboard.read_text_async(gtk4::gio::Cancellable::NONE, move |res| {
                    if let Ok(Some(text)) = res {
                        let s = text.to_string();
                        if !s.is_empty() {
                            let c = ctx.borrow();
                            if let ViewMode::Console { vm_id } = &c.model.view {
                                c.runtime.send_input(vm_id, RfbInput::CutText(s.clone()));
                                c.runtime.send_input(vm_id, RfbInput::TypeText(s));
                                c.toast_overlay
                                    .add_toast(adw::Toast::new("Typed clipboard text into macOS"));
                            }
                        }
                    }
                });
            }
        });
    }

    // Wire up Pause/Resume button
    {
        let ctx = Rc::clone(&ctx);
        pause_button.connect_clicked(move |_| {
            let active_id = match &ctx.borrow().model.view {
                ViewMode::Console { vm_id } => Some(vm_id.clone()),
                _ => None,
            };
            if let Some(vm_id) = active_id {
                ctx.borrow_mut().dispatch(Event::PauseToggleVm { vm_id });
            }
        });
    }

    // Wire up Screenshot button
    {
        let ctx = Rc::clone(&ctx);
        screenshot_btn.connect_clicked(move |_| {
            let msg = save_screenshot(&ctx.borrow());
            ctx.borrow().toast_overlay.add_toast(adw::Toast::new(&msg));
        });
    }

    // Wire up Fullscreen button (true borderless Mac Mode)
    {
        let win = window.clone();
        fullscreen_btn.connect_clicked(move |_| {
            if win.is_fullscreen() {
                win.unfullscreen();
            } else {
                win.fullscreen();
            }
        });
    }

    // Wire up fullscreen state transitions: hide GNOME headerbar, inhibit GNOME shortcuts, show brief hint
    {
        let ctx = Rc::clone(&ctx);
        window.connect_fullscreened_notify(move |win| {
            let is_fs = win.is_fullscreen();
            let in_console = matches!(ctx.borrow().model.view, ViewMode::Console { .. });
            {
                let mut c = ctx.borrow_mut();
                c.cancel_fs_timers();
                c.release_all_keys();
                c.console_toolbar.set_reveal_top_bars(!is_fs);
                c.fs_hud_revealer.set_reveal_child(false);
                if is_fs && in_console {
                    inhibit_window_shortcuts(win, true);
                    c.console_picture.grab_focus();
                    c.fs_hint_revealer.set_reveal_child(true);
                } else {
                    inhibit_window_shortcuts(win, false);
                    c.fs_hint_revealer.set_reveal_child(false);
                }
            }
            if is_fs && in_console {
                let ctx_hint = Rc::clone(&ctx);
                let tid = glib::timeout_add_local_once(Duration::from_millis(2600), move || {
                    let mut c = ctx_hint.borrow_mut();
                    c.fs_hint_timer = None;
                    c.fs_hint_revealer.set_reveal_child(false);
                });
                ctx.borrow_mut().fs_hint_timer = Some(tid);
            }
        });
    }

    // Window-level capture shortcuts so F11 / Ctrl+Alt+F / Ctrl+Alt+T always work in Mac Mode
    {
        let ctx = Rc::clone(&ctx);
        let win_key = gtk4::EventControllerKey::new();
        win_key.set_propagation_phase(gtk4::PropagationPhase::Capture);
        win_key.connect_key_pressed(move |_, keyval, _, mods| {
            let in_console = matches!(ctx.borrow().model.view, ViewMode::Console { .. });
            if !in_console {
                return glib::Propagation::Proceed;
            }
            let no_mods = !mods.contains(gdk::ModifierType::CONTROL_MASK)
                && !mods.contains(gdk::ModifierType::ALT_MASK)
                && !mods.contains(gdk::ModifierType::SUPER_MASK);
            let ctrl_alt = mods.contains(gdk::ModifierType::CONTROL_MASK)
                && mods.contains(gdk::ModifierType::ALT_MASK);

            let is_fs_toggle = (keyval == gdk::Key::F11 && no_mods)
                || (ctrl_alt
                    && matches!(
                        keyval,
                        gdk::Key::f
                            | gdk::Key::F
                            | gdk::Key::Return
                            | gdk::Key::KP_Enter
                            | gdk::Key::Escape
                    ));
            if is_fs_toggle {
                ctx.borrow_mut().release_all_keys();
                let win = ctx.borrow().window.clone();
                if win.is_fullscreen() {
                    win.unfullscreen();
                } else {
                    win.fullscreen();
                }
                return glib::Propagation::Stop;
            }

            if ctrl_alt && matches!(keyval, gdk::Key::t | gdk::Key::T) {
                let mut c = ctx.borrow_mut();
                if c.window.is_fullscreen() {
                    c.release_all_keys();
                    let next = !c.fs_hud_revealer.reveals_child();
                    c.fs_hud_revealer.set_reveal_child(next);
                    if !next {
                        c.console_picture.grab_focus();
                    }
                    return glib::Propagation::Stop;
                }
            }

            glib::Propagation::Proceed
        });
        window.add_controller(win_key);
    }

    // Wire up Floating Mac Mode HUD controls & hover auto-hide
    {
        let ctx_c = Rc::clone(&ctx);
        fs_hud_camera_toggle.connect_toggled(move |_| {
            let active_id = {
                let c = ctx_c.borrow();
                if c.suppress_toggle_signal {
                    return;
                }
                match &c.model.view {
                    ViewMode::Console { vm_id } => Some(vm_id.clone()),
                    _ => None,
                }
            };
            if let Some(vm_id) = active_id {
                ctx_c
                    .borrow_mut()
                    .dispatch(Event::ToggleCameraBridge { vm_id });
            }
        });

        let ctx_m = Rc::clone(&ctx);
        fs_hud_mic_toggle.connect_toggled(move |_| {
            let active_id = {
                let c = ctx_m.borrow();
                if c.suppress_toggle_signal {
                    return;
                }
                match &c.model.view {
                    ViewMode::Console { vm_id } => Some(vm_id.clone()),
                    _ => None,
                }
            };
            if let Some(vm_id) = active_id {
                ctx_m.borrow_mut().dispatch(Event::ToggleMicBridge { vm_id });
            }
        });

        let ctx_p = Rc::clone(&ctx);
        fs_hud_paste_btn.connect_clicked(move |_| {
            if let Some(display) = gdk::Display::default() {
                let clipboard = display.clipboard();
                let ctx_p = Rc::clone(&ctx_p);
                clipboard.read_text_async(gtk4::gio::Cancellable::NONE, move |res| {
                    if let Ok(Some(text)) = res {
                        let s = text.to_string();
                        if !s.is_empty() {
                            let c = ctx_p.borrow();
                            if let ViewMode::Console { vm_id } = &c.model.view {
                                c.runtime.send_input(vm_id, RfbInput::CutText(s.clone()));
                                c.runtime.send_input(vm_id, RfbInput::TypeText(s));
                            }
                            c.fs_hud_revealer.set_reveal_child(false);
                            c.console_picture.grab_focus();
                        }
                    }
                });
            }
        });

        let ctx_s = Rc::clone(&ctx);
        fs_hud_settings_btn.connect_clicked(move |_| {
            let active_id = match &ctx_s.borrow().model.view {
                ViewMode::Console { vm_id } => Some(vm_id.clone()),
                _ => None,
            };
            if let Some(vm_id) = active_id {
                ctx_s.borrow().fs_hud_revealer.set_reveal_child(false);
                show_vm_settings_dialog(&ctx_s, &vm_id);
            }
        });

        let win_exit = window.clone();
        fs_hud_exit_btn.connect_clicked(move |_| {
            win_exit.unfullscreen();
        });

        // HUD Power popover
        let hud_pow_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        hud_pow_box.set_margin_top(6);
        hud_pow_box.set_margin_bottom(6);
        hud_pow_box.set_margin_start(6);
        hud_pow_box.set_margin_end(6);
        fs_hud_power_pop.set_child(Some(&hud_pow_box));
        let add_hud_pow = |label: &str,
                           destructive: bool,
                           action: Box<dyn Fn(&Rc<RefCell<AppContext>>, String)>| {
            let btn = gtk4::Button::builder()
                .label(label)
                .has_frame(false)
                .halign(gtk4::Align::Fill)
                .build();
            if destructive {
                btn.add_css_class("destructive-action");
            }
            let ctx_b = Rc::clone(&ctx);
            let pop = fs_hud_power_pop.clone();
            btn.connect_clicked(move |_| {
                pop.popdown();
                ctx_b.borrow().fs_hud_revealer.set_reveal_child(false);
                let active_id = match &ctx_b.borrow().model.view {
                    ViewMode::Console { vm_id } => Some(vm_id.clone()),
                    _ => None,
                };
                if let Some(vm_id) = active_id {
                    action(&ctx_b, vm_id);
                }
            });
            hud_pow_box.append(&btn);
        };
        add_hud_pow(
            "Shut Down macOS",
            false,
            Box::new(|ctx, vm_id| ctx.borrow_mut().dispatch(Event::ShutdownVm { vm_id })),
        );
        add_hud_pow(
            "Restart macOS",
            false,
            Box::new(|ctx, vm_id| ctx.borrow_mut().dispatch(Event::ResetVm { vm_id })),
        );
        add_hud_pow(
            "Back to Strudel Gallery",
            false,
            Box::new(|ctx, _| {
                save_active_thumbnail(&ctx.borrow());
                ctx.borrow_mut().dispatch(Event::CloseConsole);
                rebuild_gallery_cards(ctx);
            }),
        );
        add_hud_pow(
            "Force Power Off",
            true,
            Box::new(|ctx, vm_id| ctx.borrow_mut().dispatch(Event::ForceStopVm { vm_id })),
        );

        // Auto-hide HUD pill smoothly when pointer leaves it
        let ctx_enter = Rc::clone(&ctx);
        let ctx_leave = Rc::clone(&ctx);
        let hud_motion = gtk4::EventControllerMotion::new();
        hud_motion.connect_enter(move |_, _, _| {
            if let Some(id) = ctx_enter.borrow_mut().fs_hud_hide_timer.take() {
                id.remove();
            }
        });
        hud_motion.connect_leave(move |_| {
            let mut c = ctx_leave.borrow_mut();
            if let Some(id) = c.fs_hud_hide_timer.take() {
                id.remove();
            }
            let ctx_t = Rc::clone(&ctx_leave);
            let tid = glib::timeout_add_local_once(Duration::from_millis(450), move || {
                let mut c = ctx_t.borrow_mut();
                c.fs_hud_hide_timer = None;
                if !c.fs_hud_power_pop.is_visible() {
                    c.fs_hud_revealer.set_reveal_child(false);
                    c.console_picture.grab_focus();
                }
            });
            c.fs_hud_hide_timer = Some(tid);
        });
        fs_hud_box.add_controller(hud_motion);
    }

    // Wire up Display Input (Mouse + Scroll + Keyboard)
    setup_display_input(&ctx, &console_picture);

    // Clean shutdown of QEMU processes on window close
    {
        let ctx = Rc::clone(&ctx);
        window.connect_close_request(move |_| {
            ctx.borrow_mut().runtime.shutdown_all();
            glib::Propagation::Proceed
        });
    }

    // Initial render
    ctx.borrow_mut().render();
    rebuild_gallery_cards(&ctx);

    // Instant zero-CPU-idle frame presentation via UnixStream wakeup FD (0.0% idle CPU, ~0.05 ms latency)
    {
        let ctx = Rc::clone(&ctx);
        let live = Arc::clone(&live_display);
        let fd = wake_rx.as_raw_fd();
        let mut wake_rx = wake_rx;
        glib::source::unix_fd_add_local(fd, glib::IOCondition::IN, move |_, _| {
            let mut drain = [0u8; 64];
            while wake_rx.read(&mut drain).map(|n| n > 0).unwrap_or(false) {}

            if let Some(snap) = live.take_if_dirty() {
                let mut c = ctx.borrow_mut();
                let w = snap.width as i32;
                let h = snap.height as i32;
                let stride = (snap.width as usize) * 4;
                let bytes = glib::Bytes::from_owned(snap.bgra);
                let builder = gdk::MemoryTextureBuilder::new();
                builder.set_width(w);
                builder.set_height(h);
                builder.set_stride(stride);
                builder.set_format(gdk::MemoryFormat::B8g8r8x8);
                builder.set_bytes(Some(&bytes));

                if !snap.full_frame && !snap.dirty_rects.is_empty() {
                    if let Some(ref prev) = c.latest_texture {
                        if prev.width() == w && prev.height() == h {
                            let region = gtk4::cairo::Region::create();
                            for r in &snap.dirty_rects {
                                let _ = region.union_rectangle(&gtk4::cairo::RectangleInt::new(
                                    r.x, r.y, r.w, r.h,
                                ));
                            }
                            builder.set_update_texture(Some(prev));
                            builder.set_update_region(Some(&region));
                        }
                    }
                }

                let texture = builder.build();
                c.console_picture.set_paintable(Some(&texture));
                c.latest_texture = Some(texture);
                if c.last_thumb_save.elapsed() >= Duration::from_secs(6) {
                    save_active_thumbnail(&c);
                    c.last_thumb_save = std::time::Instant::now();
                }
            }

            glib::ControlFlow::Continue
        });
    }

    // Watch host Wayland clipboard and push updates to Strudel Guest Bridge when clipboard_sync is on
    if let Some(display) = gdk::Display::default() {
        let clipboard = display.clipboard();
        let ctx_cb = Rc::clone(&ctx);
        clipboard.connect_changed(move |cb| {
            let active_vm = {
                let c = ctx_cb.borrow();
                match &c.model.view {
                    ViewMode::Console { vm_id } => {
                        let enabled = c
                            .model
                            .vm(vm_id)
                            .map(|v| v.guest_optimizations.clipboard_sync)
                            .unwrap_or(false);
                        if enabled {
                            Some(vm_id.clone())
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            };
            if let Some(vm_id) = active_vm {
                let ctx_inner = Rc::clone(&ctx_cb);
                cb.read_text_async(gtk4::gio::Cancellable::NONE, move |res| {
                    if let Ok(Some(text)) = res {
                        let s = text.to_string();
                        if !s.is_empty() {
                            ctx_inner.borrow().runtime.set_host_clipboard(&vm_id, s);
                        }
                    }
                });
            }
        });
    }

    // Gentle 50 ms pump ONLY for low-frequency background control events (0% idle CPU)
    {
        let ctx = Rc::clone(&ctx);
        glib::timeout_add_local(Duration::from_millis(50), move || {
            let mut events = Vec::new();
            while let Ok(ev) = event_rx.try_recv() {
                events.push(ev);
            }
            if !events.is_empty() {
                let mut rebuild = false;
                {
                    let mut c = ctx.borrow_mut();
                    for ev in events {
                        if let Event::GuestClipboardChanged { ref text, .. } = ev {
                            if let Some(display) = gdk::Display::default() {
                                display.clipboard().set_text(text);
                            }
                        }
                        if matches!(
                            ev,
                            Event::ProvisionProgress { .. }
                                | Event::ProvisionFinished { .. }
                                | Event::ProvisionFailed { .. }
                                | Event::QemuStarted { .. }
                                | Event::QemuRunning { .. }
                                | Event::QemuPaused { .. }
                                | Event::QemuExited { .. }
                        ) {
                            rebuild = true;
                        }
                        c.dispatch(ev);
                    }
                }
                if rebuild {
                    rebuild_gallery_cards(&ctx);
                }
            }
            glib::ControlFlow::Continue
        });
    }

    window.present();

    // Direct Mac Mode launch (`strudel --mac [vm-id]`): boot straight into borderless fullscreen
    if launch.mac_mode {
        let target_vm = {
            let c = ctx.borrow();
            match &launch.vm_id {
                Some(id) => c.model.vm(id).map(|v| v.id.clone()),
                None => c.model.registry.vms.first().map(|v| v.id.clone()),
            }
        };
        if let Some(vm_id) = target_vm {
            {
                let mut c = ctx.borrow_mut();
                c.console_toolbar.set_reveal_top_bars(false);
                c.dispatch(Event::OpenConsole { vm_id });
            }
            window.fullscreen();
        }
    }
}

fn setup_console_menus(
    ctx: &Rc<RefCell<AppContext>>,
    keys_btn: &gtk4::MenuButton,
    power_btn: &gtk4::MenuButton,
) {
    // Keys popover
    let keys_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    keys_box.set_margin_top(6);
    keys_box.set_margin_bottom(6);
    keys_box.set_margin_start(6);
    keys_box.set_margin_end(6);

    let keys_pop = gtk4::Popover::new();
    keys_pop.set_child(Some(&keys_box));
    keys_btn.set_popover(Some(&keys_pop));

    let shortcuts: &[(&str, &[&str])] = &[
        ("Spotlight (Cmd + Space)", &["meta_l", "spc"]),
        ("Force Quit App (Cmd + Opt + Esc)", &["meta_l", "alt_l", "esc"]),
        ("Quit App (Cmd + Q)", &["meta_l", "q"]),
        ("App Switcher (Cmd + Tab)", &["meta_l", "tab"]),
    ];

    for (label, codes) in shortcuts {
        let btn = gtk4::Button::builder()
            .label(*label)
            .has_frame(false)
            .halign(gtk4::Align::Fill)
            .build();
        let ctx = Rc::clone(ctx);
        let pop = keys_pop.clone();
        let qcodes: Vec<String> = codes.iter().map(|s| s.to_string()).collect();
        btn.connect_clicked(move |_| {
            pop.popdown();
            let c = ctx.borrow();
            if let ViewMode::Console { vm_id } = &c.model.view {
                c.runtime.send_special_keys(vm_id, qcodes.clone());
            }
        });
        keys_box.append(&btn);
    }

    // Power popover
    let power_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    power_box.set_margin_top(6);
    power_box.set_margin_bottom(6);
    power_box.set_margin_start(6);
    power_box.set_margin_end(6);

    let power_pop = gtk4::Popover::new();
    power_pop.set_child(Some(&power_box));
    power_btn.set_popover(Some(&power_pop));

    let add_power_btn = |label: &str, destructive: bool, on_click: Box<dyn Fn(&Rc<RefCell<AppContext>>, String)>| {
        let btn = gtk4::Button::builder()
            .label(label)
            .has_frame(false)
            .halign(gtk4::Align::Fill)
            .build();
        if destructive {
            btn.add_css_class("destructive-action");
        }
        let ctx = Rc::clone(ctx);
        let pop = power_pop.clone();
        btn.connect_clicked(move |_| {
            pop.popdown();
            let active_id = match &ctx.borrow().model.view {
                ViewMode::Console { vm_id } => Some(vm_id.clone()),
                _ => None,
            };
            if let Some(vm_id) = active_id {
                on_click(&ctx, vm_id);
            }
        });
        power_box.append(&btn);
    };

    add_power_btn(
        "Graceful Shutdown (ACPI)",
        false,
        Box::new(|ctx, vm_id| ctx.borrow_mut().dispatch(Event::ShutdownVm { vm_id })),
    );
    add_power_btn(
        "Restart VM",
        false,
        Box::new(|ctx, vm_id| ctx.borrow_mut().dispatch(Event::ResetVm { vm_id })),
    );
    add_power_btn(
        "VM Settings and SMBIOS...",
        false,
        Box::new(|ctx, vm_id| show_vm_settings_dialog(ctx, &vm_id)),
    );
    add_power_btn(
        "Force Power Off",
        true,
        Box::new(|ctx, vm_id| ctx.borrow_mut().dispatch(Event::ForceStopVm { vm_id })),
    );
}

fn setup_display_input(ctx: &Rc<RefCell<AppContext>>, picture: &gtk4::Picture) {
    let map_coords = |ctx: &Rc<RefCell<AppContext>>, pic: &gtk4::Picture, wx: f64, wy: f64| -> Option<(String, u16, u16)> {
        let c = ctx.borrow();
        let vm_id = match &c.model.view {
            ViewMode::Console { vm_id } => vm_id.clone(),
            _ => return None,
        };
        let (fb_w, fb_h) = c.model.vm_state(&vm_id).display_size?;
        let alloc_w = pic.width() as f64;
        let alloc_h = pic.height() as f64;
        if alloc_w <= 0.0 || alloc_h <= 0.0 || fb_w == 0 || fb_h == 0 {
            return None;
        }
        // Account for ContentFit::Contain letterboxing
        let fb_aspect = (fb_w as f64) / (fb_h as f64);
        let widget_aspect = alloc_w / alloc_h;
        let (draw_w, draw_h, off_x, off_y) = if widget_aspect > fb_aspect {
            let dh = alloc_h;
            let dw = dh * fb_aspect;
            (dw, dh, (alloc_w - dw) * 0.5, 0.0)
        } else {
            let dw = alloc_w;
            let dh = dw / fb_aspect;
            (dw, dh, 0.0, (alloc_h - dh) * 0.5)
        };
        let nx = ((wx - off_x) / draw_w).clamp(0.0, 1.0);
        let ny = ((wy - off_y) / draw_h).clamp(0.0, 1.0);
        let gx = (nx * (fb_w.saturating_sub(1) as f64)).round() as u16;
        let gy = (ny * (fb_h.saturating_sub(1) as f64)).round() as u16;
        Some((vm_id, gx, gy))
    };

    // Mouse motion + top-center fullscreen notch hover reveal
    {
        let ctx = Rc::clone(ctx);
        let pic = picture.clone();
        let motion = gtk4::EventControllerMotion::new();
        motion.connect_motion(move |_, x, y| {
            if let Some((vm_id, gx, gy)) = map_coords(&ctx, &pic, x, y) {
                let mut c = ctx.borrow_mut();
                c.last_pointer_pos = Some((gx, gy));
                let mask = c.pointer_mask;
                c.runtime.send_input(
                    &vm_id,
                    RfbInput::Pointer {
                        button_mask: mask,
                        x: gx,
                        y: gy,
                    },
                );

                // In fullscreen, dwelling at the exact top-center dead zone reveals the HUD pill
                if c.window.is_fullscreen() {
                    let in_notch = is_fullscreen_notch_hotzone(x, y, pic.width() as f64);
                    if in_notch {
                        if !c.fs_hud_revealer.reveals_child() && c.fs_hud_show_timer.is_none() {
                            let ctx_show = Rc::clone(&ctx);
                            let tid = glib::timeout_add_local_once(
                                Duration::from_millis(220),
                                move || {
                                    let mut c = ctx_show.borrow_mut();
                                    c.fs_hud_show_timer = None;
                                    if c.window.is_fullscreen() {
                                        c.fs_hud_revealer.set_reveal_child(true);
                                    }
                                },
                            );
                            c.fs_hud_show_timer = Some(tid);
                        }
                    } else if let Some(id) = c.fs_hud_show_timer.take() {
                        id.remove();
                    }
                }
            }
        });
        picture.add_controller(motion);
    }

    // Mouse clicks (all buttons: 1=left, 2=middle, 3=right)
    {
        let ctx_p = Rc::clone(ctx);
        let pic_p = picture.clone();
        let ctx_r = Rc::clone(ctx);
        let pic_r = picture.clone();
        let click = gtk4::GestureClick::builder().button(0).build();
        click.connect_pressed(move |g, _, x, y| {
            pic_p.grab_focus();
            let bit = match g.current_button() {
                1 => 1u8 << 0,
                2 => 1u8 << 1,
                3 => 1u8 << 2,
                _ => 0,
            };
            if bit != 0 {
                ctx_p.borrow_mut().pointer_mask |= bit;
                if let Some((vm_id, gx, gy)) = map_coords(&ctx_p, &pic_p, x, y) {
                    let mut c = ctx_p.borrow_mut();
                    c.last_pointer_pos = Some((gx, gy));
                    let mask = c.pointer_mask;
                    c.runtime.send_input(
                        &vm_id,
                        RfbInput::Pointer {
                            button_mask: mask,
                            x: gx,
                            y: gy,
                        },
                    );
                }
            }
        });
        click.connect_released(move |g, _, x, y| {
            let bit = match g.current_button() {
                1 => 1u8 << 0,
                2 => 1u8 << 1,
                3 => 1u8 << 2,
                _ => 0,
            };
            if bit != 0 {
                ctx_r.borrow_mut().pointer_mask &= !bit;
                if let Some((vm_id, gx, gy)) = map_coords(&ctx_r, &pic_r, x, y) {
                    let mut c = ctx_r.borrow_mut();
                    c.last_pointer_pos = Some((gx, gy));
                    let mask = c.pointer_mask;
                    c.runtime.send_input(
                        &vm_id,
                        RfbInput::Pointer {
                            button_mask: mask,
                            x: gx,
                            y: gy,
                        },
                    );
                }
            }
        });
        picture.add_controller(click);
    }

    // Scroll wheel & two-finger touchpad scroll (throttled via ScrollAccumulator at actual cursor)
    {
        let ctx_s = Rc::clone(ctx);
        let ctx_e = Rc::clone(ctx);
        let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll(move |ctrl, _, dy| {
            let mut c = ctx_s.borrow_mut();
            let is_surface = ctrl.unit() == gdk::ScrollUnit::Surface;
            let ticks = c.scroll_acc.push(dy, is_surface);
            if ticks == 0 {
                return glib::Propagation::Stop;
            }
            if let ViewMode::Console { vm_id } = c.model.view.clone() {
                let (w, h) = c.model.vm_state(&vm_id).display_size.unwrap_or((100, 100));
                let (px, py) = c.last_pointer_pos.unwrap_or((w / 2, h / 2));
                let bit = macos_rfb_scroll_button_bit(ticks);
                let count = ticks.unsigned_abs();
                let mask = c.pointer_mask;
                for _ in 0..count {
                    c.runtime.send_input(
                        &vm_id,
                        RfbInput::Pointer {
                            button_mask: mask | bit,
                            x: px,
                            y: py,
                        },
                    );
                    c.runtime.send_input(
                        &vm_id,
                        RfbInput::Pointer {
                            button_mask: mask,
                            x: px,
                            y: py,
                        },
                    );
                }
            }
            glib::Propagation::Stop
        });
        scroll.connect_scroll_end(move |_| {
            ctx_e.borrow_mut().scroll_acc.reset();
        });
        picture.add_controller(scroll);
    }

    // Keyboard events (translates Linux/lnxmac shortcuts cleanly into macOS Command/Option/Control)
    {
        let ctx_p = Rc::clone(ctx);
        let ctx_r = Rc::clone(ctx);
        let ctx_f = Rc::clone(ctx);
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, keyval, keycode, _| {
            let mut c = ctx_p.borrow_mut();
            if let ViewMode::Console { vm_id } = c.model.view.clone() {
                let keysym = gtk4::glib::translate::IntoGlib::into_glib(keyval);
                let events = c.key_translator.handle_key(true, keysym, keycode);
                for ev in events {
                    c.runtime.send_input(
                        &vm_id,
                        RfbInput::Key {
                            down: ev.down,
                            keysym: ev.keysym,
                            xt_scancode: ev.xt_scancode,
                        },
                    );
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        key_ctrl.connect_key_released(move |_, keyval, keycode, _| {
            let mut c = ctx_r.borrow_mut();
            if let ViewMode::Console { vm_id } = c.model.view.clone() {
                let keysym = gtk4::glib::translate::IntoGlib::into_glib(keyval);
                let events = c.key_translator.handle_key(false, keysym, keycode);
                for ev in events {
                    c.runtime.send_input(
                        &vm_id,
                        RfbInput::Key {
                            down: ev.down,
                            keysym: ev.keysym,
                            xt_scancode: ev.xt_scancode,
                        },
                    );
                }
            }
        });
        picture.add_controller(key_ctrl);

        let focus_ctrl = gtk4::EventControllerFocus::new();
        focus_ctrl.connect_leave(move |_| {
            let mut c = ctx_f.borrow_mut();
            let released = c.key_translator.reset();
            if let ViewMode::Console { vm_id } = c.model.view.clone() {
                for ev in released {
                    c.runtime.send_input(
                        &vm_id,
                        RfbInput::Key {
                            down: ev.down,
                            keysym: ev.keysym,
                            xt_scancode: ev.xt_scancode,
                        },
                    );
                }
            }
        });
        picture.add_controller(focus_ctrl);
    }
}

fn rebuild_gallery_cards(ctx: &Rc<RefCell<AppContext>>) {
    let flow = ctx.borrow().gallery_flow.clone();
    while let Some(child) = flow.first_child() {
        flow.remove(&child);
    }

    let items: Vec<(VmConfig, VmStatus)> = {
        let c = ctx.borrow();
        c.model
            .registry
            .vms
            .iter()
            .map(|vm| (vm.clone(), c.model.vm_state(&vm.id).status))
            .collect()
    };

    for (vm, status) in items {
        let card = build_vm_card(ctx, &vm, &status);
        flow.append(&card);
    }
}

fn build_vm_card(ctx: &Rc<RefCell<AppContext>>, vm: &VmConfig, status: &VmStatus) -> gtk4::Box {
    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .width_request(290)
        .build();
    card.add_css_class("strudel-vm-card");

    // Stylized macOS monitor preview
    let preview = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    preview.add_css_class("strudel-preview-box");

    let dots = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let d1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    d1.add_css_class("strudel-mac-dot-r");
    let d2 = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    d2.add_css_class("strudel-mac-dot-y");
    let d3 = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    d3.add_css_class("strudel-mac-dot-g");
    dots.append(&d1);
    dots.append(&d2);
    dots.append(&d3);

    let pill = gtk4::Label::new(Some(status.label()));
    pill.set_halign(gtk4::Align::End);
    pill.set_hexpand(true);
    match status {
        VmStatus::Running => pill.add_css_class("strudel-pill-running"),
        VmStatus::Starting | VmStatus::Stopping | VmStatus::Provisioning { .. } | VmStatus::Paused => {
            pill.add_css_class("strudel-pill-busy")
        }
        VmStatus::Error(_) => pill.add_css_class("strudel-pill-error"),
        _ => pill.add_css_class("strudel-pill-stopped"),
    }

    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    top_row.append(&dots);
    top_row.append(&pill);
    preview.append(&top_row);

    let thumb_path = vm.data_dir.join("thumbnail.png");
    if thumb_path.exists() {
        let thumb = gtk4::Picture::for_filename(&thumb_path);
        thumb.set_content_fit(gtk4::ContentFit::Cover);
        thumb.set_height_request(132);
        thumb.set_vexpand(true);
        thumb.set_hexpand(true);
        preview.append(&thumb);
    } else {
        let center_label = gtk4::Label::builder()
            .label(vm.release.display_name().replace(" (Recommended)", ""))
            .vexpand(true)
            .valign(gtk4::Align::Center)
            .halign(gtk4::Align::Center)
            .build();
        center_label.add_css_class("title-3");
        preview.append(&center_label);
    }

    if let VmStatus::Provisioning {
        stage,
        progress_pct,
    } = status
    {
        let pbar = gtk4::ProgressBar::new();
        pbar.set_fraction((*progress_pct as f64) / 100.0);
        pbar.set_text(Some(stage));
        pbar.set_show_text(true);
        preview.append(&pbar);
    }

    card.append(&preview);

    // VM metadata
    let title = gtk4::Label::builder()
        .label(&vm.name)
        .halign(gtk4::Align::Start)
        .build();
    title.add_css_class("title-4");
    card.append(&title);

    let specs = gtk4::Label::builder()
        .label(format!(
            "{} GiB RAM  |  {} vCPU  |  {} GiB  |  {}",
            vm.ram_mib / 1024,
            vm.cpu_cores,
            vm.disk_gib,
            vm.smbios.product_name
        ))
        .halign(gtk4::Align::Start)
        .build();
    specs.add_css_class("dim-label");
    specs.add_css_class("caption");
    card.append(&specs);

    // Action row
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let open_label = if status.is_active() { "Open" } else { "Start" };
    let open_btn = gtk4::Button::builder()
        .label(open_label)
        .hexpand(true)
        .sensitive(!matches!(status, VmStatus::Provisioning { .. }))
        .build();
    open_btn.add_css_class("suggested-action");

    {
        let ctx = Rc::clone(ctx);
        let vm_id = vm.id.clone();
        open_btn.connect_clicked(move |_| {
            ctx.borrow_mut().dispatch(Event::OpenConsole {
                vm_id: vm_id.clone(),
            });
            rebuild_gallery_cards(&ctx);
        });
    }

    let mac_mode_btn = gtk4::Button::builder()
        .icon_name("view-fullscreen-symbolic")
        .tooltip_text("Launch in Fullscreen Mac Mode")
        .sensitive(!matches!(status, VmStatus::Provisioning { .. }))
        .build();
    {
        let ctx = Rc::clone(ctx);
        let vm_id = vm.id.clone();
        mac_mode_btn.connect_clicked(move |_| {
            ctx.borrow_mut().dispatch(Event::OpenConsole {
                vm_id: vm_id.clone(),
            });
            rebuild_gallery_cards(&ctx);
            ctx.borrow().window.fullscreen();
        });
    }

    let settings_btn = gtk4::Button::builder()
        .icon_name("emblem-system-symbolic")
        .tooltip_text("VM Settings & SMBIOS")
        .build();
    {
        let ctx = Rc::clone(ctx);
        let vm_id = vm.id.clone();
        settings_btn.connect_clicked(move |_| {
            show_vm_settings_dialog(&ctx, &vm_id);
        });
    }

    let delete_btn = gtk4::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Delete VM")
        .sensitive(!status.is_active() && !matches!(status, VmStatus::Provisioning { .. }))
        .build();
    {
        let ctx = Rc::clone(ctx);
        let vm_id = vm.id.clone();
        delete_btn.connect_clicked(move |_| {
            ctx.borrow_mut().dispatch(Event::DeleteVm {
                vm_id: vm_id.clone(),
            });
            rebuild_gallery_cards(&ctx);
        });
    }

    actions.append(&open_btn);
    actions.append(&mac_mode_btn);
    actions.append(&settings_btn);
    actions.append(&delete_btn);
    card.append(&actions);

    card
}

fn create_default_sonoma_vm(ctx: &Rc<RefCell<AppContext>>) {
    let seed = random_seed();
    let count = ctx.borrow().model.registry.vms.len();
    let name = if count == 0 {
        "macOS Sonoma".to_string()
    } else {
        format!("macOS Sonoma {}", count + 1)
    };
    let id = format!("sonoma-{:x}", seed & 0xffff);
    let data_dir = data_root().join("vms").join(&id);
    let config = VmConfig {
        id,
        name,
        release: MacOsRelease::Sonoma14,
        ram_mib: 8192,
        cpu_cores: 4,
        disk_gib: 100,
        smbios: generate_smbios(IMAC_19_1, seed),
        attach_installer: true,
        audio_enabled: true,
        camera_bridge_enabled: false,
        mic_bridge_enabled: false,
        display_resolution: DEFAULT_DISPLAY_RESOLUTION.into(),
        guest_optimizations: Default::default(),
        data_dir,
    };
    ctx.borrow_mut().dispatch(Event::AddVm {
        config,
        needs_provisioning: true,
    });
    rebuild_gallery_cards(ctx);
}

#[allow(dead_code)]
fn show_new_vm_dialog(ctx: &Rc<RefCell<AppContext>>) {
    let dialog = adw::Dialog::builder()
        .title("New macOS Machine")
        .content_width(440)
        .build();

    let header = adw::HeaderBar::new();
    let cancel_btn = gtk4::Button::with_label("Cancel");
    let create_btn = gtk4::Button::with_label("Create");
    create_btn.add_css_class("suggested-action");
    header.pack_start(&cancel_btn);
    header.pack_end(&create_btn);

    let group = adw::PreferencesGroup::builder()
        .title("Machine Configuration")
        .description("Strudel automatically generates a unique iMac19,1 SMBIOS identity and downloads Apple recovery media.")
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .build();

    let name_row = adw::EntryRow::builder()
        .title("Name")
        .text("macOS Sonoma")
        .build();

    let releases = MacOsRelease::all();
    let release_labels: Vec<&str> = releases.iter().map(|r| r.display_name()).collect();
    let release_row = adw::ComboRow::builder()
        .title("macOS Version")
        .subtitle(releases[0].facetime_note())
        .model(&gtk4::StringList::new(&release_labels))
        .selected(0)
        .build();

    {
        let row = release_row.clone();
        release_row.connect_selected_notify(move |r| {
            let idx = r.selected() as usize;
            if let Some(rel) = MacOsRelease::all().get(idx) {
                row.set_subtitle(rel.facetime_note());
            }
        });
    }

    let ram_row = adw::SpinRow::with_range(4.0, 24.0, 2.0);
    ram_row.set_title("Memory (GiB)");
    ram_row.set_value(8.0);

    let cpu_list = gtk4::StringList::new(&["2", "4", "8"]);
    let cpu_row = adw::ComboRow::builder()
        .title("CPU Cores")
        .subtitle("Power-of-two core counts work best with macOS")
        .model(&cpu_list)
        .selected(1)
        .build();

    let disk_row = adw::SpinRow::with_range(60.0, 500.0, 20.0);
    disk_row.set_title("Disk Size (GiB, sparse)");
    disk_row.set_value(100.0);

    group.add(&name_row);
    group.add(&release_row);
    group.add(&ram_row);
    group.add(&cpu_row);
    group.add(&disk_row);

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&group));
    dialog.set_child(Some(&tv));

    {
        let dlg = dialog.clone();
        cancel_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }

    {
        let dlg = dialog.clone();
        let ctx = Rc::clone(ctx);
        create_btn.connect_clicked(move |_| {
            let name = name_row.text().to_string();
            let rel_idx = release_row.selected() as usize;
            let release = MacOsRelease::all()
                .get(rel_idx)
                .copied()
                .unwrap_or(MacOsRelease::Sonoma14);
            let ram_mib = (ram_row.value() as u32) * 1024;
            let cpu_cores = match cpu_row.selected() {
                0 => 2,
                2 => 8,
                _ => 4,
            };
            let disk_gib = disk_row.value() as u32;
            let seed = random_seed();
            let id = format!("{}-{:x}", release.short_name(), seed & 0xffff);
            let data_dir = data_root().join("vms").join(&id);
            let config = VmConfig {
                id,
                name: if name.trim().is_empty() {
                    release.display_name().into()
                } else {
                    name
                },
                release,
                ram_mib,
                cpu_cores,
                disk_gib,
                smbios: generate_smbios(IMAC_19_1, seed),
                attach_installer: true,
                audio_enabled: true,
                camera_bridge_enabled: false,
                mic_bridge_enabled: false,
                display_resolution: DEFAULT_DISPLAY_RESOLUTION.into(),
                guest_optimizations: Default::default(),
                data_dir,
            };
            if let Err(e) = config.validate() {
                ctx.borrow()
                    .toast_overlay
                    .add_toast(adw::Toast::new(&format!("Invalid config: {e}")));
                return;
            }
            ctx.borrow_mut().dispatch(Event::AddVm {
                config,
                needs_provisioning: true,
            });
            rebuild_gallery_cards(&ctx);
            dlg.close();
        });
    }

    dialog.present(Some(&ctx.borrow().window));
}

fn show_vm_settings_dialog(ctx: &Rc<RefCell<AppContext>>, vm_id: &str) {
    let Some(vm) = ctx.borrow().model.vm(vm_id).cloned() else {
        return;
    };
    let is_active = ctx.borrow().model.vm_state(vm_id).status.is_active();

    let dialog = adw::Dialog::builder()
        .title(&format!("{} Settings", vm.name))
        .content_width(460)
        .build();

    let header = adw::HeaderBar::new();
    let content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .build();

    let hw_group = adw::PreferencesGroup::builder()
        .title("Hardware and Boot")
        .build();

    let res_labels: Vec<&str> = DISPLAY_RESOLUTIONS.iter().map(|(_, label)| *label).collect();
    let res_idx = DISPLAY_RESOLUTIONS
        .iter()
        .position(|(val, _)| *val == vm.display_resolution)
        .unwrap_or(0) as u32;
    let resolution_row = adw::ComboRow::builder()
        .title("Display Resolution")
        .subtitle("Patched into OpenCore UEFI GOP (applies on next macOS boot)")
        .model(&gtk4::StringList::new(&res_labels))
        .selected(res_idx)
        .build();
    {
        let ctx = Rc::clone(ctx);
        let id = vm.id.clone();
        resolution_row.connect_selected_notify(move |row| {
            let idx = row.selected() as usize;
            if let Some(&(res, _)) = DISPLAY_RESOLUTIONS.get(idx) {
                ctx.borrow_mut().dispatch(Event::SetDisplayResolution {
                    vm_id: id.clone(),
                    resolution: res.to_string(),
                });
                ctx.borrow()
                    .toast_overlay
                    .add_toast(adw::Toast::new(&format!(
                        "Resolution set to {res} (restart macOS to apply)"
                    )));
            }
        });
    }

    let installer_row = adw::SwitchRow::builder()
        .title("Attach macOS Recovery Installer")
        .subtitle("Disable after macOS installation completes")
        .active(vm.attach_installer)
        .sensitive(!is_active)
        .build();
    {
        let ctx = Rc::clone(ctx);
        let id = vm.id.clone();
        installer_row.connect_active_notify(move |_| {
            ctx.borrow_mut()
                .dispatch(Event::ToggleInstallerMedia { vm_id: id.clone() });
        });
    }

    let audio_row = adw::SwitchRow::builder()
        .title("PipeWire Audio")
        .subtitle("USB speaker output via PipeWire")
        .active(vm.audio_enabled)
        .sensitive(!is_active)
        .build();
    {
        let ctx = Rc::clone(ctx);
        let id = vm.id.clone();
        audio_row.connect_active_notify(move |_| {
            ctx.borrow_mut()
                .dispatch(Event::ToggleAudio { vm_id: id.clone() });
        });
    }

    hw_group.add(&resolution_row);
    hw_group.add(&installer_row);
    hw_group.add(&audio_row);
    content.append(&hw_group);

    let agent_connected = ctx.borrow().model.vm_state(vm_id).guest_agent_connected;
    let tools_desc = if agent_connected {
        "Strudel Tools active inside macOS - changes apply live automatically."
    } else {
        "Open the STRUDEL USB drive inside macOS and double-click 'Install Strudel Tools.command' once to apply and enable live sync."
    };
    let tools_group = adw::PreferencesGroup::builder()
        .title("macOS Experience (Strudel Tools)")
        .description(tools_desc)
        .build();

    let add_opt_switch = |title: &str,
                          subtitle: &str,
                          initial: bool,
                          updater: fn(&mut strudel_core::guest_tools::GuestOptimizations, bool)| {
        let row = adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .active(initial)
            .build();
        let ctx_s = Rc::clone(ctx);
        let id = vm.id.clone();
        row.connect_active_notify(move |r| {
            let active = r.is_active();
            let mut opts = match ctx_s.borrow().model.vm(&id) {
                Some(v) => v.guest_optimizations.clone(),
                None => return,
            };
            updater(&mut opts, active);
            ctx_s.borrow_mut().dispatch(Event::SetGuestOptimizations {
                vm_id: id.clone(),
                optimizations: opts,
            });
        });
        tools_group.add(&row);
    };

    let go = &vm.guest_optimizations;
    add_opt_switch(
        "Dark Mode",
        "Use macOS Dark appearance (fixes non-Metal dialog visibility)",
        go.dark_mode,
        |o, v| o.dark_mode = v,
    );
    add_opt_switch(
        "Black OLED Wallpaper",
        "Solid #000000 background instead of Sonoma Metal aerial video",
        go.black_wallpaper,
        |o, v| o.black_wallpaper = v,
    );
    add_opt_switch(
        "Reduce Transparency",
        "Disable CPU window blur for 3-5x faster software rendering",
        go.reduce_transparency,
        |o, v| o.reduce_transparency = v,
    );
    add_opt_switch(
        "Reduce Motion",
        "Simplify transitions and desktop motion effects",
        go.reduce_motion,
        |o, v| o.reduce_motion = v,
    );
    add_opt_switch(
        "Fast Dock & Window Animations",
        "Instant Finder, Dock, and window resizing",
        go.fast_animations,
        |o, v| o.fast_animations = v,
    );
    add_opt_switch(
        "Automatic Clipboard Sync",
        "Sync Cmd+C / Cmd+V between macOS and Linux automatically",
        go.clipboard_sync,
        |o, v| o.clipboard_sync = v,
    );
    content.append(&tools_group);

    let smbios_group = adw::PreferencesGroup::builder()
        .title("Apple SMBIOS Identity (FaceTime / iCloud)")
        .description("Unique hardware identity patched directly into OpenCore EFI.")
        .build();

    let add_info_row = |group: &adw::PreferencesGroup, title: &str, val: &str| {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(val)
            .build();
        row.add_css_class("property");
        group.add(&row);
    };
    add_info_row(&smbios_group, "Model", &vm.smbios.product_name);
    add_info_row(&smbios_group, "Serial Number", &vm.smbios.serial);
    add_info_row(&smbios_group, "Board Serial (MLB)", &vm.smbios.mlb);
    add_info_row(&smbios_group, "System UUID", &vm.smbios.uuid);
    add_info_row(&smbios_group, "Built-in en0 MAC / ROM", &vm.smbios.mac_address);

    let regen_btn = gtk4::Button::builder()
        .label("Generate New SMBIOS & Patch OpenCore")
        .sensitive(!is_active)
        .margin_top(8)
        .build();
    {
        let ctx = Rc::clone(ctx);
        let id = vm.id.clone();
        let dlg = dialog.clone();
        regen_btn.connect_clicked(move |_| {
            let seed = random_seed();
            ctx.borrow_mut().dispatch(Event::RegenerateSmbios {
                vm_id: id.clone(),
                seed,
            });
            ctx.borrow()
                .toast_overlay
                .add_toast(adw::Toast::new("Generated fresh SMBIOS and patched OpenCore.qcow2"));
            dlg.close();
        });
    }

    content.append(&smbios_group);
    content.append(&regen_btn);

    // Snapshots group (qcow2 internal snapshots when stopped)
    let snap_group = adw::PreferencesGroup::builder()
        .title("Snapshots")
        .description("Take a snapshot after fresh macOS install before signing into Apple ID. VM must be stopped.")
        .build();

    let disk_path = vm.data_dir.join("mac_hdd_ng.img");
    let snap_name_entry = adw::EntryRow::builder()
        .title("New Snapshot Name")
        .text("fresh-sonoma")
        .sensitive(!is_active)
        .build();
    let create_snap_btn = gtk4::Button::builder()
        .label("Create")
        .valign(gtk4::Align::Center)
        .sensitive(!is_active)
        .build();
    create_snap_btn.add_css_class("suggested-action");
    snap_name_entry.add_suffix(&create_snap_btn);
    snap_group.add(&snap_name_entry);

    {
        let ctx = Rc::clone(ctx);
        let disk = disk_path.clone();
        let entry = snap_name_entry.clone();
        let dlg = dialog.clone();
        let id = vm.id.clone();
        create_snap_btn.connect_clicked(move |_| {
            let name = entry.text().to_string();
            let msg = match snapshots::create_snapshot(&disk, &name) {
                Ok(()) => format!("Created snapshot '{name}'"),
                Err(e) => format!("Snapshot failed: {e}"),
            };
            ctx.borrow().toast_overlay.add_toast(adw::Toast::new(&msg));
            dlg.close();
            show_vm_settings_dialog(&ctx, &id);
        });
    }

    if let Ok(list) = snapshots::list_snapshots(&disk_path) {
        for snap in list {
            let row = adw::ActionRow::builder()
                .title(&snap.tag)
                .subtitle(&format!("{} | {}", snap.date, snap.vm_size))
                .build();
            let restore_btn = gtk4::Button::builder()
                .label("Restore")
                .valign(gtk4::Align::Center)
                .sensitive(!is_active)
                .build();
            let del_btn = gtk4::Button::builder()
                .icon_name("user-trash-symbolic")
                .valign(gtk4::Align::Center)
                .sensitive(!is_active)
                .build();
            {
                let ctx = Rc::clone(ctx);
                let disk = disk_path.clone();
                let tag = snap.tag.clone();
                restore_btn.connect_clicked(move |_| {
                    let msg = match snapshots::restore_snapshot(&disk, &tag) {
                        Ok(()) => format!("Restored snapshot '{tag}'"),
                        Err(e) => format!("Restore failed: {e}"),
                    };
                    ctx.borrow().toast_overlay.add_toast(adw::Toast::new(&msg));
                });
            }
            {
                let ctx = Rc::clone(ctx);
                let disk = disk_path.clone();
                let tag = snap.tag.clone();
                let dlg = dialog.clone();
                let id = vm.id.clone();
                del_btn.connect_clicked(move |_| {
                    let msg = match snapshots::delete_snapshot(&disk, &tag) {
                        Ok(()) => format!("Deleted snapshot '{tag}'"),
                        Err(e) => format!("Delete failed: {e}"),
                    };
                    ctx.borrow().toast_overlay.add_toast(adw::Toast::new(&msg));
                    dlg.close();
                    show_vm_settings_dialog(&ctx, &id);
                });
            }
            row.add_suffix(&restore_btn);
            row.add_suffix(&del_btn);
            snap_group.add(&row);
        }
    }

    content.append(&snap_group);

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(640)
        .child(&content)
        .build();

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&scroll));
    dialog.set_child(Some(&tv));
    dialog.present(Some(&ctx.borrow().window));
}

fn show_diagnostics_dialog(parent: &adw::ApplicationWindow, diag: &HostDiagnostics) {
    let dialog = adw::Dialog::builder()
        .title("Host Diagnostics")
        .content_width(440)
        .build();
    let header = adw::HeaderBar::new();

    let group = adw::PreferencesGroup::builder()
        .title("KVM, QEMU and PipeWire Readiness")
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .build();

    let add_row = |title: &str, subtitle: &str| {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .build();
        group.add(&row);
    };

    add_row(
        "KVM Virtualization (/dev/kvm)",
        if diag.kvm_accessible {
            "Available and accessible"
        } else if diag.has_kvm {
            "Present but missing permissions"
        } else {
            "Not found"
        },
    );
    add_row(
        "KVM ignore_msrs",
        if diag.ignore_msrs {
            "Enabled (ready for macOS)"
        } else {
            "Disabled (click Enable KVM MSRs in banner)"
        },
    );
    add_row(
        "QEMU x86_64",
        diag.qemu_version.as_deref().unwrap_or("Not found"),
    );
    add_row(
        "PipeWire Cameras",
        &if diag.cameras.is_empty() {
            "None detected".into()
        } else {
            diag.cameras.join(", ")
        },
    );
    add_row(
        "PipeWire Microphones",
        &if diag.microphones.is_empty() {
            "None detected".into()
        } else {
            diag.microphones.join(", ")
        },
    );

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&group));
    dialog.set_child(Some(&tv));
    dialog.present(Some(parent));
}

fn save_active_thumbnail(ctx: &AppContext) {
    let ViewMode::Console { vm_id } = &ctx.model.view else {
        return;
    };
    let Some(vm) = ctx.model.vm(vm_id) else {
        return;
    };
    let Some(texture) = &ctx.latest_texture else {
        return;
    };
    let path = vm.data_dir.join("thumbnail.png");
    let _ = texture.save_to_png(&path);
}

fn save_screenshot(ctx: &AppContext) -> String {
    let Some(texture) = &ctx.latest_texture else {
        return "No active display frame to capture yet.".into();
    };
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let dir = PathBuf::from(home).join("Pictures");
    let _ = std::fs::create_dir_all(&dir);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("Strudel-{ts}.png"));

    match texture.save_to_png(&path) {
        Ok(()) => format!("Saved screenshot to {}", path.display()),
        Err(e) => format!("Failed to save screenshot: {e}"),
    }
}
