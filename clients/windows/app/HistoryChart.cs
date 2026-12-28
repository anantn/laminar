using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.Foundation;
using Windows.UI;
using static Laminar.Say;

namespace Laminar;

/// One computer's session, as `history` answers it (clients/windows/src/past.rs).
/// Times are seconds since 1970 on this computer's clock.
public sealed record PastBreak(double From, double To, string Why);
/// A codec or colour change, in words.
public sealed record PastChange(double At, string Text);
/// What each side ran on, as names and values, and what changed.
public sealed record PastAbout(string[][] Viewer, string[][] Host, PastChange[] Changes, PastBreak[] Breaks);
/// A rough stretch and why, 0 the worst of them.
public sealed record PastRough(double From, double To, int Rank, string Why);
/// How it went, in the reader's own words (core/live/src/history.rs).
public sealed record PastVerdict(string Word, string Line, int Colour, string[][] Figures, PastRough[] Rough);
public sealed record PastSession(
    ulong Id, double Start, double Kept, double End, ulong Bytes, bool Live,
    PastAbout About, int[] Marks, PastVerdict Verdict)
{
    public double Length => End - Start;
}

/// A stretch reduced to columns, as `history_range` answers it.
public sealed record PastColumns(
    double From, double To, uint[] Seconds, float[] Kbps, float[] Peak,
    float[] Frames, float[] Delay, float[] Wait, float[] Loss,
    // This computer, in percent, below 0 if unknown: Laminar of one core, then
    // all of the processor and the graphics card.
    float[] App, float[] Cpu, float[] Gpu,
    // The computer it was with.
    float[] HostApp, float[] HostCpu, float[] HostGpu,
    // How each felt: 2 well, 1 rough, 0 in trouble, 3 not connected.
    int[] Marks)
{
    public static readonly PastColumns None = new(0, 1, [], [], [], [], [], [], [], [], [], [], [], [], [], []);
}

static class HistoryText
{
    public static string Length(double seconds)
    {
        var s = (int)Math.Round(seconds);
        if (s < 60) return F($"{s} s");
        if (s < 600) return s % 60 == 0 ? F($"{s / 60} min") : F($"{s / 60} min {s % 60} s");
        if (s < 3600) return F($"{s / 60} min");
        return s % 3600 / 60 == 0 ? F($"{s / 3600} h") : F($"{s / 3600} h {s % 3600 / 60} min");
    }
    public static string Size(double bytes) => bytes switch
    {
        < 1e6 => F($"{bytes / 1e3:0} kB"),
        < 1e7 => F($"{bytes / 1e6:0.0} MB"),
        < 1e9 => F($"{bytes / 1e6:0} MB"),
        _ => F($"{bytes / 1e9:0.0} GB"),
    };
    public static string Rate(double kbps) => kbps switch
    {
        < 1000 => F($"{kbps:0} kb/s"),
        < 10000 => F($"{kbps / 1000:0.0} Mb/s"),
        _ => F($"{kbps / 1000:0} Mb/s"),
    };
    public static DateTime Local(double t) => DateTimeOffset.FromUnixTimeMilliseconds((long)(t * 1000)).LocalDateTime;
    public static string Day(double t)
    {
        var day = Local(t).Date;
        return day == DateTime.Today ? T("Today") : day == DateTime.Today.AddDays(-1) ? T("Yesterday") : $"{day:ddd d MMM}";
    }
    public static string Clock(double t, bool seconds = false) => seconds ? $"{Local(t):T}" : $"{Local(t):t}";
}

