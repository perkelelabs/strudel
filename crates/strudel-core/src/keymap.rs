use std::collections::HashMap;

/// Converts Linux evdev keycodes (hardware_keycode - 8 on X11/Wayland/GDK) into QEMU XT scancodes
/// used by RFB `QEMU Extended Key Event` (-258).
///
/// Using hardware evdev keycodes makes physical key positions (including Command/Option and
/// Finnish/Nordic ISO layouts) work identically inside macOS regardless of host keyboard layout.
pub fn evdev_to_xt_scancode(evdev_code: u16) -> Option<u32> {
    let xt: u32 = match evdev_code {
        1 => 0x01,  // KEY_ESC
        2 => 0x02,  // KEY_1
        3 => 0x03,  // KEY_2
        4 => 0x04,  // KEY_3
        5 => 0x05,  // KEY_4
        6 => 0x06,  // KEY_5
        7 => 0x07,  // KEY_6
        8 => 0x08,  // KEY_7
        9 => 0x09,  // KEY_8
        10 => 0x0a, // KEY_9
        11 => 0x0b, // KEY_0
        12 => 0x0c, // KEY_MINUS
        13 => 0x0d, // KEY_EQUAL
        14 => 0x0e, // KEY_BACKSPACE
        15 => 0x0f, // KEY_TAB
        16 => 0x10, // KEY_Q
        17 => 0x11, // KEY_W
        18 => 0x12, // KEY_E
        19 => 0x13, // KEY_R
        20 => 0x14, // KEY_T
        21 => 0x15, // KEY_Y
        22 => 0x16, // KEY_U
        23 => 0x17, // KEY_I
        24 => 0x18, // KEY_O
        25 => 0x19, // KEY_P
        26 => 0x1a, // KEY_LEFTBRACE
        27 => 0x1b, // KEY_RIGHTBRACE
        28 => 0x1c, // KEY_ENTER
        29 => 0x1d, // KEY_LEFTCTRL
        30 => 0x1e, // KEY_A
        31 => 0x1f, // KEY_S
        32 => 0x20, // KEY_D
        33 => 0x21, // KEY_F
        34 => 0x22, // KEY_G
        35 => 0x23, // KEY_H
        36 => 0x24, // KEY_J
        37 => 0x25, // KEY_K
        38 => 0x26, // KEY_L
        39 => 0x27, // KEY_SEMICOLON
        40 => 0x28, // KEY_APOSTROPHE
        41 => 0x29, // KEY_GRAVE
        42 => 0x2a, // KEY_LEFTSHIFT
        43 => 0x2b, // KEY_BACKSLASH
        44 => 0x2c, // KEY_Z
        45 => 0x2d, // KEY_X
        46 => 0x2e, // KEY_C
        47 => 0x2f, // KEY_V
        48 => 0x30, // KEY_B
        49 => 0x31, // KEY_N
        50 => 0x32, // KEY_M
        51 => 0x33, // KEY_COMMA
        52 => 0x34, // KEY_DOT
        53 => 0x35, // KEY_SLASH
        54 => 0x36, // KEY_RIGHTSHIFT
        55 => 0x37, // KEY_KPASTERISK
        56 => 0x38, // KEY_LEFTALT (Option)
        57 => 0x39, // KEY_SPACE
        58 => 0x3a, // KEY_CAPSLOCK
        59 => 0x3b, // KEY_F1
        60 => 0x3c, // KEY_F2
        61 => 0x3d, // KEY_F3
        62 => 0x3e, // KEY_F4
        63 => 0x3f, // KEY_F5
        64 => 0x40, // KEY_F6
        65 => 0x41, // KEY_F7
        66 => 0x42, // KEY_F8
        67 => 0x43, // KEY_F9
        68 => 0x44, // KEY_F10
        69 => 0x45, // KEY_NUMLOCK
        70 => 0x46, // KEY_SCROLLLOCK
        71 => 0x47, // KEY_KP7
        72 => 0x48, // KEY_KP8
        73 => 0x49, // KEY_KP9
        74 => 0x4a, // KEY_KPMINUS
        75 => 0x4b, // KEY_KP4
        76 => 0x4c, // KEY_KP5
        77 => 0x4d, // KEY_KP6
        78 => 0x4e, // KEY_KPPLUS
        79 => 0x4f, // KEY_KP1
        80 => 0x50, // KEY_KP2
        81 => 0x51, // KEY_KP3
        82 => 0x52, // KEY_KP0
        83 => 0x53, // KEY_KPDOT
        86 => 0x56, // KEY_102ND (< > | on ISO/Finnish keyboard)
        87 => 0x57, // KEY_F11
        88 => 0x58, // KEY_F12
        // Extended XT codes (high bit 0x80 set in QEMU RFB extended key encoding)
        96 => 0x9c,  // KEY_KPENTER
        97 => 0x9d,  // KEY_RIGHTCTRL
        98 => 0xb5,  // KEY_KPSLASH
        99 => 0xb7,  // KEY_SYSRQ
        100 => 0xb8, // KEY_RIGHTALT (Right Option)
        102 => 0xc7, // KEY_HOME
        103 => 0xc8, // KEY_UP
        104 => 0xc9, // KEY_PAGEUP
        105 => 0xcb, // KEY_LEFT
        106 => 0xcd, // KEY_RIGHT
        107 => 0xcf, // KEY_END
        108 => 0xd0, // KEY_DOWN
        109 => 0xd1, // KEY_PAGEDOWN
        110 => 0xd2, // KEY_INSERT
        111 => 0xd3, // KEY_DELETE
        125 => 0xdb, // KEY_LEFTMETA (Left Command)
        126 => 0xdc, // KEY_RIGHTMETA (Right Command)
        127 => 0xdd, // KEY_COMPOSE
        _ => return None,
    };
    Some(xt)
}

