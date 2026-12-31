#!/bin/sh
# No installed package, desktop or user service needed.
set -eu
laminar=$(dirname "$0")/laminar
tmp=$(mktemp -d "${TMPDIR:-/tmp}/laminar.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
export HOME=$tmp PATH=$tmp:$PATH DISPLAY=:99 LAMINAR_LIB=$tmp
unset WAYLAND_DISPLAY INVOCATION_ID LAMINAR_ADDRESS LAMINAR_NETWORKS LAMINAR_BROWSER
cat >"$tmp/systemctl" <<'EOF'
#!/bin/sh
case "$*" in
  "--user is-active --quiet laminar.service") test -f "$HOME/active" ;;
  "--user try-restart laminar.service") echo restart >>"$HOME/actions" ;;
  *) exit 1 ;;
esac
EOF
cat >"$tmp/tailscale" <<'EOF'
#!/bin/sh
test -f "$HOME/ip" && cat "$HOME/ip"
EOF
cat >"$tmp/sleep" <<'EOF'
#!/bin/sh
echo 100.64.0.7 >"$HOME/ip"
EOF
cat >"$tmp/pkexec" <<'EOF'
#!/bin/sh
test "$*" = "/usr/libexec/laminar/laminar-login allow on" && exit 126
exit 1
EOF
cat >"$tmp/laminar-host" <<'EOF'
#!/bin/sh
echo "$*"
EOF
chmod +x "$tmp/systemctl" "$tmp/tailscale" "$tmp/sleep" "$tmp/pkexec" "$tmp/laminar-host"
ln -s laminar-host "$tmp/laminar-wayland"
file=$HOME/.config/laminar.conf
test "$("$laminar" networks)" = all
test "$("$laminar" browser)" = off
test "$("$laminar" share)" = ":99 --lan"
"$laminar" browser on
test "$(cat "$file")" = LAMINAR_BROWSER=1
printf 'LAMINAR_NETWORKS=all\nLAMINAR_NETWORKS=all\n# end' >"$file"
printf 'LAMINAR_NETWORKS=all\nLAMINAR_NETWORKS=tailscale\n# end' >"$tmp/expected"
"$laminar" networks tailscale
cmp "$file" "$tmp/expected"
cat >"$file" <<'EOF'
# LAMINAR_NETWORKS=tailscale
LAMINAR_NAME="Desk #1 $(printf '%s' "$USER")"

export LAMINAR_NETWORKS=all  # at home
LAMINAR_BROWSER=${BROWSER_ON:-0}
LAMINAR_NO_HARDWARE=1
EOF
sed 's/NETWORKS=all/NETWORKS=tailscale/' "$file" >"$tmp/expected"
echo LAMINAR_BROWSER=1 >>"$tmp/expected"
ln "$file" "$tmp/before"
"$laminar" networks tailscale
"$laminar" browser on
cmp "$file" "$tmp/expected"
grep -q 'NETWORKS=all' "$tmp/before"
test ! -e "$tmp/actions"
test "$("$laminar" networks)" = tailscale
test "$("$laminar" browser)" = on
test "$("$laminar" share --lan --page 9876)" = ":99 --lan --page 9876"
test "$("$laminar" share 2>"$tmp/log")" = ":99 100.64.0.7 --page 0"
grep -q 'Waiting for Tailscale' "$tmp/log"
test "$(WAYLAND_DISPLAY=wayland-0 "$laminar" share --page 1234)" = "100.64.0.7 --page 1234"
touch "$tmp/active"
"$laminar" networks all
test "$("$laminar" share)" = ":99 100.64.0.7 --lan --page 0"
"$laminar" browser off
"$laminar" browser off
test "$("$laminar" share)" = ":99 100.64.0.7 --lan"
test "$(LAMINAR_ADDRESS=10.0.0.2 "$laminar" share --page 5)" = ":99 10.0.0.2 --lan --page 5"
cp "$file" "$tmp/before-invalid"
if "$laminar" networks public 2>/dev/null || "$laminar" browser on extra 2>/dev/null; then exit 1; fi
cmp "$file" "$tmp/before-invalid"
test "$(grep -c restart "$tmp/actions")" = 2
status=0
"$laminar" sign-in on || status=$?
test "$status" = 2
# KDE's prompt reports a cancel only in words, and a real failure ends the same way.
printf '#!/bin/sh\necho "Error executing command as another user: $SAID" >&2; exit 127\n' >"$tmp/pkexec"
for said in "Not authorized:2" "No authentication agent found.:1"; do
  status=0; SAID=${said%:*} "$laminar" sign-in on 2>/dev/null || status=$?
  test "$status" = "${said##*:}"
done
# A file kept elsewhere stays there, and Tailscale only means no home address.
mv "$file" "$tmp/kept.conf"; ln -s "$tmp/kept.conf" "$file"
"$laminar" networks tailscale
test -L "$file" && grep -q "LAMINAR_NETWORKS=tailscale" "$tmp/kept.conf"
echo 100.64.0.7 >"$HOME/ip"
case "$(LAMINAR_ADDRESS=192.168.1.20 "$laminar" share)" in *192.168*) exit 1 ;; *100.64.0.7*) ;; *) exit 1 ;; esac
