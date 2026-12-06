use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use strudel_core::state::{Event, UsbBridgeStatus};
use strudel_core::usbredir::{
    encode_hello, encode_uac_mic_device_connect, encode_uac_mic_ep_info,
    encode_uac_mic_interface_info, encode_uvc_device_connect, encode_uvc_ep_info,
    encode_uvc_interface_info, frame_packet, parse_hello_payload, PacketHeader, PacketHeader32,
    VirtualUacMicrophone, VirtualUvcCamera, CAP_64BITS_IDS, UAC_MIC_PACKET_BYTES,
    USB_REDIR_STATUS_SUCCESS, USB_REDIR_TYPE_ALT_SETTING_STATUS, USB_REDIR_TYPE_BULK_PACKET,
    USB_REDIR_TYPE_CANCEL_DATA_PACKET, USB_REDIR_TYPE_CONFIGURATION_STATUS,
    USB_REDIR_TYPE_CONTROL_PACKET, USB_REDIR_TYPE_DEVICE_DISCONNECT,
    USB_REDIR_TYPE_DEVICE_DISCONNECT_ACK, USB_REDIR_TYPE_GET_ALT_SETTING,
    USB_REDIR_TYPE_GET_CONFIGURATION, USB_REDIR_TYPE_HELLO, USB_REDIR_TYPE_ISO_PACKET,
    USB_REDIR_TYPE_ISO_STREAM_STATUS, USB_REDIR_TYPE_RESET, USB_REDIR_TYPE_SET_ALT_SETTING,
    USB_REDIR_TYPE_SET_CONFIGURATION, USB_REDIR_TYPE_START_ISO_STREAM,
    USB_REDIR_TYPE_STOP_ISO_STREAM,
};

pub struct UsbBridgeHandle {
    stop: Arc<AtomicBool>,
}