/// On XKB/Wayland/GTK4, `keycode` is `evdev_code + 8`.
pub fn gdk_keycode_to_xt(gdk_keycode: u32) -> Option<u32> {
    let evdev = gdk_keycode.checked_sub(8)?;
    u16::try_from(evdev).ok().and_then(evdev_to_xt_scancode)
}

/// One key press/release event to emit over RFB to macOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranslatedKey {
    pub down: bool,
    pub keysym: u32,
    pub xt_scancode: Option<u32>,
}

const EVDEV_BACKSPACE: u16 = 14;
const EVDEV_TAB: u16 = 15;
const EVDEV_LEFTCTRL: u16 = 29;
const EVDEV_GRAVE: u16 = 41;
const EVDEV_LEFTSHIFT: u16 = 42;
const EVDEV_RIGHTSHIFT: u16 = 54;
const EVDEV_LEFTALT: u16 = 56;
const EVDEV_SPACE: u16 = 57;
const EVDEV_HOME: u16 = 102;
const EVDEV_LEFT: u16 = 105;
const EVDEV_RIGHT: u16 = 106;
const EVDEV_END: u16 = 107;
const EVDEV_DELETE: u16 = 111;

const XT_CTRL_L: u32 = 0x1d;
const XT_OPT_L: u32 = 0x38;
const XT_CMD_L: u32 = 0xdb;
const XT_A: u32 = 0x1e;
const XT_E: u32 = 0x12;
const XT_UP: u32 = 0xc8;
const XT_LEFT: u32 = 0xcb;
const XT_RIGHT: u32 = 0xcd;
const XT_DOWN: u32 = 0xd0;

const XK_CTRL_L: u32 = 0xffe3;
const XK_ALT_L: u32 = 0xffe9;
const XK_SUPER_L: u32 = 0xffeb;
const XK_UP: u32 = 0xff52;
const XK_LEFT: u32 = 0xff51;
const XK_RIGHT: u32 = 0xff53;
const XK_DOWN: u32 = 0xff54;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTranslation {
    /// Standard pass-through (same keysym/xt released on key-up).
    Direct { keysym: u32, xt: Option<u32> },
    /// Synthetic modifier pressed temporarily for this key (e.g., Home -> Ctrl+A or Cmd+Left).
    WithTempMod {
        mod_keysym: u32,
        mod_xt: u32,
        key_keysym: u32,
        key_xt: u32,
    },
    /// Temporarily released held Command (from host LeftCtrl) and pressed Option instead
    /// (e.g., Ctrl+Left/Right/Backspace -> Option+Left/Right/Backspace for word editing).
    SwapCmdToOpt { key_keysym: u32, key_xt: u32 },
}

