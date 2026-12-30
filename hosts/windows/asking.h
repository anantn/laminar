// Whether Windows shows its protected desktop for a permission prompt (UAC).
// Ordinary programs can't open that desktop, change displays or send input
// while it is up. The lock screen is told apart: it has its own answer.
#pragma once
#include <windows.h>
#include "locked.h"

// The desktop that takes input now is ours (Default), or can't be opened.
inline bool inputDesktopOurs() {
  HDESK d = OpenInputDesktop(0, FALSE, DESKTOP_READOBJECTS);
  if (!d)
    return false;
  wchar_t name[64] = {};
  DWORD size = 0;
  bool ours = GetUserObjectInformationW(d, UOI_NAME, name, sizeof name, &size) && !lstrcmpiW(name, L"Default");
  CloseDesktop(d);
  return ours;
}

// Just after a sign-in Windows still shows its Welcome on that desktop. Nothing
// asks then, though the desktop isn't ours and the session isn't locked: LogonUI
// draws there, and consent, which draws the prompts, doesn't run.
inline bool welcoming() {
  if (inputDesktopOurs() || sessionLocked())
    return false;
  DWORD own = 0, count = 0;
  WTS_PROCESS_INFOW *list = nullptr;
  if (!ProcessIdToSessionId(GetCurrentProcessId(), &own) ||
      !WTSEnumerateProcessesW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &list, &count))
    return false;
  bool drawing = false, prompt = false;
  for (DWORD i = 0; i < count; ++i) {
    auto name = list[i].pProcessName;
    if (list[i].SessionId != own || !name)
      continue;
    drawing |= !lstrcmpiW(name, L"LogonUI.exe");
    prompt |= !lstrcmpiW(name, L"consent.exe");
  }
  WTSFreeMemory(list);
  return drawing && !prompt;
}

inline bool askingNow() { return !inputDesktopOurs() && !sessionLocked(); }

// Kept for a quarter of a second, as locked() is.
inline bool asking() {
  static bool on = false;
  static ULONGLONG at = 0;
  auto now = GetTickCount64();
  if (!at || now - at >= 250) at = now, on = askingNow();
  return on;
}

// Waits while a prompt is up, at most `ms`. True when it has gone.
inline bool waitForPrompt(DWORD ms) {
  for (DWORD waited = 0; askingNow(); waited += 500) {
    if (waited >= ms)
      return false;
    Sleep(500);
  }
  return true;
}
