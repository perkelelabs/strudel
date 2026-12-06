use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use strudel_core::rfb::{
    default_encodings, encode_client_cut_text, encode_framebuffer_update_request, encode_key_event,
    encode_pointer_event, encode_qemu_extended_key_event, encode_set_encodings,
    encode_set_pixel_format_bgra, needs_shift_for_keysym, text_to_rfb_keysyms, DirtyRect,
    Framebuffer, ENCODING_COPYRECT, ENCODING_DESKTOP_SIZE, ENCODING_EXTENDED_DESKTOP_SIZE,
    ENCODING_QEMU_EXTENDED_KEY_EVENT, ENCODING_RAW,
};
use strudel_core::state::Event;

#[derive(Debug, Clone)]
pub struct FrameSnapshot {
    pub width: u16,
    pub height: u16,
    pub bgra: Vec<u8>,
    pub dirty_rects: Vec<DirtyRect>,
    pub full_frame: bool,
}

pub struct LiveDisplayState {
    pub fb: Framebuffer,
    pub dirty_rects: Vec<DirtyRect>,
    pub full_frame: bool,
    pub generation: u64,
}

/// Shared single-buffer framebuffer updated in place by the RFB thread with zero 16 MB clones
/// and zero unbounded channel queues.
pub struct LiveDisplay {
    pub dirty: AtomicBool,
    pub state: Mutex<LiveDisplayState>,
}

impl LiveDisplay {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            dirty: AtomicBool::new(false),
            state: Mutex::new(LiveDisplayState {
                fb: Framebuffer::new(1, 1),
                dirty_rects: Vec::new(),
                full_frame: true,
                generation: 0,
            }),
        })
    }

    /// Takes a snapshot ONLY if new dirty rects arrived since the last call.
    pub fn take_if_dirty(&self) -> Option<FrameSnapshot> {
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return None;
        }
        let mut st = self.state.lock().ok()?;
        let dirty_rects = std::mem::take(&mut st.dirty_rects);
        let full_frame = st.full_frame;
        st.full_frame = false;
        Some(FrameSnapshot {
            width: st.fb.width,
            height: st.fb.height,
            bgra: st.fb.pixels.clone(),
            dirty_rects,
            full_frame,
        })
    }
}

#[derive(Debug, Clone)]
pub enum RfbInput {
    Pointer {
        button_mask: u8,
        x: u16,
        y: u16,
    },
    Key {
        down: bool,
        keysym: u32,
        xt_scancode: Option<u32>,
    },
    TypeText(String),
    CutText(String),
}

pub struct RfbHandle {
    pub input_tx: Sender<RfbInput>,
    stop: Arc<AtomicBool>,
}

impl RfbHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn connect_rfb(
    vm_id: String,
    sock_path: PathBuf,
    event_tx: Sender<Event>,
    live_display: Arc<LiveDisplay>,
    on_frame: Arc<dyn Fn() + Send + Sync>,
) -> RfbHandle {
    let (input_tx, input_rx) = mpsc::channel::<RfbInput>();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);

    thread::spawn(move || {
        let Some(mut stream) = wait_connect(&sock_path, &stop_bg, 150) else {
            let _ = event_tx.send(Event::DisplayDisconnected { vm_id });
            return;
        };

        if let Err(err) = run_rfb_session(
            &vm_id,
            &mut stream,
            &stop_bg,
            input_rx,
            &event_tx,
            &live_display,
            &on_frame,
        ) {
            eprintln!("[strudel:rfb] session ended: {err}");
        }
        let _ = event_tx.send(Event::DisplayDisconnected { vm_id });
    });

    RfbHandle { input_tx, stop }
}

