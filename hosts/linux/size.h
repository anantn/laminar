#pragma once
#include <string>

// Match the X screen to the viewer's window, adding a CVT mode when missing. Of several rates
// the first that reaches the viewer's: asked for a size alone, xrandr takes the one listed first,
// and a screen with 1920x1080 at 50 Hz only showed 50 of a film's 60 pictures. If all are slower
// than 60, a mode is added too, at 60 if the viewer's is refused, and the fastest one stays if both are. Never
// on the way `back`: somebody's own monitor may not show such a mode, so there one is added only
// for a size that isn't listed at all. The added ones have names that nobody else gives, and X
// refuses to add one that is there from before, so only the switch to it decides. A
// headless NVIDIA screen may have no output to give a mode; its size changes alone.
// xrandr keeps the screen's dots per inch. A screen that says it is 0 mm large has none, and
// X refuses every new size, but the output has its new mode by then: then 96, as X itself takes.
inline std::string resizing(const std::string &output, unsigned w, unsigned h, unsigned hz, bool back = false) {
  auto m = std::to_string(w) + "x" + std::to_string(h), rate = std::to_string(hz);
  return "x() { xrandr --current \"$@\" 2>/dev/null || xrandr --current --dpi 96 \"$@\"; }; o='" + output + "'; [ -n \"$o\" ] || o=$(xrandr --current | awk '/ connected/{print $1; exit}'); m=" + m +
         "; [ -n \"$o\" ] || { x --fb $m; exit; }"
         "; r=$(xrandr --current | awk -v o=\"$o\" -v m=$m -v hz=" + rate + " '/^[^ ]/{here = $1 == o}"
         " here && $1 == m{for (i = 2; i <= NF && best < hz * .98; ++i) if ($i + 0 > best) best = $i + 0} END{if (best) print best}')"
         "; if [ -z \"$r\" ]" + (back ? "" : " || awk \"BEGIN{exit !($r < 59 && $r < " + rate + " * .98)}\"") + "; then"
         " for f in " + (hz > 60 ? rate + " 60" : rate) + "; do n=laminar_${m}_$f; xrandr --current --newmode $n $(cvt " + std::to_string(w) + " " + std::to_string(h) + " $f | sed -n 's/^Modeline \"[^\"]*\" *//p') 2>/dev/null;"
         " xrandr --current --addmode $o $n 2>/dev/null; x --output $o --mode $n && exit; done; [ -n \"$r\" ] || exit 1; fi"
         "; x --output $o --mode $m --rate $r";
}
