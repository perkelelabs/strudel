use fatfs::{format_volume, FileSystem, FormatVolumeOptions, FsOptions};
use serde::{Deserialize, Serialize};
use std::io::{Cursor, Write};

/// Guest-side TCP endpoint forwarded by QEMU `-netdev user,guestfwd=...` straight to
/// Strudel's loopback guest bridge on the host.
pub const GUEST_BRIDGE_IP: &str = "10.0.2.100";
pub const GUEST_BRIDGE_PORT: u16 = 7878;

fn default_true() -> bool {
    true
}

/// Built-in macOS guest optimizations managed by Strudel Tools.
/// Defaults are tuned for crisp, fast non-Metal macOS KVM usability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestOptimizations {
    #[serde(default = "default_true")]
    pub dark_mode: bool,
    #[serde(default = "default_true")]
    pub black_wallpaper: bool,
    #[serde(default = "default_true")]
    pub reduce_transparency: bool,
    #[serde(default = "default_true")]
    pub reduce_motion: bool,
    #[serde(default = "default_true")]
    pub fast_animations: bool,
    #[serde(default = "default_true")]
    pub clipboard_sync: bool,
}

impl Default for GuestOptimizations {
    fn default() -> Self {
        Self {
            dark_mode: true,
            black_wallpaper: true,
            reduce_transparency: true,
            reduce_motion: true,
            fast_animations: true,
            clipboard_sync: true,
        }
    }
}

/// Renders an idempotent macOS shell script that applies every setting in `opts` live.
pub fn render_apply_script(opts: &GuestOptimizations) -> String {
    let mut s = String::from("#!/bin/sh\nset -u\n\n");

    // 1. Appearance (Dark / Light mode)
    if opts.dark_mode {
        s.push_str(
            "defaults write NSGlobalDomain AppleInterfaceStyle -string \"Dark\"\n\
             osascript -e 'tell application \"System Events\" to tell appearance preferences to set dark mode to true' >/dev/null 2>&1 || true\n",
        );
    } else {
        s.push_str(
            "defaults delete NSGlobalDomain AppleInterfaceStyle >/dev/null 2>&1 || true\n\
             osascript -e 'tell application \"System Events\" to tell appearance preferences to set dark mode to false' >/dev/null 2>&1 || true\n",
        );
    }

    // 2. Reduce Transparency (eliminates CPU Gaussian blur & white-on-white non-Metal dialogs)
    let rt = if opts.reduce_transparency {
        "true"
    } else {
        "false"
    };
    s.push_str(&format!(
        "defaults write com.apple.universalaccess reduceTransparency -bool {rt}\n"
    ));

    // 3. Reduce Motion
    let rm = if opts.reduce_motion { "true" } else { "false" };
    let rm_int = if opts.reduce_motion { "1" } else { "0" };
    s.push_str(&format!(
        "defaults write com.apple.universalaccess reduceMotion -bool {rm}\n\
         defaults write com.apple.Accessibility ReduceMotionEnabled -int {rm_int}\n"
    ));

    // 4. Fast Dock / Finder / Window animations
    if opts.fast_animations {
        s.push_str(
            "defaults write NSGlobalDomain NSAutomaticWindowAnimationsEnabled -bool false\n\
             defaults write NSGlobalDomain NSWindowResizeTime -float 0.001\n\
             defaults write NSGlobalDomain QLPanelAnimationDuration -float 0\n\
             defaults write com.apple.dock launchanim -bool false\n\
             defaults write com.apple.dock autohide-delay -float 0\n\
             defaults write com.apple.dock autohide-time-modifier -float 0\n\
             defaults write com.apple.dock mineffect -string \"scale\"\n\
             defaults write com.apple.dock expose-animation-duration -float 0.1\n\
             defaults write com.apple.finder DisableAllAnimations -bool true\n",
        );
    } else {
        s.push_str(
            "defaults delete NSGlobalDomain NSAutomaticWindowAnimationsEnabled >/dev/null 2>&1 || true\n\
             defaults delete NSGlobalDomain NSWindowResizeTime >/dev/null 2>&1 || true\n\
             defaults delete NSGlobalDomain QLPanelAnimationDuration >/dev/null 2>&1 || true\n\
             defaults delete com.apple.dock launchanim >/dev/null 2>&1 || true\n\
             defaults delete com.apple.dock autohide-delay >/dev/null 2>&1 || true\n\
             defaults delete com.apple.dock autohide-time-modifier >/dev/null 2>&1 || true\n\
             defaults delete com.apple.dock mineffect >/dev/null 2>&1 || true\n\
             defaults delete com.apple.dock expose-animation-duration >/dev/null 2>&1 || true\n\
             defaults delete com.apple.finder DisableAllAnimations >/dev/null 2>&1 || true\n",
        );
    }

    // 5. Pure black OLED wallpaper (replaces Sonoma's Metal aerial video that collapses to white)
    if opts.black_wallpaper {
        s.push_str(
            "WP=\"/Users/Shared/strudel-black.png\"\n\
             if [ -f \"/System/Library/Desktop Pictures/Solid Colors/Black.png\" ]; then\n\
                 WP=\"/System/Library/Desktop Pictures/Solid Colors/Black.png\"\n\
             fi\n\
             if [ -f \"$WP\" ]; then\n\
                 osascript -e \"tell application \\\"System Events\\\" to tell every desktop to set picture to POSIX file \\\"$WP\\\"\" >/dev/null 2>&1 || true\n\
                 osascript -e \"tell application \\\"Finder\\\" to set desktop picture to POSIX file \\\"$WP\\\"\" >/dev/null 2>&1 || true\n\
             fi\n",
        );
    }

    s.push_str(
        "killall WallpaperAgent Dock Finder SystemUIServer cfprefsd >/dev/null 2>&1 || true\n",
    );
    s
}