/// Pure, hardware-free keyboard translator bridging Linux / `lnxmac` shortcuts cleanly into macOS:
/// - `LeftCtrl` (which `lnxmac` emits for `Cmd+C/V/X/A/Z/W/T/...` and `Cmd+Click`) -> macOS `Command` (`0xdb`).
/// - Bare `Home` / `End` (which `lnxmac` emits for `Control+A` / `Control+E` and `Cmd+Left` / `Cmd+Right`)
///   -> macOS `Control+A` / `Control+E` (works in both Cocoa text fields and macOS Terminal).
/// - `Shift+Home` / `Shift+End` (`Cmd+Shift+Left/Right`, `Cmd+Backspace`, `Ctrl+K`)
///   -> macOS `Command+Shift+Left` / `Command+Shift+Right`.
/// - `Ctrl+Home` / `Ctrl+End` (`Cmd+Up` / `Cmd+Down`) -> macOS `Command+Up` / `Command+Down`.
/// - `Ctrl+Left/Right/Backspace/Delete` (`Option+Left/Right/Backspace`, `Ctrl+W`)
///   -> macOS `Option+Left/Right/Backspace/Delete`.
/// - `RightCtrl` passes through untouched as real macOS `Control`.
#[derive(Debug, Default)]
pub struct MacKeyTranslator {
    host_lctrl: bool,
    host_lalt: bool,
    host_lshift: bool,
    host_rshift: bool,
    cmd_virt_down: bool,
    opt_virt_down: bool,
    alt_cmd_switcher: bool,
    active: HashMap<u16, ActiveTranslation>,
}

impl MacKeyTranslator {
    pub fn new() -> Self {
        Self::default()
    }

    fn shift_held(&self) -> bool {
        self.host_lshift || self.host_rshift
    }

