#pragma once

// WGC omits the cursor. Sample it independently, including when the
// compositor has no new frames. Never expose a cursor on another monitor.
struct Cursor {
  HCURSOR shape{};
  Held::State said = Held::Shown;
  DWORD pointer = 32; // the size of Windows' pointer when shape went out
  // Windows still says 32 when its setting makes the pointer larger, up to 256, and draws
  // its own cursors and those from a program's resources that much larger. One that a program
  // makes itself stays as it is. One from a file of its own also grows there, but nothing
  // tells the two apart, so it arrives small. Not documented: seen on Windows 11 24H2.
  static DWORD size() {
    DWORD n = 0;
    return SystemParametersInfoW(0x2028, 0, &n, 0) && n > 32 && n <= 256 ? n : 32;
  }
  // Reading a large picture takes 6 to 22 ms, so Windows' own are kept until a setting of
  // the pointer changes. Not a program's: its handle can come back as another cursor.
  struct Large {
    HCURSOR cursor;
    Sprite sprite;
    std::vector<uint8_t> bgra;
  };
  std::vector<Large> kept;
  uint64_t set = 0;
  const Large *ready(HCURSOR c) {
    HKEY key;
    FILETIME t{};
    if (!RegOpenKeyExW(HKEY_CURRENT_USER, L"Control Panel\\Cursors", 0, KEY_QUERY_VALUE, &key)) {
      RegQueryInfoKeyW(key, nullptr, nullptr, nullptr, nullptr, nullptr, nullptr, nullptr, nullptr, nullptr, nullptr, &t);
      RegCloseKey(key);
    }
    if (const uint64_t now = uint64_t(t.dwHighDateTime) << 32 | t.dwLowDateTime; now != set || !now) kept.clear(), set = now;
    for (auto &k : kept)
      if (k.cursor == c) return &k;
    return nullptr;
  }
  // Its picture in that size, or the small one stretched. Null: Windows leaves this one alone.
  static HCURSOR grown(HCURSOR c, int w, int h, bool &grows) {
    static constexpr std::pair<int, const wchar_t *> own[] = {
        {32512, L"Arrow"}, {32513, L"IBeam"}, {32514, L"Wait"}, {32515, L"Crosshair"}, {32516, L"UpArrow"},
        {32631, L"NWPen"}, {32642, L"SizeNWSE"}, {32643, L"SizeNESW"}, {32644, L"SizeWE"}, {32645, L"SizeNS"},
        {32646, L"SizeAll"}, {32648, L"No"}, {32649, L"Hand"}, {32650, L"AppStarting"}, {32651, L"Help"},
        {32671, L"Pin"}, {32672, L"Person"}};
    grows = false;
    for (auto [id, name] : own) {
      if (c != LoadCursorW(nullptr, MAKEINTRESOURCEW(id))) continue;
      grows = true;
      wchar_t file[MAX_PATH]{}; // empty: the one inside Windows
      DWORD n = sizeof file;
      if (!RegGetValueW(HKEY_CURRENT_USER, L"Control Panel\\Cursors", name, RRF_RT_REG_SZ, nullptr, file, &n) && *file)
        if (auto made = HCURSOR(LoadImageW(nullptr, file, IMAGE_CURSOR, w, h, LR_LOADFROMFILE))) return made;
      break;
    }
    if (ICONINFOEXW from{}; !grows) {
      from.cbSize = sizeof from;
      if (!GetIconInfoExW(c, &from)) return nullptr;
      DeleteObject(from.hbmMask);
      if (from.hbmColor) DeleteObject(from.hbmColor);
      if (!from.szModName[0]) return nullptr;
    }
    return HCURSOR(CopyImage(c, IMAGE_CURSOR, w, h, LR_COPYFROMRESOURCE));
  }
  // One clear pixel: a game holds the mouse, and the viewer locks it. Four: the cursor is
  // only hidden, and the viewer hides its own.
  void clear(Live *live, Held::State now, unsigned width, unsigned height) {
    const unsigned side = now == Held::Holds ? 1 : 2;
    const uint8_t none[16]{};
    Sprite s{side, side, 0, 0, width, height};
    if (now != said && live_sprite(live, &s, const_cast<uint8_t *>(none)) >= 0) said = now, shape = {};
  }
  void report(Live *live, HMONITOR monitor, bool position, DesktopInput *input) {
    CURSORINFO c{};
    c.cbSize = sizeof c;
    MONITORINFO m{};
    m.cbSize = sizeof m;
    const bool known = GetCursorInfo(&c) && GetMonitorInfoW(monitor, &m);
    const bool showing = known && (c.flags & CURSOR_SHOWING);
    // Without a mouse, or after a touch there, Windows shows no cursor either. No program hid it.
    const bool hid = known && !c.flags && GetSystemMetrics(SM_MOUSEPRESENT);
    auto r = m.rcMonitor;
    unsigned width = r.right - r.left, height = r.bottom - r.top;
    bool local = false;
    auto now = input && known ? input->look(!hid, position, c.ptScreenPos, &local, !showing) : Held::Shown;
    if (now == Held::Holds) return clear(live, now, width, height);
    if (local) {
      if (position) {
        if (!(c.flags & CURSOR_SUPPRESSED)) input->observe(c.ptScreenPos);
        input->report(live);
      }
      if (!showing || !PtInRect(&r, c.ptScreenPos)) c.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
    } else if (!showing || !PtInRect(&r, c.ptScreenPos)) {
      // Let go while the cursor is on another monitor: the viewer hears it now, not once it is back.
      if (said == Held::Holds || (now == Held::Hidden && PtInRect(&r, c.ptScreenPos))) clear(live, Held::Hidden, width, height);
      if (position)
        live_pointer(live, -1, -1);
      return;
    }
    if (!local && position && (!input || input->observe(c.ptScreenPos)))
      live_pointer(live, float(c.ptScreenPos.x - r.left) / (width - 1),
                 float(c.ptScreenPos.y - r.top) / (height - 1));
    ICONINFO icon{};
    const DWORD large = size();
    if (shape == c.hCursor && pointer == large)
      return;
    if (pointer != large) kept.clear();
    if (auto k = large > 32 ? ready(c.hCursor) : nullptr) {
      Sprite s = k->sprite;
      s.desktop_w = width, s.desktop_h = height;
      if (live_sprite(live, &s, const_cast<uint8_t *>(k->bgra.data())) >= 0)
        shape = c.hCursor, pointer = large, said = Held::Shown;
      return;
    }
    if (!GetIconInfo(c.hCursor, &icon))
      return;
    BITMAP b{};
    GetObjectW(icon.hbmColor ? icon.hbmColor : icon.hbmMask, sizeof b, &b);
    DeleteObject(icon.hbmMask);
    if (icon.hbmColor)
      DeleteObject(icon.hbmColor);
    int w = b.bmWidth, h = icon.hbmColor ? b.bmHeight : b.bmHeight / 2;
    std::unique_ptr<std::remove_pointer_t<HCURSOR>, decltype(&DestroyCursor)> big(nullptr, DestroyCursor);
    bool own = false;
    if (large > 32 && w > 0 && h > 0 && w <= 128 && h <= 128) {
      const int gw = w * large / 32, gh = h * large / 32;
      // The click point belongs to the picture that is sent, which may be a small one stretched.
      ICONINFO at{};
      if (big.reset(grown(c.hCursor, gw, gh, own)); big && GetIconInfo(big.get(), &at)) {
        BITMAP size{};
        GetObjectW(at.hbmMask, sizeof size, &size);
        const int tall = at.hbmColor ? size.bmHeight : size.bmHeight / 2;
        DeleteObject(at.hbmMask);
        if (at.hbmColor) DeleteObject(at.hbmColor);
        if (size.bmWidth > 0 && tall > 0)
          w = gw, h = gh, icon.xHotspot = at.xHotspot * gw / size.bmWidth, icon.yHotspot = at.yHotspot * gh / tall;
        else big.reset();
      } else big.reset();
    }
    if (w < 1 || h < 1 || w > SPRITE_SOURCE || h > SPRITE_SOURCE)
      return;
    BITMAPINFO info{};
    info.bmiHeader = {sizeof(BITMAPINFOHEADER), w, -h, 1, 32, BI_RGB, 0, 0, 0, 0, 0};
    auto dc = CreateCompatibleDC(nullptr);
    void *pixels = nullptr;
    auto dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &pixels, nullptr, 0);
    if (dc && dib) {
      auto old = SelectObject(dc, dib);
      // Recover alpha from two mattes, including legacy AND/XOR masks.
      std::vector<uint8_t> bgra(w*h*4);
      auto draw = [&](int fill) {
        memset(pixels, fill, bgra.size());
        auto ok = DrawIconEx(dc, 0, 0, big ? big.get() : c.hCursor, w, h, 0, nullptr, DI_NORMAL);
        GdiFlush();
        return ok;
      };
      if (draw(0)) {
        memcpy(bgra.data(), pixels, bgra.size());
        if (draw(255)) {
          for (size_t i = 0; i < bgra.size(); i += 4)
            bgra[i+3] = 255 - std::max(0, static_cast<uint8_t *>(pixels)[i] - bgra[i]);
          Sprite s{unsigned(w), unsigned(h), unsigned(icon.xHotspot), unsigned(icon.yHotspot),
                   width, height};
          if (live_sprite(live, &s, bgra.data()) >= 0)
            shape = c.hCursor, pointer = large, said = Held::Shown;
          if (own && big) kept.push_back({c.hCursor, s, std::move(bgra)});
        }
      }
      SelectObject(dc, old);
    }
    if (dib)
      DeleteObject(dib);
    if (dc)
      DeleteDC(dc);
  }
};
