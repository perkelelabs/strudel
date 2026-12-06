/// Pure-Rust `usbredir 0.15` protocol codec and virtual USB 2.0 device engines:
///   1. `VirtualUvcCamera`: UVC 1.1 MJPEG 640x480 Bulk Webcam
///   2. `VirtualUacMicrophone`: UAC 1.0 48 kHz 16-bit Mono Isochronous Microphone
///
/// Wire formats match `/usr/include/usbredirproto.h` from usbredir 0.15.0 byte-for-byte.

pub const USB_REDIR_TYPE_HELLO: u32 = 0;
pub const USB_REDIR_TYPE_DEVICE_CONNECT: u32 = 1;
pub const USB_REDIR_TYPE_DEVICE_DISCONNECT: u32 = 2;
pub const USB_REDIR_TYPE_RESET: u32 = 3;
pub const USB_REDIR_TYPE_INTERFACE_INFO: u32 = 4;
pub const USB_REDIR_TYPE_EP_INFO: u32 = 5;
pub const USB_REDIR_TYPE_SET_CONFIGURATION: u32 = 6;
pub const USB_REDIR_TYPE_GET_CONFIGURATION: u32 = 7;
pub const USB_REDIR_TYPE_CONFIGURATION_STATUS: u32 = 8;
pub const USB_REDIR_TYPE_SET_ALT_SETTING: u32 = 9;
pub const USB_REDIR_TYPE_GET_ALT_SETTING: u32 = 10;
pub const USB_REDIR_TYPE_ALT_SETTING_STATUS: u32 = 11;
pub const USB_REDIR_TYPE_START_ISO_STREAM: u32 = 12;
pub const USB_REDIR_TYPE_STOP_ISO_STREAM: u32 = 13;
pub const USB_REDIR_TYPE_ISO_STREAM_STATUS: u32 = 14;
pub const USB_REDIR_TYPE_CANCEL_DATA_PACKET: u32 = 21;
pub const USB_REDIR_TYPE_DEVICE_DISCONNECT_ACK: u32 = 24;
pub const USB_REDIR_TYPE_CONTROL_PACKET: u32 = 100;
pub const USB_REDIR_TYPE_BULK_PACKET: u32 = 101;
pub const USB_REDIR_TYPE_ISO_PACKET: u32 = 102;

// Exact enum values from usbredirproto.h
pub const USB_REDIR_STATUS_SUCCESS: u8 = 0;
pub const USB_REDIR_STATUS_CANCELLED: u8 = 1;
pub const USB_REDIR_STATUS_INVAL: u8 = 2;
pub const USB_REDIR_STATUS_IOERROR: u8 = 3;
pub const USB_REDIR_STATUS_STALL: u8 = 4;

pub const USB_REDIR_SPEED_FULL: u8 = 1;
pub const USB_REDIR_SPEED_HIGH: u8 = 2;

// Exact capability bit positions from usbredirproto.h
pub const CAP_BULK_STREAMS: u32 = 1 << 0;
pub const CAP_CONNECT_DEVICE_VERSION: u32 = 1 << 1;
pub const CAP_DEVICE_DISCONNECT_ACK: u32 = 1 << 3;
pub const CAP_EP_INFO_MAX_PACKET_SIZE: u32 = 1 << 4;
pub const CAP_64BITS_IDS: u32 = 1 << 5;
pub const CAP_32BITS_BULK_LENGTH: u32 = 1 << 6;

pub const DEFAULT_CAPS: u32 = CAP_BULK_STREAMS
    | CAP_CONNECT_DEVICE_VERSION
    | CAP_DEVICE_DISCONNECT_ACK
    | CAP_EP_INFO_MAX_PACKET_SIZE
    | CAP_64BITS_IDS
    | CAP_32BITS_BULK_LENGTH;

/// Initial 12-byte `usb_redir_header_32bit_id` used ONLY for the initial Hello exchange before
/// both peers confirm `CAP_64BITS_IDS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader32 {
    pub pkt_type: u32,
    pub length: u32,
    pub id: u32,
}

impl PacketHeader32 {
    pub const SIZE: usize = 12;

    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[0..4].copy_from_slice(&self.pkt_type.to_le_bytes());
        out[4..8].copy_from_slice(&self.length.to_le_bytes());
        out[8..12].copy_from_slice(&self.id.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8; Self::SIZE]) -> Self {
        Self {
            pkt_type: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            length: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            id: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        }
    }
}

/// Standard 16-byte `usb_redir_header` used for all packets once `CAP_64BITS_IDS` is negotiated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    pub pkt_type: u32,
    pub length: u32,
    pub id: u64,
}

impl PacketHeader {
    pub const SIZE: usize = 16;

    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[0..4].copy_from_slice(&self.pkt_type.to_le_bytes());
        out[4..8].copy_from_slice(&self.length.to_le_bytes());
        out[8..16].copy_from_slice(&self.id.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8; Self::SIZE]) -> Self {
        Self {
            pkt_type: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            length: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            id: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
        }
    }
}