    /// Translates one GTK4 key press or release event into zero or more RFB key events.
    pub fn handle_key(&mut self, down: bool, keysym: u32, gdk_keycode: u32) -> Vec<TranslatedKey> {
        let Some(evdev) = gdk_keycode.checked_sub(8).and_then(|v| u16::try_from(v).ok()) else {
            return vec![TranslatedKey {
                down,
                keysym,
                xt_scancode: None,
            }];
        };

        let mut out = Vec::new();

        // Track Shift state while still forwarding Shift directly to macOS.
        if evdev == EVDEV_LEFTSHIFT {
            self.host_lshift = down;
            out.push(TranslatedKey {
                down,
                keysym,
                xt_scancode: evdev_to_xt_scancode(evdev),
            });
            return out;
        }
        if evdev == EVDEV_RIGHTSHIFT {
            self.host_rshift = down;
            out.push(TranslatedKey {
                down,
                keysym,
                xt_scancode: evdev_to_xt_scancode(evdev),
            });
            return out;
        }

        // Map host LeftCtrl -> macOS Left Command (0xdb).
        if evdev == EVDEV_LEFTCTRL {
            self.host_lctrl = down;
            if down {
                if !self.cmd_virt_down {
                    self.cmd_virt_down = true;
                    out.push(TranslatedKey {
                        down: true,
                        keysym: XK_SUPER_L,
                        xt_scancode: Some(XT_CMD_L),
                    });
                }
            } else if self.cmd_virt_down && !self.alt_cmd_switcher {
                self.cmd_virt_down = false;
                out.push(TranslatedKey {
                    down: false,
                    keysym: XK_SUPER_L,
                    xt_scancode: Some(XT_CMD_L),
                });
            }
            return out;
        }

        // Track host LeftAlt: normally macOS Option, but promoted to macOS Command
        // for lnxmac's Cmd+Space (Spotlight), Cmd+Tab (App Switcher), and Cmd+Grave.
        if evdev == EVDEV_LEFTALT {
            self.host_lalt = down;
            if down {
                if !self.opt_virt_down && !self.alt_cmd_switcher {
                    self.opt_virt_down = true;
                    out.push(TranslatedKey {
                        down: true,
                        keysym: XK_ALT_L,
                        xt_scancode: Some(XT_OPT_L),
                    });
                }
            } else {
                if self.alt_cmd_switcher {
                    self.alt_cmd_switcher = false;
                    if self.cmd_virt_down && !self.host_lctrl {
                        self.cmd_virt_down = false;
                        out.push(TranslatedKey {
                            down: false,
                            keysym: XK_SUPER_L,
                            xt_scancode: Some(XT_CMD_L),
                        });
                    }
                }
                if self.opt_virt_down {
                    self.opt_virt_down = false;
                    out.push(TranslatedKey {
                        down: false,
                        keysym: XK_ALT_L,
                        xt_scancode: Some(XT_OPT_L),
                    });
                }
            }
            return out;
        }

        if down {
            // Ignore duplicate press on an already-active translated key by re-sending only the key.
            if let Some(existing) = self.active.get(&evdev).copied() {
                match existing {
                    ActiveTranslation::Direct { keysym, xt } => {
                        out.push(TranslatedKey {
                            down: true,
                            keysym,
                            xt_scancode: xt,
                        });
                    }
                    ActiveTranslation::WithTempMod {
                        key_keysym, key_xt, ..
                    }
                    | ActiveTranslation::SwapCmdToOpt { key_keysym, key_xt } => {
                        out.push(TranslatedKey {
                            down: true,
                            keysym: key_keysym,
                            xt_scancode: Some(key_xt),
                        });
                    }
                }
                return out;
            }

            // 1. Home / End navigation (lnxmac Ctrl+A/E, Cmd+Left/Right/Up/Down, Cmd+Backspace, Ctrl+K)
            if evdev == EVDEV_HOME || evdev == EVDEV_END {
                let is_home = evdev == EVDEV_HOME;
                if self.host_lctrl {
                    // Command is already held via host_lctrl -> Command+Up / Command+Down
                    let (sym, xt) = if is_home {
                        (XK_UP, XT_UP)
                    } else {
                        (XK_DOWN, XT_DOWN)
                    };
                    self.active
                        .insert(evdev, ActiveTranslation::Direct { keysym: sym, xt: Some(xt) });
                    out.push(TranslatedKey {
                        down: true,
                        keysym: sym,
                        xt_scancode: Some(xt),
                    });
                    return out;
                } else if self.shift_held() {
                    // Shift+Home / Shift+End -> Command+Shift+Left / Command+Shift+Right
                    let (sym, xt) = if is_home {
                        (XK_LEFT, XT_LEFT)
                    } else {
                        (XK_RIGHT, XT_RIGHT)
                    };
                    self.active.insert(
                        evdev,
                        ActiveTranslation::WithTempMod {
                            mod_keysym: XK_SUPER_L,
                            mod_xt: XT_CMD_L,
                            key_keysym: sym,
                            key_xt: xt,
                        },
                    );
                    out.push(TranslatedKey {
                        down: true,
                        keysym: XK_SUPER_L,
                        xt_scancode: Some(XT_CMD_L),
                    });
                    out.push(TranslatedKey {
                        down: true,
                        keysym: sym,
                        xt_scancode: Some(xt),
                    });
                    return out;
                } else {
                    // Bare Home / End -> Control+A / Control+E (works in all macOS text fields AND Terminal!)
                    let (sym, xt) = if is_home {
                        (b'a' as u32, XT_A)
                    } else {
                        (b'e' as u32, XT_E)
                    };
                    self.active.insert(
                        evdev,
                        ActiveTranslation::WithTempMod {
                            mod_keysym: XK_CTRL_L,
                            mod_xt: XT_CTRL_L,
                            key_keysym: sym,
                            key_xt: xt,
                        },
                    );
                    out.push(TranslatedKey {
                        down: true,
                        keysym: XK_CTRL_L,
                        xt_scancode: Some(XT_CTRL_L),
                    });
                    out.push(TranslatedKey {
                        down: true,
                        keysym: sym,
                        xt_scancode: Some(xt),
                    });
                    return out;
                }
            }

            // 2. Ctrl + Left/Right/Backspace/Delete (lnxmac Option+Left/Right/Backspace, Ctrl+W)
            //    -> macOS Option + Left/Right/Backspace/Delete
            if self.host_lctrl
                && matches!(
                    evdev,
                    EVDEV_LEFT | EVDEV_RIGHT | EVDEV_BACKSPACE | EVDEV_DELETE
                )
            {
                if let Some(xt) = evdev_to_xt_scancode(evdev) {
                    if self.cmd_virt_down {
                        self.cmd_virt_down = false;
                        out.push(TranslatedKey {
                            down: false,
                            keysym: XK_SUPER_L,
                            xt_scancode: Some(XT_CMD_L),
                        });
                    }
                    self.active.insert(
                        evdev,
                        ActiveTranslation::SwapCmdToOpt {
                            key_keysym: keysym,
                            key_xt: xt,
                        },
                    );
                    out.push(TranslatedKey {
                        down: true,
                        keysym: XK_ALT_L,
                        xt_scancode: Some(XT_OPT_L),
                    });
                    out.push(TranslatedKey {
                        down: true,
                        keysym,
                        xt_scancode: Some(xt),
                    });
                    return out;
                }
            }

            // 2b. lnxmac Cmd+Space (Spotlight), Cmd+Tab (App Switcher), Cmd+Grave (Window Switcher)
            //     arrive as LeftAlt + Space/Tab/Grave when system shortcuts are inhibited in fullscreen.
            if self.host_lalt
                && !self.host_lctrl
                && matches!(evdev, EVDEV_SPACE | EVDEV_TAB | EVDEV_GRAVE)
            {
                if !self.alt_cmd_switcher {
                    if self.opt_virt_down {
                        self.opt_virt_down = false;
                        out.push(TranslatedKey {
                            down: false,
                            keysym: XK_ALT_L,
                            xt_scancode: Some(XT_OPT_L),
                        });
                    }
                    self.alt_cmd_switcher = true;
                    if !self.cmd_virt_down {
                        self.cmd_virt_down = true;
                        out.push(TranslatedKey {
                            down: true,
                            keysym: XK_SUPER_L,
                            xt_scancode: Some(XT_CMD_L),
                        });
                    }
                }
                let xt = evdev_to_xt_scancode(evdev);
                self.active
                    .insert(evdev, ActiveTranslation::Direct { keysym, xt });
                out.push(TranslatedKey {
                    down: true,
                    keysym,
                    xt_scancode: xt,
                });
                return out;
            }

            // 3. Default pass-through
            let xt = evdev_to_xt_scancode(evdev);
            self.active
                .insert(evdev, ActiveTranslation::Direct { keysym, xt });
            out.push(TranslatedKey {
                down: true,
                keysym,
                xt_scancode: xt,
            });
            out
        } else {
            // Key release: unwind exact matching translation so zero modifiers ever stick.
            match self.active.remove(&evdev) {
                Some(ActiveTranslation::Direct { keysym, xt }) => {
                    out.push(TranslatedKey {
                        down: false,
                        keysym,
                        xt_scancode: xt,
                    });
                }
                Some(ActiveTranslation::WithTempMod {
                    mod_keysym,
                    mod_xt,
                    key_keysym,
                    key_xt,
                }) => {
                    out.push(TranslatedKey {
                        down: false,
                        keysym: key_keysym,
                        xt_scancode: Some(key_xt),
                    });
                    out.push(TranslatedKey {
                        down: false,
                        keysym: mod_keysym,
                        xt_scancode: Some(mod_xt),
                    });
                }
                Some(ActiveTranslation::SwapCmdToOpt { key_keysym, key_xt }) => {
                    out.push(TranslatedKey {
                        down: false,
                        keysym: key_keysym,
                        xt_scancode: Some(key_xt),
                    });
                    out.push(TranslatedKey {
                        down: false,
                        keysym: XK_ALT_L,
                        xt_scancode: Some(XT_OPT_L),
                    });
                    if self.host_lctrl && !self.cmd_virt_down {
                        self.cmd_virt_down = true;
                        out.push(TranslatedKey {
                            down: true,
                            keysym: XK_SUPER_L,
                            xt_scancode: Some(XT_CMD_L),
                        });
                    }
                }
                None => {
                    out.push(TranslatedKey {
                        down: false,
                        keysym,
                        xt_scancode: evdev_to_xt_scancode(evdev),
                    });
                }
            }
            out
        }
    }