/// Colours the theme has no name for.
public sealed class HistoryInk(ElementTheme theme)
{
    readonly bool dark = theme != ElementTheme.Light;
    static Brush Named(string key) => (Brush)Application.Current.Resources[key];
    static SolidColorBrush Of(byte r, byte g, byte b, byte a = 255) => new(Color.FromArgb(a, r, g, b));
    public Brush Stutter => dark ? Of(0xE0, 0xA3, 0x3A) : Of(0xB7, 0x79, 0x0F);
    public Brush Trouble => dark ? Of(0xE5, 0x60, 0x5A) : Of(0xC9, 0x2A, 0x1E);
    public Brush Well => dark ? Of(0x3F, 0xB2, 0x7F) : Of(0x1F, 0x8A, 0x5B);
    /// 2 is well, 1 rough, 0 in trouble, 3 neither.
    public Brush Health(int n) => n switch { 0 => Trouble, 1 => Stutter, 2 => Well, _ => Quiet };
    public Brush Live => dark ? Of(0x3E, 0xE6, 0xDA) : Of(0x0B, 0x7F, 0x8A);
    public Brush Text => Named("TextFillColorPrimaryBrush");
    public Brush Quiet => Named("TextFillColorSecondaryBrush");
    public Brush Grid => Named("DividerStrokeColorDefaultBrush");
    public Brush Area => dark ? Of(255, 255, 255, 18) : Of(0, 0, 0, 16);
    public Brush Shade => dark ? Of(255, 255, 255, 36) : Of(0, 0, 0, 30);
}

