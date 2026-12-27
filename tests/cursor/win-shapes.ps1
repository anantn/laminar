# Windows cursors as the Windows host sends them (hosts/windows/cursor.h):
# GetIconInfo for the size, DrawIconEx on black and on white for colour and
# alpha. Writes NAME.json and NAME.bgra per cursor into the folder given.
param([string]$Out = "$HOME\laminar-test\mac-cursor\win")
New-Item -ItemType Directory -Force -Path $Out | Out-Null
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @"
using System; using System.IO; using System.Runtime.InteropServices;
public static class Shapes {
  [StructLayout(LayoutKind.Sequential)] struct ICONINFO { public bool fIcon; public int x, y; public IntPtr mask, color; }
  [StructLayout(LayoutKind.Sequential)] struct BITMAP { public int type, w, h, stride; public ushort planes, bits; public IntPtr bits0; }
  [StructLayout(LayoutKind.Sequential)] struct BMIH { public int size, w, h; public ushort planes, bits; public int comp, sizeImage, xp, yp, used, imp; }
  [DllImport("user32")] static extern IntPtr LoadCursorW(IntPtr h, IntPtr id);
  [DllImport("user32")] static extern IntPtr LoadImageW(IntPtr h, IntPtr id, int type, int cx, int cy, int flags);
  [DllImport("user32")] static extern bool GetIconInfo(IntPtr h, out ICONINFO i);
  [DllImport("user32")] static extern bool DrawIconEx(IntPtr dc, int x, int y, IntPtr icon, int w, int h, int step, IntPtr br, int flags);
  [DllImport("user32")] static extern IntPtr CreateIconIndirect(ref ICONINFO i);
  [DllImport("gdi32")] static extern int GetObjectW(IntPtr h, int n, out BITMAP b);
  [DllImport("gdi32")] static extern bool DeleteObject(IntPtr h);
  [DllImport("gdi32")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
  [DllImport("gdi32")] static extern bool DeleteDC(IntPtr dc);
  [DllImport("gdi32")] static extern IntPtr SelectObject(IntPtr dc, IntPtr o);
  [DllImport("gdi32")] static extern bool GdiFlush();
  [DllImport("gdi32")] static extern IntPtr CreateDIBSection(IntPtr dc, ref BMIH h, int use, out IntPtr bits, IntPtr s, int o);
  [DllImport("gdi32")] static extern IntPtr CreateBitmap(int w, int h, int planes, int bits, byte[] data);
  public static IntPtr System(int id) { return LoadCursorW(IntPtr.Zero, (IntPtr)id); }
  public static IntPtr Sized(int id, int size) { return LoadImageW(IntPtr.Zero, (IntPtr)id, 2, size, size, 0x8000); }
  // A program's own coloured cursor: a ring in three colours, click point in the middle.
  public static IntPtr Coloured(int s) {
    var px = new byte[s * s * 4];
    for (int y = 0; y < s; y++) for (int x = 0; x < s; x++) {
      double dx = x - s / 2.0 + 0.5, dy = y - s / 2.0 + 0.5, r = Math.Sqrt(dx * dx + dy * dy);
      if (r < s / 2.0 - 1 && r > s / 5.0 || r < 2) { int i = (y * s + x) * 4;
        px[i] = (byte)(x * 255 / s); px[i + 1] = (byte)(y * 255 / s); px[i + 2] = 200; px[i + 3] = 255; }
    }
    var color = CreateBitmap(s, s, 1, 32, px);
    var mask = CreateBitmap(s, s, 1, 1, new byte[(s + 15) / 16 * 2 * s]);
    var ii = new ICONINFO { fIcon = false, x = s / 2, y = s / 2, mask = mask, color = color };
    return CreateIconIndirect(ref ii);
  }
  public static string Save(IntPtr c, string path) {
    ICONINFO icon; if (c == IntPtr.Zero || !GetIconInfo(c, out icon)) return "no cursor";
    BITMAP b; GetObjectW(icon.color != IntPtr.Zero ? icon.color : icon.mask, Marshal.SizeOf(typeof(BITMAP)), out b);
    bool colour = icon.color != IntPtr.Zero;
    DeleteObject(icon.mask); if (colour) DeleteObject(icon.color);
    int w = b.w, h = colour ? b.h : b.h / 2;
    string meta = String.Format("{{\"w\":{0},\"h\":{1},\"hot_x\":{2},\"hot_y\":{3},\"desktop_w\":1920,\"mono\":{4},\"sent\":{5}}}",
      w, h, icon.x, icon.y, colour ? "false" : "true", (w < 1 || h < 1 || w > 256 || h > 256) ? "false" : "true");
    File.WriteAllText(path + ".json", meta);
    var bi = new BMIH { size = 40, w = w, h = -h, planes = 1, bits = 32 };
    var dc = CreateCompatibleDC(IntPtr.Zero); IntPtr bits;
    var dib = CreateDIBSection(dc, ref bi, 0, out bits, IntPtr.Zero, 0);
    var old = SelectObject(dc, dib);
    var black = new byte[w * h * 4]; var white = new byte[w * h * 4];
    Marshal.Copy(new byte[w * h * 4], 0, bits, w * h * 4); DrawIconEx(dc, 0, 0, c, w, h, 0, IntPtr.Zero, 3); GdiFlush(); Marshal.Copy(bits, black, 0, black.Length);
    var ff = new byte[w * h * 4]; for (int i = 0; i < ff.Length; i++) ff[i] = 255;
    Marshal.Copy(ff, 0, bits, w * h * 4); DrawIconEx(dc, 0, 0, c, w, h, 0, IntPtr.Zero, 3); GdiFlush(); Marshal.Copy(bits, white, 0, white.Length);
    for (int i = 0; i < black.Length; i += 4) black[i + 3] = (byte)(255 - Math.Max(0, white[i] - black[i]));
    File.WriteAllBytes(path + ".bgra", black);
    SelectObject(dc, old); DeleteObject(dib); DeleteDC(dc);
    return meta;
  }
}
"@
$ids = [ordered]@{ arrow=32512; text=32513; busy=32514; crosshair=32515; resize_nwse=32642; resize_nesw=32643;
  resize_we=32644; resize_ns=32645; move=32646; not_allowed=32648; hand=32649; working=32650; help=32651 }
foreach ($k in $ids.Keys) { "$k " + [Shapes]::Save([Shapes]::System($ids[$k]), "$Out\$k") }
"coloured_48 " + [Shapes]::Save([Shapes]::Coloured(48), "$Out\coloured_48")
foreach ($s in 48, 64, 96, 128) { "arrow_$s " + [Shapes]::Save([Shapes]::Sized(32512, $s), "$Out\arrow_$s") }
"text_64 " + [Shapes]::Save([Shapes]::Sized(32513, 64), "$Out\text_64")
