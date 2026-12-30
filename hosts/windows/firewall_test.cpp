// lan.h's reading of Windows Firewall. Run on Windows without administrator rights;
// with a program's path it only says whether the rules let that one in.
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include <winsock2.h>
#include <windows.h>
#include <iphlpapi.h>
#include <cassert>
#include <cstdio>
#include <string>
#include "lan.h"

int wmain(int argc, wchar_t **argv) {
  auto began = GetTickCount64();
  int open = lan::open(argc > 1 ? argv[1] : nullptr);
  printf("open %d, %llu ms\n", open, GetTickCount64() - began);
  if (argc > 1) return 0;
  constexpr long domain = 1, home = 2, cafe = 4, every = 0x7fffffff;
  assert(lan::lets({}, 0));             // the firewall is off
  assert(!lan::lets({}, home));         // no rule yet
  assert(lan::lets({{every, true}}, home | cafe)); // the rule Laminar adds
  constexpr long tcp = NET_FW_IP_PROTOCOL_TCP, udp = NET_FW_IP_PROTOCOL_UDP;
  assert(lan::lets({{every, true}}, home | cafe, tcp));
  assert(!lan::lets({{every, true, udp}}, home, tcp));
  assert(!lan::lets({{every, true}, {home, false, tcp}}, home, tcp));
  assert(lan::lets({{every, true}, {home, false, tcp}}, home));
  assert(lan::lets({{home, true}}, home));
  assert(!lan::lets({{home, true}}, cafe)); // allowed at home, now in a café
  assert(!lan::lets({{home, true}}, home | cafe));
  assert(lan::lets({{home, true}, {cafe, true}}, home | cafe));
  assert(!lan::lets({{every, true}, {home, false}}, home)); // Cancel on Windows' question
  assert(lan::lets({{every, true}, {cafe, false}}, home | domain));
  assert(open == 0); // nothing lets this test in, unless the firewall is off
  puts("ok");
}