fn wait_connect(path: &Path, stop: &AtomicBool, attempts: usize) -> Option<UnixStream> {
    for _ in 0..attempts {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        if let Ok(stream) = UnixStream::connect(path) {
            return Some(stream);
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

fn run_rfb_session(
    vm_id: &str,
    stream: &mut UnixStream,
    stop: &AtomicBool,
    input_rx: mpsc::Receiver<RfbInput>,
    event_tx: &Sender<Event>,
    live_display: &Arc<LiveDisplay>,
    on_frame: &Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    // 1. ProtocolVersion handshake
    let mut ver = [0u8; 12];
    stream
        .read_exact(&mut ver)
        .map_err(|e| format!("failed reading RFB version: {e}"))?;
    stream
        .write_all(b"RFB 003.008\n")
        .map_err(|e| format!("failed writing RFB version: {e}"))?;

    // 2. Security negotiation (expect Security Type 1 = None on local Unix socket)
    let mut n_sec = [0u8; 1];
    stream
        .read_exact(&mut n_sec)
        .map_err(|e| format!("failed reading security count: {e}"))?;
    if n_sec[0] == 0 {
        return Err("RFB server rejected connection".into());
    }
    let mut sec_types = vec![0u8; n_sec[0] as usize];
    stream
        .read_exact(&mut sec_types)
        .map_err(|e| format!("failed reading security types: {e}"))?;
    if !sec_types.contains(&1) {
        return Err(format!("RFB SecurityType None not offered: {sec_types:?}"));
    }
    stream
        .write_all(&[1u8])
        .map_err(|e| format!("failed selecting SecurityType None: {e}"))?;

    let mut sec_result = [0u8; 4];
    stream
        .read_exact(&mut sec_result)
        .map_err(|e| format!("failed reading SecurityResult: {e}"))?;
    if u32::from_be_bytes(sec_result) != 0 {
        return Err("RFB authentication failed".into());
    }

    // 3. ClientInit (shared = 1)
    stream
        .write_all(&[1u8])
        .map_err(|e| format!("failed writing ClientInit: {e}"))?;

    // 4. ServerInit
    let mut init_hdr = [0u8; 24];
    stream
        .read_exact(&mut init_hdr)
        .map_err(|e| format!("failed reading ServerInit: {e}"))?;
    let init_w = u16::from_be_bytes([init_hdr[0], init_hdr[1]]);
    let init_h = u16::from_be_bytes([init_hdr[2], init_hdr[3]]);
    let name_len = u32::from_be_bytes([init_hdr[20], init_hdr[21], init_hdr[22], init_hdr[23]]) as usize;
    let mut name_buf = vec![0u8; name_len];
    stream
        .read_exact(&mut name_buf)
        .map_err(|e| format!("failed reading server name: {e}"))?;

    let mut cur_w = init_w.max(1);
    let mut cur_h = init_h.max(1);
    {
        if let Ok(mut st) = live_display.state.lock() {
            st.fb.resize(cur_w, cur_h);
            st.dirty_rects.clear();
            st.full_frame = true;
        }
    }
    let _ = event_tx.send(Event::DisplayConnected {
        vm_id: vm_id.to_string(),
        width: cur_w,
        height: cur_h,
    });

    // 5. Request 32-bit BGRA and lossless local encodings
    stream
        .write_all(&encode_set_pixel_format_bgra())
        .map_err(|e| format!("SetPixelFormat failed: {e}"))?;
    stream
        .write_all(&encode_set_encodings(&default_encodings()))
        .map_err(|e| format!("SetEncodings failed: {e}"))?;
    stream
        .write_all(&encode_framebuffer_update_request(
            false, 0, 0, cur_w, cur_h,
        ))
        .map_err(|e| format!("initial FB request failed: {e}"))?;

    // Track whether QEMU confirmed Extended Key Event support (-258)
    let supports_ext_key = Arc::new(AtomicBool::new(false));
    let supports_ext_key_writer = Arc::clone(&supports_ext_key);
    let stop_writer = Arc::new(AtomicBool::new(false));
    let stop_writer_bg = Arc::clone(&stop_writer);

    let mut writer = stream
        .try_clone()
        .map_err(|e| format!("failed cloning RFB socket: {e}"))?;

    // Dedicated input writer thread with pointer-motion coalescing so high-rate 120-250 Hz
    // Wayland touchpad events never queue up stale coordinates on QEMU's usb-tablet.
    thread::spawn(move || {
        let mut pending: Option<RfbInput> = None;
        while !stop_writer_bg.load(Ordering::Relaxed) {
            let item = match pending.take() {
                Some(p) => Ok(p),
                None => input_rx.recv_timeout(Duration::from_millis(50)),
            };
            match item {
                Ok(RfbInput::Pointer {
                    button_mask,
                    mut x,
                    mut y,
                }) => {
                    // Drain consecutive pointer moves with identical button_mask, keeping latest (x, y)
                    while let Ok(next) = input_rx.try_recv() {
                        match next {
                            RfbInput::Pointer {
                                button_mask: m2,
                                x: x2,
                                y: y2,
                            } if m2 == button_mask => {
                                x = x2;
                                y = y2;
                            }
                            other => {
                                pending = Some(other);
                                break;
                            }
                        }
                    }
                    let pkt = encode_pointer_event(button_mask, x, y);
                    if writer.write_all(&pkt).is_err() {
                        break;
                    }
                }
                Ok(RfbInput::Key {
                    down,
                    keysym,
                    xt_scancode,
                }) => {
                    let res = if supports_ext_key_writer.load(Ordering::Relaxed) {
                        if let Some(xt) = xt_scancode {
                            writer.write_all(&encode_qemu_extended_key_event(down, keysym, xt))
                        } else {
                            writer.write_all(&encode_key_event(down, keysym))
                        }
                    } else {
                        writer.write_all(&encode_key_event(down, keysym))
                    };
                    if res.is_err() {
                        break;
                    }
                }
                Ok(RfbInput::TypeText(text)) => {
                    const XK_SHIFT_L: u32 = 0xffe1;
                    for sym in text_to_rfb_keysyms(&text) {
                        let shift = needs_shift_for_keysym(sym);
                        if shift {
                            if writer.write_all(&encode_key_event(true, XK_SHIFT_L)).is_err() {
                                break;
                            }
                            thread::sleep(Duration::from_millis(20));
                        }
                        if writer.write_all(&encode_key_event(true, sym)).is_err() {
                            break;
                        }
                        thread::sleep(Duration::from_millis(25));
                        if writer.write_all(&encode_key_event(false, sym)).is_err() {
                            break;
                        }
                        thread::sleep(Duration::from_millis(35));
                        if shift {
                            if writer
                                .write_all(&encode_key_event(false, XK_SHIFT_L))
                                .is_err()
                            {
                                break;
                            }
                            thread::sleep(Duration::from_millis(20));
                        }
                    }
                }
                Ok(RfbInput::CutText(text)) => {
                    if writer.write_all(&encode_client_cut_text(&text)).is_err() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    // Main framebuffer update read loop
    let mut raw_scratch: Vec<u8> = Vec::new();
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let mut msg_type = [0u8; 1];
        if let Err(e) = stream.read_exact(&mut msg_type) {
            break Err(format!("RFB read closed: {e}"));
        }

        match msg_type[0] {
            0 => {
                // FramebufferUpdate
                let mut hdr = [0u8; 3];
                if let Err(e) = stream.read_exact(&mut hdr) {
                    break Err(format!("FB update header error: {e}"));
                }
                let num_rects = u16::from_be_bytes([hdr[1], hdr[2]]);
                let mut dirty = false;
                let mut resized = false;

                for _ in 0..num_rects {
                    let mut rhdr = [0u8; 12];
                    if let Err(e) = stream.read_exact(&mut rhdr) {
                        stop_writer.store(true, Ordering::Relaxed);
                        return Err(format!("rect header error: {e}"));
                    }
                    let rx = u16::from_be_bytes([rhdr[0], rhdr[1]]);
                    let ry = u16::from_be_bytes([rhdr[2], rhdr[3]]);
                    let rw = u16::from_be_bytes([rhdr[4], rhdr[5]]);
                    let rh = u16::from_be_bytes([rhdr[6], rhdr[7]]);
                    let enc = i32::from_be_bytes([rhdr[8], rhdr[9], rhdr[10], rhdr[11]]);

                    match enc {
                        ENCODING_RAW => {
                            let need = (rw as usize) * (rh as usize) * 4;
                            raw_scratch.resize(need, 0);
                            if let Err(e) = stream.read_exact(&mut raw_scratch) {
                                stop_writer.store(true, Ordering::Relaxed);
                                return Err(format!("raw rect payload error: {e}"));
                            }
                            if let Ok(mut st) = live_display.state.lock() {
                                let _ = st.fb.apply_raw_rect(rx, ry, rw, rh, &raw_scratch);
                                if let Some(dr) =
                                    DirtyRect::clamped(rx, ry, rw, rh, st.fb.width, st.fb.height)
                                {
                                    st.dirty_rects.push(dr);
                                }
                            }
                            dirty = true;
                        }
                        ENCODING_COPYRECT => {
                            let mut src = [0u8; 4];
                            if let Err(e) = stream.read_exact(&mut src) {
                                stop_writer.store(true, Ordering::Relaxed);
                                return Err(format!("copyrect payload error: {e}"));
                            }
                            let sx = u16::from_be_bytes([src[0], src[1]]);
                            let sy = u16::from_be_bytes([src[2], src[3]]);
                            if let Ok(mut st) = live_display.state.lock() {
                                st.fb.apply_copy_rect(rx, ry, rw, rh, sx, sy);
                                if let Some(dr) =
                                    DirtyRect::clamped(rx, ry, rw, rh, st.fb.width, st.fb.height)
                                {
                                    st.dirty_rects.push(dr);
                                }
                            }
                            dirty = true;
                        }
                        ENCODING_DESKTOP_SIZE => {
                            let new_w = rw.max(1);
                            let new_h = rh.max(1);
                            if new_w != cur_w || new_h != cur_h {
                                cur_w = new_w;
                                cur_h = new_h;
                                if let Ok(mut st) = live_display.state.lock() {
                                    st.fb.resize(cur_w, cur_h);
                                    st.dirty_rects.clear();
                                    st.full_frame = true;
                                }
                                resized = true;
                                let _ = event_tx.send(Event::DisplayResized {
                                    vm_id: vm_id.to_string(),
                                    width: cur_w,
                                    height: cur_h,
                                });
                            }
                        }
                        ENCODING_EXTENDED_DESKTOP_SIZE => {
                            let mut ext_hdr = [0u8; 4];
                            let _ = stream.read_exact(&mut ext_hdr);
                            let n_screens = ext_hdr[0] as usize;
                            let mut skip = vec![0u8; n_screens * 16];
                            let _ = stream.read_exact(&mut skip);
                            let new_w = rw.max(1);
                            let new_h = rh.max(1);
                            if new_w != cur_w || new_h != cur_h {
                                cur_w = new_w;
                                cur_h = new_h;
                                if let Ok(mut st) = live_display.state.lock() {
                                    st.fb.resize(cur_w, cur_h);
                                    st.dirty_rects.clear();
                                    st.full_frame = true;
                                }
                                resized = true;
                                let _ = event_tx.send(Event::DisplayResized {
                                    vm_id: vm_id.to_string(),
                                    width: cur_w,
                                    height: cur_h,
                                });
                            }
                        }
                        ENCODING_QEMU_EXTENDED_KEY_EVENT => {
                            supports_ext_key.store(true, Ordering::Relaxed);
                        }
                        other => {
                            stop_writer.store(true, Ordering::Relaxed);
                            return Err(format!("unsupported RFB encoding {other}"));
                        }
                    }
                }

                if dirty {
                    if let Ok(mut st) = live_display.state.lock() {
                        st.generation = st.generation.wrapping_add(1);
                        if resized {
                            st.full_frame = true;
                        }
                    }
                    // Notify UI only on transition false -> true (coalesces burst frames automatically!)
                    if !live_display.dirty.swap(true, Ordering::AcqRel) {
                        on_frame();
                    }
                }

                // Request next update
                let req = encode_framebuffer_update_request(!resized, 0, 0, cur_w, cur_h);
                if let Err(e) = stream.write_all(&req) {
                    break Err(format!("FB update request write failed: {e}"));
                }
            }
            1 => {
                // SetColourMapEntries (skip)
                let mut hdr = [0u8; 5];
                let _ = stream.read_exact(&mut hdr);
                let count = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
                let mut skip = vec![0u8; count * 6];
                let _ = stream.read_exact(&mut skip);
            }
            2 => {
                // Bell (ignore)
            }
            3 => {
                // ServerCutText (skip)
                let mut hdr = [0u8; 7];
                let _ = stream.read_exact(&mut hdr);
                let len = u32::from_be_bytes([hdr[3], hdr[4], hdr[5], hdr[6]]) as usize;
                let mut skip = vec![0u8; len];
                let _ = stream.read_exact(&mut skip);
            }
            other => {
                break Err(format!("unknown RFB server message {other}"));
            }
        }
    };

    stop_writer.store(true, Ordering::Relaxed);
    result
}