impl UsbBridgeHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Performs the spec-accurate usbredir 0.15 Hello handshake (12-byte header) with QEMU,
/// returning whether both peers negotiated `CAP_64BITS_IDS` (16-byte headers thereafter).
pub fn usbredir_handshake(stream: &mut UnixStream, version: &str) -> Result<bool, String> {
    stream
        .write_all(&encode_hello(version))
        .map_err(|e| format!("usbredir hello write failed: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("usbredir hello flush failed: {e}"))?;

    // Peer's Hello ALWAYS uses 12-byte header before CAP_64BITS_IDS is negotiated
    let mut hdr_bytes = [0u8; PacketHeader32::SIZE];
    stream
        .read_exact(&mut hdr_bytes)
        .map_err(|e| format!("usbredir peer hello read failed: {e}"))?;
    let hdr = PacketHeader32::decode(&hdr_bytes);
    if hdr.pkt_type != USB_REDIR_TYPE_HELLO {
        return Err(format!(
            "expected usbredir hello (0), got packet type {}",
            hdr.pkt_type
        ));
    }
    let mut payload = vec![0u8; hdr.length as usize];
    if !payload.is_empty() {
        stream
            .read_exact(&mut payload)
            .map_err(|e| format!("usbredir peer hello payload read failed: {e}"))?;
    }
    let (_peer_ver, peer_caps) = parse_hello_payload(&payload)?;
    Ok((peer_caps & CAP_64BITS_IDS) != 0)
}

fn read_next_packet(
    stream: &mut UnixStream,
    use_64bit_ids: bool,
) -> std::io::Result<(PacketHeader, Vec<u8>)> {
    let hdr = if use_64bit_ids {
        let mut buf = [0u8; PacketHeader::SIZE];
        stream.read_exact(&mut buf)?;
        PacketHeader::decode(&buf)
    } else {
        let mut buf = [0u8; PacketHeader32::SIZE];
        stream.read_exact(&mut buf)?;
        let h32 = PacketHeader32::decode(&buf);
        PacketHeader {
            pkt_type: h32.pkt_type,
            length: h32.length,
            id: h32.id as u64,
        }
    };
    let mut payload = vec![0u8; hdr.length as usize];
    if !payload.is_empty() {
        stream.read_exact(&mut payload)?;
    }
    Ok((hdr, payload))
}

fn wait_connect(path: &Path, stop: &AtomicBool, attempts: usize) -> Option<UnixStream> {
    for _ in 0..attempts {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        if let Ok(s) = UnixStream::connect(path) {
            return Some(s);
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

// ============================================================================
// Virtual UVC 1.1 Camera Bridge (PipeWire -> usbredir0)
// ============================================================================

pub fn start_usb_camera_bridge(
    vm_id: String,
    sock_path: PathBuf,
    camera_label: String,
    event_tx: Sender<Event>,
) -> UsbBridgeHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);

    thread::spawn(move || {
        let Some(mut stream) = wait_connect(&sock_path, &stop_bg, 100) else {
            let _ = event_tx.send(Event::UsbBridgeStateChanged {
                vm_id,
                status: UsbBridgeStatus::Error("Could not connect to QEMU camera socket".into()),
            });
            return;
        };

        let latest_jpeg: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
        let capture_stop = Arc::new(AtomicBool::new(false));
        let capture_child =
            spawn_pipewire_mjpeg_capture(Arc::clone(&latest_jpeg), Arc::clone(&capture_stop));

        let res = run_usbredir_uvc_loop(
            &vm_id,
            &camera_label,
            &mut stream,
            &stop_bg,
            &latest_jpeg,
            &event_tx,
        );

        capture_stop.store(true, Ordering::Relaxed);
        if let Some(mut child) = capture_child {
            let _ = child.kill();
            let _ = child.wait();
        }

        let final_status = match res {
            Ok(()) => UsbBridgeStatus::Off,
            Err(_) if stop_bg.load(Ordering::Relaxed) => UsbBridgeStatus::Off,
            Err(e) => UsbBridgeStatus::Error(e),
        };
        let _ = event_tx.send(Event::UsbBridgeStateChanged {
            vm_id,
            status: final_status,
        });
    });

    UsbBridgeHandle { stop }
}

fn spawn_pipewire_mjpeg_capture(
    latest_jpeg: Arc<Mutex<Option<Vec<u8>>>>,
    stop: Arc<AtomicBool>,
) -> Option<Child> {
    let use_test_pattern = std::env::var_os("STRUDEL_CAMERA_TEST_PATTERN").is_some();
    let mut args = vec!["-q"];
    if use_test_pattern {
        args.extend_from_slice(&["videotestsrc", "is-live=true", "pattern=smpte"]);
    } else {
        args.extend_from_slice(&["pipewiresrc", "do-timestamp=true"]);
    }
    args.extend_from_slice(&[
        "!",
        "videoscale",
        "!",
        "videoconvert",
        "!",
        "videorate",
        "!",
        "video/x-raw,format=YUY2,width=1280,height=720,framerate=30/1",
        "!",
        "jpegenc",
        "quality=85",
        "!",
        "fdsink",
        "fd=1",
    ]);
    let mut child = Command::new("gst-launch-1.0")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    thread::spawn(move || {
        let mut buf = [0u8; 32 * 1024];
        let mut acc: Vec<u8> = Vec::with_capacity(128 * 1024);

        while !stop.load(Ordering::Relaxed) {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    acc.extend_from_slice(&buf[..n]);
                    while let Some(soi) = find_marker(&acc, 0xff, 0xd8) {
                        if soi > 0 {
                            acc.drain(..soi);
                        }
                        if let Some(eoi_rel) = find_marker(&acc[2..], 0xff, 0xd9) {
                            let end = 2 + eoi_rel + 2;
                            let frame = acc[..end].to_vec();
                            acc.drain(..end);
                            if let Ok(mut guard) = latest_jpeg.lock() {
                                *guard = Some(frame);
                            }
                        } else {
                            if acc.len() > 2 * 1024 * 1024 {
                                acc.clear();
                            }
                            break;
                        }
                    }
                }
            }
        }
    });

    Some(child)
}

fn find_marker(data: &[u8], b0: u8, b1: u8) -> Option<usize> {
    data.windows(2).position(|w| w[0] == b0 && w[1] == b1)
}

fn run_usbredir_uvc_loop(
    vm_id: &str,
    camera_label: &str,
    stream: &mut UnixStream,
    stop: &AtomicBool,
    latest_jpeg: &Arc<Mutex<Option<Vec<u8>>>>,
    event_tx: &Sender<Event>,
) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .ok();
    let use_64bit_ids = usbredir_handshake(stream, "strudel-uvc 0.1.0")?;

    stream
        .write_all(&encode_uvc_interface_info(use_64bit_ids))
        .map_err(|e| format!("usbredir interface_info failed: {e}"))?;
    stream
        .write_all(&encode_uvc_ep_info(use_64bit_ids))
        .map_err(|e| format!("usbredir ep_info failed: {e}"))?;
    stream
        .write_all(&encode_uvc_device_connect(use_64bit_ids))
        .map_err(|e| format!("usbredir device_connect failed: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("usbredir flush failed: {e}"))?;

    let _ = event_tx.send(Event::UsbBridgeStateChanged {
        vm_id: vm_id.to_string(),
        status: UsbBridgeStatus::Streaming {
            source_name: camera_label.to_string(),
        },
    });

    stream
        .set_read_timeout(Some(Duration::from_millis(10)))
        .ok();
    let mut cam = VirtualUvcCamera::default();
    let mut pending_chunks: VecDeque<Vec<u8>> = VecDeque::new();
    let mut next_frame_at = Instant::now();
    let frame_period = Duration::from_millis(33); // ~30 fps matching descriptor & pipeline
    let mut bulk_count: u64 = 0;

    while !stop.load(Ordering::Relaxed) {
        let (hdr, payload) = match read_next_packet(stream, use_64bit_ids) {
            Ok(p) => p,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => return Err(format!("usbredir read ended: {e}")),
        };

        match hdr.pkt_type {
            USB_REDIR_TYPE_HELLO | USB_REDIR_TYPE_DEVICE_DISCONNECT_ACK => {}
            USB_REDIR_TYPE_CANCEL_DATA_PACKET => {
                pending_chunks.clear();
            }
            USB_REDIR_TYPE_RESET => {
                pending_chunks.clear();
            }
            USB_REDIR_TYPE_SET_CONFIGURATION => {
                if let Some(&cfg) = payload.first() {
                    cam.configuration = cfg;
                }
                pending_chunks.clear();
                if std::env::var_os("STRUDEL_USB_DEBUG").is_some() {
                    eprintln!("[uvc] SET_CONFIGURATION cfg={}", cam.configuration);
                }
                let _ = stream.write_all(&encode_uvc_interface_info(use_64bit_ids));
                let _ = stream.write_all(&encode_uvc_ep_info(use_64bit_ids));
                let resp = [USB_REDIR_STATUS_SUCCESS, cam.configuration];
                stream
                    .write_all(&frame_packet(
                        USB_REDIR_TYPE_CONFIGURATION_STATUS,
                        hdr.id,
                        &resp,
                        use_64bit_ids,
                    ))
                    .map_err(|e| format!("config status write failed: {e}"))?;
                let _ = stream.flush();
            }
            USB_REDIR_TYPE_GET_CONFIGURATION => {
                let resp = [USB_REDIR_STATUS_SUCCESS, cam.configuration];
                stream
                    .write_all(&frame_packet(
                        USB_REDIR_TYPE_CONFIGURATION_STATUS,
                        hdr.id,
                        &resp,
                        use_64bit_ids,
                    ))
                    .map_err(|e| format!("get config write failed: {e}"))?;
            }
            USB_REDIR_TYPE_SET_ALT_SETTING => {
                let iface = payload.first().copied().unwrap_or(0);
                let alt = payload.get(1).copied().unwrap_or(0);
                cam.alt_setting = alt;
                pending_chunks.clear();
                if std::env::var_os("STRUDEL_USB_DEBUG").is_some() {
                    eprintln!("[uvc] SET_ALT_SETTING iface={iface} alt={alt}");
                }
                let _ = stream.write_all(&encode_uvc_ep_info(use_64bit_ids));
                let resp = [USB_REDIR_STATUS_SUCCESS, iface, alt];
                stream
                    .write_all(&frame_packet(
                        USB_REDIR_TYPE_ALT_SETTING_STATUS,
                        hdr.id,
                        &resp,
                        use_64bit_ids,
                    ))
                    .map_err(|e| format!("alt setting write failed: {e}"))?;
                let _ = stream.flush();
            }
            USB_REDIR_TYPE_GET_ALT_SETTING => {
                let iface = payload.first().copied().unwrap_or(0);
                let resp = [USB_REDIR_STATUS_SUCCESS, iface, cam.alt_setting];
                stream
                    .write_all(&frame_packet(
                        USB_REDIR_TYPE_ALT_SETTING_STATUS,
                        hdr.id,
                        &resp,
                        use_64bit_ids,
                    ))
                    .map_err(|e| format!("get alt write failed: {e}"))?;
            }
            USB_REDIR_TYPE_CONTROL_PACKET => {
                if payload.len() >= 10 {
                    let endpoint = payload[0];
                    let request = payload[1];
                    let request_type = payload[2];
                    let value = u16::from_le_bytes([payload[4], payload[5]]);
                    let index = u16::from_le_bytes([payload[6], payload[7]]);
                    let length = u16::from_le_bytes([payload[8], payload[9]]);
                    let out_data = &payload[10..];

                    let (status, resp_data) =
                        cam.handle_control(request_type, request, value, index, length, out_data);

                    // Clear stale queued chunks on CLEAR_FEATURE(ENDPOINT_HALT)
                    if request_type == 0x02 && request == 0x01 && value == 0 {
                        pending_chunks.clear();
                    }

                    let is_in = (request_type & 0x80) != 0;
                    let reported_len = if is_in {
                        resp_data.len() as u16
                    } else if status == USB_REDIR_STATUS_SUCCESS {
                        out_data.len() as u16
                    } else {
                        0
                    };
                    if std::env::var_os("STRUDEL_USB_DEBUG").is_some() {
                        eprintln!(
                            "[uvc] CTRL req_type=0x{request_type:02x} req=0x{request:02x} val=0x{value:04x} idx=0x{index:04x} len={length} out={} -> st={status} resp_len={reported_len}",
                            out_data.len()
                        );
                    }

                    let mut resp = Vec::with_capacity(10 + resp_data.len());
                    resp.push(endpoint);
                    resp.push(request);
                    resp.push(request_type);
                    resp.push(status);
                    resp.extend_from_slice(&value.to_le_bytes());
                    resp.extend_from_slice(&index.to_le_bytes());
                    resp.extend_from_slice(&reported_len.to_le_bytes());
                    resp.extend_from_slice(&resp_data);

                    stream
                        .write_all(&frame_packet(
                            USB_REDIR_TYPE_CONTROL_PACKET,
                            hdr.id,
                            &resp,
                            use_64bit_ids,
                        ))
                        .map_err(|e| format!("control reply write failed: {e}"))?;
                    let _ = stream.flush();
                }
            }
            USB_REDIR_TYPE_BULK_PACKET => {
                if payload.len() >= 10 {
                    let endpoint = payload[0];
                    let len_lo = u16::from_le_bytes([payload[2], payload[3]]) as usize;
                    let stream_id = [payload[4], payload[5], payload[6], payload[7]];
                    let len_hi = u16::from_le_bytes([payload[8], payload[9]]) as usize;
                    let req_len = (len_hi << 16) | len_lo;

                    if pending_chunks.is_empty() {
                        let now = Instant::now();
                        if now < next_frame_at {
                            let wait = (next_frame_at - now).min(frame_period);
                            thread::sleep(wait);
                        }
                        let jpeg = latest_jpeg
                            .lock()
                            .ok()
                            .and_then(|g| g.clone())
                            .unwrap_or_default();
                        for chunk in cam.packetize_mjpeg_frame(&jpeg, req_len.clamp(512, 16384)) {
                            pending_chunks.push_back(chunk);
                        }
                        next_frame_at = Instant::now() + frame_period;
                    }

                    let mut chunk = pending_chunks.pop_front().unwrap_or_else(|| vec![2, 0x82]);
                    chunk.truncate(req_len);
                    let clen = chunk.len();
                    bulk_count += 1;
                    if std::env::var_os("STRUDEL_USB_DEBUG").is_some()
                        && (bulk_count <= 8 || bulk_count % 50 == 0)
                    {
                        eprintln!("[uvc] BULK #{bulk_count} ep=0x{endpoint:02x} req_len={req_len} sent={clen}");
                    }

                    let mut resp = Vec::with_capacity(10 + clen);
                    resp.push(endpoint);
                    resp.push(USB_REDIR_STATUS_SUCCESS);
                    resp.extend_from_slice(&((clen & 0xffff) as u16).to_le_bytes());
                    resp.extend_from_slice(&stream_id);
                    resp.extend_from_slice(&(((clen >> 16) & 0xffff) as u16).to_le_bytes());
                    resp.extend_from_slice(&chunk);

                    stream
                        .write_all(&frame_packet(
                            USB_REDIR_TYPE_BULK_PACKET,
                            hdr.id,
                            &resp,
                            use_64bit_ids,
                        ))
                        .map_err(|e| format!("bulk reply write failed: {e}"))?;
                    let _ = stream.flush();
                }
            }
            _ => {}
        }
    }

    let _ = stream.write_all(&frame_packet(
        USB_REDIR_TYPE_DEVICE_DISCONNECT,
        0,
        &[],
        use_64bit_ids,
    ));
    let _ = stream.flush();
    thread::sleep(Duration::from_millis(50));
    Ok(())
}

// ============================================================================
// Virtual UAC 1.0 Microphone Bridge (PipeWire pw-cat -> usbredir1)
// ============================================================================

pub fn start_usb_mic_bridge(
    vm_id: String,
    sock_path: PathBuf,
    mic_label: String,
    event_tx: Sender<Event>,
) -> UsbBridgeHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);

    thread::spawn(move || {
        let Some(mut stream) = wait_connect(&sock_path, &stop_bg, 100) else {
            let _ = event_tx.send(Event::MicBridgeStateChanged {
                vm_id,
                status: UsbBridgeStatus::Error("Could not connect to QEMU mic socket".into()),
            });
            return;
        };

        let res = run_usbredir_uac_mic_loop(&vm_id, &mic_label, &mut stream, &stop_bg, &event_tx);

        let final_status = match res {
            Ok(()) => UsbBridgeStatus::Off,
            Err(_) if stop_bg.load(Ordering::Relaxed) => UsbBridgeStatus::Off,
            Err(e) => UsbBridgeStatus::Error(e),
        };
        let _ = event_tx.send(Event::MicBridgeStateChanged {
            vm_id,
            status: final_status,
        });
    });

    UsbBridgeHandle { stop }
}

