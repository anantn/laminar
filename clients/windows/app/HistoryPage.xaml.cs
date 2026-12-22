using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using static Laminar.Say;

namespace Laminar;

/// One computer's sessions, and a closer look at one of them. The bridge reads
/// the logs, so neither this page nor a long session costs a stream anything.
public sealed partial class HistoryPage : UserControl
{
    static readonly JsonSerializerOptions Json = new() { PropertyNameCaseInsensitive = true };

    Viewer? bridge;
    string address = "", title = "";
    int asked;
    readonly Dictionary<int, TaskCompletionSource<JsonElement?>> waiting = [];
    PastSession[] sessions = [];
    PastSession? open;
    // What the charts show; null is the whole session.
    (double From, double To)? view;
    PastVerdict? said;
    // Every rough stretch is listed, not only the worst.
    bool every;
    int look;
    readonly DispatcherTimer timer = new();

    /// The person chose the computer's name at the top.
    public event Action? Left;

    public HistoryPage()
    {
        InitializeComponent();
        foreach (var chart in new HistoryTimeline[] { Ribbon, Lanes })
        {
            chart.Look += Look;
            chart.All += () => Look(double.MinValue, double.MaxValue);
        }
        // The figures go below the words where there's no room beside them.
        Card.SizeChanged += (_, e) =>
        {
            var narrow = e.NewSize.Width < 560;
            Grid.SetRow(Figures, narrow ? 1 : 0);
            Grid.SetColumn(Figures, narrow ? 0 : 1);
            Figures.Margin = new Thickness(0, narrow ? 12 : 0, 0, 0);
        };
        Ribbon.Hovered += t => Lanes.Mark(t);
        Lanes.Hovered += t => Ribbon.Mark(t);
        Lanes.SizeChanged += (_, e) => { if (e.NewSize.Width != e.PreviousSize.Width) _ = LoadAsync(); };
        ActualThemeChanged += (_, _) => { ShowRows(); if (open is not null) ShowSession(); };
        timer.Tick += (_, _) => _ = RefreshAsync();
    }

    public void Show(Viewer viewer, string computer, string name)
    {
        (bridge, address, title) = (viewer, computer, name);
        (sessions, open, view) = ([], null, null);
        _ = ShowLogsAsync(null);
        ShowPane();
        _ = RefreshAsync();
    }
    /// Stop asking for news while the page is away.
    public void Hide() => timer.Stop();

    // ---- Asking the bridge

    Task<JsonElement?> Ask(string op, params (string, object)[] more)
    {
        var id = ++asked;
        var request = new Dictionary<string, object> { ["op"] = op, ["address"] = address, ["ask"] = id };
        foreach (var (key, value) in more) request[key] = value;
        var done = new TaskCompletionSource<JsonElement?>();
        waiting[id] = done;
        bridge!.Send(request);
        return done.Task;
    }
    /// A reply to one of ours. A failure answers null.
    public void OnBridge(JsonElement m)
    {
        if (m.GetProperty("ask").ValueKind != JsonValueKind.Number || !waiting.Remove(m.GetProperty("ask").GetInt32(), out var done)) return;
        done.SetResult(m.TryGetProperty("error", out _) ? null : m);
    }
    async Task<PastColumns?> ColumnsAsync(double from, double to, int n) =>
        open is { } s && await Ask("history_range", ("id", s.Id), ("from", from), ("to", to), ("columns", n)) is { } m
            ? m.Deserialize<PastColumns>(Json) : null;