/// Renders the lightweight background LaunchAgent script installed inside macOS at
/// `~/Library/Application Support/Strudel/strudel-agent.sh`.
/// Polls Strudel's loopback-forwarded host bridge (`10.0.2.100:7878`) for setting revisions
/// and optional bidirectional clipboard sync.
pub fn render_agent_script() -> String {
    format!(
        r#"#!/bin/sh
BRIDGE="http://{GUEST_BRIDGE_IP}:{GUEST_BRIDGE_PORT}"
STATE_DIR="$HOME/Library/Application Support/Strudel"
mkdir -p "$STATE_DIR"
LAST_REV=""
LAST_LOCAL_HASH=""
LAST_HOST_HASH=""

while true; do
    STATE=$(curl -fsS --max-time 2 "$BRIDGE/state" 2>/dev/null)
    if [ -n "$STATE" ]; then
        REV=$(printf '%s' "$STATE" | sed -n 's/.*"revision":\([0-9]*\).*/\1/p')
        CLIP_ON=$(printf '%s' "$STATE" | grep -q '"clipboard_sync":true' && echo 1 || echo 0)
        HOST_HASH=$(printf '%s' "$STATE" | sed -n 's/.*"host_clip_hash":"\([^"]*\)".*/\1/p')

        if [ -n "$REV" ] && [ "$REV" != "$LAST_REV" ]; then
            if curl -fsS --max-time 3 "$BRIDGE/apply.sh" -o "$STATE_DIR/apply.sh" 2>/dev/null; then
                chmod +x "$STATE_DIR/apply.sh"
                sh "$STATE_DIR/apply.sh" >/dev/null 2>&1 || true
                LAST_REV="$REV"
            fi
        fi

        if [ "$CLIP_ON" = "1" ]; then
            # 1. Pull Linux host clipboard if it changed
            if [ -n "$HOST_HASH" ] && [ "$HOST_HASH" != "$LAST_HOST_HASH" ] && [ "$HOST_HASH" != "$LAST_LOCAL_HASH" ]; then
                HOST_TEXT=$(curl -fsS --max-time 2 "$BRIDGE/clipboard" 2>/dev/null)
                if [ -n "$HOST_TEXT" ]; then
                    printf '%s' "$HOST_TEXT" | pbcopy 2>/dev/null || true
                    LAST_HOST_HASH="$HOST_HASH"
                    LAST_LOCAL_HASH="$HOST_HASH"
                fi
            fi

            # 2. Push macOS clipboard to Linux host if it changed locally
            LOCAL_TEXT=$(pbpaste 2>/dev/null || true)
            if [ -n "$LOCAL_TEXT" ]; then
                LOCAL_HASH=$(printf '%s' "$LOCAL_TEXT" | cksum | awk '{{print $1 "-" $2}}')
                if [ "$LOCAL_HASH" != "$LAST_LOCAL_HASH" ] && [ "$LOCAL_HASH" != "$LAST_HOST_HASH" ]; then
                    printf '%s' "$LOCAL_TEXT" | curl -fsS --max-time 2 -X POST --data-binary @- "$BRIDGE/clipboard" >/dev/null 2>&1 || true
                    LAST_LOCAL_HASH="$LOCAL_HASH"
                fi
            fi
        fi
    fi
    sleep 2
done
"#
    )
}

