#!/bin/bash
# Inside Docker. Only the guest writes SELinux labels.
set -euxo pipefail
mkdir -p /disks/fedora
cd /disks/fedora
if [[ -s ready && $(cat ready) == "$1" ]]; then exit 0; fi
rm -f ready base.raw
rpm -q gdm selinux-policy-targeted
version=$(rpm -q --qf '%{VERSION}-%{RELEASE}.%{ARCH}' kernel-core)
cp "/usr/lib/modules/$version/vmlinuz" kernel
depmod "$version"
dracut --force --no-hostonly --add-drivers 'virtio_pci virtio_blk virtio_console ext4' "$PWD/initrd" "$version"

mkdir -p /tree/{boot,dev,proc,sys,run,mnt,tmp,home,root}
chmod 1777 /tree/tmp
cp -a /{usr,etc,var,bin,sbin,lib,lib64} /tree/
printf 'SELINUX=enforcing\nSELINUXTYPE=targeted\n' >/tree/etc/selinux/config
data=$(ar t /package.deb | grep '^data\.tar')
ar p /package.deb "$data" >"/tmp/$data"
tar -xf "/tmp/$data" -C /tree
mkdir -p /tree/usr/local/bin /tree/etc/systemd/system/multi-user.target.wants
gcc -O2 -Wall -Wextra /src/counter.c -o /tree/usr/local/bin/counter $(pkg-config --cflags --libs gtk+-3.0)
cp /newcomer /src/probe.py /tree/usr/local/bin/
cp /src/guest.sh /tree/root/
cat >/tree/root/install.sh <<'INSTALL'
#!/bin/bash
set -euxo pipefail
exec >/dev/ttyS0 2>&1
cd /
[[ $(getenforce) == Permissive ]]
ldd /usr/libexec/laminar/laminar-{login,fetch} /usr/lib/laminar/laminar-host /usr/local/bin/newcomer 2>&1 | tee /tmp/libs
if grep -F 'not found' /tmp/libs; then exit 1; fi
systemd-sysusers laminar-login.conf
systemctl daemon-reload
modprobe -qa uinput uhid || true
udevadm control --reload
udevadm trigger --subsystem-match=misc
systemd-tmpfiles --create
systemctl preset laminar-login.service
systemctl --global preset laminar.service
systemctl enable auditd
. /root/guest.sh
# GNOME greets a new person with a window that takes the keyboard.
mkdir -p /etc/dconf/db/local.d
printf "[org/gnome/shell]\nwelcome-dialog-last-shown-version='999'\n" >/etc/dconf/db/local.d/00-counter
dconf update
# Its shell gets the mode on the command line, which wins over guest.sh's variable.
mkdir -p /etc/systemd/user/org.gnome.Shell"@"user.service.d
printf '[Service]\nExecStart=\nExecStart=/usr/bin/gnome-shell --mode=counter\n' >/etc/systemd/user/org.gnome.Shell"@"user.service.d/counter.conf
restorecon -RFx /
echo ready >/root/installed
INSTALL
chmod +x /tree/root/install.sh
truncate -s 16G base.raw
mkfs.ext4 -qF -d /tree base.raw
timeout 10m qemu-system-x86_64 -accel kvm -cpu host -smp 4 -m 4096 -no-reboot \
    -display none -vga none -serial stdio -monitor none -kernel kernel -initrd initrd \
    -append 'root=/dev/vda rw console=ttyS0 selinux=1 enforcing=0 systemd.unit=kernel-command-line.target systemd.run=/root/install.sh systemd.run_success_action=poweroff systemd.run_failure_action=poweroff panic=1' \
    -drive file=base.raw,format=raw,if=virtio -nic none -device virtio-rng-pci
debugfs -R 'cat /root/installed' base.raw | grep -Fx ready
echo "$1" >ready
