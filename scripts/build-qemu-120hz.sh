#!/usr/bin/env bash
set -euo pipefail

BUILD_ROOT=/build
SRC_DIR="$BUILD_ROOT/qemu-src"
OUT_DIR="$BUILD_ROOT/qemu-out"

mkdir -p "$BUILD_ROOT"
cd "$BUILD_ROOT"

if [ ! -f "$SRC_DIR/configure" ]; then
    rm -rf "$SRC_DIR" "$BUILD_ROOT/srpm"
    mkdir -p "$BUILD_ROOT/srpm" "$SRC_DIR"
    echo "[qemu-120hz] Downloading Fedora 45 QEMU source RPM..."
    dnf download --source --destdir="$BUILD_ROOT/srpm" qemu
    SRPM=$(ls "$BUILD_ROOT/srpm"/qemu-*.src.rpm | head -n 1)
    echo "[qemu-120hz] Extracting $SRPM..."
    (cd "$BUILD_ROOT/srpm" && rpm2cpio "$SRPM" | cpio -idmv '*.tar.xz')
    TARBALL=$(ls "$BUILD_ROOT/srpm"/qemu-*.tar.xz | head -n 1)
    echo "[qemu-120hz] Unpacking $TARBALL..."
    tar -xf "$TARBALL" --strip-components=1 -C "$SRC_DIR"
    rm -rf "$BUILD_ROOT/srpm"
fi

echo "[qemu-120hz] Patching VNC / GUI refresh intervals (30ms -> 8ms = 125 Hz, idle 3000ms -> 60ms)..."
python3 - "$SRC_DIR" <<'PY'
import pathlib, re, sys

src = pathlib.Path(sys.argv[1])

# 1. include/ui/console.h: 8 ms active refresh (125 Hz), 60 ms idle ceiling
console_h = src / "include/ui/console.h"
txt = console_h.read_text()
txt2 = re.sub(
    r"#define\s+GUI_REFRESH_INTERVAL_DEFAULT\s+\d+",
    "#define GUI_REFRESH_INTERVAL_DEFAULT 8",
    txt,
)
txt2 = re.sub(
    r"#define\s+GUI_REFRESH_INTERVAL_IDLE\s+\d+",
    "#define GUI_REFRESH_INTERVAL_IDLE 60",
    txt2,
)
assert "GUI_REFRESH_INTERVAL_DEFAULT 8" in txt2, "failed to patch GUI_REFRESH_INTERVAL_DEFAULT"
assert "GUI_REFRESH_INTERVAL_IDLE 60" in txt2, "failed to patch GUI_REFRESH_INTERVAL_IDLE"
console_h.write_text(txt2)

# 2. ui/vnc.c: fast 8 ms refresh increment instead of 50 ms jump + instant 8 ms wakeup on pointer input
vnc_c = src / "ui/vnc.c"
ctxt = vnc_c.read_text()
ctxt = re.sub(
    r"#define\s+VNC_REFRESH_INTERVAL_INC\s+\d+",
    "#define VNC_REFRESH_INTERVAL_INC  8",
    ctxt,
)
assert "VNC_REFRESH_INTERVAL_INC  8" in ctxt, "failed to patch VNC_REFRESH_INTERVAL_INC"

marker = "/* strudel-120hz-wakeup */"
if marker not in ctxt:
    needle = "pointer_event(vs, read_u8(data, 1), read_u16(data, 2), read_u16(data, 4));"
    assert needle in ctxt, "failed to find pointer_event dispatch in ui/vnc.c"
    replacement = (
        f"{needle}\n"
        f"        {marker}\n"
        "        if (vs->vd && vs->vd->dcl.update_interval > VNC_REFRESH_INTERVAL_BASE) {\n"
        "            qemu_console_listener_set_refresh(&vs->vd->dcl, VNC_REFRESH_INTERVAL_BASE);\n"
        "        }"
    )
    ctxt = ctxt.replace(needle, replacement, 1)
    print("[qemu-120hz] Patched pointer_event dispatch for instant 8 ms wakeup.")
else:
    print("[qemu-120hz] pointer_event dispatch already patched.")
vnc_c.write_text(ctxt)
PY

mkdir -p "$OUT_DIR"
cd "$OUT_DIR"

if [ ! -f "$OUT_DIR/build.ninja" ]; then
    echo "[qemu-120hz] Configuring lean x86_64 KVM + VNC + PipeWire + usbredir + io_uring build..."
    "$SRC_DIR/configure" \
        --target-list=x86_64-softmmu \
        --prefix=/usr \
        --datadir=/usr/share \
        --disable-modules \
        --disable-docs \
        --disable-user \
        --disable-guest-agent \
        --disable-tools \
        --disable-gtk \
        --disable-sdl \
        --disable-spice \
        --disable-curses \
        --disable-xen \
        --disable-rdma \
        --disable-rbd \
        --disable-libiscsi \
        --disable-libnfs \
        --disable-libssh \
        --disable-curl \
        --disable-vte \
        --disable-brlapi \
        --disable-capstone \
        --disable-debug-info \
        --enable-kvm \
        --enable-vnc \
        --enable-slirp \
        --enable-pipewire \
        --enable-usb-redir \
        --enable-linux-io-uring \
        --enable-zstd
fi

echo "[qemu-120hz] Compiling qemu-system-x86_64 with $(nproc) cores..."
ninja -j"$(nproc)" qemu-system-x86_64

strip -s "$OUT_DIR/qemu-system-x86_64"
echo "[qemu-120hz] Built $OUT_DIR/qemu-system-x86_64 ($(du -h "$OUT_DIR/qemu-system-x86_64" | cut -f1))"