    /// Releases every currently active key and modifier (called when the console loses focus).
    pub fn reset(&mut self) -> Vec<TranslatedKey> {
        let mut out = Vec::new();
        let active: Vec<ActiveTranslation> = self.active.drain().map(|(_, v)| v).collect();
        for tr in active {
            match tr {
                ActiveTranslation::Direct { keysym, xt } => {
                    out.push(TranslatedKey {
                        down: false,
                        keysym,
                        xt_scancode: xt,
                    });
                }
                ActiveTranslation::WithTempMod {
                    mod_keysym,
                    mod_xt,
                    key_keysym,
                    key_xt,
                } => {
                    out.push(TranslatedKey {
                        down: false,
                        keysym: key_keysym,
                        xt_scancode: Some(key_xt),
                    });
                    out.push(TranslatedKey {
                        down: false,
                        keysym: mod_keysym,
                        xt_scancode: Some(mod_xt),
                    });
                }
                ActiveTranslation::SwapCmdToOpt { key_keysym, key_xt } => {
                    out.push(TranslatedKey {
                        down: false,
                        keysym: key_keysym,
                        xt_scancode: Some(key_xt),
                    });
                    out.push(TranslatedKey {
                        down: false,
                        keysym: XK_ALT_L,
                        xt_scancode: Some(XT_OPT_L),
                    });
                }
            }
        }
        if self.cmd_virt_down {
            self.cmd_virt_down = false;
            out.push(TranslatedKey {
                down: false,
                keysym: XK_SUPER_L,
                xt_scancode: Some(XT_CMD_L),
            });
        }
        if self.opt_virt_down {
            self.opt_virt_down = false;
            out.push(TranslatedKey {
                down: false,
                keysym: XK_ALT_L,
                xt_scancode: Some(XT_OPT_L),
            });
        }
        if self.host_lshift {
            self.host_lshift = false;
            out.push(TranslatedKey {
                down: false,
                keysym: 0xffe1,
                xt_scancode: Some(0x2a),
            });
        }
        if self.host_rshift {
            self.host_rshift = false;
            out.push(TranslatedKey {
                down: false,
                keysym: 0xffe2,
                xt_scancode: Some(0x36),
            });
        }
        self.host_lctrl = false;
        self.host_lalt = false;
        self.alt_cmd_switcher = false;
        out
    }
}

