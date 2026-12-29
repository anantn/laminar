#!/bin/bash
# On a Linux computer with Docker and KVM, after building the desktop deb and
# cargo build --release -p laminar-live --example newcomer.
# tests/linux-login/run.sh gdm|sddm|lightdm|fedora package.deb [count]
set -euo pipefail
case ${1:-} in
    gdm|sddm|lightdm) dockerfile=Dockerfile; maker=make-disk.sh ;;
    fedora) dockerfile=Dockerfile.fedora; maker=make-fedora.sh ;;
    *) exit 2 ;;
esac
deb=$(realpath "$2")
n=${3:-300}
[[ -s $deb && $n =~ ^[1-9][0-9]*$ ]]
cd "$(dirname "$0")/../.."
# Built with the package. NEWCOMER can name another one.
viewer=$(realpath "${NEWCOMER:-target/release/examples/newcomer}")
source tests/linux-login/common.sh
if [[ $1 == fedora ]]; then image="$tag:fedora"; fi
mkdir -p out
dest=$(mktemp -d "out/$1-XXXXXXXX")
digest=$(cat "$deb" "$viewer" "$dockerfile" "$maker" install.sh guest.sh probe.py counter.c | sha256sum | cut -c1-24)
docker build -t "$image" --label "signin=$tag" - <"$dockerfile" >"$dest/build.log" 2>&1
docker volume create --label "signin=$tag" "$volume" >/dev/null
"${container[@]}" -v "$deb:/package.deb:ro" -v "$viewer:/newcomer:ro" "$image" \
    bash "/src/$maker" "$digest" >>"$dest/build.log" 2>&1
"${container[@]}" --network none -v "$PWD/out:/out" "$image" \
    dbus-run-session -- python3 -u /src/run.py "$1" "/$dest" "$n" | tee "$dest/checks"
