using System.Runtime.InteropServices.WindowsRuntime;
using System.Text.Json;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.Graphics;
using static Laminar.Say;

namespace Laminar;

public sealed partial class MainWindow : Window
{
    sealed record Computer(string Address, string Name);

    enum State { Checking, Ready, Unreachable, Connecting, Waking, Streaming }

    readonly Store store = Store.Load();
    readonly Viewer bridge = Viewer.Bridge();
    readonly DispatcherTimer probeTimer = new() { Interval = TimeSpan.FromSeconds(5) };
    readonly Dictionary<string, (int Up, long Ms)> probes = [];
    readonly Dictionary<string, NavigationViewItem> items = [];
    List<Computer> computers = [];
    string? selected;
    // One stream process per computer; several can run at once.
    sealed class Live(Viewer viewer) { public Viewer Viewer = viewer; public State State = State.Connecting; }
    readonly Dictionary<string, Live> sessions = [];
    readonly List<Live> order = [];
    bool closed;
    bool loading;
    readonly Share share;
    readonly NavigationViewItem thisPc = new() { Tag = ThisPc, Height = 56 };
    const string ThisPc = "this-pc";

    public MainWindow()
    {
        InitializeComponent();
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(TitleBar);
        AppWindow.SetIcon(System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "Laminar.ico")); // English
        AppWindow.TitleBar.PreferredHeightOption = TitleBarHeightOption.Tall;
        // Windows places a new window without looking at its size. On a small screen its end, with Settings, was under the taskbar.
        var free = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Nearest).WorkArea;
        int Fit(int size, int room) => Math.Min((int)(size * Dpi()), room);
        if (AppWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.PreferredMinimumWidth = Fit(720, free.Width);
            presenter.PreferredMinimumHeight = Fit(480, free.Height);
        }
        int width = Fit(1000, free.Width), height = Fit(660, free.Height);
        AppWindow.MoveAndResize(new RectInt32(
            Math.Clamp(AppWindow.Position.X, free.X, free.X + free.Width - width),
            Math.Clamp(AppWindow.Position.Y, free.Y, free.Y + free.Height - height), width, height));

        loading = true;
        FrameRateBox.SelectedIndex = store.Preferences.FrameRate switch { 60 => 1, 120 => 2, _ => 0 };
        loading = false;

        // --share-fixture=FILE shows the This PC page from a saved status
        // (screenshots); otherwise it follows the engine, if one is running.
        var fixture = Environment.GetCommandLineArgs().FirstOrDefault(a => a.StartsWith("--share-fixture="))?[16..];
        // A closed bar would still leave a gap.
        ShareError.RegisterPropertyChangedCallback(InfoBar.IsOpenProperty, (_, _) => ShareError.Visibility = Shown(ShareError.IsOpen));
        share = new Share(fixture is null ? null : Preview(fixture), installed: fixture is not null && Environment.GetCommandLineArgs().Contains("--screen=share-trying"));
        if (fixture is not null && Argument("screen") == "share-more") share.Settings.Page = true;
        // This PC at the bottom, above Settings, under a line.
        Nav.FooterMenuItems.Add(new NavigationViewItemSeparator());
        Nav.FooterMenuItems.Add(thisPc);
        // Windows names it in its own language, which need not be the app's.
        Nav.Loaded += (_, _) => { if (Nav.SettingsItem is NavigationViewItem item) item.Content = T("Settings"); };
        share.Changed += () => { RefreshThisPc(); ShowEmpty(); if (Nav.SelectedItem == thisPc) ShowShare(); };
        if (fixture is null) share.Watch();
        Closed += (_, _) => share.Dispose();
        HistoryPane.Left += () => Show();
        bridge.Line += OnBridge;
        bridge.Send(new { op = "list" });
        probeTimer.Tick += (_, _) => Probe();
        // Back from Windows Settings, or with a microphone plugged in: the rows say so.
        Activated += (_, e) =>
        {
            if (e.WindowActivationState != WindowActivationState.Deactivated && selected is not null)
                bridge.Send(new { op = "choices", address = selected });
        };
        probeTimer.Start();
        // Keep passing focus between open streams after the list closes.
        AppWindow.Closing += (_, e) =>
        {
            if (sessions.Count == 0 || Argument("shot") is not null) return;
            e.Cancel = closed = true;
            probeTimer.Stop();
            AppWindow.Hide();
        };
        Closed += (_, _) => { probeTimer.Stop(); bridge.Dispose(); Updates.Stop(); };
        Updates.Changed += () => { ShowVersion(); if (Updates.Waiting is not null) Nav.SelectedItem = Nav.SettingsItem; };
        if (Argument("shot") is null) Updates.Start(Busy, Close);
        ShowVersion();

        var add = new KeyboardAccelerator { Key = Windows.System.VirtualKey.N, Modifiers = Windows.System.VirtualKeyModifiers.Control };
        add.Invoked += (sender, args) => { args.Handled = true; _ = AddAsync(); };
        Nav.KeyboardAccelerators.Add(add);
        // Its tip would come up over whatever part of the window the pointer is on.
        Nav.KeyboardAcceleratorPlacementMode = KeyboardAcceleratorPlacementMode.Hidden;
    }

    double Dpi() => Native.GetDpiForWindow(WinRT.Interop.WindowNative.GetWindowHandle(this)) / 96.0;

    internal static string? Argument(string name) =>
        Environment.GetCommandLineArgs().FirstOrDefault(a => a.StartsWith($"--{name}="))?[(name.Length + 3)..];
    /// --shot=FILE draws --screen into a picture and closes. The window stays off
    /// every display and never takes the focus. --theme=light|dark, --size=WxH.
    internal bool Unseen()
    {
        if (Argument("shot") is not { } file) return false;
        if (Argument("size")?.Split('x') is [var w, var h]) AppWindow.Resize(new SizeInt32((int)(int.Parse(w) * Dpi()), (int)(int.Parse(h) * Dpi())));
        AppWindow.IsShownInSwitchers = false;
        AppWindow.Move(new PointInt32(-20000, -20000));
        AppWindow.Show(false);
        _ = ShootAsync(file);
        return true;
    }
    async Task ShootAsync(string file)
    {
        // The window's own ground isn't part of the picture.
        if (Content is Grid page) page.Background = (Brush)Application.Current.Resources["SolidBackgroundFillColorBaseBrush"];
        await Task.Delay(5000);
        var shot = new Microsoft.UI.Xaml.Media.Imaging.RenderTargetBitmap();
        // An open dialog isn't part of the window's content: it is the picture then.
        var over = VisualTreeHelper.GetOpenPopupsForXamlRoot(Content.XamlRoot).Select(p => p.Child).OfType<Control>().FirstOrDefault(c => c is ContentDialog or MenuFlyoutPresenter);
        await shot.RenderAsync(over ?? Content);
        var pixels = (await shot.GetPixelsAsync()).ToArray();
        using var stream = File.Create(file).AsRandomAccessStream();
        var png = await Windows.Graphics.Imaging.BitmapEncoder.CreateAsync(Windows.Graphics.Imaging.BitmapEncoder.PngEncoderId, stream);
        png.SetPixelData(Windows.Graphics.Imaging.BitmapPixelFormat.Bgra8, Windows.Graphics.Imaging.BitmapAlphaMode.Premultiplied,
            (uint)shot.PixelWidth, (uint)shot.PixelHeight, 96, 96, pixels);
        await png.FlushAsync();
        Close();
    }

    // For screenshots without input: --screen=NAME, as in ShowScreen and Preview.
    bool shown;
    void ShowForScreenshot()
    {
        if (shown) return;
        shown = true;
        // After the first layout, when dialogs have a XamlRoot.
        var timer = DispatcherQueue.CreateTimer();
        timer.Interval = TimeSpan.FromSeconds(1);
        timer.IsRepeating = false;
        timer.Tick += (_, _) => ShowScreen();
        timer.Start();
    }

    internal void Reopen(string? command)
    {
        closed = false;
        probeTimer.Start();
        bridge.Send(new { op = "list" });
        AppWindow.Show();
        if (AppWindow.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized } p) p.Restore();
        Activate();
        var args = command?.Split(' ').Select(s => s.Trim('"')).ToArray() ?? [];
        OpenComputers(args);
    }

    void OpenComputers(string[] args)
    {
        // --computer=ADDRESS: that one instead of the first.
        if (args.FirstOrDefault(a => a.StartsWith("--computer="))?[11..] is { } other && items.TryGetValue(other, out var there)) { selected = other; Nav.SelectedItem = there; }
        // --connect=ADDRESS[,ADDRESS] opens each computer's stream at launch.
        var connect = args.FirstOrDefault(a => a.StartsWith("--connect="))?[10..];
        foreach (var one in connect?.Split(',') ?? [])
            if (items.TryGetValue(one, out var row))
            {
                selected = one;
                Nav.SelectedItem = row;
                Connect(one);
            }
    }

    void ShowScreen()
    {
        var screen = Argument("screen");
        OpenComputers(Environment.GetCommandLineArgs());
        switch (screen)
        {
            case "settings": Nav.SelectedItem = Nav.SettingsItem; break;
            case "add": _ = AddAsync(); break;
            case "pair": _ = PairAsync("workshop.local:49761"); break;
            case "code": _ = ShowCodeAsync(Argument("at") ?? "127.0.0.1:1"); break; // the code stays up while something at --at listens and says nothing
            case "connect" when selected is not null: Connect(selected); break;
            case "rename" when selected is not null: _ = RenameAsync(selected); break;
            case "forget" when selected is not null: _ = ForgetAsync(selected); break;
            case "menu" when selected is not null: RowMenu(selected).ShowAt(items[selected]); break;
            case "forgotten" when selected is not null: Fail(selected, Forgotten, null); break;
            case "failed" when selected is not null: Fail(selected, "Can’t reach workshop. Make sure the computer is awake, Laminar is sharing on this network, and the address is right. If it shares only over Tailscale, use its Tailscale address and turn on Tailscale here.", null); break; // English
            case "connecting" or "waking" or "streaming" when selected is not null:
                sessions[selected] = new Live(null!) { State = screen == "waking" ? State.Waking : screen == "streaming" ? State.Streaming : State.Connecting };
                Refresh(selected);
                Show();
                break;
            case "share-refused": Nav.SelectedItem = thisPc; share.Refuse(Refused); break;
            case "share-permission": Nav.SelectedItem = thisPc; _ = AskAtThisPC(); break;
            case "share-more": reachMore = true; Nav.SelectedItem = thisPc; break;
            case { } s when s.StartsWith("share-"): Nav.SelectedItem = thisPc; break;
            case "sessions" when selected is not null: ShowSessions(); break;
            case "session" or "part" when selected is not null:
                ShowSessions();
                _ = HistoryPane.ShowForScreenshotAsync(screen == "part");
                break;
        }
    }

    // ---- Saved computers and their state

    void OnBridge(JsonElement m)
    {
        switch (m.GetProperty("op").GetString())
        {
            case { } op when op.StartsWith("history"):
                HistoryPane.OnBridge(m);
                break;
            case "list":
                computers = [.. m.GetProperty("computers").EnumerateArray()
                    .Select(c => new Computer(c.GetProperty("address").GetString()!, c.GetProperty("name").GetString()!))];
                if (Environment.GetCommandLineArgs().Contains("--screen=empty")) computers = [];
                foreach (var c in computers)
                    if (store.For(c.Address).Old() is { } old)
                    {
                        bridge.Send(new { op = "adopt", address = c.Address, options = old });
                        store.Change(s => s.For(c.Address).Old());
                    }
                Rebuild();
                Probe();
                ShowForScreenshot();
                break;
            case "find":
                found?.TrySetResult(m.GetProperty("found").GetString()!);
                break;
            case "join":
                joined?.Invoke(m);
                break;
            case "choices":
                choices[m.GetProperty("address").GetString()!] = m;
                if (m.GetProperty("address").GetString() == selected) ShowChoices();
                break;
            case "probe":
                var address = m.GetProperty("address").GetString()!;
                probes[address] = (m.GetProperty("up").GetInt32(), m.GetProperty("ms").GetInt64());
                // No computer of a picture is there; the first one says it is.
                if (Argument("shot") is not null) probes[address] = address == computers[0].Address ? (1, 9) : (0, 0);
                Refresh(address);
                break;
        }
    }

    void Probe()
    {
        foreach (var c in computers)
            if (!sessions.ContainsKey(c.Address)) bridge.Send(new { op = "probe", address = c.Address });
    }

    /// A computer's name, also of one that isn't in the list yet: what was typed, without the port.
    string NameAt(string address) => computers.FirstOrDefault(c => c.Address == address) is { } known ? NameOf(known)
        : address.Count(ch => ch == ':') == 1 ? address.Split(':')[0] : address;

    string NameOf(Computer c)
    {
        var nickname = store.For(c.Address).Nickname;
        return nickname.Length > 0 ? nickname : c.Name.Length > 0 ? c.Name : c.Address;
    }

    State StateOf(string address)
    {
        if (sessions.TryGetValue(address, out var live)) return live.State;
        if (!probes.TryGetValue(address, out var p)) return State.Checking;
        return p.Up == 1 ? State.Ready : State.Unreachable;
    }

    string StatusOf(string address) => StateOf(address) switch
    {
        State.Ready => probes.TryGetValue(address, out var p) ? F($"Ready · {p.Ms} ms") : T("Ready"),
        State.Unreachable => T("Unreachable"),
        State.Connecting => T("Connecting…"),
        State.Waking => T("Waking up… This may take a minute."),
        State.Streaming => T("Connected"),
        _ => T("Checking…"),
    };

    void Rebuild()
    {
        // Keep the header, rebuild the rows.
        Nav.MenuItems.Clear();
        items.Clear();
        RefreshThisPc();
        Nav.MenuItems.Add(new NavigationViewItemHeader { Content = T("Computers") });
        foreach (var c in computers)
        {
            var item = new NavigationViewItem { Tag = c.Address, Height = 56 };
            item.DoubleTapped += (_, _) => Connect(c.Address);
            items[c.Address] = item;
            Nav.MenuItems.Add(item);
            Refresh(c.Address);
        }
        Nav.MenuItems.Add(AddItem);
        if (selected is null || computers.All(c => c.Address != selected))
            selected = computers.FirstOrDefault()?.Address;
        if (Nav.SelectedItem is not null && Nav.SelectedItem == Nav.SettingsItem) return;
        if (selected is not null) Nav.SelectedItem = items[selected];
        Show();
    }

    // A row: a computer with a status dot, its name and its state.
    void Refresh(string address)
    {
        var c = computers.FirstOrDefault(x => x.Address == address);
        if (c is null || !items.TryGetValue(address, out var item)) return;
        var state = StateOf(address);
        var dot = new Ellipse
        {
            Width = 8, Height = 8,
            HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Bottom,
            Fill = Dot(state),
        };
        var icon = new Grid { Width = 24, Height = 22, VerticalAlignment = VerticalAlignment.Center };
        icon.Children.Add(new FontIcon
        {
            Glyph = "\uE977", FontSize = 20,
            Opacity = state == State.Unreachable ? 0.5 : 1,
        });
        icon.Children.Add(dot);
        var text = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        text.Children.Add(new TextBlock { Text = NameOf(c), TextTrimming = TextTrimming.CharacterEllipsis });
        text.Children.Add(new TextBlock
        {
            Text = StatusOf(address),
            Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"],
            Foreground = (Brush)Application.Current.Resources["TextFillColorSecondaryBrush"],
        });
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        row.Children.Add(icon);
        row.Children.Add(text);
        item.Content = row;
        ToolTipService.SetToolTip(item, $"{NameOf(c)}\n{c.Address}");
        item.ContextFlyout = RowMenu(c.Address);
        if (address == selected) ShowDetail();
    }

    MenuFlyout RowMenu(string address)
    {
        var menu = new MenuFlyout();
        var connect = new MenuFlyoutItem { Text = T("Connect"), Icon = new FontIcon { Glyph = "\uE768" } };
        connect.Click += (_, _) => Connect(address);
        var rename = new MenuFlyoutItem { Text = T("Rename…"), Icon = new FontIcon { Glyph = "\uE8AC" } };
        rename.Click += (_, _) => _ = RenameAsync(address);
        var forget = new MenuFlyoutItem { Text = T("Remove…"), Icon = new FontIcon { Glyph = "\uE74D" } };
        forget.Click += (_, _) => _ = ForgetAsync(address);
        menu.Items.Add(connect);
        menu.Items.Add(rename);
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(forget);
        return menu;
    }

    // ---- Pages

    void OnSelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (args.IsSettingsSelected) { selected = null; ShowVersion(); Show(settings: true); return; }
        if (args.SelectedItem == thisPc) { selected = null; Show(sharing: true); return; }
        if (args.SelectedItem is NavigationViewItem { Tag: string address })
        {
            selected = address;
            ErrorBar.IsOpen = false;
            Show();
        }
    }

    void Show(bool settings = false, bool sharing = false)
    {
        SettingsPage.Visibility = settings ? Visibility.Visible : Visibility.Collapsed;
        SharePage.Visibility = sharing ? Visibility.Visible : Visibility.Collapsed;
        if (sharing) ShowShare();
        settings |= sharing;
        EmptyPage.Visibility = Shown(!settings && computers.Count == 0);
        ShowEmpty();
        DetailPage.Visibility = !settings && selected is not null ? Visibility.Visible : Visibility.Collapsed;
        HistoryPane.Visibility = Visibility.Collapsed;
        HistoryPane.Hide();
        if (!settings && selected is not null) ShowDetail();
    }

    /// Without a computer: both ways to begin, until this PC is shared.
    void ShowEmpty()
    {
        EmptyTitle.Text = share.On ? T("No computers yet") : T("What would you like to do?");
        EmptyNote.Visibility = EmptyAdd.Visibility = Shown(share.On);
        EmptyChoices.Visibility = Shown(!share.On);
    }

    void OnShareThisClick(object sender, RoutedEventArgs e) => Nav.SelectedItem = thisPc;

    void OnSessions(object sender, RoutedEventArgs e) => ShowSessions();
    void ShowSessions()
    {
        if (computers.FirstOrDefault(x => x.Address == selected) is not { } c) return;
        DetailPage.Visibility = Visibility.Collapsed;
        HistoryPane.Visibility = Visibility.Visible;
        HistoryPane.Show(bridge, c.Address, NameOf(c));
    }

    void ShowDetail()
    {
        var c = computers.FirstOrDefault(x => x.Address == selected);
        if (c is null) return;
        var o = store.For(c.Address);
        var state = StateOf(c.Address);
        NameText.Text = NameOf(c);
        StatusText.Text = StatusOf(c.Address);
        MarkDot.Fill = Dot(state);
        LastText.Text = state == State.Streaming ? T("Running now")
            : o.LastConnected is { } when ? Ago(when, lastConnected: true) : "";
        LastText.Visibility = Shown(LastText.Text.Length > 0);
        ConnectText.Text = state switch
        {
            State.Connecting => T("Connecting…"),
            State.Waking => T("Stop"),
            State.Streaming => T("Show session"),
            _ => T("Connect"),
        };
        ConnectRing.IsActive = state is State.Connecting or State.Waking;
        ConnectRing.Visibility = ConnectRing.IsActive ? Visibility.Visible : Visibility.Collapsed;
        ConnectButton.IsEnabled = state != State.Connecting;

        ShowChoices();

        // What it can start in and show: as last heard, again once it answers, and
        // after a session, which can change them in More.
        var ask = (c.Address, state);
        if (asked != ask) bridge.Send(new { op = "choices", address = c.Address, title = NameOf(c), ask = state == State.Ready });
        asked = ask;
    }
    (string, State)? asked;

    // ---- What to connect with: the viewer keeps it, the same choices as in More

    readonly Dictionary<string, JsonElement> choices = [];
    /// What is shown, so that the rows aren't filled again at every probe.
    JsonElement? filled;
    /// The rows' names and small lines: only when these change are the rows built anew.
    string built = "";
    readonly Dictionary<string, Control> ends = [];

    /// The rows, their order and their words come from the viewer (`rows` in shell.rs),
    /// which draws the same ones on Linux and the Deck.
    void ShowChoices()
    {
        if (computers.FirstOrDefault(c => c.Address == selected) is not { } c) return;
        var known = choices.TryGetValue(c.Address, out var now);
        var reach = Argument("locked") switch
        {
            "mac" or "mac-off" => 3,
            "mac-on" => 4,
            "mac-changed" => 5,
            "mac-code" => 2,
            string value when int.TryParse(value, out var shown) => shown,
            _ => known ? now.GetProperty("locked").GetInt32() : 0,
        };
        var mac = IsMac(c.Address);
        var name = NameOf(c);
        var login = known && now.TryGetProperty("login", out var valueLogin) ? valueLogin.GetInt32() : 0;
        PcLoginCard.Visibility = Shown(!mac && login > 0);
        PcLoginValue.Text = login == 5 ? T("Changed") : login == 4 ? T("On") : T("Off");
        PcLoginNote.Visibility = Shown(login != 4);
        PcLoginNote.Text = login == 5
            ? F($"{name} looks like a different PC. Remove it here and pair again to sign in remotely.")
            : F($"Turn on “Sign in remotely” in Laminar on {name}.");
        LockedTitle.Text = ReachTitle(name, mac);
        LockedCard.Visibility = Shown(reach > 0);
        LockedSetUp.Visibility = Shown(!mac && reach == 1);
        LockedOn.Visibility = Shown(reach == 2);
        LockedAgain.Visibility = Shown(!mac && !(known && now.TryGetProperty("switch", out var hasSwitch) && hasSwitch.GetBoolean()));
        LockedValue.Visibility = Shown(mac && reach != 2 || !mac && reach >= 3);
        LockedValue.Text = !mac && reach == 5 ? T("Changed") : reach == 4 ? T("On") : T("Off");
        LockedNote.Visibility = Shown(mac && reach is 1 or 3 or 5);
        LockedNote.Text = reach == 5
            ? F($"{name} looks like a different Mac. Remove it here and pair again to sign in remotely.")
            : F($"Turn on “Sign in remotely” in Laminar on {name}.");
        // An open menu keeps the list it was opened with.
        if (ends.Values.OfType<ComboBox>().Any(b => b.IsDropDownOpen)) return;
        JsonElement[] rows = known ? [.. now.GetProperty("rows").EnumerateArray()] : [];
        string Text(JsonElement row, string key) => row.GetProperty(key).GetString()!.Replace("{name}", NameOf(c));
        var words = string.Join("\n", rows.Select(r => $"{Text(r, "what")} {Text(r, "title")} {Text(r, "note")}"));
        loading = true;
        if (words != built)
        {
            (built, filled) = (words, null);
            ends.Clear();
            ChoiceRows.Children.Clear();
            foreach (var r in rows)
            {
                var what = Text(r, "what");
                var end = ends[what] = r.TryGetProperty("on", out _) ? ChoiceSwitch(what) : ChoiceBox(what);
                Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(end, Text(r, "title"));
                var card = Row(Glyph(what), Text(r, "title"), Text(r, "note"), end, false);
                card.Style = (Style)Application.Current.Resources["Card"]; // English
                ChoiceRows.Children.Add(card);
            }
        }
        foreach (var end in ends.Values) end.IsEnabled = !sessions.ContainsKey(c.Address);
        if (rows.Length > 0 && filled?.GetRawText() != now.GetRawText())
        {
            filled = now;
            foreach (var r in rows)
                if (ends[Text(r, "what")] is ToggleSwitch turn) turn.IsOn = r.GetProperty("on").GetBoolean();
                else if (ends[Text(r, "what")] is ComboBox box)
                {
                    box.ItemsSource = r.GetProperty("all").EnumerateArray().Select(o => o[0].GetString()!).ToList();
                    box.SelectedIndex = r.GetProperty("now").GetInt32();
                }
        }
        loading = false;
    }
    static string Glyph(string what) => what switch
    {
        "mute" => "\uE74F",
        "microphone" => "\uE720",
        "screen" => "\uE7F4",
        "start" => "\uE7FC",
        "resolution" => "\uE9A6",
        "bandwidth" => "\uE909",
        _ => "\uE713",
    };

    // ---- A Mac’s login window or a Windows PC’s locked screens

    bool IsMac(string address) => Argument("locked") is "mac" or "mac-off" or "mac-on" or "mac-changed" or "mac-code" ||
        (choices.TryGetValue(address, out var now) && now.TryGetProperty("mac", out var mac) && mac.GetBoolean());

    static string ReachTitle(string name, bool mac) =>
        mac ? T("Sign in remotely") : T("Permission prompts");

    /// Hears the digits and the end while this PC is being let in.
    Action<JsonElement>? joined;

    void OnLockedOff(object sender, RoutedEventArgs e) => bridge.Send(new { op = "unjoin", address = selected });

    async void OnLockedSetUp(object sender, RoutedEventArgs e)
    {
        if (computers.FirstOrDefault(x => x.Address == selected) is not { } c) return;
        if (IsMac(c.Address)) return;
        var name = NameOf(c);
        var code = new TextBlock
        {
            FontSize = 48,
            CharacterSpacing = 300,
            FontFamily = new FontFamily("Cascadia Mono, Consolas"),
            Margin = new Thickness(0, 4, 0, 4),
        };
        var note = new TextBlock { TextWrapping = TextWrapping.Wrap, Style = (Style)Application.Current.Resources["CardNote"] };
        var panel = new StackPanel { Spacing = 8, MinWidth = 360 };
        panel.Children.Add(code);
        panel.Children.Add(note);
        var dialog = Dialog("", panel, "");
        void ask()
        {
            dialog.PrimaryButtonText = "";
            dialog.CloseButtonText = T("Cancel");
            dialog.Title = ReachTitle(name, false);
            code.Visibility = Visibility.Collapsed;
            note.Text = T("Windows Hello will ask to confirm it’s you.");
            bridge.MayComeForward();
            bridge.Send(new { op = "join", address = c.Address });
        }
        joined = m =>
        {
            if (m.GetProperty("address").GetString() != c.Address) return;
            if (m.TryGetProperty("code", out var digits))
            {
                dialog.Title = F($"Type this code on {name}");
                code.Text = digits.GetString()!;
                Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(code, F($"Code {string.Join(' ', code.Text.ToCharArray())}"));
                code.Visibility = Visibility.Visible;
                note.Text = F($"At {name} itself, open Laminar, click Allow a device, and type this code.");
                bridge.MayComeForward();
                return;
            }
            code.Visibility = Visibility.Collapsed;
            var end = m.GetProperty("end").GetString();
            if (end == "stopped") return;
            (dialog.Title, note.Text) = end switch
            {
                "joined" => (F($"{name} is ready"), F($"You can now unlock {name}, sign in, and answer permission prompts from this PC.")),
                "wrong" => (T("That code didn’t match"), F($"Get a new code and type it in Laminar on {name}.")),
                "unreachable" => (F($"Can’t reach {name}"), T("It may be off or on another network.")),
                "slow" => (T("That didn’t work"), T("That took too long. Try again with a new code.")),
                "disagreed" => (T("That didn’t work"), T("Windows Hello needs to confirm it’s you with your face, fingerprint, or PIN.")),
                _ => (T("That didn’t work"), T("Try again with a new code.")),
            };
            dialog.PrimaryButtonText = end == "joined" ? "" : T("New code");
            dialog.CloseButtonText = end == "joined" ? T("Done") : T("Cancel");
        };
        dialog.PrimaryButtonClick += (_, args) => { args.Cancel = true; ask(); };
        dialog.Opened += (_, _) => ask();
        await dialog.ShowAsync();
        joined = null;
        bridge.Send(new { op = "join-stop" });
    }

    bool loginBusy;
    string loginState = "";
    static string LoginNote => T("Paired devices can approve administrator permission prompts, see account names, and restart this PC. Accounts with a password still need it.");
    static string LoginOffer => T("Unlock this PC and sign in from your paired devices. They can approve administrator permission prompts, see account names, and restart this PC. Accounts with a password still need it.");

    void ShowLogin(ShareStatus? st)
    {
        var on = LetIn.Login;
        var possible = st?.LoginPossible == true;
        var first = !on && possible && !store.Preferences.AskedAboutLogin;
        var note = st is null ? T("Sharing is off, but paired devices can still reach this PC’s sign-in screen.")
            : !possible ? T("Other devices can only watch. Let them control this PC first.") : first ? LoginOffer : LoginNote;
        if (on && possible && st?.Login.Pending is { Count: > 0 } devices)
        {
            var names = string.Join(", ", devices);
            note += "\n" + (devices.Count == 1 ? F($"Connect once from {names} so it can sign in remotely.")
                : F($"Connect once from each of these so they can sign in remotely: {names}."));
        }
        LoginCard.Visibility = Shown(st is not null && LetIn.Here);
        LoginOffCard.Visibility = Shown(st is null && on);
        var state = $"{on} {first} {loginBusy} {possible} {st is null} {note}";
        if (loginState == state) return;
        loginState = state;
        var list = st is null ? LoginOffList : LoginList;
        list.Children.Clear();
        if (first)
        {
            var later = new Button { Content = T("Not now") };
            later.Click += (_, _) => { store.Change(s => s.Preferences.AskedAboutLogin = true); ShowLogin(share.Shown); };
            var turn = new Button { Content = T("Turn on…") };
            turn.Click += async (_, _) => await ChangeLogin(true);
            var actions = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right,
                Spacing = 8, Margin = new Thickness(16, 0, 16, 12) };
            turn.IsEnabled = later.IsEnabled = !loginBusy;
            actions.Children.Add(later);
            actions.Children.Add(turn);
            list.Children.Add(Row("\uE72E", T("Sign in remotely?"), note, null, false));
            list.Children.Add(actions);
        }
        else
        {
            var turn = new ToggleSwitch { IsOn = on, IsEnabled = !loginBusy && (on || possible),
                Style = (Style)Application.Current.Resources["RowSwitch"] };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(turn, T("Sign in remotely"));
            turn.Toggled += async (_, _) => await ChangeLogin(turn.IsOn);
            list.Children.Add(Row("\uE72E", T("Sign in remotely"), note, turn, false));
        }
    }

    async Task ChangeLogin(bool on)
    {
        if (loginBusy) return;
        loginBusy = true;
        ShowLogin(share.Shown);
        try
        {
            if (!await AskAtThisPC()) return;
            store.Change(s => s.Preferences.AskedAboutLogin = true);
            int code;
            using (Busy(Asking)) code = await LetIn.Switch(on);
            if (code == 1 || code == 0 && LetIn.Login != on)
                share.Refuse(on ? T("Couldn’t turn on remote sign-in. Try again.") : T("Couldn’t turn off remote sign-in. Try again."));
        }
        finally { loginBusy = false; ShowLogin(share.Shown); ShowLetIn(); }
    }

    /// Who may use this PC's own locked screens. An administrator changes it.
    string letIn = "";
    int letInAgain;
    async void ShowLetIn()
    {
        var devices = LetIn.Here ? LetIn.Devices() : [];
        var on = share.Shown is not null;
        // With sharing off the service still answers those who are let in.
        var list = on ? LetInList : LetInOffList;
        // Only when they change: this is called often, and a button may be waiting.
        var now = (devices is null ? "?" : string.Join("\n", devices.Select(d => $"{d.Id} {d.Name}"))) + letInAgain + on + LetIn.Login;
        if (!LetIn.Here || now == letIn) return;
        letIn = now;
        LetInPart.Visibility = Shown(on && devices is not { Count: 0 });
        LetInOffPart.Visibility = Shown(!on && devices is not { Count: 0 });
        list.Children.Clear();
        if (devices is null)
        {
            var all = new Button { Content = T("Remove all") };
            all.Click += async (_, _) => await RunLetIn("clear", all);
            list.Children.Add(Row("\uE7BA", T("Can’t read the list of allowed devices"), "", all, false));
        }
        foreach (var d in devices ?? [])
        {
            var remove = new Button { Content = T("Remove"), Margin = new Thickness(0, 0, -11, 0), Style = (Style)Application.Current.Resources["SubtleButtonStyle"] };
            remove.Click += async (_, _) =>
            {
                await RunLetIn($"off {d.Id}", remove);
            };
            list.Children.Add(Row("\uE8EA", d.Name, "", remove, false));
        }
        Lines(list);
        // Last, since this starts a program: who is let in never waits for it.
        if (!await LetIn.Old() || now != letIn) return;
        var renew = new Button { Content = T("Update") };
        renew.Click += async (_, _) => await RunLetIn("setup", renew);
        if (on) LetInPart.Visibility = Visibility.Visible;
        else LetInOffPart.Visibility = Visibility.Visible;
        list.Children.Insert(0, Row("\uE895", T("An update is ready"), "", renew, false));
        Lines(list);
    }
    async Task<bool> AskAtThisPC()
    {
        if (share.Status?.Viewer is not { } viewer || LetIn.Devices() is not { Count: 0 }) return true;
        var text = new TextBlock
        {
            Text = F($"{viewer} can’t answer the permission prompt, and it may not appear on this PC’s screen while {viewer} is connected. Continue only if someone is at this PC to click Yes."),
            TextWrapping = TextWrapping.Wrap,
        };
        var dialog = Dialog(T("Windows will ask for permission"), text, T("Disconnect and continue"));
        dialog.DefaultButton = ContentDialogButton.Close;
        if (await dialog.ShowAsync() != ContentDialogResult.Primary) return false;
        if (share.Status is { Viewer: null }) return true;
        if (share.Status?.Viewer != viewer) return false;

        share.Send(new { cmd = "disconnect" });
        var until = Environment.TickCount64 + 5000;
        while (share.Status is not { Viewer: null })
        {
            var left = until - Environment.TickCount64;
            if (left <= 0) return false;
            await Task.Delay((int)Math.Min(100, left));
        }
        return true;
    }
    async Task RunLetIn(string words, Button? button = null)
    {
        if (!await AskAtThisPC()) return;
        if (button is not null) button.IsEnabled = false;
        using (Busy(Asking))
        {
            if (await LetIn.Run(words))
            {
                var changed = Dialog(T("Laminar’s files on this PC were changed"),
                    new TextBlock { Text = T("Nothing was done. Install Laminar again."), TextWrapping = TextWrapping.Wrap }, T("OK"));
                changed.CloseButtonText = "";
                await changed.ShowAsync();
            }
        }
        letInAgain++;
        ShowLetIn();
    }
    /// After a pairing was removed: who can still use this PC when it's locked. Names
    /// don't say which of them it was, so all are named until nobody is left.
    async Task SayStillLetIn()
    {
        if (!LetIn.Here || LetIn.Devices() is { Count: 0 }) return;
        var names = LetIn.Devices()?.Select(d => d.Name).ToList();
        var still = Dialog(names is null ? T("Can’t read the list of allowed devices") : T("Still allowed when this PC is locked"),
            new TextBlock
            {
                Text = names is null ? T("The device you removed may still be allowed to use this PC when it’s locked.") : T("This list is separate from paired devices. The device you removed may be listed below under another name.") + "\n\n" + string.Join("\n", names),
                TextWrapping = TextWrapping.Wrap,
            }, T("Remove all"));
        still.CloseButtonText = names is null ? T("Cancel") : T("Keep");
        still.DefaultButton = ContentDialogButton.None;
        if (await still.ShowAsync() != ContentDialogResult.Primary) return;
        await RunLetIn("clear");
        await SayStillLetIn(); // declined, or it didn't work
    }

    ToggleSwitch ChoiceSwitch(string what)
    {
        var turn = new ToggleSwitch { Style = (Style)Application.Current.Resources["RowSwitch"] };
        turn.Toggled += (_, _) =>
        {
            if (!loading) bridge.Send(new { op = "choose", address = selected, what, value = turn.IsOn ? 1 : 0 });
        };
        return turn;
    }
    ComboBox ChoiceBox(string what)
    {
        var box = new ComboBox { MinWidth = 200 };
        box.SelectionChanged += (_, _) =>
        {
            if (loading || box.SelectedIndex < 0) return;
            var o = filled!.Value.GetProperty("rows").EnumerateArray().First(r => r.GetProperty("what").GetString() == what).GetProperty("all")[box.SelectedIndex];
            bridge.Send(new { op = "choose", address = selected, title = computers.FirstOrDefault(x => x.Address == selected) is { } c ? NameOf(c) : "", what, name = o[0], value = o[1] });
        };
        box.DropDownClosed += (_, _) => DispatcherQueue.TryEnqueue(ShowChoices);
        return box;
    }

    static string Ago(DateTimeOffset when, bool lastConnected = false)
    {
        var local = when.ToLocalTime();
        if (local.Date == DateTime.Today)
            return lastConnected ? F($"Last connected today at {local:t}") : F($"Today at {local:t}");
        if (local.Date == DateTime.Today.AddDays(-1))
            return lastConnected ? F($"Last connected yesterday at {local:t}") : F($"Yesterday at {local:t}");
        return lastConnected ? F($"Last connected {local:d MMM} at {local:t}") : F($"{local:d MMM} at {local:t}");
    }

    void OnPreferenceChanged(object sender, SelectionChangedEventArgs e)
    {
        if (loading) return;
        store.Change(s => s.Preferences.FrameRate = FrameRateBox.SelectedIndex switch { 1 => 60, 2 => 120, _ => 0 });
    }

    void ShowVersion()
    {
        VersionText.Text = Updates.Waiting is { } next ? F($"Laminar {next} will install when no device is connected and no session is open.")
            : F($"Version {typeof(App).Assembly.GetName().Version?.ToString(2)}");
        UpdateRow.Visibility = Shown(Updates.On);
        UpdateButton.Visibility = Shown(Updates.On && Updates.Waiting is null);
        loading = true;
        if (Updates.On && Argument("shot") is null) UpdateSwitch.IsOn = Updates.Automatic;
        loading = false;
    }
    void OnUpdates(object sender, RoutedEventArgs e) { if (!loading) Updates.Automatic = UpdateSwitch.IsOn; }
    void OnLookForUpdate(object sender, RoutedEventArgs e) => Updates.Look();
    /// Whether an update would end a session: one of ours, one that Steam or a shortcut
    /// opened, or a device that uses this PC.
    bool Busy() => sessions.Count > 0 || share.Status?.Viewer is not null
        || System.Diagnostics.Process.GetProcessesByName("laminar-viewer").Any(p => { using (p) return p.MainWindowHandle != 0; }); // English

    // ---- Connecting

    void OnConnect(object sender, RoutedEventArgs e)
    {
        if (selected is not null) Connect(selected);
    }

    void Connect(string address, string? code = null, Action<string?>? done = null)
    {
        if (sessions.TryGetValue(address, out var running))
        {
            if (running.State == State.Streaming) running.Viewer.Show();
            else if (running.State == State.Waking) running.Viewer.Stop();
            return;
        }
        ErrorBar.IsOpen = false;
        var args = Store.SessionArgs(address, store.Preferences).ToList();
        // The name shown here, nickname too, for the stream's title and messages.
        if (computers.FirstOrDefault(x => x.Address == address) is { } named && NameOf(named) != address) args.Add($"--title={NameOf(named)}");
        if (code is not null) args.Add($"--code={code}");
        Viewer session;
        try { session = Viewer.Session(args); }
        catch (Exception ex) when (ex is System.ComponentModel.Win32Exception or InvalidOperationException)
        {
            Fail(address, F($"Couldn’t connect: {ex.Message}"), done);
            return;
        }
        var live = new Live(session);
        sessions[address] = live;
        string? error = null;
        var pairAgain = false;
        session.Line += m =>
        {
            switch (m.GetProperty("event").GetString())
            {
                case "front":
                    if (order.LastOrDefault() == live) return;
                    order.LastOrDefault()?.Viewer.Front(false);
                    order.Remove(live);
                    order.Add(live);
                    session.Front(true);
                    return;
                case "connecting" or "reconnecting":
                    if (live.State != State.Waking) live.State = State.Connecting;
                    break;
                case "signed-in": // A Mac that answered is already awake.
                    live.State = State.Connecting;
                    break;
                case "waking": // it didn't answer, and may sleep
                    live.State = State.Waking;
                    break;
                case "login":
                    bridge.Send(new { op = "choices", address });
                    break;
                case "connected":
                    bridge.Send(new { op = "choices", address });
                    live.State = State.Streaming;
                    store.Change(s => s.For(address).LastConnected = DateTimeOffset.Now);
                    done?.Invoke(null);
                    done = null;
                    // A new computer has a row while it streams, and a changed name shows.
                    if (computers.All(x => x.Address != address || x.Name != m.GetProperty("name").GetString())) bridge.Send(new { op = "list" });
                    break;
                case "code":
                    Code?.Invoke(address, m.GetProperty("code").GetString() ?? "", m.GetProperty("seconds").GetInt32(), m.GetProperty("ssh").Clone());
                    break;
                case "ended":
                    if (m.TryGetProperty("error", out var e) && e.ValueKind == JsonValueKind.String)
                        error = e.GetString();
                    pairAgain = m.TryGetProperty("pair", out var p) && p.ValueKind == JsonValueKind.True;
                    break;
            }
            Refresh(address);
        };
        session.Exited += () =>
        {
            session.Dispose();
            sessions.Remove(address);
            var front = order.LastOrDefault() == live;
            order.Remove(live);
            if (front) order.LastOrDefault()?.Viewer.Front(true);
            if (closed)
            {
                if (sessions.Count == 0) Close();
                return;
            }
            // Pair again on the stream window's sheet: straight to the code.
            if (pairAgain && done is null) _ = PairAsync(address);
            else if (error is not null) Fail(address, error, done);
            else done?.Invoke(null);
            bridge.Send(new { op = "list" }); // a new pairing or a new name
        };
        Refresh(address);
    }

    /// The four digits this PC shows, for whom, how many seconds they last, and
    /// the commands that type them over SSH.
    event Action<string, string, int, JsonElement>? Code;

    /// Core's text (laminar_live::FORGOTTEN) for a computer that has no
    /// pairing with this device.
    const string Forgotten = "The computer doesn’t recognize this device. Pair again to connect."; // English

    void Fail(string address, string error, Action<string?>? done)
    {
        if (done is not null) { done(error); return; }
        if (address == selected)
        {
            // The computer doesn't know this PC any more: offer pairing.
            // The saved pairing stays until a new one succeeds.
            var forgotten = error.EndsWith(Forgotten, StringComparison.Ordinal)
                || error == "This device was removed from the computer.";
            ErrorBar.Title = forgotten ? T("Pair again") : T("Couldn’t connect");
            ErrorBar.Message = forgotten ? F($"{NameAt(address)} doesn’t recognize this PC.") : T(error);
            if (forgotten)
            {
                var again = new Button { Content = T("Pair again") };
                again.Click += (_, _) => { ErrorBar.IsOpen = false; _ = PairAsync(address); };
                ErrorBar.ActionButton = again;
            }
            else ErrorBar.ActionButton = null;
            ErrorBar.IsOpen = true;
        }
        Refresh(address);
    }

    // ---- Adding, pairing, renaming and forgetting

    void OnAddTapped(object sender, TappedRoutedEventArgs e) => _ = AddAsync();
    void OnAddClick(object sender, RoutedEventArgs e) => _ = AddAsync();

    async Task AddAsync()
    {
        var address = new TextBox
        {
            Header = T("Address"),
            PlaceholderText = T("my-pc.local or 192.168.1.20"),
            IsSpellCheckEnabled = false,
        };
        var note = new TextBlock
        {
            Text = T("Laminar must be open on that computer."),
            Style = (Style)Application.Current.Resources["CardNote"],
        };
        var panel = new StackPanel { Spacing = 8, MinWidth = 360 };
        panel.Children.Add(address);
        panel.Children.Add(note);
        var dialog = Dialog(T("Add computer"), panel, T("Continue"));
        dialog.IsPrimaryButtonEnabled = false;
        address.TextChanged += (_, _) => dialog.IsPrimaryButtonEnabled = address.Text.Trim().Length > 0;
        var target = "";
        dialog.PrimaryButtonClick += async (d, args) =>
        {
            var deferral = args.GetDeferral();
            d.IsPrimaryButtonEnabled = address.IsEnabled = false;
            note.Text = T("Looking for the computer…");
            target = await FindAsync(address.Text.Trim());
            deferral.Complete();
        };
        if (await dialog.ShowAsync() != ContentDialogResult.Primary) return;
        await PairAsync(target);
    }

    TaskCompletionSource<string>? found;

    /// The address to use for what someone typed. Without a port, the bridge
    /// tries the ones a host may have.
    async Task<string> FindAsync(string typed)
    {
        var answer = found = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        bridge.Send(new { op = "find", address = typed });
        return await Task.WhenAny(answer.Task, Task.Delay(12000)) == answer.Task ? await answer.Task
            : typed.Contains(':') ? typed : typed + ":8789";
    }

    async Task PairAsync(string address)
    {
        if (sessions.ContainsKey(address)) { Connect(address); return; }
        await ShowCodeAsync(address);
        selected = address;
        if (items.TryGetValue(address, out var row)) Nav.SelectedItem = row;
    }

    /// This PC shows four digits, and someone types them on the computer.
    async Task ShowCodeAsync(string address)
    {
        var note = new TextBlock { TextWrapping = TextWrapping.Wrap, Style = (Style)Application.Current.Resources["CardNote"] };
        var code = new TextBlock
        {
            FontSize = 48,
            CharacterSpacing = 300,
            HorizontalAlignment = HorizontalAlignment.Center,
            FontFamily = new FontFamily("Cascadia Mono, Consolas"),
            Margin = new Thickness(0, 8, 0, 8),
        };
        var left = new TextBlock { HorizontalAlignment = HorizontalAlignment.Center, Style = (Style)Application.Current.Resources["CardNote"] };
        var status = new InfoBar { IsClosable = false, IsOpen = false };
        var ring = new ProgressRing { Width = 20, Height = 20, HorizontalAlignment = HorizontalAlignment.Left };
        var panel = new StackPanel { Spacing = 8, MinWidth = 360 };
        var ssh = new Expander { HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Left, IsExpanded = Argument("ssh") is not null };
        foreach (var part in new UIElement[] { note, code, left, ssh, ring, status }) panel.Children.Add(part);
        var dialog = Dialog(F($"Pair with {NameAt(address)}"), panel, "");
        dialog.DefaultButton = ContentDialogButton.None;
        bool closed = false, again = false;
        var until = DateTimeOffset.Now;
        var clock = DispatcherQueue.CreateTimer();
        clock.Interval = TimeSpan.FromSeconds(1);
        void tick()
        {
            var s = Math.Max(0, (int)(until - DateTimeOffset.Now).TotalSeconds);
            left.Text = F($"Code expires in {s / 60}:{s % 60:00}");
        }
        clock.Tick += (_, _) => tick();
        void busy(bool on)
        {
            ring.IsActive = on;
            ring.Visibility = on ? Visibility.Visible : Visibility.Collapsed;
            clock.Stop();
            code.Visibility = left.Visibility = ssh.Visibility = Visibility.Collapsed;
        }
        void show(string who, string digits, int seconds, JsonElement remote)
        {
            if (who != address) return;
            busy(false);
            dialog.PrimaryButtonText = "";
            code.Text = digits;
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(code, F($"Code {string.Join(' ', digits.ToCharArray())}"));
            ssh.Header = remote.GetProperty("title").GetString();
            var lines = new StackPanel { Spacing = 8 };
            ssh.Content = lines;
            lines.Children.Add(new TextBlock { Text = remote.GetProperty("note").GetString(), TextWrapping = TextWrapping.Wrap });
            foreach (var c in remote.GetProperty("commands").EnumerateArray())
            {
                lines.Children.Add(new TextBlock { Text = c[0].GetString(), Style = (Style)Application.Current.Resources["CardNote"] });
                lines.Children.Add(Copyable(c[1].GetString()!, true));
            }
            code.Visibility = left.Visibility = ssh.Visibility = Visibility.Visible;
            note.Text = F($"Type this code in Laminar on {NameAt(address)}.");
            status.Severity = InfoBarSeverity.Warning;
            status.Title = T("That code didn’t match");
            status.Message = T("Type this new code.");
            status.IsOpen = again;
            again = true;
            until = DateTimeOffset.Now.AddSeconds(seconds);
            tick();
            clock.Start();
        }
        void ask()
        {
            again = false;
            dialog.PrimaryButtonText = "";
            status.IsOpen = false;
            note.Text = F($"Connecting to {NameAt(address)}…");
            busy(true);
            Connect(address, "new", error =>
            {
                if (closed) return;
                if (error is null) { dialog.Hide(); return; }
                busy(false);
                note.Text = "";
                status.Severity = InfoBarSeverity.Error;
                status.Title = T("Not paired");
                status.Message = error;
                status.IsOpen = true;
                dialog.PrimaryButtonText = T("Try again");
            });
        }
        Code += show;
        dialog.PrimaryButtonClick += (_, args) => { args.Cancel = true; ask(); };
        dialog.Opened += (_, _) => ask();
        await dialog.ShowAsync();
        closed = true;
        Code -= show;
        clock.Stop();
        // Still asking: the card on the computer goes away with it.
        if (sessions.TryGetValue(address, out var asking) && asking.State != State.Streaming)
        {
            asking.Viewer.Stop();
            for (var i = 0; i < 100 && sessions.ContainsKey(address); i++) await Task.Delay(30);
        }
    }

    void OnRename(object sender, RoutedEventArgs e)
    {
        if (selected is not null) _ = RenameAsync(selected);
    }

    async Task RenameAsync(string address)
    {
        var c = computers.First(x => x.Address == address);
        var name = new TextBox { Header = T("Name"), Text = store.For(address).Nickname, PlaceholderText = c.Name.Length > 0 ? c.Name : address };
        var panel = new StackPanel { MinWidth = 360 };
        panel.Children.Add(name);
        if (await Dialog(T("Rename computer"), panel, T("Save")).ShowAsync() != ContentDialogResult.Primary) return;
        store.Change(s => s.For(address).Nickname = name.Text.Trim());
        Refresh(address);
    }

    void OnForget(object sender, RoutedEventArgs e)
    {
        if (selected is not null) _ = ForgetAsync(selected);
    }

    async Task ForgetAsync(string address)
    {
        var c = computers.First(x => x.Address == address);
        var text = new TextBlock
        {
            Text = T("You’ll have to pair again to connect."),
            TextWrapping = TextWrapping.Wrap,
        };
        if (await Dialog(F($"Remove {NameOf(c)}?"), text, T("Remove")).ShowAsync() != ContentDialogResult.Primary) return;
        store.Change(s => s.Computers.Remove(address));
        if (selected == address) selected = null;
        bridge.Send(new { op = "forget", address });
    }

    ContentDialog Dialog(string title, UIElement content, string primary) => new()
    {
        XamlRoot = Content.XamlRoot,
        Style = (Style)Application.Current.Resources["DefaultContentDialogStyle"],
        Title = title,
        Content = content,
        PrimaryButtonText = primary,
        CloseButtonText = T("Cancel"),
        DefaultButton = ContentDialogButton.Primary,
    };

    // ---- This PC

    static ShareStatus Preview(string file)
    {
        var status = JsonSerializer.Deserialize<ShareStatus>(File.ReadAllText(file))!;
        var screen = Environment.GetCommandLineArgs().FirstOrDefault(a => a.StartsWith("--screen="))?[9..];
        if (screen is not ("share-streaming" or "share-permission"))
        {
            status.Viewer = null;
            status.State = "ready";
            foreach (var d in status.Devices) d.Live = false;
            status.Devices[0].LastSeen = (ulong)DateTimeOffset.UtcNow.AddMinutes(-5).ToUnixTimeSeconds();
            status.Devices[1].LastSeen = (ulong)DateTimeOffset.UtcNow.AddDays(-1).ToUnixTimeSeconds();
        }
        if (screen is "share-ready" or "share-ask" or "share-more" or "share-needs") status.Dictation = new() { Total = status.Dictation.Total };
        if (screen == "share-dictation-ready") (status.Dictation.State, status.Dictation.Have) = ("ready", status.Dictation.Total);
        if (screen == "share-dictation-failed") (status.Dictation.State, status.Dictation.Why) = ("failed", "Connection lost."); // English
        status.LoginPossible = true;
        if (screen == "share-more") status.Login.Keys[status.Devices[1].Id] = "preview";
        if (screen == "share-news") status.News = [new() { By = "Sam’s iPhone", Name = "Sam’s Apple TV" }];
        if (screen == "share-ask") status.Requests = [new() { Id = 3, Name = "Sam’s Apple TV", Address = "192.168.1.77", Via = "network" }];
        if (screen == "share-alone") (status.Addresses, status.Waiting) = ([], "tailscale"); // nobody can reach this PC yet
        // Reachable, but not at the address it kept, or not on this network.
        if (screen is "share-moved" or "share-public") status.Waiting = screen == "share-moved" ? "address" : "public";
        if (screen == "share-needs") // what Windows itself says on a PC with none of it
            status.Steps = Steps(false, false);
        else if (screen is not null) status.Steps = Steps(true, true); // a PC where only the microphone is left
        // A first start shares nothing yet, so it offers both ways to begin, as on the Mac.
        return screen is "empty" or "share-off" or "share-off-let-in" or "share-trying" or "share-refused" ? null! : status;
    }

    static List<ShareStep> Steps(bool firewall, bool drivers) => [
        new() { Id = "firewall", Title = "Windows Firewall", Done = firewall }, new() { Id = "mic", Title = "Virtual microphone", Optional = true }, // English
        new() { Id = "pads", Title = "Virtual controllers", Done = drivers, Optional = true }, new() { Id = "display", Title = "Virtual display", Done = drivers, Optional = true }]; // English

    // The new device on the card, and how long until its code is taken.
    ShareRequest? asking;
    uint askWait;

    void ShowAsk(ShareStatus st)
    {
        NewsCard.Visibility = st.News.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        NewsText.Text = string.Join("\n", st.News.Select(n => F($"{n.By} paired {n.Name} with this PC.")));
        var first = st.AllowPairing ? st.Requests.FirstOrDefault() : null;
        if (first?.Id != asking?.Id) AskCode.Text = "";
        (asking, askWait) = (first, st.RequestWait);
        AskCard.Visibility = first is null ? Visibility.Collapsed : Visibility.Visible;
        if (first is null) return;
        AskText.Text = F($"{first.Name} wants to use this PC");
        AskNote.Text = first.Again ? T("That code didn’t match. Type the new code shown on that device.")
            : T("Type the 4-digit code on its screen.");
        AskFrom.Text = $"{first.Address} · {(first.Via == "tailscale" ? "Tailscale" : T("Local network"))}";
        AskReady();
    }

    void AskReady()
    {
        AskPair.Content = askWait > 0 ? F($"Wait {askWait} s") : T("Pair");
        AskPair.IsEnabled = askWait == 0 && AskCode.Text.Length == 4 && AskCode.Text.All(char.IsAsciiDigit);
    }

    void OnAskChanged(object sender, TextChangedEventArgs e) => AskReady();
    void OnAskKey(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == Windows.System.VirtualKey.Enter && AskPair.IsEnabled) OnAskPair(sender, e);
    }
    void OnAskPair(object sender, RoutedEventArgs e)
    {
        if (asking is null) return;
        share.Send(new { cmd = "type_code", id = asking.Id, code = AskCode.Text });
        AskCode.Text = "";
    }
    void OnAskDecline(object sender, RoutedEventArgs e)
    {
        if (asking is not null) share.Send(new { cmd = "decline", id = asking.Id });
    }
    void OnNewsSeen(object sender, RoutedEventArgs e) => share.Send(new { cmd = "seen" });

    /// A computer's status dot: green when ready, accent while streaming, none otherwise.
    static Brush Dot(State state) => state switch
    {
        State.Ready => (Brush)Application.Current.Resources["SystemFillColorSuccessBrush"],
        State.Streaming or State.Connecting or State.Waking => (Brush)Application.Current.Resources["AccentFillColorDefaultBrush"],
        _ => new SolidColorBrush(Microsoft.UI.Colors.Transparent),
    };
    /// Teal, the colour of sharing on every viewer (Color.live on Apple).
    static Brush Teal => new SolidColorBrush(Application.Current.RequestedTheme == ApplicationTheme.Light
        ? Windows.UI.Color.FromArgb(255, 0x0B, 0x8C, 0x99) : Windows.UI.Color.FromArgb(255, 0x3E, 0xE6, 0xDA));

    void RefreshThisPc()
    {
        var text = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        text.Children.Add(new TextBlock { Text = T("This PC") });
        text.Children.Add(new TextBlock
        {
            Text = share.Summary,
            Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"],
            Foreground = share.Shown is not null ? Teal : (Brush)Application.Current.Resources["TextFillColorSecondaryBrush"],
        });
        // A computer like the others, with a teal dot while it's shared.
        var icon = new Grid { Width = 24, Height = 22, VerticalAlignment = VerticalAlignment.Center };
        icon.Children.Add(new FontIcon { Glyph = "\uE977", FontSize = 20 });
        if (share.Shown is not null)
            icon.Children.Add(new Ellipse { Width = 8, Height = 8, Fill = Teal, HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Bottom });
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        row.Children.Add(icon);
        row.Children.Add(text);
        thisPc.Content = row;
    }

    void ShowShare()
    {
        var st = share.Shown;
        loading = true;
        ShareSwitch.IsOn = share.On;
        loading = false;
        ShareMarkDot.Fill = st is not null ? Teal : new SolidColorBrush(Microsoft.UI.Colors.Transparent);
        ShareStatusText.Text = share.Busy ?? share.Line;
        ShareBusy.IsActive = share.Busy is not null;
        ShareBusy.Visibility = Shown(share.Busy is not null);
        ShareError.Message = share.Error;
        ShareError.IsOpen = share.Error.Length > 0;
        ShareOff.Visibility = st is null ? Visibility.Visible : Visibility.Collapsed;
        ShareOn.Visibility = st is null ? Visibility.Collapsed : Visibility.Visible;
        ShowLetIn();
        ShowLogin(st);
        if (st is null) return;
        ViewerCard.Visibility = st.Viewer is null ? Visibility.Collapsed : Visibility.Visible;
        ViewerText.Text = st.Viewer is null ? "" : st.Controlling ? F($"{st.Viewer} is in control") : F($"{st.Viewer} is watching");
        ShowAsk(st);
        loading = true;
        AllowSwitch.IsOn = st.AllowPairing;
        AllowNote.Visibility = Shown(st.AllowPairing);
        PageSwitch.IsOn = share.Settings.Page;
        SoundSwitch.IsOn = st.Audio;
        loading = false;
        DeviceList.Children.Clear();
        if (st.Devices.Count == 0)
            DeviceList.Children.Add(Row("\uE8EA", T("None yet"), T("Open Laminar on another device and choose this PC."), null, false));
        foreach (var d in st.Devices)
        {
            var seen = d.Live ? T("Connected") : d.LastSeen is { } t ? Ago(DateTimeOffset.FromUnixTimeSeconds((long)t)) : T("Not connected yet");
            // Its word, not its unseen edge, lines up with the switches and buttons.
            var remove = new Button { Content = T("Remove"), Margin = new Thickness(0, 0, -11, 0), Style = (Style)Application.Current.Resources["SubtleButtonStyle"] };
            remove.Click += async (_, _) =>
            {
                var text = new TextBlock
                {
                    Text = d.Added.Count == 0 ? T("This device will have to pair again to connect.")
                        : F($"Remove all also removes devices paired using {d.Name}: {string.Join(", ", d.Added)}."),
                    TextWrapping = TextWrapping.Wrap,
                };
                var dialog = Dialog(F($"Remove {d.Name}?"), text, d.Added.Count == 0 ? T("Remove") : T("Remove all"));
                if (d.Added.Count > 0) dialog.SecondaryButtonText = F($"Only {d.Name}");
                var answer = await dialog.ShowAsync();
                if (answer != ContentDialogResult.None)
                {
                    share.Send(new { cmd = "remove", id = d.Id, only = answer == ContentDialogResult.Secondary });
                    // The service for locked screens has a list of its own, with its own names.
                    await SayStillLetIn();
                }
            };
            UIElement actions = remove;
            if (LetIn.Login && st.Login.Keys.TryGetValue(d.Id, out var key))
            {
                seen += "\n" + T("Can’t answer permission prompts yet.");
                var allow = new Button { Content = T("Allow…") };
                allow.Click += async (_, _) =>
                {
                    if (loginBusy) return;
                    loginBusy = true;
                    allow.IsEnabled = false;
                    try
                    {
                        if (!await AskAtThisPC()) return;
                        int code;
                        using (Busy(Asking)) code = await LetIn.Switch(true, key);
                        if (code == 1) share.Refuse(T("Couldn’t allow this device. Connect from it and try again."));
                    }
                    finally { loginBusy = false; allow.IsEnabled = true; ShowLogin(share.Shown); }
                };
                actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { allow, remove } };
            }
            DeviceList.Children.Add(Row("\uE8EA", d.Name, seen, actions, d.Live));
        }
        StepList.Children.Clear();
        NeedList.Children.Clear();
        // Setup brings the display and controller drivers, so they only show when it was
        // declined or they are gone, and as one: Windows asks about both together.
        var drivers = st.Steps.Where(s => !s.Done && (s.Id == "pads" || s.Id == "display" && share.Settings.VirtualDisplay)).ToList();
        if (drivers.Count > 0)
            StepList.Children.Add(Row("\uE946", T("Virtual display and controllers"),
                T("Optional. Lets games on this PC use your device’s controller and gives each device a display sized to fit it."), SetUp(T("Set up…"), share.InstallDrivers), false));
        foreach (var step in st.Steps.Where(s => !s.Done && s.Id is not ("display" or "pads")))
        {
            var setUp = step.Id switch
            {
                "mic" => SetUp(T("Set up…"), share.InstallMicrophone),
                "firewall" => SetUp(T("Allow…"), async () => { await share.AllowFirewall(); return null; }),
                _ => null,
            };
            if (step.Id == "firewall") setUp!.Style = (Style)Application.Current.Resources["AccentButtonStyle"];
            (step.Optional ? StepList : NeedList).Children.Add(Row(step.Optional ? "\uE946" : "\uE7BA", step.Called,
                step.Id switch
                {
                    "firewall" => T("Replaces older firewall rules for Laminar. Windows may ask for administrator permission."),
                    "mic" => T("Lets apps on this PC use another device’s microphone. Requires Steam."),
                    _ => step.Optional ? T("Optional") : T("Needed"),
                }, setUp, false));
        }
        NeedGroup.Visibility = Shown(NeedList.Children.Count > 0);
        // Everything that is done, in one line.
        DoneList.Children.Clear();
        var done = st.Steps.Where(s => s.Done).Select(s => s.Called).ToList();
        if (done.Count > 0)
            DoneList.Children.Add(Row("\uE73E", T("Already set up"),
                string.Join(", ", done), null, false));
        ShowDictation(st.Dictation);
        ShowReach(st);
        Lines(NeedList);
        Lines(DeviceList);
        Lines(PcGroup);
    }

    /// A button that sets something up, and says so when that didn't work.
    Button SetUp(string text, Func<Task<string?>> run)
    {
        var button = new Button { Content = text };
        button.Click += async (_, _) =>
        {
            if (!await AskAtThisPC()) return;
            button.IsEnabled = false;
            string? error;
            using (Busy(Asking)) error = await run();
            if (error is not null) share.Refuse(error); // stays through the next status
            button.IsEnabled = true;
        };
        return button;
    }

    static Visibility Shown(bool yes) => yes ? Visibility.Visible : Visibility.Collapsed;

    /// A line above each row of a group but the first.
    static void Lines(StackPanel group)
    {
        var first = true;
        void Each(StackPanel panel)
        {
            foreach (var child in panel.Children.Where(c => c.Visibility == Visibility.Visible))
                if (child is StackPanel inner) Each(inner);
                else if (child is Border row) { row.BorderThickness = new Thickness(0, first ? 0 : 1, 0, 0); first = false; }
        }
        Each(group);
    }

    // The other addresses and the choice of network are behind More.
    bool reachMore;
    string reached = "";

    void ShowReach(ShareStatus st)
    {
        // Something to choose or to know about there: no need to look for it.
        var told = st.Waiting is "tailscale" or "public" or "address";
        var open = reachMore || told;
        var all = st.Addresses.SelectMany(a => new[] { a.Name, a.Address }.Where(t => t.Length > 0)
            .Select(t => (Via: a.Via == "tailscale" ? T("Over Tailscale") : T("On this network"), Text: t))).ToList();
        ReachRow.Visibility = Shown(all.Count > 0);
        ReachMore.Visibility = Shown(!told);
        ReachMore.Content = reachMore ? T("Less") : T("More");
        ReachList.Visibility = NetworkRow.Visibility = Shown(open);
        // Only when they change, so that the tick of a copy stays.
        var now = string.Join("\n", all);
        if (now != reached)
        {
            reached = now;
            ReachFirst.Content = all.Count > 0 ? Copyable(all[0].Text) : null;
            ReachList.Children.Clear();
            foreach (var (via, text) in all.Skip(1))
            {
                var copy = Copyable(text);
                copy.Margin = new Thickness(0, 0, -8, 0);
                ReachList.Children.Add(Row("", via, "", copy, false));
            }
        }
        ShowNetwork(open);
        ShowPage(share.Settings.Page ? st.Page : null);
        Lines(ReachGroup);
    }

    string pageUrl = "";

    void ShowPage(BrowserPage? page)
    {
        PageNote.Text = page?.Note ?? "";
        PageNote.Visibility = Shown(PageNote.Text.Length > 0);
        var url = page?.Url ?? "";
        PageRow.Visibility = Shown(url.Length > 0);
        if (url != pageUrl)
        {
            pageUrl = url;
            PageAddress.Content = url.Length > 0 ? Copyable(url) : null;
        }
        PageLink.NavigateUri = page is { Url.Length: 0, Why.Length: > 0 } && page.Link.StartsWith("https://", StringComparison.Ordinal)
            && Uri.TryCreate(page.Link, UriKind.Absolute, out var link) ? link : null;
        PageLink.Visibility = Shown(PageLink.NavigateUri is not null);
    }

    void OnReachMore(object sender, RoutedEventArgs e)
    {
        reachMore = !reachMore;
        if (share.Status is { } st) ShowReach(st);
    }

    string dictated = "";

    // Optional: off until turned on, which downloads the speech model. Its
    // size and licence are said before that.
    void ShowDictation(ShareDictation d)
    {
        var loadingBefore = loading;
        loading = true;
        var size = d.Total > 0 ? ShareDictation.Megabytes(d.Total) : "559 MB";
        DictationSwitch.IsOn = d.State is "downloading" or "ready";
        DictationBar.Visibility = Shown(d.State == "downloading");
        DictationBar.Value = d.Total > 0 ? (double)d.Have / d.Total : 0;
        DictationRemove.Visibility = Shown(d.Have > 0 && d.State is not ("downloading" or "ready"));
        var here = d.Total > 0 && d.Have >= d.Total;
        var note = d.State switch
        {
            "downloading" => F($"Downloading speech model: {ShareDictation.Megabytes(d.Have)} of {size}"),
            "ready" => T("Your speech is turned into text on this PC. Laminar never saves recordings."),
            "failed" when d.Why.Length > 0 => T(d.Why),
            "failed" => T("Couldn’t download the speech model.") + " " + T("Turn dictation on to try again."),
            _ when here => F($"The speech model is still on this PC ({size})."),
            _ => F($"Downloads NVIDIA’s {size} speech model ([license])."),
        };
        if (note != dictated)
        {
            dictated = note;
            DictationNote.Inlines.Clear();
            // The word in brackets is a link.
            var words = note.Split('[', ']');
            DictationNote.Inlines.Add(new Microsoft.UI.Xaml.Documents.Run { Text = words[0] });
            if (words.Length == 3)
            {
                var link = new Microsoft.UI.Xaml.Documents.Hyperlink { NavigateUri = new Uri(ShareDictation.Licence) };
                link.Inlines.Add(new Microsoft.UI.Xaml.Documents.Run { Text = words[1] });
                DictationNote.Inlines.Add(link);
                DictationNote.Inlines.Add(new Microsoft.UI.Xaml.Documents.Run { Text = words[2] });
            }
        }
        loading = loadingBefore;
    }

    void OnDictationToggled(object sender, RoutedEventArgs e)
    {
        if (!loading) share.Send(new { cmd = "dictation", action = DictationSwitch.IsOn ? 1 : 2 });
    }
    void OnDictationRemove(object sender, RoutedEventArgs e) => share.Send(new { cmd = "dictation", action = 3 });
    void OnSoundToggled(object sender, RoutedEventArgs e)
    {
        if (!loading) share.Sound(SoundSwitch.IsOn);
    }

    // The page's cards must never ask for more room than the page has, or
    // WinUI centres the column in that larger width and it slides right.
    void OnSharePageSize(object sender, SizeChangedEventArgs e) =>
        ShareGrid.Width = Math.Min(680, e.NewSize.Width);

    /// What to type into "Add a computer" elsewhere, with a way to copy it.
    static Grid Copyable(string text, bool command = false)
    {
        var line = new Grid { ColumnSpacing = 4, HorizontalAlignment = HorizontalAlignment.Left };
        line.ColumnDefinitions.Add(new() { Width = new GridLength(1, GridUnitType.Star) });
        line.ColumnDefinitions.Add(new() { Width = GridLength.Auto });
        var words = new TextBlock { Text = text, IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap, VerticalAlignment = VerticalAlignment.Center };
        if (command) (words.FontFamily, words.FontSize) = (new FontFamily("Cascadia Mono, Consolas"), 12);
        line.Children.Add(words);
        var icon = new FontIcon { Glyph = "\uE8C8", FontSize = 14 };
        var copy = new Button { Content = icon, Padding = new Thickness(8, 4, 8, 4), Style = (Style)Application.Current.Resources["SubtleButtonStyle"] };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(copy, F($"Copy {text}"));
        ToolTipService.SetToolTip(copy, T("Copy"));
        copy.Click += async (_, _) =>
        {
            var data = new Windows.ApplicationModel.DataTransfer.DataPackage();
            data.SetText(text);
            Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(data);
            icon.Glyph = "\uE73E";
            await Task.Delay(1500);
            icon.Glyph = "\uE8C8";
        };
        Grid.SetColumn(copy, 1);
        line.Children.Add(copy);
        return line;
    }

    static Border Row(string glyph, string title, string note, UIElement? end, bool live)
    {
        var grid = new Grid { ColumnSpacing = 16 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        // Without an icon the text still lines up with the rows above.
        grid.Children.Add(new FontIcon { Glyph = glyph, FontSize = 20, Width = 20, VerticalAlignment = VerticalAlignment.Center });
        var text = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        text.Children.Add(new TextBlock { Text = title });
        if (note.Length > 0) text.Children.Add(new TextBlock
        {
            Text = note,
            Style = (Style)Application.Current.Resources["CardNote"],
            Foreground = live ? (Brush)Application.Current.Resources["AccentTextFillColorPrimaryBrush"]
                              : (Brush)Application.Current.Resources["TextFillColorSecondaryBrush"],
        });
        Grid.SetColumn(text, 1);
        grid.Children.Add(text);
        if (end is FrameworkElement e) { Grid.SetColumn(e, 2); e.VerticalAlignment = VerticalAlignment.Center; grid.Children.Add(e); }
        return new Border { Style = (Style)Application.Current.Resources["GroupRow"], Child = grid };
    }

    async void OnShareToggled(object sender, RoutedEventArgs e)
    {
        if (loading) return;
        if (!ShareSwitch.IsOn) { share.Stop(); return; }
        var settings = Share.EverShared ? share.Settings : Share.Existing() ?? share.Settings;
        // Off until Windows lets viewers in: a switch that is on means they can connect.
        ShareSwitch.IsEnabled = false;
        bool allowed;
        using (Busy(Asking))
        {
            allowed = await Share.OpenFirewall(settings);
            if (allowed) await share.Start(settings);
        }
        ShareSwitch.IsEnabled = true;
        if (!allowed) share.Refuse(Refused);
    }

    static string Asking => T("Setting up… Windows may ask for permission.");

    /// The page says what is going on until the end of a using block. After a few
    /// seconds it also says where a Windows question may be hiding.
    IDisposable Busy(string what)
    {
        share.Begin(what);
        var timer = DispatcherQueue.CreateTimer();
        timer.Interval = TimeSpan.FromSeconds(6);
        timer.IsRepeating = false;
        timer.Tick += (_, _) => { if (share.Busy == what) share.Begin($"{what} {T("If nothing happens, look for a window behind this one.")}"); };
        timer.Start();
        return new Ends(() => { timer.Stop(); share.End(); });
    }
    sealed class Ends(Action end) : IDisposable { public void Dispose() => end(); }

    static string Refused => T("Sharing is still off. Turn it on again, and choose Yes if Windows asks for permission.");

    void OnShareDisconnect(object sender, RoutedEventArgs e) => share.Send(new { cmd = "disconnect" });
    // Where viewers can reach this PC.
    void ShowNetwork(bool open)
    {
        var loadingBefore = loading;
        loading = true;
        var st = share.Settings;
        var choice = st.Bind.StartsWith("100.") || st.Bind.StartsWith("auto:") || share.Status?.Waiting == "address";
        NetworkChoice.Visibility = choice ? Visibility.Visible : Visibility.Collapsed;
        NetworkFixed.Visibility = choice ? Visibility.Collapsed : Visibility.Visible;
        NetworkChoice.SelectedIndex = st.Lan ? 1 : 0;
        NetworkNote.Visibility = Shown(st.Lan);
        PublicRow.Visibility = Shown(open && st.Lan);
        PublicSwitch.IsOn = st.PublicNetworks;
        loading = loadingBefore;
    }

    async void OnNetworkChanged(object sender, SelectionChangedEventArgs e)
    {
        if (loading || NetworkChoice.SelectedIndex < 0) return;
        var lan = NetworkChoice.SelectedIndex == 1;
        if (lan == share.Settings.Lan) return;
        share.Settings.Lan = lan;
        // An address this PC no longer has isn't worth keeping.
        if (share.Status?.Waiting == "address" && share.Settings.Bind.Split(':') is [_, var port])
            share.Settings.Bind = $"auto:{port}";
        await share.Apply(share.Settings);
        if (share.Status is { } now) ShowReach(now);
    }

    async void OnPublicToggled(object sender, RoutedEventArgs e)
    {
        if (loading || PublicSwitch.IsOn == share.Settings.PublicNetworks) return;
        share.Settings.PublicNetworks = PublicSwitch.IsOn;
        await share.Apply(share.Settings);
    }

    void OnAllowToggled(object sender, RoutedEventArgs e)
    {
        if (!loading) share.Send(new { cmd = "allow_pairing", on = AllowSwitch.IsOn });
    }

    async void OnPageToggled(object sender, RoutedEventArgs e)
    {
        if (loading || PageSwitch.IsOn == share.Settings.Page) return;
        await share.SetPage(PageSwitch.IsOn);
    }
}

static partial class Native
{
    [System.Runtime.InteropServices.LibraryImport("user32.dll")]
    internal static partial uint GetDpiForWindow(nint window);
}
