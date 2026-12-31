#!/bin/bash
# Settings, without a package or a network.
set -euo pipefail
here=$(dirname "$0")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export HOME=$tmp LAMINAR_LIB=$tmp PATH=$tmp:$PATH
unset LAMINAR_NO_UPDATE_CHECK
mkdir "$tmp/.config"
cat >"$tmp/curl" <<'MOCK'
#!/bin/sh
touch "$HOME/asked"
printf '%s\n' "$FEED"
MOCK
chmod +x "$tmp/curl"

item() { echo "<item><sparkle:shortVersionString>$1</sparkle:shortVersionString></item>"; }
check() { [[ $(sh "$here/laminar" --newer) == "$1" ]]; }

export FEED=$(item 0.10)
check ""
echo 0.9 >"$tmp/version"
LAMINAR_NO_UPDATE_CHECK=1 check ""
echo 'LAMINAR_NO_UPDATE_CHECK=1' >"$tmp/.config/laminar.conf"
check ""
[[ ! -e $tmp/asked ]]
: >"$tmp/.config/laminar.conf"
check 0.10
echo 0.10 >"$tmp/version"
check ""
FEED=$(item 0.9) check ""
FEED=$(item 1.0) check 1.0
FEED=$(item 0.10.1) check 0.10.1
FEED=$(item 1..0) check ""
FEED=$(item 2.0-beta) check ""
FEED='<sparkle:version>9999</sparkle:version>' check ""
FEED="$(item 0.11)
$(item 0.12)" check 0.11
