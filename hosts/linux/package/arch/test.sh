#!/bin/bash
# From the checkout in a fresh archlinux container, as root: test.sh arch|omarchy
set -euo pipefail
case ${1:-arch} in
  arch) pacman -Syu --noconfirm ;;
  omarchy)
    # The base image can be newer than the mirror. Downgrade it too.
    echo 'Server = https://stable-mirror.omarchy.org/$repo/os/$arch' >/etc/pacman.d/mirrorlist
    pacman -Syyuu --noconfirm ;;
  *) exit 2 ;;
esac

source "$(dirname "$0")/../test-common.sh"
file=out/arch/$name-$(bash tools/version.sh)-1-x86_64.pkg.tar.zst
owner() { pacman -Qoq "$1"; }
pacman -U --noconfirm "$file"
pacman -Qkk "$name"
pacman -Qlq "$name" | grep -v '/$' >"$tmp/files"
check_files
check_programs
test -s "$lib/speech-0.6.0/libtranscribe.so"
for tool in ip xrandr cvt systemctl journalctl loginctl pactl curl setsid; do command -v "$tool"; done

# Give each old package a file of its own and files the new one takes over.
stand_in() {
  local old=$1 dir=$tmp/$1
  shift
  mkdir -p "$dir/usr/bin"
  printf 'pkgname = %s\npkgver = 0-1\narch = x86_64\n' "$old" >"$dir/.PKGINFO"
  cp --parents "$@" "$dir"
  if [[ $old != laminar-viewer ]]; then old_menu "$dir"; fi
  touch "$dir/usr/bin/$old.old"
  bsdtar -cf "$dir.pkg.tar" -C "$dir" .PKGINFO usr
}
stand_in laminar-host /usr/bin/laminar "$lib"/laminar-* "$unit"
stand_in laminar-viewer /usr/bin/laminar-viewer
stand_in "$name" /usr/bin/laminar /usr/bin/laminar-viewer "$unit"
pacman -R --noconfirm "$name"
check_removed

# An ordinary upgrade too, even on the first release.
pacman -U --noconfirm "$tmp/$name.pkg.tar"
pacman -U --noconfirm "$file"
[[ ! -e /usr/bin/$name.old ]]
check_files
pacman -R --noconfirm "$name"
check_removed
pacman -U --noconfirm "$tmp"/laminar-{host,viewer}.pkg.tar
pacman -Q laminar-host laminar-viewer
mark_home
# Answer y to each conflict. --noconfirm alone answers no.
pacman -U --noconfirm --ask=4 "$file"
pacman -Qkk "$name"
for old in laminar-host laminar-viewer; do
  # Asked for the old name, pacman gives the package that provides it.
  [[ $(pacman -Qq "$old") == "$name" ]]
  [[ ! -e /usr/bin/$old.old ]]
done
check_home
check_files

pacman -S --needed --noconfirm xorg-server-xvfb xorg-xwininfo openh264 procps-ng
try_screen
stop
trap - EXIT
pacman -R --noconfirm "$name"
check_removed