/// Something drawn over a session's time, as wide as the page: the card beside
/// the pointer, and dragging, scrolling and double-clicking to look closer.
public abstract class HistoryTimeline : UserControl
{
    protected readonly Canvas under = new(), over = new() { IsHitTestVisible = false };
    readonly Grid root = new() { Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent) };
    protected PastSession? session;
    protected PastColumns data = PastColumns.None;
    protected double from, to = 1;
    // The pointer, here or in time only when it is over another chart.
    Point? pointer;
    double? marked;
    /// Where a drag last was, while it slides a zoomed chart.
    double? pressed;

    /// The person wants to see this stretch, or all of it.
    public event Action<double, double>? Look;
    public event Action? All;
    public event Action<double?>? Hovered;

    protected HistoryTimeline()
    {
        root.Children.Add(under);
        root.Children.Add(over);
        Content = root;
        SizeChanged += (_, _) => Draw();
        ActualThemeChanged += (_, _) => Draw();
        root.PointerPressed += Press;
        root.PointerMoved += Move;
        root.PointerReleased += Release;
        root.PointerCaptureLost += (_, _) => pressed = null;
        root.PointerExited += (_, _) => { if (pressed is null) Hover(null); };
        root.PointerWheelChanged += Wheel;
        root.DoubleTapped += (_, _) => All?.Invoke();
    }

    /// Where the charts start and end, and how tall it all is.
    protected abstract (double Top, double Bottom) Span { get; }
    protected abstract double Tall { get; }
    protected abstract void Paint(HistoryInk ink);
    /// What marks the pointer's moment besides the line.
    protected virtual void PaintAt(HistoryInk ink, double x, int column) { }

    protected double X(double t) => (t - from) / (to - from) * ActualWidth;
    double Time(double x) => from + Math.Clamp(x / Math.Max(ActualWidth, 1), 0, 1) * (to - from);
    public int Columns => Math.Max(20, (int)(ActualWidth / 2));
    /// The middle of column `i`. The columns may be from a moment ago.
    protected double At(int i) => X(data.From + (i + 0.5) / data.Seconds.Length * (data.To - data.From));

    public void Show(PastSession s, PastColumns d, double a, double b)
    {
        (session, data, from, to) = (s, d, a, b);
        Draw();
    }
    /// A line where the pointer is on another chart.
    public void Mark(double? t) { marked = t; DrawOver(); }
    /// For screenshots: the pointer, as a share of the width.
    internal void Point(double x) => Hover(new(x * ActualWidth, (Span.Top + Span.Bottom) / 2));

    // ---- The pointer

    void Hover(Point? p)
    {
        pointer = p;
        DrawOver();
        Hovered?.Invoke(p is { } at ? Time(at.X) : null);
    }
    void Press(object sender, PointerRoutedEventArgs e)
    {
        var p = e.GetCurrentPoint(root);
        if (!p.Properties.IsLeftButtonPressed) return;
        pressed = p.Position.X;
        root.CapturePointer(e.Pointer);
    }
    void Move(object sender, PointerRoutedEventArgs e)
    {
        var p = e.GetCurrentPoint(root).Position;
        // Dragged across, a zoomed chart slides, as a finger does on a phone.
        if (pressed is { } last && session is { } s && (from > s.Kept || to < s.End))
        {
            var by = (last - p.X) / Math.Max(ActualWidth, 1) * (to - from);
            pressed = p.X;
            Look?.Invoke(from + by, to + by);
        }
        Hover(p);
    }
    void Release(object sender, PointerRoutedEventArgs e)
    {
        pressed = null;
        root.ReleasePointerCapture(e.Pointer);
    }
    void Wheel(object sender, PointerRoutedEventArgs e)
    {
        if (session is null) return;
        var p = e.GetCurrentPoint(root);
        var turn = p.Properties.MouseWheelDelta / 120.0;
        if (p.Properties.IsHorizontalMouseWheel)
        {
            var by = turn * 0.1 * (to - from);
            Look?.Invoke(from + by, to + by);
            e.Handled = true;
            return;
        }
        // Nothing left to zoom out of: the page scrolls.
        if (turn < 0 && from <= session.Kept && to >= session.End) return;
        e.Handled = true;
        double t = Time(p.Position.X), much = Math.Pow(0.8, turn);
        Look?.Invoke(t - (t - from) * much, t + (to - t) * much);
    }

    // ---- Drawing

    protected static void Box(Canvas c, double x, double y, double w, double h, Brush fill, double round = 0)
    {
        var r = new Rectangle { Width = Math.Max(w, 0), Height = Math.Max(h, 0), Fill = fill, RadiusX = round, RadiusY = round };
        Canvas.SetLeft(r, x);
        Canvas.SetTop(r, y);
        c.Children.Add(r);
    }
    protected static void Label(Canvas c, UIElement t, double x, double y)
    {
        Canvas.SetLeft(t, x);
        Canvas.SetTop(t, y);
        c.Children.Add(t);
    }
    protected (double Step, List<double> Times) Clock()
    {
        var span = to - from;
        var room = Math.Max(ActualWidth / 96, 2);
        double[] steps = [5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 14400, 21600, 43200];
        var step = steps.First(s => span / s <= room || s == 43200);
        var zone = TimeZoneInfo.Local.GetUtcOffset(HistoryText.Local(from)).TotalSeconds;
        var all = new List<double>();
        for (var t = Math.Ceiling((from + zone) / step) * step - zone; t <= to; t += step) all.Add(t);
        return (step, all);
    }
    void Draw()
    {
        root.Height = Tall;
        under.Children.Clear();
        if (session is null || ActualWidth < 40) return;
        Paint(new HistoryInk(ActualTheme));
        DrawOver();
    }
    /// The pointer's moment.
    void DrawOver()
    {
        over.Children.Clear();
        if (session is null || data.Seconds.Length == 0) return;
        var ink = new HistoryInk(ActualTheme);
        var (top, bottom) = Span;
        var at = pointer?.X ?? (marked is { } m && m >= from && m <= to ? X(m) : -1);
        if (at < 0) return;
        var line = new Rectangle { Width = 1, Height = bottom - top, Fill = ink.Text, Opacity = 0.55 };
        Label(over, line, at, top);
        var span = data.To - data.From;
        var i = (int)((Time(at) - data.From) / span * data.Seconds.Length);
        var known = i >= 0 && i < data.Seconds.Length && data.Seconds[i] > 0;
        if (known) PaintAt(ink, at, i);
        if (pointer is not { } here) return;

        // Every value of this moment, beside the pointer and never under it.
        var lines = new List<(string, string)>();
        if (known)
        {
            lines.Add((T("Delay"), data.Delay[i] > 0 ? F($"{data.Delay[i]:0} ms") : "–"));
            lines.Add((T("Frame rate"), F($"{data.Frames[i]:0} fps")));
            lines.Add((T("Data rate"), HistoryText.Rate(data.Kbps[i])));
            lines.Add((T("Longest wait"), data.Delay[i] > 0 || data.Wait[i] > 0 ? F($"{data.Wait[i]:0} ms") : "–"));
            lines.Add((T("Lost"), $"{data.Loss[i]:0.0}%"));
        }
        else
        {
            var gap = session.About.Breaks.FirstOrDefault(b => b.From - 1 <= Time(at) && Time(at) <= b.To);
            lines.Add((gap?.Why ?? T("Not connected"), ""));
            if (gap is not null && gap.To > gap.From) lines.Add((F($"Back after {HistoryText.Length(gap.To - gap.From)}"), ""));
        }
        var tip = new StackPanel { Spacing = 3 };
        tip.Children.Add(new TextBlock { Text = HistoryText.Clock(Time(at), span < 7200), FontSize = 12, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
        foreach (var (name, value) in lines)
        {
            var row = new Grid();
            row.Children.Add(new TextBlock { Text = name, FontSize = 12, Foreground = ink.Quiet });
            row.Children.Add(new TextBlock { Text = value, FontSize = 12, HorizontalAlignment = HorizontalAlignment.Right });
            tip.Children.Add(row);
        }
        const double width = 176;
        var card = new Border
        {
            Width = width, Padding = new Thickness(12, 9, 12, 10), CornerRadius = new CornerRadius(10), Child = tip,
            Background = (Brush)Application.Current.Resources["SolidBackgroundFillColorTertiaryBrush"],
            BorderBrush = (Brush)Application.Current.Resources["SurfaceStrokeColorDefaultBrush"], BorderThickness = new Thickness(1),
        };
        card.Measure(new Size(width, 1000));
        var high = card.DesiredSize.Height;
        var left = at + 12 + width > ActualWidth && at > width + 12;
        var y = here.Y - high / 2;
        Label(over, card, left ? at - 12 - width : at + 12, bottom - top > high ? Math.Clamp(y, top, bottom - high) : y);
    }
}

/// How the shown part felt from left to right, with reports above it and the
/// times below.
public sealed class HistoryRibbon : HistoryTimeline
{
    const double Dots = 0, Height0 = 22;
    protected override (double Top, double Bottom) Span => (Dots, Dots + Height0);
    protected override double Tall => Dots + Height0 + 22;
    public HistoryRibbon() => AutomationProperties.SetName(this, T("Session quality over time"));

    protected override void Paint(HistoryInk ink)
    {
        var bar = new Canvas();
        Bar(bar, data.Marks, ActualWidth, Height0, ink);
        Label(under, bar, 0, Dots);
        var (step, times) = Clock();
        foreach (var t in times.Where(t => X(t) > 26 && X(t) < ActualWidth - 26))
            Label(under, new TextBlock { Text = HistoryText.Clock(t, step < 60), FontSize = 11, Width = 90, TextAlignment = TextAlignment.Center, Foreground = ink.Quiet }, X(t) - 45, Dots + Height0 + 5);
    }
    /// The bar itself. A second in a long day still shows, and a lost
    /// connection stands out by its height, not only by its colour.
    public static void Bar(Canvas c, int[] marks, double width, double height, HistoryInk ink)
    {
        c.Children.Clear();
        if (marks.Length == 0 || width <= 0) return;
        double step = width / marks.Length, thin = Math.Min(height / 5, 3), round = (height - 2 * thin) / 2;
        Box(c, 0, thin, width, height - 2 * thin, ink.Shade, round);
        foreach (var kind in new[] { 2, 1, 0 })
            for (var i = 0; i < marks.Length;)
            {
                if (marks[i] != kind) { i++; continue; }
                var a = i;
                while (i < marks.Length && marks[i] == kind) i++;
                var w = Math.Max((i - a) * step + (kind == 2 ? 0.5 : 0), kind == 2 ? 0 : 2.5);
                var x = Math.Clamp((a + (i - a) / 2.0) * step - w / 2, 0, Math.Max(width - w, 0));
                if (kind == 0) { Box(c, x, 0, w, height, ink.Trouble, 1); continue; }
                // Round only at the bar's own ends.
                var part = new Border
                {
                    Width = w, Height = height - 2 * thin, Background = ink.Health(kind),
                    CornerRadius = new CornerRadius(a == 0 ? round : 0, i == marks.Length ? round : 0, i == marks.Length ? round : 0, a == 0 ? round : 0),
                };
                Label(c, part, x, thin);
            }
    }
}

/// Delay, frame rate and bitrate, one below the other on the same times.
public sealed class HistoryLanes : HistoryTimeline
{
    /// Milliseconds a finished frame waited, before it counts as a stutter.
    const float Stutter = 250;
    const double Head = 22, High = 46, Gap = 10;
    sealed record Lane(string Name, string Note, double Top, Func<int, double> Value);
    Lane[] lanes = [];

    protected override (double Top, double Bottom) Span => (Head - 4, Tall);
    protected override double Tall => 3 * (Head + High) + 2 * Gap;
    public HistoryLanes() => AutomationProperties.SetName(this, T("Delay, frame rate, and data rate over time"));

    static double Floor(int lane) => lane * (Head + High + Gap) + Head + High;
    static double Place(Lane l, int lane, double v) => Floor(lane) - Math.Min(v / l.Top, 1) * High;

    protected override void Paint(HistoryInk ink)
    {
        double most(float[] all, double part)
        {
            var known = all.Where(v => v > 0).Order().ToArray();
            return known.Length == 0 ? 0 : known[Math.Min(known.Length - 1, (int)(known.Length * part))];
        }
        double[] waits = [25, 50, 100, 200, 400, 800, 1600], rates = [30, 60, 120, 240, 480], nice = [1, 2, 3, 5, 10];
        var delay = waits.First(v => v >= most(data.Delay, 0.98) * 1.1 || v == 1600);
        var frames = rates.First(v => v >= most(data.Frames, 1) || v == 480);
        var want = Math.Max(most(data.Kbps, 0.98) / 1000 * 1.1, 0.01);
        var step = Math.Pow(10, Math.Floor(Math.Log10(want)));
        var mbps = nice.First(n => n * step >= want || n == 10) * step;
        var cut = most(data.Kbps, 1) / 1000 > mbps;
        // Below zero is a number nobody has.
        lanes =
        [
            new(T("Delay"), F($"0 to {delay:0} ms"), delay, i => data.Delay[i] > 0 ? data.Delay[i] : -1),
            new(T("Frame rate"), F($"0 to {frames:0} fps"), frames, i => data.Frames[i]),
            new(T("Data rate"), cut ? F($"0 to {mbps:0.##} Mb/s, peaks cut off") : F($"0 to {mbps:0.##} Mb/s"), mbps, i => data.Kbps[i] / 1000.0),
        ];
        var times = Clock().Times;
        for (var n = 0; n < lanes.Length; n++)
        {
            var (lane, y) = (lanes[n], Floor(n));
            var name = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            name.Children.Add(new TextBlock { Text = lane.Name, FontSize = 12, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, Foreground = ink.Text });
            name.Children.Add(new TextBlock { Text = lane.Note, FontSize = 11, Foreground = ink.Quiet, VerticalAlignment = VerticalAlignment.Bottom });
            Label(under, name, 0, y - High - Head);
            foreach (var t in times) Box(under, X(t), y - High, 1, High, ink.Grid);
            Box(under, 0, y, ActualWidth, 1, ink.Grid);
            Line(ink, lane, n);
        }
        for (var i = 0; i < data.Wait.Length; i++)
            if (data.Wait[i] >= Stutter && At(i) >= 0 && At(i) <= ActualWidth) Box(under, At(i) - 1, Floor(0) - 10, 2, 10, ink.Stutter);
    }
    void Line(HistoryInk ink, Lane lane, int n)
    {
        bool known(int i) => i < data.Seconds.Length && data.Seconds[i] > 0 && lane.Value(i) >= 0;
        for (var i = 0; i < data.Seconds.Length; i++)
        {
            if (!known(i)) continue;
            // One unbroken stretch.
            var line = new PointCollection();
            for (; known(i); i++)
                if (At(i) >= -2 && At(i) <= ActualWidth + 2) line.Add(new Point(At(i), Place(lane, n, lane.Value(i))));
            if (line.Count == 0) continue;
            if (line.Count == 1) line.Add(new Point(line[0].X + 2, line[0].Y));
            var area = new PointCollection { new(line[0].X, Floor(n)) };
            foreach (var p in line) area.Add(p);
            area.Add(new(line[^1].X, Floor(n)));
            under.Children.Add(new Polygon { Points = area, Fill = ink.Area });
            under.Children.Add(new Polyline { Points = line, Stroke = ink.Text, Opacity = 0.75, StrokeThickness = 1.3, StrokeLineJoin = PenLineJoin.Round });
        }
    }
    protected override void PaintAt(HistoryInk ink, double x, int column)
    {
        for (var n = 0; n < lanes.Length; n++)
            if (lanes[n].Value(column) is >= 0 and var v) Box(over, x - 3.5, Place(lanes[n], n, v) - 3.5, 8, 8, ink.Text, 4);
    }
}
