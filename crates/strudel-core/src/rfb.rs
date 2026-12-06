/// Pure-Rust RFB 3.8 (VNC) client protocol codec and BGRA framebuffer.
/// Designed for lossless, low-latency Unix-socket streaming from QEMU into GTK4 `gdk::MemoryTexture`.

pub const ENCODING_RAW: i32 = 0;
pub const ENCODING_COPYRECT: i32 = 1;
pub const ENCODING_DESKTOP_SIZE: i32 = -223;
pub const ENCODING_QEMU_EXTENDED_KEY_EVENT: i32 = -258;
pub const ENCODING_EXTENDED_DESKTOP_SIZE: i32 = -308;

/// Rectangle of modified pixels in framebuffer coordinates (for partial GPU texture uploads).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl DirtyRect {
    pub fn clamped(x: u16, y: u16, w: u16, h: u16, fb_w: u16, fb_h: u16) -> Option<Self> {
        let rx = (x as i32).min(fb_w as i32);
        let ry = (y as i32).min(fb_h as i32);
        let rw = (w as i32).min((fb_w as i32) - rx);
        let rh = (h as i32).min((fb_h as i32) - ry);
        if rw > 0 && rh > 0 {
            Some(Self {
                x: rx,
                y: ry,
                w: rw,
                h: rh,
            })
        } else {
            None
        }
    }
}

/// Pixel buffer in 32-bit BGRX (little-endian B, G, R, X = `gdk::MemoryFormat::B8g8r8x8`).
#[derive(Debug, Clone)]
pub struct Framebuffer {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

impl Framebuffer {
    pub fn new(width: u16, height: u16) -> Self {
        let len = (width as usize) * (height as usize) * 4;
        Self {
            width,
            height,
            pixels: vec![0u8; len],
        }
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        if self.width == width && self.height == height {
            return;
        }
        self.width = width;
        self.height = height;
        self.pixels.resize((width as usize) * (height as usize) * 4, 0);
        self.pixels.fill(0);
    }

    pub fn stride(&self) -> usize {
        (self.width as usize) * 4
    }

    /// Blits a Raw 32-bit BGRX rectangle into the framebuffer using a pure slice copy
    /// (GTK4 renders with `B8g8r8x8`, ignoring the alpha byte in hardware).
    pub fn apply_raw_rect(&mut self, x: u16, y: u16, w: u16, h: u16, data: &[u8]) -> Result<(), String> {
        let expected = (w as usize) * (h as usize) * 4;
        if data.len() < expected {
            return Err(format!(
                "raw rect truncated: need {expected} bytes, got {}",
                data.len()
            ));
        }
        let fb_w = self.width as usize;
        let fb_h = self.height as usize;
        let src_row_bytes = (w as usize) * 4;
        let copy_cols = (w as usize).min(fb_w.saturating_sub(x as usize));
        let copy_bytes = copy_cols * 4;
        if copy_bytes == 0 {
            return Ok(());
        }

        for row in 0..(h as usize) {
            let dst_y = (y as usize) + row;
            if dst_y >= fb_h {
                break;
            }
            let dst_start = (dst_y * fb_w + (x as usize)) * 4;
            let src_start = row * src_row_bytes;
            self.pixels[dst_start..dst_start + copy_bytes]
                .copy_from_slice(&data[src_start..src_start + copy_bytes]);
        }
        Ok(())
    }