/// Accumulates smooth Wayland touchpad scroll deltas (surface pixels) and discrete wheel deltas
/// into controlled RFB wheel ticks so two-finger scrolling inside macOS feels natural instead of
/// firing a full wheel notch on every 120 Hz micro-delta.
#[derive(Debug, Default)]
pub struct ScrollAccumulator {
    accum_y: f64,
}

impl ScrollAccumulator {
    /// Logical surface pixels per discrete RFB wheel tick on a two-finger touchpad.
    pub const SURFACE_PX_PER_TICK: f64 = 48.0;
    /// Normalized wheel units per discrete RFB wheel tick on a physical mouse wheel.
    pub const WHEEL_UNITS_PER_TICK: f64 = 1.0;
    /// Cap ticks per single scroll event so fast flicks stay controllable.
    pub const MAX_TICKS_PER_EVENT: i32 = 2;

    /// Adds a vertical scroll delta (`dy < 0` = scroll up, `dy > 0` = scroll down).
    /// Returns a signed tick count (negative = up, positive = down).
    pub fn push(&mut self, dy: f64, is_surface_pixels: bool) -> i32 {
        if !dy.is_finite() || dy == 0.0 {
            return 0;
        }
        let step = if is_surface_pixels {
            Self::SURFACE_PX_PER_TICK
        } else {
            Self::WHEEL_UNITS_PER_TICK
        };
        // Reset opposite-direction residue immediately on direction reversal for snappy feel.
        if (self.accum_y > 0.0 && dy < 0.0) || (self.accum_y < 0.0 && dy > 0.0) {
            self.accum_y = 0.0;
        }
        self.accum_y += dy;
        let raw_ticks = (self.accum_y / step).trunc() as i32;
        if raw_ticks == 0 {
            return 0;
        }
        self.accum_y -= (raw_ticks as f64) * step;
        raw_ticks.clamp(-Self::MAX_TICKS_PER_EVENT, Self::MAX_TICKS_PER_EVENT)
    }

    pub fn reset(&mut self) {
        self.accum_y = 0.0;
    }
}

/// Converts a logical vertical scroll direction from GTK4 (`ticks > 0` = scroll content down,
/// `ticks < 0` = scroll content up; host GNOME natural-scrolling is already applied by GTK4)
/// into the RFB pointer button mask bit for macOS (whose default Natural Scrolling inverts USB
/// wheel notches, so RFB button 4 / `1 << 3` scrolls content down and button 5 / `1 << 4` up).
pub fn macos_rfb_scroll_button_bit(ticks: i32) -> u8 {
    if ticks > 0 {
        1u8 << 3 // RFB button 4 (wheel up) -> macOS natural scroll down
    } else {
        1u8 << 4 // RFB button 5 (wheel down) -> macOS natural scroll up
    }
}