/// Frames a packet using either 16-byte (`use_64bit_ids = true`) or 12-byte headers.
pub fn frame_packet(pkt_type: u32, id: u64, payload: &[u8], use_64bit_ids: bool) -> Vec<u8> {
    if use_64bit_ids {
        let hdr = PacketHeader {
            pkt_type,
            length: payload.len() as u32,
            id,
        };
        let mut out = Vec::with_capacity(PacketHeader::SIZE + payload.len());
        out.extend_from_slice(&hdr.encode());
        out.extend_from_slice(payload);
        out
    } else {
        let hdr = PacketHeader32 {
            pkt_type,
            length: payload.len() as u32,
            id: id as u32,
        };
        let mut out = Vec::with_capacity(PacketHeader32::SIZE + payload.len());
        out.extend_from_slice(&hdr.encode());
        out.extend_from_slice(payload);
        out
    }
}

/// Builds the initial `usb_redir_hello` packet (always uses 12-byte 32-bit-id header per spec).
pub fn encode_hello(version: &str) -> Vec<u8> {
    let mut payload = vec![0u8; 68];
    let bytes = version.as_bytes();
    let n = bytes.len().min(63);
    payload[..n].copy_from_slice(&bytes[..n]);
    payload[64..68].copy_from_slice(&DEFAULT_CAPS.to_le_bytes());
    frame_packet(USB_REDIR_TYPE_HELLO, 0, &payload, false)
}

/// Parses peer's `usb_redir_hello_header` payload and returns `(version_string, capabilities_word0)`.
pub fn parse_hello_payload(payload: &[u8]) -> Result<(String, u32), String> {
    if payload.len() < 64 {
        return Err(format!("hello payload too short: {} bytes", payload.len()));
    }
    let nul = payload[..64].iter().position(|&b| b == 0).unwrap_or(64);
    let version = String::from_utf8_lossy(&payload[..nul]).to_string();
    let caps = if payload.len() >= 68 {
        u32::from_le_bytes([payload[64], payload[65], payload[66], payload[67]])
    } else {
        0
    };
    Ok((version, caps))
}

