#!/bin/bash
# What the Linux host asks of xrandr for a size (hosts/linux/size.h), against a pretend one. Runs anywhere.
set -eu; cd "$(dirname "$0")/../.."; t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
cat >"$t/size.cpp" <<'C'
#include "hosts/linux/size.h"
#include <cstdio>
int main(int, char **a) { puts(resizing(a[1], std::stoi(a[2]), std::stoi(a[3]), std::stoi(a[4]), a[5][0] == 'b').c_str()); }
C
c++ -std=c++20 -I. "$t/size.cpp" -o "$t/size"
cat >"$t/xrandr" <<'X'
#!/bin/sh
[ "$1" = --current ] || exit 1
shift
[ $# -gt 0 ] || { printf 'HDMI-0 connected 1600x900+0+0\n   1600x900 119.84*+\n   1920x1080 50.00 +\n   3440x1440 29.97 59.94\nDP-1 connected\n   1920x1080 60.00\n'; exit; }
echo "$*" >>"$LOG"
[ "$1" != --addmode ] || [ -z "${HAS:-}" ] || exit 1  # X refuses to add a mode twice
for word; do case $word in $REFUSE) exit 1;; esac; done
X
printf '#!/bin/sh\necho "Modeline \\"a\\" 173.00 1920 2048"\n' >"$t/cvt"; chmod +x "$t/xrandr" "$t/cvt"
says() { # REFUSED WIDTH HEIGHT HZ to|back: the last thing asked for, and whether a mode was made
  : >"$t/log"; PATH=$t:$PATH LOG=$t/log REFUSE=$1 sh -c "$("$t/size" HDMI-0 "$2" "$3" "$4" "$5")" && ok=yes || ok=no
  echo "$ok, $(grep -c newmode "$t/log" || true) made, $(tail -1 "$t/log")"
}
is() { got=$(says "${@:2}"); [ "$got" = "$1" ] || { echo "${*:2}: $got"; echo "  instead of: $1"; exit 1; }; }
is "yes, 1 made, --output HDMI-0 --mode laminar_1920x1080_60" none 1920 1080 60 to
is "yes, 1 made, --output HDMI-0 --mode laminar_1920x1080_120" none 1920 1080 120 to
is "yes, 2 made, --output HDMI-0 --mode laminar_1920x1080_60" "*_120" 1920 1080 120 to
is "yes, 2 made, --output HDMI-0 --mode 1920x1080 --rate 50" "laminar_*" 1920 1080 120 to
is "yes, 0 made, --output HDMI-0 --mode 3440x1440 --rate 59.94" none 3440 1440 120 to
is "yes, 1 made, --output HDMI-0 --mode laminar_1280x762_60" none 1280 762 60 to
HAS=1 is "yes, 1 made, --output HDMI-0 --mode laminar_1280x762_60" none 1280 762 60 to  # the same window a second time
# Back to somebody's own size: nothing it doesn't list.
is "yes, 0 made, --output HDMI-0 --mode 1920x1080 --rate 50" none 1920 1080 60 back
is "yes, 0 made, --output HDMI-0 --mode 1600x900 --rate 119.84" none 1600 900 60 back
is "yes, 1 made, --output HDMI-0 --mode laminar_1280x762_60" none 1280 762 60 back
echo "sizes: ok"
