use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use strudel_core::guest_tools::{
    build_tools_fat_image, clipboard_cksum, render_apply_script, GuestOptimizations,
};
use strudel_core::state::Event;

struct BridgeState {
    opts: GuestOptimizations,
    revision: u64,
    host_clipboard: String,
    host_clip_hash: String,
    agent_announced: bool,
}

/// Per-VM loopback HTTP server forwarded inside macOS at `http://10.0.2.100:7878` via QEMU
/// `-netdev user,guestfwd=...`. Never binds to external interfaces.
pub struct GuestBridgeHandle {
    port: u16,
    state: Arc<Mutex<BridgeState>>,
    stop: Arc<AtomicBool>,
}

impl GuestBridgeHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn update_optimizations(&self, opts: GuestOptimizations) {
        if let Ok(mut st) = self.state.lock() {
            if st.opts != opts {
                st.opts = opts;
                st.revision = st.revision.wrapping_add(1);
            }
        }
    }

    pub fn set_host_clipboard(&self, text: String) {
        if text.is_empty() || text.len() > 256 * 1024 {
            return;
        }
        let hash = clipboard_cksum(&text);
        if let Ok(mut st) = self.state.lock() {
            if st.host_clip_hash != hash {
                st.host_clip_hash = hash;
                st.host_clipboard = text;
            }
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Writes `StrudelTools.img` atomically so any currently running QEMU keeps its open fd cleanly
/// while new boots mount the updated FAT16 `STRUDEL` USB drive.
pub fn write_tools_image(dst: &Path, opts: &GuestOptimizations) -> Result<(), String> {
    let bytes = build_tools_fat_image(opts)?;
    let tmp = dst.with_extension("img.tmp");
    fs::write(&tmp, &bytes)
        .map_err(|e| format!("failed to write temp {}: {e}", tmp.display()))?;
    fs::rename(&tmp, dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("failed to replace {}: {e}", dst.display())
    })?;
    Ok(())
}

pub fn start_guest_bridge(
    vm_id: String,
    initial_opts: GuestOptimizations,
    event_tx: Sender<Event>,
) -> Option<GuestBridgeHandle> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    let _ = listener.set_nonblocking(true);

    let state = Arc::new(Mutex::new(BridgeState {
        opts: initial_opts,
        revision: 1,
        host_clipboard: String::new(),
        host_clip_hash: String::new(),
        agent_announced: false,
    }));
    let stop = Arc::new(AtomicBool::new(false));

    let state_bg = Arc::clone(&state);
    let stop_bg = Arc::clone(&stop);

    thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    handle_http_request(&mut stream, &vm_id, &state_bg, &event_tx);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    });

    Some(GuestBridgeHandle { port, state, stop })
}

fn handle_http_request(
    stream: &mut TcpStream,
    vm_id: &str,
    state: &Arc<Mutex<BridgeState>>,
    event_tx: &Sender<Event>,
) {
    let mut buf = vec![0u8; 4096];
    let mut raw = Vec::new();
    let header_end = loop {
        match stream.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
                if raw.len() > 16 * 1024 {
                    return;
                }
            }
            Err(_) => return,
        }
    };

    let header_str = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = header_str.lines();
    let Some(req_line) = lines.next() else {
        return;
    };
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");

    let mut content_len: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0).min(256 * 1024);
            }
        }
    }

    let mut body = raw[header_end..].to_vec();
    while body.len() < content_len {
        let need = (content_len - body.len()).min(buf.len());
        match stream.read(&mut buf[..need]) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    body.truncate(content_len);

    // Announce agent connection on first request
    let announce = {
        if let Ok(mut st) = state.lock() {
            if !st.agent_announced {
                st.agent_announced = true;
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if announce {
        let _ = event_tx.send(Event::GuestAgentConnected {
            vm_id: vm_id.to_string(),
        });
    }

    match (method, path) {
        ("GET", "/state") => {
            let json = if let Ok(st) = state.lock() {
                format!(
                    r#"{{"revision":{},"clipboard_sync":{},"host_clip_hash":"{}"}}"#,
                    st.revision, st.opts.clipboard_sync, st.host_clip_hash
                )
            } else {
                r#"{"revision":0,"clipboard_sync":false,"host_clip_hash":""}"#.into()
            };
            write_http_response(stream, "200 OK", "application/json", json.as_bytes());
        }
        ("GET", "/apply.sh") => {
            let script = if let Ok(st) = state.lock() {
                render_apply_script(&st.opts)
            } else {
                "#!/bin/sh\n".into()
            };
            write_http_response(stream, "200 OK", "text/plain; charset=utf-8", script.as_bytes());
        }
        ("GET", "/clipboard") => {
            let text = if let Ok(st) = state.lock() {
                st.host_clipboard.clone()
            } else {
                String::new()
            };
            write_http_response(stream, "200 OK", "text/plain; charset=utf-8", text.as_bytes());
        }
        ("POST", "/clipboard") => {
            if let Ok(text) = String::from_utf8(body) {
                if !text.is_empty() {
                    let hash = clipboard_cksum(&text);
                    let emit = if let Ok(mut st) = state.lock() {
                        if st.opts.clipboard_sync && st.host_clip_hash != hash {
                            st.host_clip_hash = hash;
                            st.host_clipboard = text.clone();
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if emit {
                        let _ = event_tx.send(Event::GuestClipboardChanged {
                            vm_id: vm_id.to_string(),
                            text,
                        });
                    }
                }
            }
            write_http_response(stream, "200 OK", "text/plain", b"ok");
        }
        _ => {
            write_http_response(stream, "404 Not Found", "text/plain", b"not found");
        }
    }
}

fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
}
