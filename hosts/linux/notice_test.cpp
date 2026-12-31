// No desktop needed. c++ -std=c++20 hosts/linux/notice_test.cpp -o target/notice-test
#include "notice.h"
#include <cassert>

int main() {
  PairNotice n;
  uint32_t replaced = 0, closed = 0;
  auto show = [&](uint32_t id, const std::string &title, const char *body) {
    assert(title == "An iPhone wants to use this computer");
    assert(std::string_view(body) == "Type the 4-digit code on its screen.");
    replaced = id;
    return 42u;
  };
  auto close = [&](uint32_t id) { assert(!closed); closed = id; };
  std::string opened = "none";
  auto open = [&](const std::string &token) { opened = token; };

  n.change("", show, close);
  n.change("An iPhone", show, close);
  assert(!replaced && !closed && n.id == 42);
  n.signal(42, "ActivationToken", "old", open);
  n.change("An iPhone", show, close);
  assert(replaced == 42 && !closed && n.token.empty());
  n.signal(13, "ActionInvoked", "default", open);
  n.signal(42, "ActionInvoked", "other", open);
  assert(opened == "none");
  n.signal(42, "ActivationToken", "new", open);
  n.signal(42, "ActionInvoked", "default", open);
  assert(opened == "new" && n.token.empty());

  n.change("", show, close);
  n.change("", show, close);
  n.signal(42, "ActionInvoked", "default", open);
  assert(closed == 42 && !n.id && opened == "new");
  n.change("An iPhone", show, close);
  assert(!replaced);
  n.signal(42, "ActionInvoked", "default", open);
  assert(opened.empty());
  n.signal(42, "NotificationClosed", "", open);
  n.change("", show, close);
  assert(!n.id);
}
