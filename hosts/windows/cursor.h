#pragma once

// WGC omits the cursor. Sample it independently, including when the
// compositor has no new frames. Never expose a cursor on another monitor.
struct Cursor {
  HCURSOR shape{};
  Held::State said = Held::Shown;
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
    auto now = input && known ? input->look(!hid, position, c.ptScreenPos) : Held::Shown;
    if (now == Held::Holds) return clear(live, now, width, height);
    if (!showing || !PtInRect(&r, c.ptScreenPos)) {
      // Let go while the cursor is on another monitor: the viewer hears it now, not once it is back.
      if (said == Held::Holds || (now == Held::Hidden && PtInRect(&r, c.ptScreenPos))) clear(live, Held::Hidden, width, height);
      if (position)
        live_pointer(live, -1, -1);
      return;
    }
    if (position && (!input || input->observe(c.ptScreenPos)))
      live_pointer(live, float(c.ptScreenPos.x - r.left) / (width - 1),
                 float(c.ptScreenPos.y - r.top) / (height - 1));
    ICONINFO icon{};
    if (shape == c.hCursor || !GetIconInfo(c.hCursor, &icon))
      return;
    BITMAP b{};
    GetObjectW(icon.hbmColor ? icon.hbmColor : icon.hbmMask, sizeof b, &b);
    DeleteObject(icon.hbmMask);
    if (icon.hbmColor)
      DeleteObject(icon.hbmColor);
    int w = b.bmWidth, h = icon.hbmColor ? b.bmHeight : b.bmHeight / 2;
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
        auto ok = DrawIconEx(dc, 0, 0, c.hCursor, w, h, 0, nullptr, DI_NORMAL);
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
            shape = c.hCursor, said = Held::Shown;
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
