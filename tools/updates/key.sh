#!/bin/bash
# The one key that every update for the Mac, Windows and Flatpak is signed with. An app takes no update signed with another, so
# losing it means that everybody has to download Laminar by hand once. For the person who publishes releases, in a terminal.
# Needs OpenSSL 3 or later (brew install openssl). The key is a file with a passphrase from its first moment.
#   key.sh key              makes it, and writes tools/updates/public.key, which belongs in the repository
#   key.sh proof COPY       COPY is the file fetched back from its backup: is it the same key, and does the passphrase open it?
#   key.sh list VERSION DIR [NOTES]   DIR holds the release's Laminar-VERSION.dmg, Laminar-VERSION-Setup.exe and flatpak-source.tar, or with PART=1 some
#                           of them. Signs them, writes DIR/appcast.xml and renews DIR/SHA256SUMS if it is there. NOTES is a text file:
#                           what is new, one line for each. The Flatpak source is left for later if its address isn't up yet.
#   key.sh flatpak DIR      signs only DIR/flatpak-source.tar, also when the rest of the release is out already
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
dir=${UPDATEKEY:-$HOME/Documents/Laminar signing} public=${PUBLIC:-$here/public.key}
key="$dir/updates.key.pem"
ssl=$(brew --prefix 2>/dev/null || echo /usr)/bin/openssl
die() { echo "STOP: $*" >&2; exit 1; }
"$ssl" version | grep -q '^OpenSSL [3-9]' || die "needs OpenSSL 3 or later: brew install openssl"
own() { "$ssl" pkey -in "$1" ${PASS:+-passin "$PASS"} -pubout -outform DER | tail -c 32 | base64; }
# The passphrase is asked for once. The key is never on disk without it, and in no command line.
unlock() {
  [[ -e $key.proven ]] || die "first: $0 proof"
  sign=$(bash "$here/fetch.sh" sparkle)/bin/sign_update
  seed=$("$ssl" pkey -in "$key" ${PASS:+-passin "$PASS"} -outform DER | tail -c 32 | base64)
}
# Installed Flatpaks look at this address from then on, so it can't be corrected later: it has to be there, and not forward
# to another site or over plain http.
flatpak=${LAMINAR_FLATPAK:-https://laminardesktop.org/flatpak/}
up() {
  local said
  [[ $flatpak != http://127.0.0.1:* ]] || return 0
  [[ $flatpak == https://*/ ]] || { echo "$flatpak has to start with https:// and end with /"; return 1; }
  said=$(curl -sm 20 -o /dev/null -w '%{http_code} %{redirect_url}' "$flatpak") || { echo "$flatpak doesn't answer over https"; return 1; }
  [[ $said != 3* ]] || { echo "$flatpak forwards to ${said#* }, and it has to be the final address"; return 1; }
}
source_() { # signs FOLDER/flatpak-source.tar
  local work; work=$(mktemp -d)
  tar -C "$work" -xf "$1/flatpak-source.tar"
  printf '%s\n' "$seed" | python3 "$here/flatpak.py" "$work/repo" "$flatpak" "$(cat "$public")" "$sign" -f - -p
  COPYFILE_DISABLE=1 tar --no-xattrs -C "$work" -cf "$1/flatpak-source.tar.new" repo
  mv "$1/flatpak-source.tar.new" "$1/flatpak-source.tar"
  cp "$work/repo/Laminar.flatpakref" "$1/" && chmod 644 "$1/Laminar.flatpakref" # What people open. It says which key to trust.
  rm -rf "$work"
  echo "Signed: $1/flatpak-source.tar, for $flatpak"
}
sums() { # FOLDER, and the files that go on the release from here
  local f
  [[ -e $1/SHA256SUMS ]] || return 0
  (cd "$1"
    { grep -vE ' \*?(Laminar-[0-9.]+(\.dmg|\.apk|-Setup\.exe)|appcast\.xml|flatpak-source\.tar|Laminar\.flatpakref)$' SHA256SUMS || true
      for f in Laminar-*.dmg Laminar-*.apk Laminar-*-Setup.exe appcast.xml Laminar.flatpakref flatpak-source.tar; do
        # Without the .flatpakref the source isn't signed yet, and stays here.
        if [[ -e $f && ($f != flatpak-source.tar || -e Laminar.flatpakref) ]]; then shasum -a 256 "$f"; fi
      done; } >SHA256SUMS.new
    mv SHA256SUMS.new SHA256SUMS)
  echo "Renewed: $1/SHA256SUMS"
}
case ${1:-} in
key)
  [[ ! -e $key ]] || die "there is a key already: $key"
  [[ ! -s $public ]] || die "there is a key already, its public half is $public. Copies that trust it take no update signed with a new one"
  mkdir -p "$dir"
  echo "Choose a passphrase of its own for this key, and save it in your password manager first. It is asked for three times."
  "$ssl" genpkey -algorithm ed25519 -aes-256-cbc ${PASS:+-pass "$PASS"} -out "$key.new"
  own "$key.new" >"$public.new"
  [[ $(wc -c <"$public.new") -eq 45 ]] || die "that didn't make a key"
  mv "$key.new" "$key" && mv "$public.new" "$public" && chmod 644 "$public"
  echo "Made: $key"
  echo "Add it to your password manager as a document beside its passphrase, copy it to a second place that isn't this"
  echo "computer, download it again and run: $0 proof ~/Downloads/$(basename "$key")" ;;
proof)
  copy=${2:?the copy from the backup}
  [[ ! $copy -ef $key ]] || die "that is the original. Fetch the copy from the backup"
  is=$(own "$copy") || true
  [[ -n $is && $is == "$(cat "$public")" ]] || die "the copy isn't this key, or the passphrase doesn't open it"
  touch "$key.proven"
  echo "The backup works. You can delete $copy" ;;
list)
  version=${2:?version} files=${3:?folder} notes=${4:-}
  url=${LAMINAR_FILES:-https://github.com/anantn/laminar/releases/download/v$version}
  mac=Laminar-$version.dmg windows=Laminar-$version-Setup.exe
  unlock
  signed() { printf '%s\n' "$seed" | "$sign" -f - "$@"; } # a pipe: <<< would write it to a file first
  item() { # BUILD SYSTEM FILE [MORE]
    local by; by=$(signed "$files/$3")
    echo "<item><title>Laminar $version</title><sparkle:version>$1</sparkle:version><sparkle:shortVersionString>$version</sparkle:shortVersionString>${4:-}"
    [[ -z $notes ]] || echo "<description><![CDATA[$(sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g; s|.*|<p>&</p>|' "$notes")]]></description>"
    echo "<enclosure url=\"$url/$3\" type=\"application/octet-stream\" sparkle:os=\"$2\" $by/></item>"
  }
  for f in "$mac" "$windows" flatpak-source.tar; do
    [[ -e $files/$f || ${PART:-} == 1 ]] || die "$files has no $f, so nobody there would hear of $version. PART=1 goes on without it"
  done
  list=$files/new.xml # Nothing half made under the real name. sign_update signs a list only if it ends in .xml.
  {
    echo '<?xml version="1.0" encoding="utf-8"?>'
    echo '<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle"><channel><title>Laminar</title>'
    if [[ -e $files/$mac ]]; then
      at=$(mktemp -d)
      hdiutil attach -quiet -nobrowse -readonly -mountpoint "$at" "$files/$mac" >&2
      info=$at/Laminar.app/Contents/Info.plist
      is=$(plutil -extract CFBundleShortVersionString raw "$info") build=$(plutil -extract CFBundleVersion raw "$info") least=$(plutil -extract LSMinimumSystemVersion raw "$info")
      hdiutil detach -quiet "$at" >&2
      [[ $is == "$version" ]] || die "$mac says it is $is"
      item "$build" macos "$mac" "<sparkle:minimumSystemVersion>$least</sparkle:minimumSystemVersion>"
    fi
    if [[ -e $files/$windows ]]; then
      # An installed Laminar refuses a file that says an older version than the list.
      python3 -c 'import sys; sys.exit(("FileVersion\0" + sys.argv[2] + "\0").encode("utf-16-le") not in open(sys.argv[1], "rb").read().replace(b"\0\0\0\0", b"\0\0"))' \
        "$files/$windows" "$version" || die "$windows isn't $version"
      item "$version" windows-x64 "$windows"
    fi
    echo '</channel></rss>'
  } >"$list"
  chmod 644 "$list"
  signed "$list" >/dev/null # Into the file itself: Sparkle takes no list without it.
  signed "$list" --verify >&2 || die "the list isn't signed"
  mv "$list" "$files/appcast.xml"
  echo "Made: $files/appcast.xml, for $version"
  rm -f "$files/Laminar.flatpakref"
  if [[ -e $files/flatpak-source.tar ]]; then
    if why=$(up); then source_ "$files"; else
      echo "LATER: the Flatpak source isn't signed, because $why."
      echo "The rest can go out without it. Once the address is up: $0 flatpak $files"
    fi
  fi
  sums "$files" ;;
flatpak)
  files=${2:?folder}
  [[ -e $files/flatpak-source.tar ]] || die "$files has no flatpak-source.tar"
  why=$(up) || die "$why"
  unlock
  source_ "$files"
  sums "$files" ;;
*) sed -n '2,12s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