    async Task RefreshAsync()
    {
        timer.Stop();
        var here = address;
        var reply = await Ask("history");
        if (here != address || Visibility != Visibility.Visible) return;
        sessions = reply?.GetProperty("sessions").Deserialize<PastSession[]>(Json) ?? [];
        if (open is { } old && sessions.FirstOrDefault(s => s.Id == old.Id) is { } now)
        {
            // A running session grows at the right edge.
            open = now;
            if (view is { } v && v.To >= old.End - 1) view = (v.From + now.End - old.End, v.To + now.End - old.End);
            ShowSession();
            await LoadAsync();
        }
        else if (open is null) ShowRows();
        var point = open is null ? 5 : Math.Clamp((Shown.To - Shown.From) / Math.Max(Lanes.Columns, 1), 1, 15);
        timer.Interval = TimeSpan.FromSeconds(sessions.Any(s => s.Live) && open is null or { Live: true } ? point : 30);
        timer.Start();
    }

    // ---- Whether sessions are logged

    async Task ShowLogsAsync(bool? set)
    {
        var reply = set is { } on ? await Ask("history_logs", ("on", on)) : await Ask("history_logs");
        if (reply is not { } r) return;
        settingLogs = true;
        LogsSwitch.IsChecked = r.GetProperty("on").GetBoolean();
        settingLogs = false;
    }
    bool settingLogs;
    void OnLogs(object sender, RoutedEventArgs e) { if (!settingLogs && bridge is not null) _ = ShowLogsAsync(LogsSwitch.IsChecked == true); }

    // ---- The list

