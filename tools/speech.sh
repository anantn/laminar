#!/bin/bash
# Put transcribe.cpp, which hosts run Parakeet with, in a new folder:
# tools/speech.sh mac|linux|windows DEST. Its licences go in DEST/licenses.
# From the release archives in $LAMINAR_SPEECH, checked against the hashes here
# (https://github.com/handy-computer/transcribe.cpp/releases, v0.6.0).
# The version is also in PACKED in core/live/src/recognize.rs.
set -euo pipefail
from=${LAMINAR_SPEECH:-}
case $1 in
  mac) name=macos-arm64-metal sum=fd0449374270bf29e38669dbb503d9ab646b0ee6f04a6fff208f2e76c41bde2a ;;
  linux) name=linux-x86_64-cpu-vulkan sum=6c5825c73f98f7413c66450fabb31e9c3213434f9491356aa78e09ea8964da6d ;;
  windows) name=windows-x86_64-cpu-vulkan sum=d30604227513b5b6545544940806379b5d4e2349efd47265d4db6611cdab453f ;;
  *) exit 2 ;;
esac
archive=$from/transcribe-native-0.6.0-$name.tar.gz
if [[ -z $from || ! -f $archive ]]; then
  echo "No ${archive#/} in LAMINAR_SPEECH, so this host won't offer dictation"
  exit
fi
echo "$sum  $archive" | { sha256sum -c - 2>/dev/null || shasum -a 256 -c -; } >/dev/null
rm -rf "$2"
mkdir -p "$2"
tar -xzf "$archive" -C "$2" --strip-components 1
