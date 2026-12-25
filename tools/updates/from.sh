#!/bin/bash
# Prints where a released app looks for the next version, and the key that has to have signed it: "URL KEY".
# Exit 1 without a key, and then the build has no updates. Only the scripts that make downloads ask:
# what we build for our own computers never replaces itself with a release.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
key=${LAMINAR_UPDATE_KEY:-$(cat "$here/public.key" 2>/dev/null || true)}
[[ -n $key ]] || { echo "no tools/updates/public.key: this build won't look for updates" >&2; exit 1; }
echo "${LAMINAR_FEED:-https://github.com/anantn/laminar/releases/latest/download/appcast.xml} $key"