    void ShowPane()
    {
        Crumbs.ItemsSource = new[] { title, T("Sessions") };
        ListTitle.Text = F($"Sessions with {title}");
        ListPane.Visibility = open is null ? Visibility.Visible : Visibility.Collapsed;
        SessionPane.Visibility = open is null ? Visibility.Collapsed : Visibility.Visible;
        DeleteAll.Visibility = sessions.Any(x => !x.Live) ? Visibility.Visible : Visibility.Collapsed;
    }
    void OnCrumb(BreadcrumbBar sender, BreadcrumbBarItemClickedEventArgs args)
    {
        if (args.Index == 0) { Left?.Invoke(); return; }
        if (args.Index != 1 || open is null) return;
        (open, view) = (null, null);
        ShowPane();
        ShowRows();
    }
    void ShowRows()
    {
        if (open is not null) return;
        ShowPane();
        Rows.Items.Clear();
        foreach (var s in sessions) Rows.Items.Add(Row(s));
        None.Visibility = sessions.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        NoneText.Text = F($"Connect to {title} and it shows up here.");
    }
    Grid Row(PastSession s)
    {
        var ink = new HistoryInk(ActualTheme);
        var row = new Grid { ColumnSpacing = 20, Tag = s };
        foreach (var w in new[] { new GridLength(150), new(1, GridUnitType.Star), new GridLength(74) })
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = w });
        void put(FrameworkElement e, int column) { Grid.SetColumn(e, column); row.Children.Add(e); }
        var name = new StackPanel { Spacing = 2 };
        name.Children.Add(new TextBlock
        {
            Text = s.Live ? T("Running now") : HistoryText.Day(s.Start), Foreground = s.Live ? ink.Live : ink.Text,
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
        });
        name.Children.Add(new TextBlock { Text = $"{HistoryText.Clock(s.Start)} · {HistoryText.Length(s.Length)}", Style = (Style)Application.Current.Resources["CardNote"] });
        put(name, 0);
        var middle = new StackPanel { Spacing = 7 };
        var word = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 7 };
        word.Children.Add(new Ellipse { Width = 8, Height = 8, Fill = ink.Health(s.Verdict.Colour), VerticalAlignment = VerticalAlignment.Center });
        word.Children.Add(new TextBlock { Text = s.Verdict.Word });
        middle.Children.Add(word);
        var bar = new Canvas { Height = 9 };
        bar.SizeChanged += (_, e) => HistoryRibbon.Bar(bar, s.Marks, e.NewSize.Width, 9, ink);
        middle.Children.Add(bar);
        put(middle, 1);
        var numbers = new StackPanel { Spacing = 2 };
        foreach (var text in new[] { HistoryText.Size(s.Bytes) })
            numbers.Children.Add(new TextBlock { Text = text, Foreground = ink.Quiet, FontSize = 12, HorizontalAlignment = HorizontalAlignment.Right });
        put(numbers, 2);
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(row, $"{HistoryText.Day(s.Start)}, {HistoryText.Clock(s.Start)}, {s.Verdict.Word}");
        if (!s.Live)
        {
            var delete = new MenuFlyoutItem { Text = T("Delete…"), Icon = new FontIcon { Glyph = "\uE74D" } };
            delete.Click += (_, _) => _ = DeleteAsync([s]);
            row.ContextFlyout = new MenuFlyout { Items = { delete } };
        }
        // Its own ground, or a right-click between the words finds nothing.
        row.Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent);
        return row;
    }
    void OnRow(object sender, ItemClickEventArgs e)
    {
        if (e.ClickedItem is Grid { Tag: PastSession s }) Open(s);
    }
    void OnDeleteAll(object sender, RoutedEventArgs e) => _ = DeleteAsync([.. sessions.Where(s => !s.Live)]);
    async Task DeleteAsync(PastSession[] gone)
    {
        var dialog = Dialog(N(gone.Length, $"Delete this session?", $"Delete all {gone.Length} sessions?"),
            new TextBlock { Text = T("This can’t be undone."), TextWrapping = TextWrapping.Wrap }, T("Delete"));
        dialog.DefaultButton = ContentDialogButton.Close;
        if (await dialog.ShowAsync() != ContentDialogResult.Primary) return;
        var kept = await Ask("history_delete", ("ids", gone.Select(s => s.Id).ToArray())) is { } m ? m.GetProperty("kept").GetInt32() : gone.Length;
        await RefreshAsync();
        if (kept == 0) return;
        var stayed = Dialog(N(kept, $"Couldn’t delete that session", $"Couldn’t delete {kept} sessions"),
            new TextBlock { Text = kept == 1 ? T("It’s still here. Try again later.") : T("They’re still here. Try again later."), TextWrapping = TextWrapping.Wrap }, null);
        await stayed.ShowAsync();
    }

    // ---- One session

    void Open(PastSession s)
    {
        (open, view, said, every) = (s, null, null, false);
        ShowPane();
        ShowSession();
        SessionPane.ChangeView(null, 0, null, true);
        _ = LoadAsync();
        _ = RefreshAsync();
    }
    (double From, double To) Shown => view ?? (open!.Kept, open.End);

    /// Keep a view inside the session, and no closer than 20 seconds.
    void Look(double from, double to)
    {
        if (open is not { } s) return;
        var all = s.End - s.Kept;
        var span = Math.Min(Math.Max(to - from, 20), all);
        var start = Math.Clamp(from, s.Kept, s.End - span);
        view = span >= all ? null : (start, start + span);
        ShowSession();
        _ = LoadAsync();
    }
    void OnAll(object sender, RoutedEventArgs e) => Look(open!.Kept, open.End);
    void OnEvery(object sender, RoutedEventArgs e) { every = !every; ShowNotable(); }

    void ShowSession()
    {
        var s = open!;
        var (from, to) = Shown;
        var day = s.Live ? T("Running now") : HistoryText.Day(s.Start);
        var fine = to - from < 120;
        if (view is null)
        {
            When.Text = day;
            var hours = s.Live ? F($"Since {HistoryText.Clock(s.Start)}") : F($"{HistoryText.Clock(s.Start)} to {HistoryText.Clock(s.End)}");
            WhenNote.Text = $"{hours} · {HistoryText.Length(s.Length)} · {F($"{HistoryText.Size(s.Bytes)} used")}";
        }
        else
        {
            When.Text = F($"{HistoryText.Clock(from, fine)} to {HistoryText.Clock(to, fine)}");
            var time = HistoryText.Length(to - from);
            var ago = (DateTime.Today - HistoryText.Local(s.Start).Date).Days;
            WhenNote.Text = s.Live ? F($"{time} of the running session") : ago == 0 ? F($"{time} of today’s session")
                : ago == 1 ? F($"{time} of yesterday’s session") : F($"{time} of {day}");
        }
        AllButton.Visibility = view is null ? Visibility.Collapsed : Visibility.Visible;
        KeptNote.Visibility = view is null && s.Kept > s.Start ? Visibility.Visible : Visibility.Collapsed;
        KeptNote.Text = F($"The start has dropped off. This begins {HistoryText.Day(s.Kept)} at {HistoryText.Clock(s.Kept)}.");
        ShowVerdict();
    }
    void ShowVerdict()
    {
        var v = said ?? open!.Verdict;
        Dot.Fill = new HistoryInk(ActualTheme).Health(v.Colour);
        (Word.Text, Line.Text) = (v.Word, v.Line);
        Figures.Children.Clear();
        foreach (var pair in v.Figures)
        {
            var (value, name) = (pair[0], pair[1]);
            var figure = new StackPanel();
            figure.Children.Add(new TextBlock { Text = value, FontSize = 20, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
            figure.Children.Add(new TextBlock { Text = name, Style = (Style)Application.Current.Resources["CardNote"] });
            Figures.Children.Add(figure);
        }
        ShowNotable();
    }
    /// The worst few stretches in order of time, or all of them.
    void ShowNotable()
    {
        var s = open!;
        var (from, to) = Shown;
        var fine = to - from < 1200;
        bool inside(double t) => t >= from && t <= to;
        NotableRows.Children.Clear();
        var rough = (said ?? s.Verdict).Rough;
        foreach (var r in rough.Where(r => every || r.Rank < 3))
        {
            var room = Math.Max(30, (r.To - r.From) * 0.15);
            NotableRows.Children.Add(Note(HistoryText.Clock(r.From, fine), r.Why, () => Look(r.From - room, r.To + room)));
        }
        EveryButton.Visibility = rough.Length > 3 ? Visibility.Visible : Visibility.Collapsed;
        EveryButton.Content = every ? T("Show the worst 3") : F($"Show all {rough.Length}");
        var changes = s.About.Changes.Where(c => inside(c.At)).OrderBy(c => c.At).ToArray();
        if (changes.Length > 0)
            NotableRows.Children.Add(Note(HistoryText.Clock(changes[0].At, fine),
                changes.Length == 1 ? changes[0].Text : changes.Length == 2 ? F($"Codec changed twice. {changes[1].Text}")
                    : N(changes.Length, $"Codec changed once. {changes[^1].Text}", $"Codec changed {changes.Length} times. {changes[^1].Text}"),
                () => Look(changes[0].At - 60, changes[^1].At + 60)));
        Notable.Visibility = NotableRows.Children.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
    }
    static Button Note(string time, string what, Action? go)
    {
        var ink = (Brush)Application.Current.Resources["TextFillColorSecondaryBrush"];
        var line = new Grid { ColumnSpacing = 10 };
        foreach (var w in new[] { new GridLength(104), new(1, GridUnitType.Star), GridLength.Auto }) line.ColumnDefinitions.Add(new ColumnDefinition { Width = w });
        line.Children.Add(new TextBlock { Text = time, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
        var text = new TextBlock { Text = what, Foreground = ink, TextWrapping = TextWrapping.Wrap };
        Grid.SetColumn(text, 1);
        line.Children.Add(text);
        var arrow = new FontIcon { Glyph = "\uE76C", FontSize = 10, Foreground = ink };
        Grid.SetColumn(arrow, 2);
        line.Children.Add(arrow);
        var row = new Button
        {
            Content = line, MinHeight = 34, Padding = new Thickness(0, 6, 0, 6), CornerRadius = new CornerRadius(0),
            HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent), BorderThickness = new Thickness(0, 1, 0, 0),
            BorderBrush = (Brush)Application.Current.Resources["DividerStrokeColorDefaultBrush"],
        };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(row, $"{time}, {what}");
        if (go is not null) row.Click += (_, _) => go();
        return row;
    }

    PastColumns shown = PastColumns.None;
    async Task LoadAsync()
    {
        if (open is not { } s || Lanes.ActualWidth == 0) return;
        var mine = ++look;
        var (from, to) = Shown;
        // Move at once with what is there; the finer columns follow.
        void draw() { Ribbon.Show(s, shown, from, to); Lanes.Show(s, shown, from, to); }
        draw();
        var next = await ColumnsAsync(from, to, Lanes.Columns);
        // Mid-drag, only the last view matters.
        if (mine != look || open?.Id != s.Id || next is null) return;
        shown = next;
        draw();
        var verdict = await Ask("history_verdict", ("id", s.Id), ("from", from), ("to", to));
        var sum = await ColumnsAsync(from, to, 1);
        if (mine != look || open?.Id != s.Id) return;
        said = verdict?.Deserialize<PastVerdict>(Json);
        ShowVerdict();
        ShowRanOn(sum);
    }
    /// Hardware and codec, both sides.
    void ShowRanOn(PastColumns? sum)
    {
        var about = open!.About;
        RanOn.Visibility = about.Viewer.Length + about.Host.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        Sides.Children.Clear();
        // Average use, of what is known.
        string[][] load(float[]? cpu, float[]? gpu, float[]? app)
        {
            var all = new List<string[]>();
            if (cpu is [>= 0]) all.Add([T("Processor use"), F($"{cpu[0]:0}% on average")]);
            if (gpu is [>= 0]) all.Add([T("Graphics use"), F($"{gpu[0]:0}% on average")]);
            if (app is [>= 0]) all.Add(["Laminar", F($"{app[0]:0}% of one core")]);
            return [.. all];
        }
        var (theirs, ours) = sum is { Seconds: [> 0] } ? (load(sum.HostCpu, sum.HostGpu, sum.HostApp), load(sum.Cpu, sum.Gpu, sum.App)) : ([], []);
        foreach (var (column, name, facts) in new[] { (0, F($"{title}, sending"), (string[][])[.. about.Host, .. theirs]), (1, T("This PC, showing"), [.. about.Viewer, .. ours]) })
        {
            var side = new StackPanel { Spacing = 4 };
            side.Children.Add(new TextBlock { Text = name });
            var note = (Style)Application.Current.Resources["CardNote"];
            if (facts.Length == 0) side.Children.Add(new TextBlock { Text = T("Not in this log"), Style = note });
            foreach (var fact in facts)
            {
                var row = new Grid { ColumnSpacing = 14 };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(92) });
                row.ColumnDefinitions.Add(new ColumnDefinition());
                row.Children.Add(new TextBlock { Text = fact[0], Style = note });
                var value = new TextBlock { Text = fact[1], FontSize = 12, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
                Grid.SetColumn(value, 1);
                row.Children.Add(value);
                side.Children.Add(row);
            }
            Grid.SetColumn(side, column);
            Sides.Children.Add(side);
        }
    }

    ContentDialog Dialog(string heading, UIElement content, string? primary) => new()
    {
        XamlRoot = XamlRoot, Style = (Style)Application.Current.Resources["DefaultContentDialogStyle"],
        Title = heading, Content = content, PrimaryButtonText = primary ?? "", CloseButtonText = primary is null ? T("OK") : T("Cancel"),
        DefaultButton = primary is null ? ContentDialogButton.Close : ContentDialogButton.Primary,
    };
    /// For screenshots without input: open the longest session, or its worst part.
    internal async Task ShowForScreenshotAsync(bool part)
    {
        while (sessions.Length == 0) await Task.Delay(100);
        Open(sessions.MaxBy(s => s.Length)!);
        if (part && open!.Verdict.Rough.FirstOrDefault(r => r.Rank == 0) is { } r) Look(r.From - 60, r.To + 60);
        await Task.Delay(1500);
        Lanes.Point(part ? 0.9 : 0.52);
    }
}
