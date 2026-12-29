#!/bin/bash
# PID 1 in the builder, booted with the Debian kernel from the container.
set -euxo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root DEBIAN_FRONTEND=noninteractive
trap 'sync; /bin/busybox poweroff -f' EXIT
mountpoint -q /proc || mount -t proc proc /proc
mountpoint -q /sys || mount -t sysfs sys /sys
mountpoint -q /dev || mount -t devtmpfs dev /dev
mkdir -p /dev/pts /dev/shm
mountpoint -q /dev/pts || mount -t devpts devpts /dev/pts
ln -sfn /proc/self/fd /dev/fd
ip link set lo up
ip link set eth0 up
ip addr add 10.0.2.15/24 dev eth0
ip route add default via 10.0.2.2
echo nameserver 10.0.2.3 >/etc/resolv.conf
mkfs.ext4 -qF /dev/vdb
mount /dev/vdb /mnt
# Only the candidate comes from the host. Keep apt's archive signature checks enabled.
pkgs=(
    systemd-sysv systemd-timesyncd libpam-systemd dbus-user-session udev kmod
    xvfb x11-utils python3-pil kbd python3 util-linux apparmor accountsservice polkitd
    libdrm2 libgbm1 libegl1 libegl-mesa0 libgles2 libpng16-16t64 libgl1-mesa-dri
    xserver-xorg xserver-xorg-core xserver-xorg-input-libinput x11-xkb-utils xwayland xauth
    xkb-data keyboard-configuration fonts-dejavu-core dconf-cli
    gdm3 gnome-session gnome-shell gnome-settings-daemon gnome-terminal
    lightdm lightdm-gtk-greeter xfce4
    sddm sddm-theme-breeze kwin-wayland plasma-desktop plasma-workspace
    qt6-wayland layer-shell-qt
)
mmdebstrap --mode=root --variant=minbase --skip=check/empty \
    --include="${pkgs[*]}" trixie /mnt \
    'deb http://deb.debian.org/debian trixie main' \
    'deb http://deb.debian.org/debian-security trixie-security main'
cd /mnt
cp -a /usr/lib/modules usr/lib/
mkdir -p usr/local/bin etc/systemd/system/multi-user.target.wants
cp /newcomer /counter /probe.py usr/local/bin/
cp /package.deb tmp/laminar.deb
cp --remove-destination -L /etc/resolv.conf etc/resolv.conf
mount -t proc proc proc
mount --bind /dev dev
mount -t devpts devpts dev/pts
chroot . apt-get update
chroot . apt-get install -y /tmp/laminar.deb
chroot . /usr/libexec/laminar/laminar-login allow version
chroot . ldd /usr/local/bin/newcomer | tee /tmp/newcomer.libs
if grep -F 'not found' /tmp/newcomer.libs; then exit 1; fi
rm tmp/laminar.deb
. /guest.sh
umount dev/pts dev proc
echo ready >root/installed
cd /
umount /mnt
echo 'Disk complete'