fn spawn_pipewire_pcm_capture(pcm_ring: Arc<Mutex<VecDeque<u8>>>, stop: Arc<AtomicBool>) -> Option<Child> {
    let mut child = Command::new("pw-cat")
        .args([
            "--record",
            "--raw",
            "--rate=48000",
            "--channels=1",
            "--format=s16",
            "--latency=20ms",
            "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    thread::spawn(move || {
        let mut buf = [0u8; 1920]; // 20ms at 48kHz s16le mono
        while !stop.load(Ordering::Relaxed) {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut q) = pcm_ring.lock() {
                        // Cap latency buffer to ~100ms (9600 bytes)
                        while q.len() > 9600 {
                            q.pop_front();
                        }
                        q.extend(&buf[..n]);
                    }
                }
            }
        }
    });

    Some(child)
}

fn run_usbredir_uac_mic_loop(
    vm_id: &str,
    mic_label: &str,
    stream: &mut UnixStream,
    stop: &AtomicBool,
    event_tx: &Sender<Event>,
) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .ok();
    let use_64bit_ids = usbredir_handshake(stream, "strudel-uac-mic 0.1.0")?;

    stream
        .write_all(&encode_uac_mic_interface_info(use_64bit_ids))
        .map_err(|e| format!("uac interface_info failed: {e}"))?;
    stream
        .write_all(&encode_uac_mic_ep_info(use_64bit_ids))
        .map_err(|e| format!("uac ep_info failed: {e}"))?;
    stream
        .write_all(&encode_uac_mic_device_connect(use_64bit_ids))
        .map_err(|e| format!("uac device_connect failed: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("uac flush failed: {e}"))?;

    let _ = event_tx.send(Event::MicBridgeStateChanged {
        vm_id: vm_id.to_string(),
        status: UsbBridgeStatus::Streaming {
            source_name: mic_label.to_string(),
        },
    });

    stream
        .set_read_timeout(Some(Duration::from_millis(20)))
        .ok();
    let mut mic = VirtualUacMicrophone::default();
    let pcm_ring: Arc<Mutex<VecDeque<u8>>> = Arc::new(Mutex::new(VecDeque::with_capacity(9600)));
    let capture_stop = Arc::new(AtomicBool::new(false));
    let use_test_tone = std::env::var_os("STRUDEL_MIC_TEST_TONE").is_some();
    let mut capture_child = if use_test_tone {
        None
    } else {
        spawn_pipewire_pcm_capture(Arc::clone(&pcm_ring), Arc::clone(&capture_stop))
    };
    let mut next_iso_tick = Instant::now();
    let mut iso_id: u64 = 1;
    let mut tone_sample_idx: u64 = 0;

    let send_one_iso_packet = |stream: &mut UnixStream,
                                   muted: bool,
                                   iso_id: &mut u64,
                                   tone_idx: &mut u64|
     -> Result<(), String> {
        let mut pcm = [0u8; UAC_MIC_PACKET_BYTES];
        if !muted {
            if use_test_tone {
                for frame in 0..(UAC_MIC_PACKET_BYTES / 2) {
                    let t = (*tone_idx as f64) / 48_000.0;
                    let sample = ((t * 440.0 * std::f64::consts::TAU).sin() * 16_000.0) as i16;
                    let b = sample.to_le_bytes();
                    pcm[frame * 2] = b[0];
                    pcm[frame * 2 + 1] = b[1];
                    *tone_idx = tone_idx.wrapping_add(1);
                }
            } else if let Ok(mut q) = pcm_ring.lock() {
                if q.len() >= UAC_MIC_PACKET_BYTES {
                    for b in &mut pcm {
                        *b = q.pop_front().unwrap_or(0);
                    }
                }
            }
        }
        let mut resp = Vec::with_capacity(4 + UAC_MIC_PACKET_BYTES);
        resp.push(0x81); // EP1 IN
        resp.push(USB_REDIR_STATUS_SUCCESS);
        resp.extend_from_slice(&(UAC_MIC_PACKET_BYTES as u16).to_le_bytes());
        resp.extend_from_slice(&pcm);
        *iso_id = iso_id.wrapping_add(1);
        stream
            .write_all(&frame_packet(
                USB_REDIR_TYPE_ISO_PACKET,
                *iso_id,
                &resp,
                use_64bit_ids,
            ))
            .map_err(|e| format!("uac iso packet write failed: {e}"))
    };

    while !stop.load(Ordering::Relaxed) {
        // Pump drift-free 1000 Hz (1 ms) isochronous PCM packets while macOS has the mic open
        if mic.iso_streaming {
            let now = Instant::now();
            let mut sent_any = false;
            let mut burst = 0usize;
            while now >= next_iso_tick && burst < 32 {
                next_iso_tick += Duration::from_millis(1);
                if let Err(e) =
                    send_one_iso_packet(stream, mic.muted, &mut iso_id, &mut tone_sample_idx)
                {
                    stop_pcm_capture(&mut capture_child, &capture_stop);
                    return Err(e);
                }
                sent_any = true;
                burst += 1;
            }
            if now.saturating_duration_since(next_iso_tick) > Duration::from_millis(50) {
                next_iso_tick = now + Duration::from_millis(1);
            }
            if sent_any {
                let _ = stream.flush();
            }
        }

        let (hdr, payload) = match read_next_packet(stream, use_64bit_ids) {
            Ok(p) => p,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => {
                stop_pcm_capture(&mut capture_child, &capture_stop);
                return Err(format!("uac read ended: {e}"));
            }
        };

        match hdr.pkt_type {
            USB_REDIR_TYPE_HELLO | USB_REDIR_TYPE_CANCEL_DATA_PACKET | USB_REDIR_TYPE_DEVICE_DISCONNECT_ACK => {}
            USB_REDIR_TYPE_RESET => {
                mic.iso_streaming = false;
                stream
                    .set_read_timeout(Some(Duration::from_millis(20)))
                    .ok();
            }
            USB_REDIR_TYPE_SET_CONFIGURATION => {
                if let Some(&cfg) = payload.first() {
                    mic.configuration = cfg;
                }
                if std::env::var_os("STRUDEL_USB_DEBUG").is_some() {
                    eprintln!("[uac] SET_CONFIGURATION cfg={}", mic.configuration);
                }
                let _ = stream.write_all(&encode_uac_mic_interface_info(use_64bit_ids));
                let _ = stream.write_all(&encode_uac_mic_ep_info(use_64bit_ids));
                let resp = [USB_REDIR_STATUS_SUCCESS, mic.configuration];
                let _ = stream.write_all(&frame_packet(
                    USB_REDIR_TYPE_CONFIGURATION_STATUS,
                    hdr.id,
                    &resp,
                    use_64bit_ids,
                ));
            }
            USB_REDIR_TYPE_GET_CONFIGURATION => {
                let resp = [USB_REDIR_STATUS_SUCCESS, mic.configuration];
                let _ = stream.write_all(&frame_packet(
                    USB_REDIR_TYPE_CONFIGURATION_STATUS,
                    hdr.id,
                    &resp,
                    use_64bit_ids,
                ));
            }
            USB_REDIR_TYPE_SET_ALT_SETTING => {
                let iface = payload.first().copied().unwrap_or(0);
                let alt = payload.get(1).copied().unwrap_or(0);
                mic.alt_setting = alt;
                if std::env::var_os("STRUDEL_USB_DEBUG").is_some() {
                    eprintln!("[uac] SET_ALT_SETTING iface={iface} alt={alt}");
                }
                let _ = stream.write_all(&encode_uac_mic_ep_info(use_64bit_ids));
                let resp = [USB_REDIR_STATUS_SUCCESS, iface, alt];
                let _ = stream.write_all(&frame_packet(
                    USB_REDIR_TYPE_ALT_SETTING_STATUS,
                    hdr.id,
                    &resp,
                    use_64bit_ids,
                ));
            }
            USB_REDIR_TYPE_GET_ALT_SETTING => {
                let iface = payload.first().copied().unwrap_or(0);
                let resp = [USB_REDIR_STATUS_SUCCESS, iface, mic.alt_setting];
                let _ = stream.write_all(&frame_packet(
                    USB_REDIR_TYPE_ALT_SETTING_STATUS,
                    hdr.id,
                    &resp,
                    use_64bit_ids,
                ));
            }
            USB_REDIR_TYPE_START_ISO_STREAM => {
                let ep = payload.first().copied().unwrap_or(0x81);
                let pkts_per_urb = payload.get(1).copied().unwrap_or(8) as usize;
                let no_urbs = payload.get(2).copied().unwrap_or(3) as usize;
                let prefill = (pkts_per_urb * no_urbs).clamp(16, 48);
                if std::env::var_os("STRUDEL_USB_DEBUG").is_some() {
                    eprintln!(
                        "[uac] START_ISO_STREAM ep=0x{ep:02x} pkts_per_urb={pkts_per_urb} no_urbs={no_urbs} prefill={prefill}"
                    );
                }
                mic.iso_streaming = true;
                stream
                    .set_read_timeout(Some(Duration::from_millis(2)))
                    .ok();
                let resp = [USB_REDIR_STATUS_SUCCESS, ep];
                let _ = stream.write_all(&frame_packet(
                    USB_REDIR_TYPE_ISO_STREAM_STATUS,
                    hdr.id,
                    &resp,
                    use_64bit_ids,
                ));
                // Immediately pre-fill QEMU's usbredir ISO buffer queue so macOS's first
                // AppleUSBAudio read never hits an empty queue.
                for _ in 0..prefill {
                    if let Err(e) =
                        send_one_iso_packet(stream, mic.muted, &mut iso_id, &mut tone_sample_idx)
                    {
                        stop_pcm_capture(&mut capture_child, &capture_stop);
                        return Err(e);
                    }
                }
                let _ = stream.flush();
                next_iso_tick = Instant::now() + Duration::from_millis(1);
            }
            USB_REDIR_TYPE_STOP_ISO_STREAM => {
                let ep = payload.first().copied().unwrap_or(0x81);
                if std::env::var_os("STRUDEL_USB_DEBUG").is_some() {
                    eprintln!("[uac] STOP_ISO_STREAM ep=0x{ep:02x}");
                }
                mic.iso_streaming = false;
                stream
                    .set_read_timeout(Some(Duration::from_millis(20)))
                    .ok();
                let resp = [USB_REDIR_STATUS_SUCCESS, ep];
                let _ = stream.write_all(&frame_packet(
                    USB_REDIR_TYPE_ISO_STREAM_STATUS,
                    hdr.id,
                    &resp,
                    use_64bit_ids,
                ));
                let _ = stream.flush();
            }
            USB_REDIR_TYPE_CONTROL_PACKET => {
                if payload.len() >= 10 {
                    let endpoint = payload[0];
                    let request = payload[1];
                    let request_type = payload[2];
                    let value = u16::from_le_bytes([payload[4], payload[5]]);
                    let index = u16::from_le_bytes([payload[6], payload[7]]);
                    let length = u16::from_le_bytes([payload[8], payload[9]]);
                    let out_data = &payload[10..];

                    let (status, resp_data) =
                        mic.handle_control(request_type, request, value, index, length, out_data);

                    let is_in = (request_type & 0x80) != 0;
                    let reported_len = if is_in {
                        resp_data.len() as u16
                    } else if status == USB_REDIR_STATUS_SUCCESS {
                        out_data.len() as u16
                    } else {
                        0
                    };
                    if std::env::var_os("STRUDEL_USB_DEBUG").is_some() {
                        eprintln!(
                            "[uac] CTRL req_type=0x{request_type:02x} req=0x{request:02x} val=0x{value:04x} idx=0x{index:04x} len={length} out={} -> st={status} resp_len={reported_len}",
                            out_data.len()
                        );
                    }

                    let mut resp = Vec::with_capacity(10 + resp_data.len());
                    resp.push(endpoint);
                    resp.push(request);
                    resp.push(request_type);
                    resp.push(status);
                    resp.extend_from_slice(&value.to_le_bytes());
                    resp.extend_from_slice(&index.to_le_bytes());
                    resp.extend_from_slice(&reported_len.to_le_bytes());
                    resp.extend_from_slice(&resp_data);

                    let _ = stream.write_all(&frame_packet(
                        USB_REDIR_TYPE_CONTROL_PACKET,
                        hdr.id,
                        &resp,
                        use_64bit_ids,
                    ));
                }
            }
            _ => {}
        }
    }

    stop_pcm_capture(&mut capture_child, &capture_stop);
    let _ = stream.write_all(&frame_packet(
        USB_REDIR_TYPE_DEVICE_DISCONNECT,
        0,
        &[],
        use_64bit_ids,
    ));
    let _ = stream.flush();
    thread::sleep(Duration::from_millis(50));
    Ok(())
}

fn stop_pcm_capture(child: &mut Option<Child>, stop: &AtomicBool) {
    stop.store(true, Ordering::Relaxed);
    if let Some(mut c) = child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}
