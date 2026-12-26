#!/bin/bash
# One file that installs Laminar on Windows, from the programs of one commit.
#
#     tools/installer/build.sh APP HOST VIEWER GUARD DRIVERS OUT.exe
#
# APP is the publish folder from this command in clients/windows/app (PowerShell):
#     dotnet publish -c Release -p:IncludeSourceRevisionInInformationalVersion=false "-p:InformationalVersion=laminar-source $(git rev-parse HEAD)%3B"
# HOST and GUARD come from hosts/windows/build.sh,
# VIEWER from clients/windows/windows.sh, and DRIVERS holds display/ and pad/ as their
# author signed them. Needs makensis (brew install makensis). The file isn't signed.
#
# With UPDATES=1 and a public key in tools/updates/public.key it also brings what looks for the next version
# (clients/windows/app/Updates.cs). LAMINAR_FEED and LAMINAR_UPDATE_KEY try that with a list and a key of one's own.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
app=$1 host=$2 viewer=$3 guard=$4 drivers=$5 out=$6
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$app" "$work/files"
rm -f "$work/files/"*.pdb
# 40 MB of the Windows App SDK for running AI models, which nothing here does.
rm -f "$work/files/"{DirectML,onnxruntime}.dll
cp "$host" "$work/files/laminar-host.exe"
cp "$viewer" "$work/files/laminar-viewer.exe"
cp "$guard" "$work/files/laminar-guard.exe"
# The same build made them. laminar-allow.exe has the service's other two programs inside, and takes them from nowhere else.
cp "$(dirname "$guard")"/{laminar-allow,"Laminar Setup"}.exe "$work/files/"
mkdir "$work/files/drivers"
cp -R "$drivers/display" "$drivers/pad" "$work/files/drivers/"
cp "$here/../../LICENSE" "$work/files/LICENSE.txt"
python3 "$here/../notices.py" "$work/files/THIRD-PARTY.txt" x86_64-pc-windows-gnu
if [[ ${UPDATES:-} == 1 ]] && from=$(bash "$here/../updates/from.sh"); then
  tr ' ' '\n' <<<"$from" >"$work/files/updates.txt"
  winsparkle=$(bash "$here/../updates/fetch.sh" winsparkle)
  cp "$winsparkle/x64/Release/WinSparkle.dll" "$work/files/"
  cat "$winsparkle/COPYING" "$winsparkle/COPYING.expat" >"$work/files/WinSparkle-license.txt"
fi
"$here/runtime.sh" "$work/files/runtime" # for the speech recognizer, which the host fetches: core/live/src/recognize.rs
# Exactly the signed copies we tried. Another version is a decision, not an accident.
(cd "$work/files/drivers" && shasum -a 256 -c "$here/drivers.sha256" >/dev/null)
# The guard carries no mark.
marks=$(python3 "$here/../source.py" "$work/files/laminar-host.exe" "$work/files/laminar-viewer.exe" "$work/files/Laminar.dll" | awk '{print $NF}' | sort -u)
[[ $(wc -l <<<"$marks") -eq 1 ]] || { echo "These programs come from different commits: $marks" >&2; exit 1; }
version=$(bash "$here/../version.sh")
mkdir -p "$(dirname "$out")"
out=$(cd "$(dirname "$out")" && pwd)/$(basename "$out")
# It dies of std::bad_alloc in the plain C locale.
LC_ALL=en_US.UTF-8 makensis -V2 -WX -DOUT="$out" -DFILES="$work/files" -DVERSION="$version" -DSPACE=$(($(du -sm "$work/files" | cut -f1) * 2 + 100)) -DSOURCE="laminar-source $marks;" \
  -DICON="$here/../../clients/windows/ui/Laminar.ico" "$here/laminar.nsi"
