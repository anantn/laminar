// No desktop needed. c++ -std=c++20 hosts/linux/tray_test.cpp -o target/tray-test
#include "tray.h"
#include <cassert>

int main() {
  TrayTip tip;
  assert(!tip.change("", false) && tip.text == "Sharing");
  assert(tip.change("A & <B>", true) && tip.text == "A &amp; &lt;B&gt; is in control");
  assert(!tip.change("A & <B>", true));
  assert(tip.change("A & <B>", false) && tip.text == "A &amp; &lt;B&gt; is watching");
  assert(tip.change("Phone", false) && tip.text == "Phone is watching");
  assert(tip.change("", false) && tip.text == "Sharing");
}
