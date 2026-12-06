use crate::host::{load_or_seed_registry, probe_host_diagnostics};
use crate::provision::repatch_opencore_qcow2;
use crate::rfb_client::{FrameSnapshot, LiveDisplay};
use crate::runtime::RuntimeManager;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use strudel_core::state::{Effect, Event, StrudelModel, UsbBridgeStatus};

pub fn run_repatch(vm_id_opt: Option<&str>) -> Result<(), String> {
    let reg = load_or_seed_registry();
    let vm = match vm_id_opt {
        Some(id) => reg.vms.iter().find(|v| v.id == id),
        None => reg.vms.first(),
    }
    .ok_or("No matching VM found in registry")?;

    let oc_path = vm.data_dir.join("OpenCore.qcow2");
    println!(
        "Repatching {} (SMBIOS {} / {}, Resolution {}, ScanPolicy=769 macOS-only)...",
        oc_path.display(),
        vm.smbios.product_name,
        vm.smbios.serial,
        vm.display_resolution
    );
    repatch_opencore_qcow2(&oc_path, &vm.smbios, &vm.display_resolution)?;
    println!("Done.");
    Ok(())
}

/// Real end-to-end boot test:
/// Spawns QEMU via Strudel's RuntimeManager, connects RFB + QMP + virtual UVC camera + virtual UAC mic,
/// captures screenshots at t=4s (OpenCore picker), t=18s (Apple boot), and t=55s (macOS Recovery)
/// with ZERO manual keypresses to verify there is no OpenCore EFI boot loop.
pub fn run_e2e_boot(vm_id_opt: Option<&str>, out_dir: &Path) -> Result<(), String> {
    let diag = probe_host_diagnostics();
    if !diag.is_ready_to_boot() {
        return Err("Host diagnostics report boot blockers (check `strudel doctor`)".into());
    }
    let reg = load_or_seed_registry();
    let vm = match vm_id_opt {
        Some(id) => reg.vms.iter().find(|v| v.id == id).cloned(),
        None => reg.vms.first().cloned(),
    }
    .ok_or("No VM found in registry")?;

    std::fs::create_dir_all(out_dir)
        .map_err(|e| format!("failed to create {}: {e}", out_dir.display()))?;

    let default_cam = diag
        .cameras
        .first()
        .cloned()
        .unwrap_or_else(|| "PipeWire Camera".into());
    let default_mic = diag
        .microphones
        .first()
        .cloned()
        .unwrap_or_else(|| "PipeWire Mic".into());

    let mut model = StrudelModel::new(diag, reg);
    let (event_tx, event_rx) = mpsc::channel::<Event>();
    let live_display = LiveDisplay::new();
    let mut runtime = RuntimeManager::new(event_tx, Arc::clone(&live_display), Arc::new(|| {}));

    println!(
        "[e2e] Starting '{}' ({}) with zero manual input...",
        vm.name, vm.id
    );
    let effects = model.reduce(Event::OpenConsole {
        vm_id: vm.id.clone(),
    });
    for fx in effects {
        runtime.execute(fx, &default_cam, &default_mic);
    }

    // Default E2E mirrors exact GUI Start behavior (USB camera/mic off until user enables them)
    let with_usb = std::env::var("STRUDEL_E2E_USB").as_deref() == Ok("1");
    let mut cam_ok = !with_usb;
    let mut mic_ok = !with_usb;

    let start = Instant::now();
    let mut latest_frame: Option<Arc<FrameSnapshot>> = None;
    let mut saved_boot = false;
    let mut saved_progress = false;
    let mut recovery_detected = false;
    let mut total_frames: usize = 0;

    while start.elapsed() < Duration::from_secs(120) {
        while let Ok(ev) = event_rx.try_recv() {
            match &ev {
                Event::QemuStarted { .. } => {
                    println!("[e2e] t={:.1}s QEMU started", start.elapsed().as_secs_f32())
                }
                Event::DisplayConnected { width, height, .. } => {
                    println!(
                        "[e2e] t={:.1}s RFB connected ({width}x{height})",
                        start.elapsed().as_secs_f32()
                    );
                }
                Event::DisplayResized { width, height, .. } => {
                    println!(
                        "[e2e] t={:.1}s RFB resized ({width}x{height})",
                        start.elapsed().as_secs_f32()
                    );
                }
                Event::UsbBridgeStateChanged { status, .. } => {
                    println!(
                        "[e2e] t={:.1}s Camera bridge: {status:?}",
                        start.elapsed().as_secs_f32()
                    );
                    if matches!(status, UsbBridgeStatus::Streaming { .. }) {
                        cam_ok = true;
                    }
                }
                Event::MicBridgeStateChanged { status, .. } => {
                    println!(
                        "[e2e] t={:.1}s Mic bridge: {status:?}",
                        start.elapsed().as_secs_f32()
                    );
                    if matches!(status, UsbBridgeStatus::Streaming { .. }) {
                        mic_ok = true;
                    }
                }
                Event::QemuExited {
                    exit_code,
                    stderr_tail,
                    ..
                } => {
                    runtime.shutdown_all();
                    return Err(format!(
                        "QEMU exited unexpectedly (code={exit_code:?}): {stderr_tail:?}"
                    ));
                }
                _ => {}
            }
            let fx = model.reduce(ev);
            for e in fx {
                runtime.execute(e, &default_cam, &default_mic);
            }
        }

        if let Some(snap) = live_display.take_if_dirty() {
            total_frames += 1;
            latest_frame = Some(Arc::new(snap));
        }

        if !saved_boot && start.elapsed() >= Duration::from_secs(6) {
            saved_boot = true;
            if let Some(ref snap) = latest_frame {
                let dst = PathBuf::from(out_dir).join("01-apple-boot.png");
                save_snap_png(snap, &dst)?;
                println!("[e2e] t={:.1}s Saved {}", start.elapsed().as_secs_f32(), dst.display());
            }
        }
        if !saved_progress && start.elapsed() >= Duration::from_secs(30) {
            saved_progress = true;
            if let Some(ref snap) = latest_frame {
                let dst = PathBuf::from(out_dir).join("02-macos-booting.png");
                save_snap_png(snap, &dst)?;
                println!("[e2e] t={:.1}s Saved {}", start.elapsed().as_secs_f32(), dst.display());
            }
        }

        // Detect macOS Recovery desktop: top menu bar (y=4..18) becomes non-black across its width
        // (Apple boot screen & prohibited sign have pure black top menu bar!)
        if !recovery_detected && start.elapsed() >= Duration::from_secs(20) {
            if let Some(ref snap) = latest_frame {
                if looks_like_macos_desktop(snap) {
                    recovery_detected = true;
                    println!(
                        "[e2e] t={:.1}s Detected macOS Recovery GUI!",
                        start.elapsed().as_secs_f32()
                    );
                    if with_usb {
                        runtime.execute(
                            Effect::StartUsbBridge {
                                vm_id: vm.id.clone(),
                            },
                            &default_cam,
                            &default_mic,
                        );
                        runtime.execute(
                            Effect::StartMicBridge {
                                vm_id: vm.id.clone(),
                            },
                            &default_cam,
                            &default_mic,
                        );
                        std::thread::sleep(Duration::from_secs(2));
                    }
                    let dst = PathBuf::from(out_dir).join("03-macos-recovery.png");
                    save_snap_png(snap, &dst)?;
                    println!(
                        "[e2e] Saved {} ({}x{}, {} frames total)",
                        dst.display(),
                        snap.width,
                        snap.height,
                        total_frames
                    );
                    break;
                }
            }
        }

        std::thread::sleep(Duration::from_millis(50));
    }

    if !recovery_detected {
        if let Some(ref snap) = latest_frame {
            let dst = PathBuf::from(out_dir).join("03-timeout-final.png");
            let _ = save_snap_png(snap, &dst);
        }
    }

    println!("[e2e] Shutting down VM cleanly...");
    runtime.shutdown_all();

    if total_frames == 0 {
        return Err("RFB received zero frames during E2E boot".into());
    }
    if !recovery_detected {
        return Err("Timed out (120s) waiting for macOS Recovery GUI to render".into());
    }
    if !cam_ok || !mic_ok {
        return Err(format!(
            "USB bridge check failed (camera_ok={cam_ok}, mic_ok={mic_ok})"
        ));
    }

    println!(
        "[e2e] PASS: macOS Recovery GUI verified in {:.1}s ({total_frames} RFB frames), screenshots saved to {}",
        start.elapsed().as_secs_f32(),
        out_dir.display()
    );
    Ok(())
}