/// Renders the one-click double-clickable macOS installer placed on `/Volumes/STRUDEL/`.
pub fn render_install_command() -> String {
    r#"#!/bin/sh
set -e
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
APP_DIR="$HOME/Library/Application Support/Strudel"
LAUNCH_DIR="$HOME/Library/LaunchAgents"
PLIST="$LAUNCH_DIR/com.perkelelabs.strudel.agent.plist"

echo "=============================================="
echo "  Strudel Tools for macOS"
echo "=============================================="
echo ""
echo "Installing Strudel wallpaper, UI optimizations, and live sync agent..."

mkdir -p "$APP_DIR" "$LAUNCH_DIR"
cp "$SCRIPT_DIR/strudel-black.png" /Users/Shared/strudel-black.png 2>/dev/null || true
chmod 644 /Users/Shared/strudel-black.png 2>/dev/null || true

cp "$SCRIPT_DIR/strudel-agent.sh" "$APP_DIR/strudel-agent.sh"
chmod +x "$APP_DIR/strudel-agent.sh"

cat > "$PLIST" <<'PLIST_EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.perkelelabs.strudel.agent</string>
    <key>ProgramArguments</key>
    <array>
        <string>/bin/sh</string>
        <string>__AGENT_PATH__</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
</dict>
</plist>
PLIST_EOF

sed -i '' "s|__AGENT_PATH__|$APP_DIR/strudel-agent.sh|g" "$PLIST"

# Apply current settings immediately
sh "$SCRIPT_DIR/apply.sh"

# Start/restart background LaunchAgent
launchctl bootout "gui/$(id -u)" "$PLIST" 2>/dev/null || true
launchctl bootstrap "gui/$(id -u)" "$PLIST" 2>/dev/null || launchctl load -w "$PLIST" 2>/dev/null || true

echo ""
echo "Done! Strudel Tools is now installed and running."
echo "Toggles in Strudel Settings (Dark Mode, Black Wallpaper, Reduce Transparency,"
echo "Animations, and Clipboard Sync) now apply live inside macOS automatically."
echo ""
echo "You can close this Terminal window."
"#
    .to_string()
}

/// Generates a minimal, 100% valid 16x16 pure jet-black `#000000` PNG image purely in Rust
/// (macOS fills the entire display with solid black at zero memory cost).
pub fn generate_black_png_bytes() -> Vec<u8> {
    let w: u32 = 16;
    let h: u32 = 16;
    let row_len = 1 + (w as usize) * 3; // filter byte (0) + RGB zeros
    let raw_len = row_len * (h as usize); // 784 bytes (< 65535 -> single stored DEFLATE block)

    // Zlib stream: CMF=0x78, FLG=0x01, BFINAL=1 BTYPE=00 (stored), LEN, NLEN, zeros, Adler32
    let mut zlib = Vec::with_capacity(2 + 5 + raw_len + 4);
    zlib.push(0x78);
    zlib.push(0x01);
    zlib.push(0x01); // final stored block
    let len_u16 = raw_len as u16;
    zlib.extend_from_slice(&len_u16.to_le_bytes());
    zlib.extend_from_slice(&(!len_u16).to_le_bytes());
    zlib.resize(zlib.len() + raw_len, 0u8);
    // Adler-32 of all-zero bytes of length N: s1 = 1, s2 = (N % 65521)
    let s1: u32 = 1;
    let s2: u32 = (raw_len as u32) % 65521;
    let adler = (s2 << 16) | s1;
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB

    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut crc: u32 = 0xffff_ffff;
    for &b in tag.iter().chain(data.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

/// Builds a 1 MiB FAT16 virtual USB disk image labeled `STRUDEL` purely in Rust containing
/// `Install Strudel Tools.command`, `apply.sh`, `strudel-agent.sh`, and `strudel-black.png`.
pub fn build_tools_fat_image(opts: &GuestOptimizations) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; 1024 * 1024]; // 1 MiB
    {
        let mut cur = Cursor::new(&mut buf[..]);
        let fmt_opts = FormatVolumeOptions::new().volume_label(*b"STRUDEL    ");
        format_volume(&mut cur, fmt_opts)
            .map_err(|e| format!("failed to format STRUDEL FAT volume: {e}"))?;
    }
    {
        let cur = Cursor::new(&mut buf[..]);
        let fs = FileSystem::new(cur, FsOptions::new())
            .map_err(|e| format!("failed to open STRUDEL FAT volume: {e}"))?;
        let root = fs.root_dir();

        let files: [(&str, Vec<u8>); 4] = [
            (
                "Install Strudel Tools.command",
                render_install_command().into_bytes(),
            ),
            ("apply.sh", render_apply_script(opts).into_bytes()),
            ("strudel-agent.sh", render_agent_script().into_bytes()),
            ("strudel-black.png", generate_black_png_bytes()),
        ];

        for (name, bytes) in files {
            let mut f = root
                .create_file(name)
                .map_err(|e| format!("failed creating {name} in STRUDEL image: {e}"))?;
            f.write_all(&bytes)
                .map_err(|e| format!("failed writing {name} in STRUDEL image: {e}"))?;
        }
    }
    Ok(buf)
}

