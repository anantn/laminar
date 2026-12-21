#!/bin/bash
# Install or remove the Laminar virtual microphone. Root only: the app runs this
# through macOS's own administrator prompt (MicDriver in hosts/mac/Microphone.swift).
#   install.sh PATH/LaminarMic.driver | install.sh --remove
# Restarting the audio daemon interrupts all sound on the Mac for a second or two.
set -euo pipefail
hal=/Library/Audio/Plug-Ins/HAL
dest=$hal/LaminarMic.driver
[[ $EUID == 0 && $# == 1 ]] || { echo "usage (as root): $0 LaminarMic.driver | --remove" >&2; exit 1; }
work=$(mktemp -d /private/var/root/laminar-mic.XXXXXX)
trap 'rm -rf "$work"' EXIT # but never the only copy of the old one, below
if [[ $1 != --remove ]]; then
  # Check the root-owned copy, so nothing can change between check and install.
  ditto "$1" "$work/new.driver"
  chown -R root:wheel "$work/new.driver"
  chmod -R u+rwX,go+rX,go-w "$work/new.driver"
  codesign --verify --strict "$work/new.driver"
  [[ $(plutil -extract CFBundleIdentifier raw "$work/new.driver/Contents/Info.plist") == in.kix.laminar.mic ]]
  mkdir -p "$hal"
fi
if [[ -e $dest ]]; then mv "$dest" "$work/old.driver"; fi
if [[ $1 != --remove ]] && ! mv "$work/new.driver" "$dest"; then
  rm -rf "$dest"
  if [[ -e $work/old.driver ]] && ! mv "$work/old.driver" "$dest"; then
    trap - EXIT
    echo "The microphone from before is in $work" >&2
  fi
  exit 1
fi
# launchd starts it again at once. (launchctl kickstart is refused since macOS 14.4.)
killall coreaudiod
