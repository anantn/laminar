#!/bin/bash
# Start the installed host as its own app so macOS attributes Screen Recording
# and Accessibility to it. Usage: hosts/mac/desktop.sh [host args...]
# Example: hosts/mac/desktop.sh --bind 192.168.1.20:49761
set -eu
app="$HOME/Applications/Laminar Host.app"
log="${LAMINAR_LOG:-$HOME/Library/Logs/laminar-host}"
mkdir -p "$log"
# Pick the LAN interface unless a route or a local harness was requested.
case " $* " in
  *" --bind "*) ;;
  *)
    interface=$(route -n get default 2>/dev/null | awk '/interface:/{print $2}') || true
    ip=$(ipconfig getifaddr "${interface:-en0}" 2>/dev/null || ipconfig getifaddr en0 2>/dev/null || true)
    case "$ip" in
      192.168.*|10.*|172.1[6-9].*|172.2[0-9].*|172.3[01].*) set -- --bind "$ip:49761" "$@" ;;
      *) echo "No private LAN address found. Listening on loopback only." >&2 ;;
    esac ;;
esac
if [[ -n ${LAMINAR_LEDGER:-} ]]; then
  set -- --env "LAMINAR_LEDGER=$log/ledger.csv" --args "$@"
else
  set -- --args "$@"
fi
open -n "$app" --stdout "$log/host.out" --stderr "$log/host.err" "$@"
sleep 1
pgrep -f "$app/Contents/MacOS/laminar-host" | tail -1
