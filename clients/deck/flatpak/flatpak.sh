#!/bin/bash
# The Linux and Steam Deck viewer: out/deck/Laminar.flatpak is one file to install, that never updates itself.
# out/deck/flatpak-source.tar is the source that updates come from, for tools/updates/key.sh to sign.
# From the workspace root, after clients/deck/build.sh. Needs flatpak and ostree, but no network and no runtime.
set -euo pipefail
here=clients/deck/flatpak id=com.dreambard.laminar work=target/flatpak
rm -rf "$work" && mkdir -p "$work/app/files/bin" "$work/app/files/share" "$work/app/export/share"
cp -a out/deck/laminar "$work/app/files/laminar"
strip --strip-unneeded "$work/app/files/laminar/laminar-deck"
ln -s ../laminar/laminar-deck "$work/app/files/bin/laminar"
install -Dm644 LICENSE "$work/app/files/share/licenses/$id/LICENSE"
python3 tools/notices.py "$work/app/files/share/licenses/$id/THIRD-PARTY.txt" x86_64-unknown-linux-gnu
for to in "$work/app/files/share" "$work/app/export/share"; do
  install -Dm644 "$here/$id.desktop" "$to/applications/$id.desktop"
  install -Dm644 "$here/$id.metainfo.xml" "$to/metainfo/$id.metainfo.xml"
  sed -i "s|^</component>|  <releases><release version=\"$(bash tools/version.sh)\" date=\"$(git log -1 --format=%cs)\"/></releases>\n&|" "$to/metainfo/$id.metainfo.xml"
  install -Dm644 "$here/icon-256.png" "$to/icons/hicolor/256x256/apps/$id.png"
done
# The same as a catalogue: Flatpak and Discover read the version from here, not from the file above.
mkdir -p "$work/app/files/share/app-info/xmls"
{ echo '<components version="0.8">'; sed 1d "$work/app/files/share/metainfo/$id.metainfo.xml"; echo '</components>'; } |
  gzip -n >"$work/app/files/share/app-info/xmls/$id.xml.gz"
# Everything it may touch: the network, the screen, sound with the microphone, the graphics card and controllers.
# No files of the person's: dropped and copied ones come through the desktop's portal.
cat >"$work/app/metadata" <<T
[Application]
name=$id
runtime=org.freedesktop.Platform/x86_64/25.08
sdk=org.freedesktop.Sdk/x86_64/25.08
command=laminar

[Context]
shared=network;ipc;
sockets=wayland;x11;pulseaudio;
devices=all;
T
flatpak build-export --arch=x86_64 "$work/repo" "$work/app" stable
flatpak build-bundle --arch=x86_64 --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo "$work/repo" out/deck/Laminar.flatpak "$id" stable
flatpak build-update-repo "$work/repo"
tar -C "$work" -cf out/deck/flatpak-source.tar repo