/// Stable lightweight FNV-1a-style checksum string compatible with shell comparison
/// (used by the host guest bridge to detect clipboard changes without extra crates).
pub fn clipboard_cksum(text: &str) -> String {
    // POSIX `cksum` CRC-32 (IEEE 802.3 MSB-first with length appended) so macOS `cksum`
    // and Rust produce the EXACT same hash string (`"<crc>-<len>"`)!
    let bytes = text.as_bytes();
    let mut crc: u32 = 0;
    for &b in bytes {
        crc = cksum_step(crc, b);
    }
    let mut len = bytes.len();
    while len > 0 {
        crc = cksum_step(crc, (len & 0xff) as u8);
        len >>= 8;
    }
    crc = !crc;
    format!("{crc}-{}", bytes.len())
}

fn cksum_step(mut crc: u32, byte: u8) -> u32 {
    crc ^= (byte as u32) << 24;
    for _ in 0..8 {
        if (crc & 0x8000_0000) != 0 {
            crc = (crc << 1) ^ 0x04c1_1db7;
        } else {
            crc <<= 1;
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn default_optimizations_enable_all_non_metal_tweaks() {
        let opts = GuestOptimizations::default();
        assert!(opts.dark_mode);
        assert!(opts.black_wallpaper);
        assert!(opts.reduce_transparency);
        assert!(opts.reduce_motion);
        assert!(opts.fast_animations);
        assert!(opts.clipboard_sync);
    }

    #[test]
    fn apply_script_reflects_toggles() {
        let on = render_apply_script(&GuestOptimizations::default());
        assert!(on.contains("AppleInterfaceStyle -string \"Dark\""));
        assert!(on.contains("reduceTransparency -bool true"));
        assert!(on.contains("reduceMotion -bool true"));
        assert!(on.contains("NSAutomaticWindowAnimationsEnabled -bool false"));
        assert!(on.contains("strudel-black.png"));

        let off = render_apply_script(&GuestOptimizations {
            dark_mode: false,
            black_wallpaper: false,
            reduce_transparency: false,
            reduce_motion: false,
            fast_animations: false,
            clipboard_sync: false,
        });
        assert!(off.contains("defaults delete NSGlobalDomain AppleInterfaceStyle"));
        assert!(off.contains("reduceTransparency -bool false"));
        assert!(off.contains("reduceMotion -bool false"));
        assert!(!off.contains("strudel-black.png"));
    }

    #[test]
    fn generates_valid_black_png_and_fat_tools_image() {
        let png = generate_black_png_bytes();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.ends_with(b"IEND\xaeB`\x82"));

        let img = build_tools_fat_image(&GuestOptimizations::default()).unwrap();
        assert_eq!(img.len(), 1024 * 1024);

        let cur = Cursor::new(img);
        let fs = FileSystem::new(cur, FsOptions::new()).unwrap();
        let root = fs.root_dir();

        let mut installer = String::new();
        root.open_file("Install Strudel Tools.command")
            .unwrap()
            .read_to_string(&mut installer)
            .unwrap();
        assert!(installer.contains("com.perkelelabs.strudel.agent.plist"));

        let mut agent = String::new();
        root.open_file("strudel-agent.sh")
            .unwrap()
            .read_to_string(&mut agent)
            .unwrap();
        assert!(agent.contains("10.0.2.100:7878"));

        let mut read_png = Vec::new();
        root.open_file("strudel-black.png")
            .unwrap()
            .read_to_end(&mut read_png)
            .unwrap();
        assert_eq!(read_png, png);
    }

    #[test]
    fn posix_cksum_matches_known_values() {
        // Known POSIX `printf 'hello' | cksum` = 3287646509 5
        assert_eq!(clipboard_cksum("hello"), "3287646509-5");
    }
}
