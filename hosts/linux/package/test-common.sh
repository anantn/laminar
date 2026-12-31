# Sourced by both package tests in fresh containers.
name=laminar-desktop
lib=/usr/lib/laminar
unit=/usr/lib/systemd/user/laminar.service
menu=/usr/share/applications/com.dreambard.laminar
icon=/usr/share/icons/hicolor/256x256/apps/com.dreambard.laminar
tmp=$(mktemp -d)
export HOME=$tmp/home
enabled=$HOME/.config/systemd/user/graphical-session.target.wants/laminar.service
marker=$HOME/.laminar/keep
mkdir -p "$HOME"

mark_home() {
  mkdir -p "${enabled%/*}"
  mkdir -m 700 "${marker%/*}"
  ln -s "$unit" "$enabled"
  echo paired >"$marker"
  before=$(stat -c '%i %y' "$enabled" "$marker")
  check_home
}

check_home() {
  [[ -L $enabled && $enabled -ef $unit ]]
  [[ $(stat -c '%i %y' "$enabled" "$marker") == "$before" ]]
  [[ $(cat "$marker") == paired ]]
}

# The old packages also owned a launcher and icon for sharing.
old_menu() {
  install -Dm644 "$menu.desktop" "$1$menu.host.desktop"
  install -Dm644 "$icon.png" "$1$icon.host.png"
}

# Check the same list after replacing the old packages as on a fresh install.
check_files() {
  while IFS= read -r f; do
    [[ -f $f && $(owner "$f") == "$name" ]] || { echo "Missing or wrong owner: $f"; exit 1; }
  done <"$tmp/files"
  test -x /usr/bin/laminar-viewer
  test -x /usr/libexec/laminar/laminar-login && test -x /usr/libexec/laminar/laminar-fetch
  test -f /usr/lib/systemd/system/laminar-login.service
  grep -Fx 'disable laminar-login.service' /usr/lib/systemd/system-preset/50-laminar-login.preset
  laminar sign-in | grep 'off for this account'
  test "$(id -u laminar-hand)" != "$(id -u laminar-fetch)"
  grep -Fx 'disable laminar.service' /usr/lib/systemd/user-preset/50-laminar.preset
  local entries=("$menu"*.desktop) icons=("$icon"*.png)
  [[ ${entries[*]} == "$menu.desktop" && ${icons[*]} == "$icon.png" ]]
  test -s "$icon.png"
  grep -Fx 'Name=Laminar' "$menu.desktop"
  grep -Fx 'Comment=Use your computers and share this one' "$menu.desktop"
  grep -Fx 'Exec=laminar-viewer' "$menu.desktop"
  grep -Fx 'Icon=com.dreambard.laminar' "$menu.desktop"
  test -s /usr/lib/udev/rules.d/60-laminar.rules
}

check_removed() {
  while IFS= read -r f; do
    if [[ -e $f || -L $f ]]; then echo "Left behind: $f"; exit 1; fi
  done <"$tmp/files"
  [[ ! -e $lib ]]
}

check_programs() {
  while IFS= read -r f; do
    [[ ! -L $f && $(head -c4 "$f") == $'\x7fELF' ]] || continue
    # A library checked on its own doesn't have the viewer's search path.
    (
      if [[ $f == "$lib"/viewer/lib/* ]]; then export LD_LIBRARY_PATH=$lib/viewer/lib:$lib/viewer/lib/spare; fi
      ldd "$f"
    ) >"$tmp/links" 2>&1 || { cat "$tmp/links"; exit 1; }
    if grep 'not found' "$tmp/links"; then echo "$f"; exit 1; fi
  done <"$tmp/files"
  laminar --help | grep 'laminar share'
  for host in "$lib"/laminar-{host,wayland}; do
    status=0
    "$host" >"$tmp/usage" 2>&1 || status=$?
    cat "$tmp/usage"
    [[ $status == 1 ]]
    grep -q '^usage: .*--lan' "$tmp/usage"
  done
}

stop() {
  for ((i=${#pids[@]}-1; i>=0; i--)); do
    pid=${pids[i]}
    if [[ $(ps -p "$pid" -o ppid= | tr -d ' ') == $$ ]]; then kill "$pid"; fi
  done
  wait
}

try_screen() {
  export DISPLAY=:91 XDG_RUNTIME_DIR=$tmp
  pids=()
  trap stop EXIT
  Xvfb "$DISPLAY" -nolisten tcp -screen 0 1440x900x24 & pids+=($!)
  for i in {1..50}; do xwininfo -root >/dev/null 2>&1 && break; sleep .1; done
  xwininfo -root
  LAMINAR_NO_HARDWARE=1 "$lib/laminar-host" "$DISPLAY" 127.0.0.1 --no-audio --view-only >"$tmp/host" 2>&1 & pids+=($!)
  for i in {1..100}; do grep -q 'Sharing .*listening on' "$tmp/host" && break; sleep .1; done
  cat "$tmp/host"
  grep -q 'Sharing .*listening on' "$tmp/host"
  SDL_VIDEO_DRIVER=x11 SDL_AUDIO_DRIVER=dummy laminar-viewer & viewer=$!; pids+=("$viewer")
  for i in {1..100}; do xwininfo -name Laminar >/dev/null 2>&1 && break; sleep .1; done
  sleep 3
  kill -0 "${pids[@]}"
  xwininfo -name Laminar | grep 'Map State: IsViewable'
}
