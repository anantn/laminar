#pragma once
#include <windows.h>
#include <cstring>
#include <string>
#include <utility>
#include "note.h"

// To the console and the log beside the sessions.
template <class... A> static void logged(const char *format, A... args) {
  if constexpr (sizeof...(args)) fprintf(stderr, format, args...);
  else fputs(format, stderr);
  note(format, args...);
}

// SendInput can report a full count while Windows discards every event.
// A single touch can still select an ordinary window on this desktop.
class Foreground {
  template<class T> static T load(const char *name) {
    return reinterpret_cast<T>(GetProcAddress(GetModuleHandleW(L"user32.dll"), name));
  }
  decltype(&CreateSyntheticPointerDevice) create = load<decltype(create)>("CreateSyntheticPointerDevice");
  decltype(&InjectSyntheticPointerInput) inject = load<decltype(inject)>("InjectSyntheticPointerInput");
  decltype(&DestroySyntheticPointerDevice) destroy = load<decltype(destroy)>("DestroySyntheticPointerDevice");
  HSYNTHETICPOINTERDEVICE device = nullptr;
  HWND window = nullptr;
  DWORD pid = 0;
  ULONGLONG missing = 0;
  std::string program;

  static DWORD level(HANDLE process) {
    HANDLE token;
    DWORD value = MAXDWORD, bytes;
    if (process && OpenProcessToken(process, TOKEN_QUERY, &token)) {
      alignas(TOKEN_MANDATORY_LABEL) BYTE data[sizeof(TOKEN_MANDATORY_LABEL) + SECURITY_MAX_SID_SIZE];
      if (GetTokenInformation(token, TokenIntegrityLevel, data, sizeof data, &bytes)) {
        auto sid = reinterpret_cast<TOKEN_MANDATORY_LABEL *>(data)->Label.Sid;
        value = *GetSidSubAuthority(sid, *GetSidSubAuthorityCount(sid) - 1);
      }
      CloseHandle(token);
    }
    return value;
  }
  // Windows doesn't let us read a program of another account that runs as
  // administrator, nor one of the system. But it refuses our messages to its
  // windows, as it does our input. This one means nothing to any program.
  static bool refuses(HWND w) {
    static const UINT nothing = RegisterWindowMessageW(L"Laminar.Reachable");
    return nothing && !PostMessageW(w, nothing, 0, 0) && GetLastError() == ERROR_ACCESS_DENIED;
  }
  static bool higher(HWND w, DWORD id, std::string *name = nullptr) {
    static const auto ours = level(GetCurrentProcess());
    HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, id);
    auto other = level(process);
    bool unread = ours == MAXDWORD || other == MAXDWORD, high = unread ? refuses(w) : other > ours;
    if (unread && !high) {
      static bool warned = false;
      if (!std::exchange(warned, true)) logged("Cannot read window integrity, assuming ordinary input\n");
    }
    if (high && name) {
      char path[1024];
      DWORD size = sizeof path;
      *name = "unknown program";
      if (QueryFullProcessImageNameA(process, 0, path, &size)) {
        auto slash = strrchr(path, '\\');
        *name = slash ? slash + 1 : path;
      }
    }
    if (process) CloseHandle(process);
    return high;
  }

public:
  ~Foreground() { if (device) destroy(device); }

  // Unknown also leaves administrator input off.
  static bool ordinaryHost() { return level(GetCurrentProcess()) <= SECURITY_MANDATORY_MEDIUM_RID; }

  bool blocked() {
    if (!create || !inject || !destroy) return false;
    HWND w = GetForegroundWindow();
    DWORD id = 0;
    if (w) {
      GetWindowThreadProcessId(w, &id);
      missing = 0;
    } else {
      auto now = GetTickCount64();
      // Activation can briefly leave no foreground, even between clicks.
      if (!missing) missing = now;
      if (now - missing < 200) return !program.empty();
    }
    if (window == w && pid == id) return !program.empty();
    window = w, pid = id;
    bool was = !program.empty();
    if (id && higher(w, id, &program)) {
      if (!was) logged("Input blocked by %s\n", program.c_str());
    } else if (was) {
      logged("Input available again after %s\n", program.c_str());
      program.clear();
    }
    return !program.empty();
  }

  // Windows drops a press on an administrator window, also when it lies behind
  // others. Bring it forward, as its taskbar button does: then it can be controlled.
  static bool raise(POINT p) {
    DWORD id = 0;
    auto root = GetAncestor(WindowFromPoint(p), GA_ROOT);
    if (!root || root == GetForegroundWindow() || !GetWindowThreadProcessId(root, &id) ||
        GetWindowLongPtrW(root, GWL_EXSTYLE) & WS_EX_NOACTIVATE || !higher(root, id)) return false; // an overlay stays where it is
    // Windows lets only the program with the last input change the window in front.
    INPUT nothing{};
    nothing.type = INPUT_MOUSE;
    nothing.mi.dwFlags = MOUSEEVENTF_MOVE;
    SendInput(1, &nothing, sizeof nothing);
    return SetForegroundWindow(root);
  }

  bool tap(POINT p) {
    if (!device) device = create(PT_TOUCH, 1, POINTER_FEEDBACK_NONE);
    DWORD id = 0;
    auto root = GetAncestor(WindowFromPoint(p), GA_ROOT);
    if (!device || !root || !GetWindowThreadProcessId(root, &id) || higher(root, id)) return false;
    POINTER_TYPE_INFO t{};
    t.type = PT_TOUCH;
    auto &finger = t.touchInfo.pointerInfo;
    finger.pointerType = PT_TOUCH;
    finger.pointerId = 1;
    // Hit testing takes signed screen pixels. Synthetic touch counts
    // physical pixels from the top left of the entire virtual desktop.
    finger.ptPixelLocation = {p.x - GetSystemMetrics(SM_XVIRTUALSCREEN), p.y - GetSystemMetrics(SM_YVIRTUALSCREEN)};
    finger.pointerFlags = POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
    if (!inject(device, &t, 1)) return false;
    finger.pointerFlags = POINTER_FLAG_UP;
    return inject(device, &t, 1);
  }
};
