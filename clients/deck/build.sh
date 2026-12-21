#!/bin/bash
# Build the Steam Deck viewer inside Valve's Steam Runtime 3 ("sniper") SDK so
# it runs on SteamOS. Needs Docker; run from the workspace root on Linux.
# Output: out/deck/laminar/ (laminar-deck plus its SDL3 and FFmpeg libraries).
set -euo pipefail
cd "$(dirname "$0")/../.."
image=registry.gitlab.steamos.cloud/steamrt/sniper/sdk:latest
cache=${DECK_CACHE:-$HOME/.cache/laminar-deck}
mkdir -p "$cache" out/deck
docker run --rm -v "$PWD:/src" -v "$cache:/cache" -w /src -e HOME=/cache \
  -u "$(id -u):$(id -g)" "$image" bash clients/deck/inside.sh