pub fn encode_usb_string_descriptor(text: &str) -> Vec<u8> {
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let len = 2 + utf16.len() * 2;
    let mut out = Vec::with_capacity(len);
    out.push(len as u8);
    out.push(0x03);
    for unit in utf16 {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

// ============================================================================
// Virtual Device 1: UVC 1.1 Bulk MJPEG 640x480 Webcam
// ============================================================================

pub fn encode_uvc_device_connect(use_64bit_ids: bool) -> Vec<u8> {
    let mut payload = [0u8; 10];
    payload[0] = USB_REDIR_SPEED_HIGH;
    payload[1] = 0xef; // Miscellaneous Device Class (IAD)
    payload[2] = 0x02; // Common Class
    payload[3] = 0x01; // Interface Association Descriptor
    payload[4..6].copy_from_slice(&0x1d6bu16.to_le_bytes());
    payload[6..8].copy_from_slice(&0x0102u16.to_le_bytes());
    payload[8..10].copy_from_slice(&0x0100u16.to_le_bytes());
    frame_packet(USB_REDIR_TYPE_DEVICE_CONNECT, 0, &payload, use_64bit_ids)
}

pub fn encode_uvc_interface_info(use_64bit_ids: bool) -> Vec<u8> {
    let mut payload = vec![0u8; 132];
    payload[0..4].copy_from_slice(&2u32.to_le_bytes());
    // Interface 0: Video Control (0x0e, 0x01, 0x00)
    payload[4] = 0;
    payload[36] = 0x0e;
    payload[68] = 0x01;
    payload[100] = 0x00;
    // Interface 1: Video Streaming (0x0e, 0x02, 0x00)
    payload[5] = 1;
    payload[37] = 0x0e;
    payload[69] = 0x02;
    payload[101] = 0x00;
    frame_packet(USB_REDIR_TYPE_INTERFACE_INFO, 0, &payload, use_64bit_ids)
}

pub fn encode_uvc_ep_info(use_64bit_ids: bool) -> Vec<u8> {
    let mut payload = vec![0u8; 288];
    let ep1_in = 16 + 1;
    for t in &mut payload[0..32] {
        *t = 255;
    }
    payload[0] = 0; // EP0 OUT = control
    payload[16] = 0; // EP0 IN = control
    payload[96..98].copy_from_slice(&64u16.to_le_bytes());
    payload[96 + 16 * 2..96 + 16 * 2 + 2].copy_from_slice(&64u16.to_le_bytes());
    payload[ep1_in] = 2; // EP1 IN = bulk
    payload[64 + ep1_in] = 1; // interface 1
    let mps_off = 96 + ep1_in * 2;
    payload[mps_off..mps_off + 2].copy_from_slice(&512u16.to_le_bytes());
    frame_packet(USB_REDIR_TYPE_EP_INFO, 0, &payload, use_64bit_ids)
}

pub fn uvc_device_descriptor() -> [u8; 18] {
    [
        18, 0x01, 0x00, 0x02, // USB 2.00
        0xef, 0x02, 0x01, // IAD
        64, // bMaxPacketSize0
        0x6b, 0x1d, // idVendor
        0x02, 0x01, // idProduct
        0x00, 0x01, // bcdDevice 1.00
        1, 2, 3, 1,
    ]
}

pub fn uvc_config_descriptor() -> Vec<u8> {
    let mut d = Vec::new();
    // Configuration Descriptor (9)
    d.extend_from_slice(&[9, 0x02, 0, 0, 2, 1, 0, 0x80, 250]);
    // Interface Association Descriptor (8)
    d.extend_from_slice(&[8, 0x0b, 0, 2, 0x0e, 0x03, 0x00, 2]);
    // Interface 0: VideoControl (9)
    d.extend_from_slice(&[9, 0x04, 0, 0, 0, 0x0e, 0x01, 0x00, 2]);
    // Class-specific VC Header (13, total VC = 13 + 18 + 11 + 9 = 51)
    d.extend_from_slice(&[
        13, 0x24, 0x01, 0x10, 0x01, 51, 0, 0x00, 0x6c, 0xdc, 0x02, 1, 1,
    ]);
    // Input Terminal Camera ID=1 (18)
    d.extend_from_slice(&[
        18, 0x24, 0x02, 1, 0x01, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0,
    ]);
    // Processing Unit ID=2 (11 bytes for UVC 1.1, bSourceID=1, bControlSize=2, bmControls=0)
    d.extend_from_slice(&[11, 0x24, 0x05, 2, 1, 0, 0, 2, 0, 0, 0]);
    // Output Terminal Streaming ID=3 (9 bytes, bSourceID=2)
    d.extend_from_slice(&[9, 0x24, 0x03, 3, 0x01, 0x01, 0, 2, 0]);
    // Interface 1: VideoStreaming Alt 0 Bulk EP 0x81 (9)
    d.extend_from_slice(&[9, 0x04, 1, 0, 1, 0x0e, 0x02, 0x00, 0]);
    // Class-specific VS Input Header (14, total VS = 14 + 11 + 30 + 6 = 61, bTerminalLink=3)
    d.extend_from_slice(&[14, 0x24, 0x01, 1, 61, 0, 0x81, 0x00, 3, 0, 0, 0, 1, 0]);
    // VS Format MJPEG (11)
    d.extend_from_slice(&[11, 0x24, 0x06, 1, 1, 0x01, 1, 0, 0, 0, 0]);
    // VS Frame MJPEG 1280x720 @ 30fps (30) - native 16:9 HD avoids IPU7/libcamera 480p banding
    let w: u16 = 1280;
    let h: u16 = 720;
    let min_bitrate: u32 = 1280 * 720 * 16 * 15;
    let max_bitrate: u32 = 1280 * 720 * 16 * 30;
    let max_frame_buf: u32 = 1280 * 720 * 2;
    let interval_30fps: u32 = 333_333;
    d.extend_from_slice(&[30, 0x24, 0x07, 1, 0x00]);
    d.extend_from_slice(&w.to_le_bytes());
    d.extend_from_slice(&h.to_le_bytes());
    d.extend_from_slice(&min_bitrate.to_le_bytes());
    d.extend_from_slice(&max_bitrate.to_le_bytes());
    d.extend_from_slice(&max_frame_buf.to_le_bytes());
    d.extend_from_slice(&interval_30fps.to_le_bytes());
    d.push(1);
    d.extend_from_slice(&interval_30fps.to_le_bytes());
    // VS Color Matching Descriptor (6)
    d.extend_from_slice(&[6, 0x24, 0x0d, 1, 1, 4]);
    // Bulk IN Endpoint EP 0x81 (7)
    d.extend_from_slice(&[7, 0x05, 0x81, 0x02, 0x00, 0x02, 0x00]);

    let total_len = d.len() as u16;
    d[2..4].copy_from_slice(&total_len.to_le_bytes());
    d
}

#[derive(Debug, Clone)]
pub struct VirtualUvcCamera {
    pub configuration: u8,
    pub alt_setting: u8,
    pub probe_commit: [u8; 34],
    pub frame_id_bit: u8,
    /// Monotonic 48 MHz presentation timestamp counter for UVC 1.1 PTS/SCR payload headers.
    pub pts_ticks: u32,
    /// Monotonic 1 ms SOF frame counter (11-bit) for UVC 1.1 SCR payload headers.
    pub sof_counter: u16,
}

impl Default for VirtualUvcCamera {
    fn default() -> Self {
        let mut cam = Self {
            configuration: 0,
            alt_setting: 0,
            probe_commit: [0u8; 34],
            frame_id_bit: 0,
            pts_ticks: 48_000,
            sof_counter: 1,
        };
        cam.enforce_probe_limits();
        cam
    }
}

impl VirtualUvcCamera {
    /// Ensures device-owned UVC 1.1 probe/commit fields always advertise valid frame & payload
    /// limits even when the host sends zeroed fields during VS_PROBE_CONTROL SET_CUR.
    fn enforce_probe_limits(&mut self) {
        self.probe_commit[2] = 1; // bFormatIndex = 1 (MJPEG)
        self.probe_commit[3] = 1; // bFrameIndex = 1 (1280x720 HD)
        self.probe_commit[4..8].copy_from_slice(&333_333u32.to_le_bytes()); // 30 fps
        self.probe_commit[18..22].copy_from_slice(&(1280u32 * 720 * 2).to_le_bytes()); // dwMaxVideoFrameSize
        self.probe_commit[22..26].copy_from_slice(&3072u32.to_le_bytes()); // dwMaxPayloadTransferSize (< 4 KiB single xHCI TRB)
        self.probe_commit[26..30].copy_from_slice(&48_000_000u32.to_le_bytes()); // dwClockFrequency
    }
    pub fn handle_control(
        &mut self,
        request_type: u8,
        request: u8,
        value: u16,
        _index: u16,
        length: u16,
        out_data: &[u8],
    ) -> (u8, Vec<u8>) {
        let is_standard = (request_type & 0x60) == 0x00;
        let is_class = (request_type & 0x60) == 0x20;
        let is_in = (request_type & 0x80) != 0;

        if is_standard && is_in && request == 0x06 {
            let desc_type = (value >> 8) as u8;
            let desc_idx = (value & 0xff) as u8;
            let mut data = match desc_type {
                0x01 => uvc_device_descriptor().to_vec(),
                0x02 => uvc_config_descriptor(),
                0x03 => match desc_idx {
                    0 => vec![4, 0x03, 0x09, 0x04],
                    1 => encode_usb_string_descriptor("Strudel"),
                    2 => encode_usb_string_descriptor("Strudel Virtual Camera"),
                    3 => encode_usb_string_descriptor("STRUDEL-UVC-001"),
                    _ => return (USB_REDIR_STATUS_STALL, Vec::new()),
                },
                _ => return (USB_REDIR_STATUS_STALL, Vec::new()),
            };
            data.truncate(length as usize);
            return (USB_REDIR_STATUS_SUCCESS, data);
        }

        if is_standard && is_in && request == 0x00 {
            // GET_STATUS
            return (USB_REDIR_STATUS_SUCCESS, vec![0x00, 0x00]);
        }

        if is_standard && !is_in && request == 0x01 && value == 0 {
            // CLEAR_FEATURE(ENDPOINT_HALT)
            return (USB_REDIR_STATUS_SUCCESS, Vec::new());
        }

        if is_class {
            match request {
                0x01 => {
                    let n = out_data.len().min(self.probe_commit.len());
                    self.probe_commit[..n].copy_from_slice(&out_data[..n]);
                    self.enforce_probe_limits();
                    return (USB_REDIR_STATUS_SUCCESS, Vec::new());
                }
                0x81 | 0x82 | 0x83 | 0x87 => {
                    let mut data = self.probe_commit.to_vec();
                    data.truncate(length as usize);
                    return (USB_REDIR_STATUS_SUCCESS, data);
                }
                0x85 => return (USB_REDIR_STATUS_SUCCESS, 34u16.to_le_bytes().to_vec()),
                0x86 => return (USB_REDIR_STATUS_SUCCESS, vec![0x03]),
                _ => {}
            }
        }

        (USB_REDIR_STATUS_STALL, Vec::new())
    }

    pub fn packetize_mjpeg_frame(&mut self, jpeg: &[u8], max_payload: usize) -> Vec<Vec<u8>> {
        // UVC 1.1 12-byte payload header: [bHeaderLength=12, bmHeaderInfo, PTS(4), SCR_STC(4), SCR_SOF(2)]
        const HDR_LEN: usize = 12;
        // Keep every bulk payload strictly < 512-byte multiple (e.g. 3060 <= 3072, 3060 % 512 = 500)
        // so every payload ends with a genuine USB 2.0 short packet as required by UVC Bulk mode.
        let mut target_pkt = max_payload.clamp(64, 3072);
        if target_pkt % 512 == 0 {
            target_pkt = target_pkt.saturating_sub(12);
        }
        let chunk_cap = target_pkt.saturating_sub(HDR_LEN).max(64);
        let fid = self.frame_id_bit & 0x01;
        self.frame_id_bit ^= 1;

        // Advance 48 MHz clock (~33.3 ms / 30 fps = 1,600,000 ticks) and 1 ms SOF counter
        self.pts_ticks = self.pts_ticks.wrapping_add(1_600_000);
        self.sof_counter = self.sof_counter.wrapping_add(33) & 0x07ff;
        let pts = self.pts_ticks.to_le_bytes();
        let sof = self.sof_counter.to_le_bytes();

        if jpeg.is_empty() {
            let mut pkt = Vec::with_capacity(HDR_LEN);
            pkt.push(HDR_LEN as u8);
            pkt.push(0x80 | 0x04 | 0x08 | 0x02 | fid);
            pkt.extend_from_slice(&pts);
            pkt.extend_from_slice(&pts);
            pkt.extend_from_slice(&sof);
            return vec![pkt];
        }

        let chunks: Vec<&[u8]> = jpeg.chunks(chunk_cap).collect();
        let last_idx = chunks.len() - 1;
        let mut packets = Vec::with_capacity(chunks.len());
        for (i, chunk) in chunks.into_iter().enumerate() {
            let mut flags = 0x80 | 0x04 | 0x08 | fid; // EOH | PTS | SCR | FID
            if i == last_idx {
                flags |= 0x02; // EOF
            }
            let stc = self
                .pts_ticks
                .wrapping_add((i as u32) * 4_800)
                .to_le_bytes();
            let mut pkt = Vec::with_capacity(HDR_LEN + chunk.len());
            pkt.push(HDR_LEN as u8);
            pkt.push(flags);
            pkt.extend_from_slice(&pts);
            pkt.extend_from_slice(&stc);
            pkt.extend_from_slice(&sof);
            pkt.extend_from_slice(chunk);
            // If final packet accidentally lands on an exact 512-byte boundary, split last byte
            // into a trailing EOF packet so USB short-packet termination is guaranteed.
            if pkt.len() % 512 == 0 {
                let tail = pkt.pop().unwrap();
                pkt[1] &= !0x02; // clear EOF from non-final packet
                packets.push(pkt);
                let mut eof_pkt = Vec::with_capacity(HDR_LEN + 1);
                eof_pkt.push(HDR_LEN as u8);
                eof_pkt.push(flags | 0x02);
                eof_pkt.extend_from_slice(&pts);
                eof_pkt.extend_from_slice(&stc);
                eof_pkt.extend_from_slice(&sof);
                eof_pkt.push(tail);
                packets.push(eof_pkt);
            } else {
                packets.push(pkt);
            }
        }
        packets
    }
}

// ============================================================================
// Virtual Device 2: UAC 1.0 Full-Speed 48 kHz 16-bit Mono USB Microphone
// Supported natively by macOS AppleUSBAudio, Windows, and Linux with zero drivers.
// ============================================================================

/// 48 kHz * 1 channel * 2 bytes/sample = 96 bytes per 1ms Full-Speed USB isochronous frame.
pub const UAC_MIC_PACKET_BYTES: usize = 96;

pub fn encode_uac_mic_device_connect(use_64bit_ids: bool) -> Vec<u8> {
    let mut payload = [0u8; 10];
    payload[0] = USB_REDIR_SPEED_HIGH; // High-Speed USB 2.0 (bInterval=4 => 1ms ISO frames on EHCI)
    payload[1] = 0x00; // Class defined at interface level
    payload[2] = 0x00;
    payload[3] = 0x00;
    payload[4..6].copy_from_slice(&0x1d6bu16.to_le_bytes());
    payload[6..8].copy_from_slice(&0x0103u16.to_le_bytes()); // Product: Strudel UAC Mic
    payload[8..10].copy_from_slice(&0x0100u16.to_le_bytes());
    frame_packet(USB_REDIR_TYPE_DEVICE_CONNECT, 0, &payload, use_64bit_ids)
}

pub fn encode_uac_mic_interface_info(use_64bit_ids: bool) -> Vec<u8> {
    let mut payload = vec![0u8; 132];
    payload[0..4].copy_from_slice(&2u32.to_le_bytes());
    // Interface 0: Audio Control (0x01, 0x01, 0x00)
    payload[4] = 0;
    payload[36] = 0x01;
    payload[68] = 0x01;
    payload[100] = 0x00;
    // Interface 1: Audio Streaming (0x01, 0x02, 0x00)
    payload[5] = 1;
    payload[37] = 0x01;
    payload[69] = 0x02;
    payload[101] = 0x00;
    frame_packet(USB_REDIR_TYPE_INTERFACE_INFO, 0, &payload, use_64bit_ids)
}

pub fn encode_uac_mic_ep_info(use_64bit_ids: bool) -> Vec<u8> {
    let mut payload = vec![0u8; 288];
    let ep1_in = 16 + 1;
    for t in &mut payload[0..32] {
        *t = 255;
    }
    payload[0] = 0; // EP0 OUT = control
    payload[16] = 0; // EP0 IN = control
    payload[96..98].copy_from_slice(&64u16.to_le_bytes());
    payload[96 + 16 * 2..96 + 16 * 2 + 2].copy_from_slice(&64u16.to_le_bytes());
    payload[ep1_in] = 1; // EP1 IN = isochronous
    payload[32 + ep1_in] = 8; // High-Speed interval in microframes: 2^(4-1) = 8 uframes = 1ms
    payload[64 + ep1_in] = 1; // interface 1 (AudioStreaming)
    let mps_off = 96 + ep1_in * 2;
    payload[mps_off..mps_off + 2].copy_from_slice(&(UAC_MIC_PACKET_BYTES as u16).to_le_bytes());
    frame_packet(USB_REDIR_TYPE_EP_INFO, 0, &payload, use_64bit_ids)
}

pub fn uac_mic_device_descriptor() -> [u8; 18] {
    [
        18, 0x01, 0x00, 0x02, // USB 2.00
        0x00, 0x00, 0x00, // Interface-defined class
        64, // bMaxPacketSize0
        0x6b, 0x1d, // idVendor
        0x03, 0x01, // idProduct
        0x00, 0x01, // bcdDevice 1.00
        1, 2, 3, 1,
    ]
}

/// Complete UAC 1.0 Configuration Descriptor for a 48 kHz 16-bit Mono Microphone.
pub fn uac_mic_config_descriptor() -> Vec<u8> {
    let mut d = Vec::new();
    // Configuration Descriptor (9 bytes, wTotalLength patched below)
    d.extend_from_slice(&[9, 0x02, 0, 0, 2, 1, 0, 0x80, 50]);

    // Interface 0: AudioControl (9 bytes)
    d.extend_from_slice(&[9, 0x04, 0, 0, 0, 0x01, 0x01, 0x00, 2]);

    // Class-specific AC Header (9 bytes, total AC class-specific = 9 + 12 + 9 + 9 = 39 bytes)
    d.extend_from_slice(&[
        9, 0x24, 0x01, // CS_INTERFACE, HEADER
        0x00, 0x01, // bcdADC 1.00
        39, 0, // wTotalLength = 39
        1, // bInCollection = 1
        1, // baInterfaceNr(1) = 1
    ]);

    // Input Terminal: Microphone ID=1 (12 bytes)
    d.extend_from_slice(&[
        12, 0x24, 0x02, // CS_INTERFACE, INPUT_TERMINAL
        1, // bTerminalID = 1
        0x01, 0x02, // wTerminalType = Microphone (0x0201)
        0, // bAssocTerminal
        1, // bNrChannels = 1 (Mono)
        0x00, 0x00, // wChannelConfig
        0, // iChannelNames
        0, // iTerminal
    ]);

    // Feature Unit ID=2 (9 bytes: 1 master channel + 1 logical channel, bControlSize=1)
    d.extend_from_slice(&[
        9, 0x24, 0x06, // CS_INTERFACE, FEATURE_UNIT
        2, // bUnitID = 2
        1, // bSourceID = Input Terminal 1
        1, // bControlSize = 1
        0x03, // bmaControls(0) = Mute + Volume
        0x00, // bmaControls(1)
        0, // iFeature
    ]);

    // Output Terminal: USB Streaming ID=3 (9 bytes)
    d.extend_from_slice(&[
        9, 0x24, 0x03, // CS_INTERFACE, OUTPUT_TERMINAL
        3, // bTerminalID = 3
        0x01, 0x01, // wTerminalType = USB Streaming (0x0101)
        0, // bAssocTerminal
        2, // bSourceID = Feature Unit 2
        0, // iTerminal
    ]);

    // Interface 1, Alt 0: AudioStreaming Zero-Bandwidth (9 bytes)
    d.extend_from_slice(&[9, 0x04, 1, 0, 0, 0x01, 0x02, 0x00, 0]);

    // Interface 1, Alt 1: AudioStreaming Operational (9 bytes)
    d.extend_from_slice(&[9, 0x04, 1, 1, 1, 0x01, 0x02, 0x00, 0]);

    // Class-specific AS General Descriptor (7 bytes)
    d.extend_from_slice(&[
        7, 0x24, 0x01, // CS_INTERFACE, AS_GENERAL
        3, // bTerminalLink = Output Terminal 3
        1, // bDelay = 1 frame
        0x01, 0x00, // wFormatTag = PCM (0x0001)
    ]);

    // Class-specific AS Format Type I (11 bytes: 1 discrete frequency = 48000 Hz)
    d.extend_from_slice(&[
        11, 0x24, 0x02, // CS_INTERFACE, FORMAT_TYPE
        0x01, // bFormatType = FORMAT_TYPE_I
        1, // bNrChannels = 1
        2, // bSubframeSize = 2 bytes
        16, // bBitResolution = 16 bits
        1, // bSamFreqType = 1 discrete rate
        0x80, 0xbb, 0x00, // tSamFreq[0] = 48000 Hz (0x00bb80)
    ]);

    // Standard Isochronous IN Endpoint EP 0x81 (9 bytes, UAC1 audio endpoints are 9 bytes!)
    d.extend_from_slice(&[
        9, 0x05, // bLength=9, ENDPOINT
        0x81, // bEndpointAddress = EP1 IN
        0x05, // bmAttributes = Isochronous | Asynchronous
        UAC_MIC_PACKET_BYTES as u8, 0x00, // wMaxPacketSize = 96
        4, // bInterval = 4 (2^(4-1) = 8 microframes = 1ms at High-Speed)
        0, // bRefresh
        0, // bSynchAddress
    ]);

    // Class-specific AS Isochronous Audio Data Endpoint (7 bytes)
    d.extend_from_slice(&[
        7, 0x25, 0x01, // CS_ENDPOINT, EP_GENERAL
        0x00, // bmAttributes
        0, // bLockDelayUnits
        0, 0, // wLockDelay
    ]);

    let total_len = d.len() as u16;
    d[2..4].copy_from_slice(&total_len.to_le_bytes());
    d
}

#[derive(Debug, Clone)]
pub struct VirtualUacMicrophone {
    pub configuration: u8,
    pub alt_setting: u8,
    pub muted: bool,
    pub volume_db_256: i16,
    pub iso_streaming: bool,
}

impl Default for VirtualUacMicrophone {
    fn default() -> Self {
        Self {
            configuration: 0,
            alt_setting: 0,
            muted: false,
            volume_db_256: 0, // 0 dB
            iso_streaming: false,
        }
    }
}

impl VirtualUacMicrophone {
    pub fn handle_control(
        &mut self,
        request_type: u8,
        request: u8,
        value: u16,
        _index: u16,
        length: u16,
        out_data: &[u8],
    ) -> (u8, Vec<u8>) {
        let is_standard = (request_type & 0x60) == 0x00;
        let is_class = (request_type & 0x60) == 0x20;
        let is_in = (request_type & 0x80) != 0;

        if is_standard && is_in && request == 0x06 {
            let desc_type = (value >> 8) as u8;
            let desc_idx = (value & 0xff) as u8;
            let mut data = match desc_type {
                0x01 => uac_mic_device_descriptor().to_vec(),
                0x02 => uac_mic_config_descriptor(),
                0x03 => match desc_idx {
                    0 => vec![4, 0x03, 0x09, 0x04],
                    1 => encode_usb_string_descriptor("Strudel"),
                    2 => encode_usb_string_descriptor("Strudel Virtual Microphone"),
                    3 => encode_usb_string_descriptor("STRUDEL-UAC-001"),
                    _ => return (USB_REDIR_STATUS_STALL, Vec::new()),
                },
                _ => return (USB_REDIR_STATUS_STALL, Vec::new()),
            };
            data.truncate(length as usize);
            return (USB_REDIR_STATUS_SUCCESS, data);
        }

        if is_standard && is_in && request == 0x00 {
            return (USB_REDIR_STATUS_SUCCESS, vec![0x00, 0x00]);
        }

        if is_standard && !is_in && request == 0x01 && value == 0 {
            // CLEAR_FEATURE(ENDPOINT_HALT)
            return (USB_REDIR_STATUS_SUCCESS, Vec::new());
        }

        if is_class {
            let cs = (value >> 8) as u8;
            match (request, cs) {
                // SET_CUR Mute (CS=0x01)
                (0x01, 0x01) => {
                    if let Some(&b) = out_data.first() {
                        self.muted = b != 0;
                    }
                    return (USB_REDIR_STATUS_SUCCESS, Vec::new());
                }
                // GET_CUR Mute
                (0x81, 0x01) => {
                    return (USB_REDIR_STATUS_SUCCESS, vec![u8::from(self.muted)]);
                }
                // SET_CUR Volume (CS=0x02)
                (0x01, 0x02) => {
                    if out_data.len() >= 2 {
                        self.volume_db_256 = i16::from_le_bytes([out_data[0], out_data[1]]);
                    }
                    return (USB_REDIR_STATUS_SUCCESS, Vec::new());
                }
                // GET_CUR Volume
                (0x81, 0x02) => {
                    return (
                        USB_REDIR_STATUS_SUCCESS,
                        self.volume_db_256.to_le_bytes().to_vec(),
                    );
                }
                // GET_MIN Volume (-60 dB)
                (0x82, 0x02) => {
                    return (
                        USB_REDIR_STATUS_SUCCESS,
                        (-60i16 * 256).to_le_bytes().to_vec(),
                    );
                }
                // GET_MAX Volume (+12 dB)
                (0x83, 0x02) => {
                    return (
                        USB_REDIR_STATUS_SUCCESS,
                        (12i16 * 256).to_le_bytes().to_vec(),
                    );
                }
                // GET_RES Volume (1 dB step)
                (0x84, 0x02) => {
                    return (USB_REDIR_STATUS_SUCCESS, 256i16.to_le_bytes().to_vec());
                }
                _ => {}
            }
        }

        (USB_REDIR_STATUS_STALL, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uvc_and_uac_config_descriptors_have_exact_lengths() {
        let uvc = uvc_config_descriptor();
        assert_eq!(u16::from_le_bytes([uvc[2], uvc[3]]) as usize, uvc.len());

        let uac = uac_mic_config_descriptor();
        assert_eq!(u16::from_le_bytes([uac[2], uac[3]]) as usize, uac.len());
    }

    #[test]
    fn hello_uses_12_byte_header_and_advertises_64bit_ids() {
        let pkt = encode_hello("strudel 0.1");
        assert_eq!(pkt.len(), PacketHeader32::SIZE + 68);
        let hdr = PacketHeader32::decode(&pkt[..12].try_into().unwrap());
        assert_eq!(hdr.pkt_type, USB_REDIR_TYPE_HELLO);
        assert_eq!(hdr.length, 68);
        let (ver, caps) = parse_hello_payload(&pkt[12..]).unwrap();
        assert_eq!(ver, "strudel 0.1");
        assert_ne!(caps & CAP_64BITS_IDS, 0);
        assert_ne!(caps & CAP_32BITS_BULK_LENGTH, 0);
        assert_ne!(caps & CAP_EP_INFO_MAX_PACKET_SIZE, 0);
    }

    #[test]
    fn uvc_handles_get_descriptor_and_probe() {
        let mut cam = VirtualUvcCamera::default();
        let (st, dev) = cam.handle_control(0x80, 0x06, 0x0100, 0, 18, &[]);
        assert_eq!(st, USB_REDIR_STATUS_SUCCESS);
        assert_eq!(dev.len(), 18);

        // Host sends zeroed probe fields during negotiation; device must preserve valid limits
        let (st, _) = cam.handle_control(0x21, 0x01, 0x0100, 1, 34, &[0u8; 34]);
        assert_eq!(st, USB_REDIR_STATUS_SUCCESS);

        let (st, probe) = cam.handle_control(0xa1, 0x81, 0x0100, 1, 34, &[]);
        assert_eq!(st, USB_REDIR_STATUS_SUCCESS);
        assert_eq!(probe.len(), 34);
        assert_eq!(probe[2], 1);
        assert_eq!(
            u32::from_le_bytes(probe[18..22].try_into().unwrap()),
            1280 * 720 * 2
        );
        assert_eq!(
            u32::from_le_bytes(probe[22..26].try_into().unwrap()),
            3072
        );

        // CLEAR_FEATURE(ENDPOINT_HALT) on EP 0x81 must succeed cleanly when clients stop streaming
        let (st, _) = cam.handle_control(0x02, 0x01, 0x0000, 0x0081, 0, &[]);
        assert_eq!(st, USB_REDIR_STATUS_SUCCESS);
    }

    #[test]
    fn uac_mic_handles_descriptors_mute_and_volume() {
        let mut mic = VirtualUacMicrophone::default();
        let (st, cfg) = mic.handle_control(0x80, 0x06, 0x0200, 0, 255, &[]);
        assert_eq!(st, USB_REDIR_STATUS_SUCCESS);
        assert_eq!(cfg.len(), uac_mic_config_descriptor().len());

        let (st, _) = mic.handle_control(0x21, 0x01, 0x0100, 0x0200, 1, &[1]);
        assert_eq!(st, USB_REDIR_STATUS_SUCCESS);
        assert!(mic.muted);

        let (st, mute_val) = mic.handle_control(0xa1, 0x81, 0x0100, 0x0200, 1, &[]);
        assert_eq!(st, USB_REDIR_STATUS_SUCCESS);
        assert_eq!(mute_val, vec![1]);

        let (st, max_vol) = mic.handle_control(0xa1, 0x83, 0x0200, 0x0200, 2, &[]);
        assert_eq!(st, USB_REDIR_STATUS_SUCCESS);
        assert_eq!(i16::from_le_bytes([max_vol[0], max_vol[1]]), 12 * 256);
    }

    #[test]
    fn packetizes_mjpeg_frames_with_toggling_fid_and_eof() {
        let mut cam = VirtualUvcCamera::default();
        let fake_jpeg = vec![0xaa; 1000];
        let pkts1 = cam.packetize_mjpeg_frame(&fake_jpeg, 512);
        assert_eq!(pkts1.len(), 3);
        assert_eq!(pkts1[0][0], 12); // 12-byte UVC 1.1 header (PTS+SCR)
        assert_eq!(pkts1[0][1] & 0x0f, 0x0c); // PTS+SCR, FID=0, EOF=0
        assert_eq!(pkts1.last().unwrap()[1] & 0x0f, 0x0e); // PTS+SCR, FID=0, EOF=1
        assert!(pkts1.iter().all(|p| p.len() % 512 != 0)); // guaranteed USB short packets

        let pkts2 = cam.packetize_mjpeg_frame(&fake_jpeg, 512);
        assert_eq!(pkts2[0][1] & 0x0f, 0x0d); // PTS+SCR, FID=1, EOF=0
        assert_eq!(pkts2.last().unwrap()[1] & 0x0f, 0x0f); // PTS+SCR, FID=1, EOF=1
        assert!(pkts2.iter().all(|p| p.len() % 512 != 0));
    }
}