/// Returns true when pointer coordinates `(x, y)` inside a fullscreen console of width `width`
/// lie in the top-center "notch" hotzone (middle 16% of the top 3px edge).
///
/// This dead zone sits strictly between macOS's left app menus and right status bar icons,
/// allowing unobtrusive hover reveal of Strudel's fullscreen controls without ever blocking
/// macOS menu bar clicks.
pub fn is_fullscreen_notch_hotzone(x: f64, y: f64, width: f64) -> bool {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || width <= 0.0 {
        return false;
    }
    if !(0.0..=6.0).contains(&y) {
        return false;
    }
    let rel_x = x / width;
    (0.40..=0.60).contains(&rel_x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_and_macos_command_keys() {
        assert_eq!(gdk_keycode_to_xt(9), Some(0x01)); // Escape (evdev 1)
        assert_eq!(gdk_keycode_to_xt(133), Some(0xdb)); // Left Super/Command (evdev 125)
        assert_eq!(gdk_keycode_to_xt(94), Some(0x56)); // ISO < > key (evdev 86)
        assert_eq!(gdk_keycode_to_xt(111), Some(0xc8)); // Arrow Up (evdev 103)
        assert_eq!(gdk_keycode_to_xt(2), None); // underflow < 8
    }

    #[test]
    fn translates_lnxmac_cmd_copy_paste_to_macos_command() {
        let mut tr = MacKeyTranslator::new();
        // lnxmac sends LeftCtrl (gdk 37 = evdev 29) + C (gdk 54 = evdev 46)
        let down_ctrl = tr.handle_key(true, XK_CTRL_L, 37);
        assert_eq!(
            down_ctrl,
            vec![TranslatedKey {
                down: true,
                keysym: XK_SUPER_L,
                xt_scancode: Some(XT_CMD_L)
            }]
        );
        let down_c = tr.handle_key(true, b'c' as u32, 54);
        assert_eq!(down_c[0].xt_scancode, Some(0x2e));
        let up_c = tr.handle_key(false, b'c' as u32, 54);
        assert!(!up_c[0].down);
        let up_ctrl = tr.handle_key(false, XK_CTRL_L, 37);
        assert_eq!(
            up_ctrl,
            vec![TranslatedKey {
                down: false,
                keysym: XK_SUPER_L,
                xt_scancode: Some(XT_CMD_L)
            }]
        );
    }

    #[test]
    fn translates_lnxmac_ctrl_a_and_e_home_end_to_macos_ctrl_a_and_e() {
        let mut tr = MacKeyTranslator::new();
        // Bare Home (gdk 110 = evdev 102) -> Control+A
        let home_down = tr.handle_key(true, 0xff50, 110);
        assert_eq!(home_down.len(), 2);
        assert_eq!(home_down[0].xt_scancode, Some(XT_CTRL_L));
        assert_eq!(home_down[1].xt_scancode, Some(XT_A));
        let home_up = tr.handle_key(false, 0xff50, 110);
        assert_eq!(home_up.len(), 2);
        assert!(!home_up[0].down && home_up[0].xt_scancode == Some(XT_A));
        assert!(!home_up[1].down && home_up[1].xt_scancode == Some(XT_CTRL_L));

        // Bare End (gdk 115 = evdev 107) -> Control+E
        let end_down = tr.handle_key(true, 0xff57, 115);
        assert_eq!(end_down[0].xt_scancode, Some(XT_CTRL_L));
        assert_eq!(end_down[1].xt_scancode, Some(XT_E));
        let end_up = tr.handle_key(false, 0xff57, 115);
        assert_eq!(end_up.len(), 2);
    }

    #[test]
    fn translates_shift_home_end_and_opt_word_navigation() {
        let mut tr = MacKeyTranslator::new();
        // Shift+Home (gdk 50 = LShift, gdk 110 = Home) -> Command+Shift+Left
        let _ = tr.handle_key(true, 0xffe1, 50);
        let down = tr.handle_key(true, 0xff50, 110);
        assert_eq!(down[0].xt_scancode, Some(XT_CMD_L));
        assert_eq!(down[1].xt_scancode, Some(XT_LEFT));
        let _ = tr.handle_key(false, 0xff50, 110);
        let _ = tr.handle_key(false, 0xffe1, 50);

        // lnxmac Option+Left arrives as Ctrl+Left (gdk 37 + gdk 113 = evdev 105) -> Option+Left
        let _ = tr.handle_key(true, XK_CTRL_L, 37);
        let left_down = tr.handle_key(true, XK_LEFT, 113);
        assert_eq!(left_down.len(), 3); // release Cmd, press Opt, press Left
        assert!(!left_down[0].down && left_down[0].xt_scancode == Some(XT_CMD_L));
        assert!(left_down[1].down && left_down[1].xt_scancode == Some(XT_OPT_L));
        assert!(left_down[2].down && left_down[2].xt_scancode == Some(XT_LEFT));
        let left_up = tr.handle_key(false, XK_LEFT, 113);
        assert_eq!(left_up.len(), 3); // release Left, release Opt, restore Cmd
        assert!(left_up[2].down && left_up[2].xt_scancode == Some(XT_CMD_L));
    }

    #[test]
    fn scroll_accumulator_throttles_touchpad_and_preserves_mouse_wheel() {
        let mut acc = ScrollAccumulator::default();
        // Touchpad micro-deltas (8px each) shouldn't fire until 48px accumulated
        for _ in 0..5 {
            assert_eq!(acc.push(8.0, true), 0);
        }
        assert_eq!(acc.push(8.0, true), 1); // 48px -> 1 tick down
        // Direction reversal clears residue cleanly
        assert_eq!(acc.push(-24.0, true), 0);
        assert_eq!(acc.push(-24.0, true), -1); // 1 tick up
        // Huge swipe is clamped to MAX_TICKS_PER_EVENT
        assert_eq!(acc.push(500.0, true), ScrollAccumulator::MAX_TICKS_PER_EVENT);
        // Discrete physical mouse wheel (1.0 per notch) emits 1:1
        acc.reset();
        assert_eq!(acc.push(1.0, false), 1);
        assert_eq!(acc.push(-1.0, false), -1);

        // macOS natural scrolling inverts USB wheel bits so logical down (+1) sends RFB button 4
        assert_eq!(macos_rfb_scroll_button_bit(1), 1u8 << 3);
        assert_eq!(macos_rfb_scroll_button_bit(-1), 1u8 << 4);
    }

    #[test]
    fn translates_fullscreen_cmd_space_and_cmd_tab_switcher() {
        let mut tr = MacKeyTranslator::new();
        // lnxmac Cmd+Space -> LeftAlt (evdev 56, gdk 64) + Space (evdev 57, gdk 65)
        let alt_down = tr.handle_key(true, XK_ALT_L, 64);
        assert_eq!(alt_down.len(), 1);
        assert_eq!(alt_down[0].xt_scancode, Some(XT_OPT_L));

        let spc_down = tr.handle_key(true, 0x0020, 65);
        assert_eq!(spc_down.len(), 3); // release Opt, press Cmd, press Space
        assert!(!spc_down[0].down && spc_down[0].xt_scancode == Some(XT_OPT_L));
        assert!(spc_down[1].down && spc_down[1].xt_scancode == Some(XT_CMD_L));
        assert!(spc_down[2].down && spc_down[2].xt_scancode == Some(0x39));

        let spc_up = tr.handle_key(false, 0x0020, 65);
        assert_eq!(spc_up.len(), 1);
        assert!(!spc_up[0].down && spc_up[0].xt_scancode == Some(0x39));

        let alt_up = tr.handle_key(false, XK_ALT_L, 64);
        assert_eq!(alt_up.len(), 1);
        assert!(!alt_up[0].down && alt_up[0].xt_scancode == Some(XT_CMD_L));

        // Multi-tap Cmd+Tab switcher keeps Command held until LeftAlt is released
        let _ = tr.handle_key(true, XK_ALT_L, 64);
        let tab1_down = tr.handle_key(true, 0xff09, 23); // evdev 15 = Tab
        assert_eq!(tab1_down.len(), 3);
        assert!(tab1_down[1].down && tab1_down[1].xt_scancode == Some(XT_CMD_L));
        let tab1_up = tr.handle_key(false, 0xff09, 23);
        assert_eq!(tab1_up.len(), 1); // Command stays held!
        let tab2_down = tr.handle_key(true, 0xff09, 23);
        assert_eq!(tab2_down.len(), 1); // Only Tab pressed again
        let tab2_up = tr.handle_key(false, 0xff09, 23);
        assert_eq!(tab2_up.len(), 1);
        let alt_up2 = tr.handle_key(false, XK_ALT_L, 64);
        assert_eq!(alt_up2.len(), 1);
        assert!(!alt_up2[0].down && alt_up2[0].xt_scancode == Some(XT_CMD_L));
    }

    #[test]
    fn fullscreen_notch_hotzone_avoids_macos_menus_and_status_icons() {
        let w = 1728.0;
        // Exact top-center triggers
        assert!(is_fullscreen_notch_hotzone(w * 0.50, 0.0, w));
        assert!(is_fullscreen_notch_hotzone(w * 0.45, 2.0, w));
        // Apple menu (far left) and app menus (File/Edit/View) do NOT trigger
        assert!(!is_fullscreen_notch_hotzone(10.0, 0.0, w));
        assert!(!is_fullscreen_notch_hotzone(w * 0.25, 0.0, w));
        // Right status bar (Wi-Fi, Control Center, Clock) does NOT trigger
        assert!(!is_fullscreen_notch_hotzone(w * 0.85, 0.0, w));
        assert!(!is_fullscreen_notch_hotzone(w - 5.0, 0.0, w));
        // Lower than top 3px does NOT trigger
        assert!(!is_fullscreen_notch_hotzone(w * 0.50, 12.0, w));
    }
}
