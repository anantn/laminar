#!/bin/bash
# Inside Docker. Only the little builder VM mounts filesystems.
set -euxo pipefail
cd /disks
if [[ -s ready && $(cat ready) == "$1" ]]; then exit 0; fi
rm -f ready maker.raw base.raw
gcc -O2 -Wall -Wextra /src/counter.c -o counter $(pkg-config --cflags --libs gtk+-3.0)
kernel=(/boot/vmlinuz-*)
[[ ${#kernel[@]} == 1 ]]
version=${kernel[0]#/boot/vmlinuz-}
cp "${kernel[0]}" kernel
printf '%s\n' virtio_pci virtio_blk virtio_net virtio_console ext4 >> /etc/initramfs-tools/modules
mkinitramfs -o initrd "$version"
mkdir -p /maker/{boot,run,dev,proc,sys,mnt,tmp,root,var/{lib/{dpkg,apt/lists/partial},cache/apt/archives/partial,log,tmp}}
chmod 1777 /maker/{tmp,var/tmp}
cp -a /usr /etc /bin /sbin /lib /lib64 /maker/
cp -a /var/lib/dpkg/. /maker/var/lib/dpkg/
cp /package.deb /newcomer counter /src/{install.sh,guest.sh,probe.py} /maker/
chmod +x /maker/install.sh
truncate -s 6G maker.raw
mkfs.ext4 -qF -d /maker maker.raw
truncate -s 16G base.raw
timeout 90m qemu-system-x86_64 -accel kvm -cpu host -smp 4 -m 4096 -no-reboot \
    -display none -serial stdio -monitor none -kernel kernel -initrd initrd \
    -append 'root=/dev/vda rw console=ttyS0 net.ifnames=0 init=/install.sh panic=1' \
    -drive file=maker.raw,format=raw,if=virtio -drive file=base.raw,format=raw,if=virtio \
    -nic user,model=virtio-net-pci -device virtio-rng-pci
debugfs -R 'cat /root/installed' base.raw | grep -Fx ready
rm maker.raw
echo "$1" >ready
