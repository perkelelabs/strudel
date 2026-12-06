use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;
use strudel_core::qemu::{parse_qmp_line, QmpCommand, QmpMessage};
use strudel_core::state::Event;

#[derive(Clone)]
pub struct QmpHandle {
    tx: Sender<QmpCommand>,
}

impl QmpHandle {
    pub fn send(&self, cmd: QmpCommand) {
        let _ = self.tx.send(cmd);
    }
}

pub fn connect_qmp(
    vm_id: String,
    sock_path: PathBuf,
    event_tx: Sender<Event>,
) -> QmpHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel::<QmpCommand>();

    thread::spawn(move || {
        // Wait for QEMU to create QMP socket (up to 15 seconds)
        let stream = match wait_connect(&sock_path, 150) {
            Some(s) => s,
            None => return,
        };

        let Ok(mut writer) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(stream);

        // Read QMP greeting and enter command mode
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            return;
        }
        if writer
            .write_all(QmpCommand::Capabilities.to_json_line().as_bytes())
            .is_err()
        {
            return;
        }
        line.clear();
        let _ = reader.read_line(&mut line);

        // Spawn writer thread for outbound commands
        thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                if writer.write_all(cmd.to_json_line().as_bytes()).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
        });

        // Read QMP events
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Ok(QmpMessage::Event { name }) = parse_qmp_line(line.trim()) {
                        match name.as_str() {
                            "STOP" => {
                                let _ = event_tx.send(Event::QemuPaused {
                                    vm_id: vm_id.clone(),
                                });
                            }
                            "RESUME" => {
                                let _ = event_tx.send(Event::QemuRunning {
                                    vm_id: vm_id.clone(),
                                });
                            }
                            "RESET" => {
                                eprintln!("[strudel:qmp] Guest RESET event for {vm_id}");
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    });

    QmpHandle { tx: cmd_tx }
}

fn wait_connect(path: &Path, attempts: usize) -> Option<UnixStream> {
    for _ in 0..attempts {
        if let Ok(stream) = UnixStream::connect(path) {
            return Some(stream);
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}
