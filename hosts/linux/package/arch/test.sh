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

names=(laminar-host laminar-viewer)
files=(out/arch/laminar-{host,viewer}-"$(bash tools/version.sh)"-1-x86_64.pkg.tar.zst)
lib=/usr/lib/laminar
tmp=$(mktemp -d)
pacman -U --noconfirm "${files[@]}"
pacman -Qkk "${names[@]}"
pacman -Qlq "${names[@]}" | grep -v '/$' >"$tmp/files"
while IFS= read -r f; do
  pacman -Qo "$f"
  [[ $(head -c4 "$f") == $'\x7fELF' ]] || continue
  ldd "$f" >"$tmp/links" 2>&1 || { cat "$tmp/links"; exit 1; }
  if grep 'not found' "$tmp/links"; then echo "$f"; exit 1; fi
done <"$tmp/files"
test -s "$lib/speech-0.6.0/libtranscribe.so"
for tool in ip xrandr cvt systemctl journalctl loginctl pactl curl setsid; do command -v "$tool"; done
laminar --help | grep 'laminar share'
for host in "$lib"/laminar-{host,wayland}; do
  status=0
  "$host" >"$tmp/usage" 2>&1 || status=$?
  cat "$tmp/usage"
  [[ $status == 1 ]]
  grep -q '^usage: .*--lan' "$tmp/usage"
done

remove() {
  pacman -R --noconfirm "${names[@]}"
  while IFS= read -r f; do
    if [[ -e $f || -L $f ]]; then echo "Left behind: $f"; exit 1; fi
  done <"$tmp/files"
  [[ ! -e $lib ]]
}
remove

# Even on the first release, exercise a real upgrade with a file that should disappear.
for i in 0 1; do
  old=$tmp/${names[i]}
  mkdir "$old"
  bsdtar -xf "${files[i]}" -C "$old" .PKGINFO usr
  sed -i 's/^pkgver = .*/pkgver = 0-1/' "$old/.PKGINFO"
  touch "$old/usr/bin/${names[i]}.old"
  bsdtar -cf "$old.pkg.tar" -C "$old" .PKGINFO usr
done
pacman -U --noconfirm "$tmp"/*.pkg.tar
pacman -U --noconfirm "${files[@]}"
pacman -Qkk "${names[@]}"
for name in "${names[@]}"; do [[ ! -e /usr/bin/$name.old ]]; done

# Only now may the test bring in anything else.
pacman -S --needed --noconfirm xorg-server-xvfb xorg-xwininfo openh264 procps-ng
export DISPLAY=:91 XDG_RUNTIME_DIR=$tmp HOME=$tmp
pids=()
stop() {
  for ((i=${#pids[@]}-1; i>=0; i--)); do
    pid=${pids[i]}
    if [[ $(ps -p "$pid" -o ppid= | tr -d ' ') == $$ ]]; then kill "$pid"; fi
  done
  wait
}
trap stop EXIT
Xvfb "$DISPLAY" -nolisten tcp -screen 0 1440x900x24 & pids+=($!)
for i in {1..50}; do xwininfo -root >/dev/null 2>&1 && break; sleep .1; done
xwininfo -root
LAMINAR_NO_HARDWARE=1 "$lib/laminar-host" "$DISPLAY" 127.0.0.1 --no-audio --view-only >"$tmp/host" 2>&1 & pids+=($!)
for i in {1..100}; do grep -q 'Sharing .*listening on' "$tmp/host" && break; sleep .1; done
cat "$tmp/host"
grep -q 'Sharing .*listening on' "$tmp/host"
SDL_VIDEO_DRIVER=x11 SDL_AUDIO_DRIVER=dummy laminar-viewer & pids+=($!)
for i in {1..100}; do xwininfo -name Laminar >/dev/null 2>&1 && break; sleep .1; done
sleep 3
kill -0 "${pids[@]}"
xwininfo -name Laminar | grep 'Map State: IsViewable'
stop
trap - EXIT
remove