/// Checks if the framebuffer shows macOS's rendered top menu bar (non-black across row y=10)
/// rather than the pure-black OpenCore picker, Apple boot screen, or prohibited sign.
fn looks_like_macos_desktop(snap: &FrameSnapshot) -> bool {
    if snap.width < 640 || snap.height < 480 {
        return false;
    }
    let y = 10usize;
    let w = snap.width as usize;
    let mut non_black = 0usize;
    for x in (0..w).step_by(8) {
        let off = (y * w + x) * 4;
        if off + 3 < snap.bgra.len() {
            let b = snap.bgra[off];
            let g = snap.bgra[off + 1];
            let r = snap.bgra[off + 2];
            if r > 12 || g > 12 || b > 12 {
                non_black += 1;
            }
        }
    }
    // At least 60% of the top menu bar row is non-black (Recovery menu bar is dark gray ~#1d1d1f)
    non_black * 100 >= (w / 8) * 60
}

fn save_snap_png(snap: &FrameSnapshot, path: &Path) -> Result<(), String> {
    let bytes = glib::Bytes::from(&snap.bgra);
    let texture = gdk::MemoryTexture::new(
        snap.width as i32,
        snap.height as i32,
        gdk::MemoryFormat::B8g8r8x8,
        &bytes,
        (snap.width as usize) * 4,
    );
    texture
        .save_to_png(path)
        .map_err(|e| format!("failed saving {}: {e}", path.display()))
}
