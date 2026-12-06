FROM registry.fedoraproject.org/fedora:45

RUN dnf install -y --setopt=install_weak_deps=False \
    rust \
    cargo \
    gcc \
    pkgconf-pkg-config \
    gtk4-devel \
    libadwaita-devel \
    librsvg2-tools \
    && dnf clean all

ENV CARGO_HOME=/cargo-home
ENV CARGO_TARGET_DIR=/target
WORKDIR /src