    /// Applies an RFB CopyRect operation (copies rectangle from `(src_x, src_y)` to `(dst_x, dst_y)`).
    pub fn apply_copy_rect(&mut self, dst_x: u16, dst_y: u16, w: u16, h: u16, src_x: u16, src_y: u16) {
        let fb_w = self.width as usize;
        let fb_h = self.height as usize;
        let copy_w = (w as usize)
            .min(fb_w.saturating_sub(src_x as usize))
            .min(fb_w.saturating_sub(dst_x as usize));
        let copy_h = (h as usize)
            .min(fb_h.saturating_sub(src_y as usize))
            .min(fb_h.saturating_sub(dst_y as usize));
        if copy_w == 0 || copy_h == 0 {
            return;
        }
        let mut temp = vec![0u8; copy_w * copy_h * 4];
        for row in 0..copy_h {
            let src_off = ((src_y as usize + row) * fb_w + src_x as usize) * 4;
            let tmp_off = row * copy_w * 4;
            temp[tmp_off..tmp_off + copy_w * 4]
                .copy_from_slice(&self.pixels[src_off..src_off + copy_w * 4]);
        }
        for row in 0..copy_h {
            let dst_off = ((dst_y as usize + row) * fb_w + dst_x as usize) * 4;
            let tmp_off = row * copy_w * 4;
            self.pixels[dst_off..dst_off + copy_w * 4]
                .copy_from_slice(&temp[tmp_off..tmp_off + copy_w * 4]);
        }
    }
}

/// Encodes RFB `SetPixelFormat` requesting 32bpp little-endian BGRX (blue=0, green=8, red=16).
pub fn encode_set_pixel_format_bgra() -> [u8; 20] {
    let mut buf = [0u8; 20];
    buf[0] = 0; // message-type = SetPixelFormat
    buf[4] = 32; // bits-per-pixel
    buf[5] = 24; // depth
    buf[6] = 0; // big-endian-flag = false (little-endian)
    buf[7] = 1; // true-colour-flag = true
    buf[8..10].copy_from_slice(&255u16.to_be_bytes()); // red-max
    buf[10..12].copy_from_slice(&255u16.to_be_bytes()); // green-max
    buf[12..14].copy_from_slice(&255u16.to_be_bytes()); // blue-max
    buf[14] = 16; // red-shift
    buf[15] = 8; // green-shift
    buf[16] = 0; // blue-shift
    buf
}

/// Encodes RFB `SetEncodings` message.
pub fn encode_set_encodings(encodings: &[i32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + encodings.len() * 4);
    out.push(2); // message-type = SetEncodings
    out.push(0); // padding
    out.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for &enc in encodings {
        out.extend_from_slice(&enc.to_be_bytes());
    }
    out
}

pub fn default_encodings() -> Vec<i32> {
    vec![
        ENCODING_COPYRECT,
        ENCODING_RAW,
        ENCODING_DESKTOP_SIZE,
        ENCODING_EXTENDED_DESKTOP_SIZE,
        ENCODING_QEMU_EXTENDED_KEY_EVENT,
    ]
}

/// Encodes RFB `FramebufferUpdateRequest`.
pub fn encode_framebuffer_update_request(
    incremental: bool,
    x: u16,
    y: u16,
    width: u16,
    height: u16,
) -> [u8; 10] {
    let mut buf = [0u8; 10];
    buf[0] = 3; // message-type = FramebufferUpdateRequest
    buf[1] = u8::from(incremental);
    buf[2..4].copy_from_slice(&x.to_be_bytes());
    buf[4..6].copy_from_slice(&y.to_be_bytes());
    buf[6..8].copy_from_slice(&width.to_be_bytes());
    buf[8..10].copy_from_slice(&height.to_be_bytes());
    buf
}

/// Encodes RFB `PointerEvent` (button_mask: bit0=left, bit1=middle, bit2=right, bit3=scroll-up, bit4=scroll-down).
pub fn encode_pointer_event(button_mask: u8, x: u16, y: u16) -> [u8; 6] {
    let mut buf = [0u8; 6];
    buf[0] = 5;
    buf[1] = button_mask;
    buf[2..4].copy_from_slice(&x.to_be_bytes());
    buf[4..6].copy_from_slice(&y.to_be_bytes());
    buf
}

/// Encodes standard RFB `KeyEvent`.
pub fn encode_key_event(down: bool, keysym: u32) -> [u8; 8] {
    let mut buf = [0u8; 8];
    buf[0] = 4;
    buf[1] = u8::from(down);
    buf[4..8].copy_from_slice(&keysym.to_be_bytes());
    buf
}

/// Encodes RFB `ClientCutText` (message-type 6, ISO-8859-1 text).
pub fn encode_client_cut_text(text: &str) -> Vec<u8> {
    let bytes: Vec<u8> = text
        .chars()
        .map(|c| if (c as u32) <= 0xff { c as u8 } else { b'?' })
        .collect();
    let mut out = Vec::with_capacity(8 + bytes.len());
    out.push(6); // ClientCutText
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(&bytes);
    out
}

/// Converts a printable text string into X11 keysyms suitable for typing into macOS via RFB
/// `KeyEvent` (works inside macOS Recovery, FileVault, and Apple ID password prompts with no guest agent).
pub fn text_to_rfb_keysyms(text: &str) -> Vec<u32> {
    text.chars()
        .filter_map(|c| match c {
            '\n' => Some(0xff0d), // XK_Return
            '\t' => Some(0xff09), // XK_Tab
            c if (0x20..=0x7e).contains(&(c as u32)) => Some(c as u32),
            c if (0xa0..=0xff).contains(&(c as u32)) => Some(c as u32),
            _ => None,
        })
        .collect()
}

/// Returns true when typing this X11 keysym over RFB requires holding Left Shift (0xffe1)
/// so macOS produces the uppercase letter or shifted US-ASCII symbol.
pub fn needs_shift_for_keysym(keysym: u32) -> bool {
    if let Some(ch) = char::from_u32(keysym) {
        matches!(
            ch,
            'A'..='Z'
                | '~'
                | '!'
                | '@'
                | '#'
                | '$'
                | '%'
                | '^'
                | '&'
                | '*'
                | '('
                | ')'
                | '_'
                | '+'
                | '{'
                | '}'
                | '|'
                | ':'
                | '"'
                | '<'
                | '>'
                | '?'
        )
    } else {
        false
    }
}

/// Encodes QEMU Extended Key Event (message-type 255, submessage 0) carrying raw XT scancode
/// so macOS receives exact physical key positions (Command/Option/Nordic ISO keys).
pub fn encode_qemu_extended_key_event(down: bool, keysym: u32, xt_keycode: u32) -> [u8; 12] {
    let mut buf = [0u8; 12];
    buf[0] = 255; // QEMU Client Message
    buf[1] = 0; // Extended Key Event submessage
    buf[2..4].copy_from_slice(&(u16::from(down)).to_be_bytes());
    buf[4..8].copy_from_slice(&keysym.to_be_bytes());
    buf[8..12].copy_from_slice(&xt_keycode.to_be_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_rect_and_copy_rect_update_pixels() {
        let mut fb = Framebuffer::new(4, 4);
        // Write 2x1 red-ish pixel block at (1, 1) in BGRX
        let rect = [0x10, 0x20, 0xf0, 0x00, 0x11, 0x22, 0xf1, 0x00];
        fb.apply_raw_rect(1, 1, 2, 1, &rect).unwrap();

        let off = (1 * 4 + 1) * 4;
        assert_eq!(&fb.pixels[off..off + 4], &[0x10, 0x20, 0xf0, 0x00]);
        assert_eq!(&fb.pixels[off + 4..off + 8], &[0x11, 0x22, 0xf1, 0x00]);

        // CopyRect from (1, 1) to (0, 2)
        fb.apply_copy_rect(0, 2, 2, 1, 1, 1);
        let dst = (2 * 4 + 0) * 4;
        assert_eq!(&fb.pixels[dst..dst + 4], &[0x10, 0x20, 0xf0, 0x00]);
        assert_eq!(&fb.pixels[dst + 4..dst + 8], &[0x11, 0x22, 0xf1, 0x00]);

        assert_eq!(
            DirtyRect::clamped(1900, 1180, 100, 100, 1920, 1200),
            Some(DirtyRect {
                x: 1900,
                y: 1180,
                w: 20,
                h: 20
            })
        );
        assert_eq!(DirtyRect::clamped(2000, 0, 10, 10, 1920, 1200), None);
    }

    #[test]
    fn encodes_qemu_extended_key_event() {
        let pkt = encode_qemu_extended_key_event(true, 0xffe7, 0x00db);
        assert_eq!(pkt[0], 255);
        assert_eq!(pkt[1], 0);
        assert_eq!(u16::from_be_bytes([pkt[2], pkt[3]]), 1);
        assert_eq!(u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]), 0xffe7);
        assert_eq!(u32::from_be_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]), 0x00db);
    }

    #[test]
    fn detects_shifted_keysyms_for_typing() {
        assert!(needs_shift_for_keysym(b'A' as u32));
        assert!(needs_shift_for_keysym(b'!' as u32));
        assert!(needs_shift_for_keysym(b'@' as u32));
        assert!(!needs_shift_for_keysym(b'a' as u32));
        assert!(!needs_shift_for_keysym(b'1' as u32));
        assert!(!needs_shift_for_keysym(0xff0d));
    }

    #[test]
    fn framebuffer_resizes_cleanly() {
        let mut fb = Framebuffer::new(100, 100);
        fb.resize(1920, 1080);
        assert_eq!(fb.width, 1920);
        assert_eq!(fb.height, 1080);
        assert_eq!(fb.pixels.len(), 1920 * 1080 * 4);
    }
}
