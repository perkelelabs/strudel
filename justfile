image := "localhost/strudel-builder:f45"
qemu_image := "localhost/strudel-qemu-builder:f45"

builder:
    podman volume exists strudel-cargo-home || podman volume create strudel-cargo-home
    podman volume exists strudel-target || podman volume create strudel-target
    podman build -t {{image}} -f Containerfile .

qemu-builder:
    podman volume exists strudel-qemu-build || podman volume create strudel-qemu-build
    podman build -t {{qemu_image}} -f Containerfile.qemu .

install-qemu: qemu-builder
    mkdir -p ~/.local/bin
    podman run --rm \
        -v "{{justfile_directory()}}:/src:ro,z" \
        -v strudel-qemu-build:/build \
        {{qemu_image}} \
        bash /src/scripts/build-qemu-120hz.sh
    podman run --rm -v strudel-qemu-build:/build:ro {{qemu_image}} \
        cat /build/qemu-out/qemu-system-x86_64 > ~/.local/bin/strudel-qemu-x86_64.new
    chmod +x ~/.local/bin/strudel-qemu-x86_64.new
    mv -f ~/.local/bin/strudel-qemu-x86_64.new ~/.local/bin/strudel-qemu-x86_64

test:
    podman run --rm \
        -v "{{justfile_directory()}}:/src:Z" \
        -v strudel-cargo-home:/cargo-home \
        -v strudel-target:/target \
        {{image}} \
        cargo test --workspace

build:
    podman run --rm \
        -v "{{justfile_directory()}}:/src:Z" \
        -v strudel-cargo-home:/cargo-home \
        -v strudel-target:/target \
        {{image}} \
        cargo build --release -p strudel

install: build
    mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
    podman run --rm -v strudel-target:/target:ro {{image}} \
        cat /target/release/strudel > ~/.local/bin/strudel.new
    chmod +x ~/.local/bin/strudel.new
    mv -f ~/.local/bin/strudel.new ~/.local/bin/strudel
    cp assets/com.perkelelabs.Strudel.svg ~/.local/share/icons/hicolor/scalable/apps/
    cp assets/com.perkelelabs.MacOS.svg ~/.local/share/icons/hicolor/scalable/apps/
    sed "s|@BIN@|$HOME/.local/bin/strudel|" assets/com.perkelelabs.Strudel.desktop > ~/.local/share/applications/com.perkelelabs.Strudel.desktop
    sed "s|@BIN@|$HOME/.local/bin/strudel|" assets/com.perkelelabs.MacOS.desktop > ~/.local/share/applications/com.perkelelabs.MacOS.desktop
    update-desktop-database ~/.local/share/applications 2>/dev/null || true
    gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor 2>/dev/null || true
