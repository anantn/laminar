# Keep all Docker names private to this folder.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
tag="linux-signin-$(printf %s "$PWD" | sha256sum | cut -c1-12)"
image="$tag:local"
volume="$tag-disks"
[[ ! -L out ]] || { echo "Refusing symlink out" >&2; exit 1; }
exec 9< .
flock -n 9 || { echo "Already running in $PWD" >&2; exit 1; }
container=(docker run --rm --pull=never --name "$tag" --label "signin=$tag"
    --device /dev/kvm --cpus 4 -v "$volume:/disks" -v "$PWD:/src:ro")
