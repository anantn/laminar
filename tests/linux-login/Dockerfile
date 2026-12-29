FROM debian:trixie-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    qemu-system-x86 qemu-system-gui qemu-utils ovmf dbus-daemon systemd \
    python3-pil mmdebstrap debian-archive-keyring gpgv iproute2 e2fsprogs \
    linux-image-amd64 initramfs-tools busybox mount kmod \
    gcc libc6-dev pkg-config libgtk-3-dev && \
    rm -rf /var/lib/apt/lists/*
