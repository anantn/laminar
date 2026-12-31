using System.Diagnostics;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text.Json;
using System.Text.Json.Serialization;
using Microsoft.UI.Dispatching;
using static Laminar.Say;

namespace Laminar;

// This PC: sharing this computer from the app. Pairing with a phone can
// ask for the firewall rule alone, without switching on sharing. The
// sharing engine is laminar-host.exe (the host, with laminar-guard.exe) beside the app, run
// at logon by a per-user scheduled task in the interactive session it
// captures. The page talks to it over the share pipe (core/live/src/share.rs),
// which only this user can open.

public sealed class ShareDevice
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("last_seen")] public ulong? LastSeen { get; set; }
    [JsonPropertyName("live")] public bool Live { get; set; }
    /// The devices it let in, which go with it when it is removed.
    [JsonPropertyName("added")] public List<string> Added { get; set; } = [];
}

/// A new device that shows a code and waits for it to be typed here.
public sealed class ShareRequest
{
    [JsonPropertyName("id")] public uint Id { get; set; }
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("address")] public string Address { get; set; } = "";
    [JsonPropertyName("via")] public string Via { get; set; } = "";
    [JsonPropertyName("browser")] public bool Browser { get; set; }
    /// The code typed for it just before was wrong.
    [JsonPropertyName("again")] public bool Again { get; set; }
}

/// A device that a paired one let in.
public sealed class ShareNews
{
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("by")] public string By { get; set; } = "";
}

public sealed class ShareStep
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("title")] public string Title { get; set; } = "";
    [JsonPropertyName("done")] public bool Done { get; set; }
    [JsonPropertyName("optional")] public bool Optional { get; set; }
    /// Its title here. The engine's own is English.
    public string Called => Id switch
    {
        "firewall" => "Windows Firewall",
        "mic" => T("Virtual microphone"),
        _ => Title,
    };
}

/// One way to reach this PC, as a viewer types it (core/live/src/reach.rs).
public sealed class ShareAddress
{
    [JsonPropertyName("via")] public string Via { get; set; } = "";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("address")] public string Address { get; set; } = "";
}

public sealed class BrowserPage
{
    [JsonPropertyName("port")] public ushort Port { get; set; }
    [JsonPropertyName("url")] public string Url { get; set; } = "";
    [JsonPropertyName("why")] public string Why { get; set; } = "";
    [JsonPropertyName("link")] public string Link { get; set; } = "";

    public string Note => Url.Length > 0 ? "" : Why switch
    {
        "" => "",
        "missing" => T("Install Tailscale on this PC."),
        "tailscale" => T("Sign in to Tailscale and share over Tailscale."),
        "https" => T("Turn on HTTPS certificates in Tailscale settings."),
        "account" => T("Can’t identify this PC’s Tailscale account."),
        "port" => F($"Port {Port} isn’t available on this PC."),
        _ => T("Can’t open the page over Tailscale. Retrying…"),
    };
}

public sealed class Approval
{
    [JsonPropertyName("id")] public uint Id { get; set; }
    [JsonPropertyName("device")] public string Device { get; set; } = "";
}

public sealed class LoginStatus
{
    [JsonPropertyName("pending")] public List<string> Pending { get; set; } = [];
    [JsonPropertyName("keys")] public Dictionary<string, string> Keys { get; set; } = [];
}

public sealed class ShareStatus
{
    [JsonPropertyName("state")] public string State { get; set; } = "";
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("viewer")] public string? Viewer { get; set; }
    [JsonPropertyName("login_possible")] public bool LoginPossible { get; set; }
    [JsonPropertyName("login_status")] public LoginStatus Login { get; set; } = new();
    [JsonPropertyName("controlling")] public bool Controlling { get; set; }
    [JsonPropertyName("can_answer")] public bool CanAnswer { get; set; }
    [JsonPropertyName("stats")] public string Stats { get; set; } = "";
    [JsonPropertyName("allow_pairing")] public bool AllowPairing { get; set; } = true;
    [JsonPropertyName("audio")] public bool Audio { get; set; } = true;
    [JsonPropertyName("devices")] public List<ShareDevice> Devices { get; set; } = [];
    [JsonPropertyName("steps")] public List<ShareStep> Steps { get; set; } = [];
    [JsonPropertyName("addresses")] public List<ShareAddress> Addresses { get; set; } = [];
    [JsonPropertyName("waiting")] public string Waiting { get; set; } = "";
    [JsonPropertyName("page")] public BrowserPage? Page { get; set; }
    [JsonPropertyName("requests")] public List<ShareRequest> Requests { get; set; } = [];
    [JsonPropertyName("tried")] public uint Tried { get; set; }
    [JsonPropertyName("tried_right")] public bool TriedRight { get; set; }
    /// It was, but the pairing couldn't be saved. Older hosts never say it.
    [JsonPropertyName("tried_unsaved")] public bool TriedUnsaved { get; set; }
    [JsonPropertyName("allowing")] public Approval? Allowing { get; set; }
    [JsonPropertyName("request_wait")] public uint RequestWait { get; set; }
    [JsonPropertyName("news")] public List<ShareNews> News { get; set; } = [];
    [JsonPropertyName("dictation")] public ShareDictation Dictation { get; set; } = new();
}

/// Optional dictation's speech model, as the engine reports it.
public sealed class ShareDictation
{
    [JsonPropertyName("state")] public string State { get; set; } = "off"; // off, downloading, ready, failed
    [JsonPropertyName("have")] public ulong Have { get; set; }
    [JsonPropertyName("total")] public ulong Total { get; set; }
    [JsonPropertyName("why")] public string Why { get; set; } = "";
    public const string Licence = "https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/";
    public static string Megabytes(ulong bytes) => $"{(bytes + 500_000) / 1_000_000} MB";
}

public sealed class Share : IDisposable
{
    readonly DispatcherQueue ui = DispatcherQueue.GetForCurrentThread();
    NamedPipeClientStream? pipe;
    readonly DispatcherQueueTimer retry;
    public ShareStatus? Status { get; private set; }
    /// Something is being set up or sharing starts again, and what to say about it.
    /// Meanwhile the page keeps the last status, so it doesn't go empty.
    public string? Busy { get; private set; }
    ShareStatus? last;
    /// What the page shows: the status, or while busy the last one.
    public ShareStatus? Shown => Status ?? (Busy is not null ? last : null);
    /// A new try: the last one's message goes, so that it isn't read as this one's.
    public void Begin(string what) { if (Busy is null) Error = ""; Busy = what; last = Status ?? last; Changed?.Invoke(); }
    public void End() { if (Busy is null) return; Busy = null; Changed?.Invoke(); }
    public ShareSettings Settings { get; private set; } = new() { Bind = "" };
    /// The task that keeps the engine running is there: sharing is on, or
    /// will be by itself, whether or not the engine answers yet.
    public bool Installed { get; private set; }
    /// What the switch shows, and it can always be turned off.
    public bool On => Status is not null || Installed;
    // Since when the engine should have answered.
    DateTime quietSince = DateTime.UtcNow, looked = DateTime.MinValue;
    bool looking, longQuiet;
    public string Error { get; private set; } = "";
    // Switched off here. An engine that was still starting then ends once it answers.
    bool off;
    // Whether viewers hear this PC, as last switched here.
    bool? sound;
    public event Action? Changed;

    // LAMINAR_SHARE_HOME moves the app's sharing files, task and pipe (test profiles).
    static readonly string? TestHome = Environment.GetEnvironmentVariable("LAMINAR_SHARE_HOME");
    public static string Home => TestHome ?? Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Laminar", "Share"); // English
    static string SettingsPath => Path.Combine(Home, "share.json");
    public static string TaskName => TestHome is null ? "Laminar Share" : "Laminar Share Test";
    public static string PipeName => Environment.GetEnvironmentVariable("LAMINAR_SHARE_SOCK")?.Replace(@"\\.\pipe\", "")
        ?? $"laminar-share-{WindowsIdentity.GetCurrent().User}";
    public static bool EverShared => File.Exists(SettingsPath);

    public Share(ShareStatus? preview = null, bool installed = false)
    {
        Status = preview;
        Installed = longQuiet = installed;
        if (installed) whyNot = WhyNot();
        // Settings that can't be read are no first time: they may have said Tailscale only.
        if (!EverShared) Settings = ShareSettings.First;
        try { Settings = JsonSerializer.Deserialize<ShareSettings>(Store.Soon(() => File.ReadAllText(SettingsPath))) ?? Settings; }
        catch (Exception e) when (e is FileNotFoundException or DirectoryNotFoundException or JsonException) { }
        retry = ui.CreateTimer();
        retry.Interval = TimeSpan.FromSeconds(2);
        retry.Tick += (_, _) => { if (pipe is null) Dial(); if (pipe is null) Look(); };
    }

    /// The truth from Windows, not from what this window last did: the task
    /// can be there, and its engine fail to start, while no window is open.
    async void Look(bool now = false)
    {
        if (looking || (!now && DateTime.UtcNow - looked < TimeSpan.FromSeconds(10))) return;
        looking = true;
        looked = DateTime.UtcNow;
        bool there;
        try { there = await Task.Run(HostTask.Installed); }
        catch (System.ComponentModel.Win32Exception) { looking = false; return; }
        looking = false;
        if (there != Installed) quietSince = DateTime.UtcNow;
        var why = there && Status is null ? WhyNot() : null;
        // Windows tries again each minute, so give it more than one.
        var slow = there && Status is null && (why is not null || DateTime.UtcNow - quietSince > TimeSpan.FromSeconds(20));
        if (there == Installed && slow == longQuiet && why == whyNot) return;
        (Installed, longQuiet, whyNot) = (there, slow, why);
        Changed?.Invoke();
    }

    /// What the engine wrote when it couldn't start. It takes that away once it runs.
    string? WhyNot()
    {
        var file = new FileInfo(Path.Combine(Home, "why-not.txt"));
        try { return file.Exists && file.LastWriteTimeUtc > startedHere ? File.ReadAllText(file.FullName).Trim().TrimEnd('.') : null; }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return null; }
    }
    string? whyNot;
    DateTime startedHere = DateTime.MinValue; // what an earlier start said no longer counts

    public void Watch()
    {
        Dial();
        Look(now: true);
        retry.Start();
    }

    void Dial()
    {
        var p = new NamedPipeClientStream(".", PipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
        try { p.Connect(50); }
        catch (Exception e) when (e is TimeoutException or IOException) { p.Dispose(); return; }
        // The pipe's DACL keeps others out; this checks the other way, that the
        // engine answering is ours and not a squatter on the name.
        if (!ServerIsMe(p)) { p.Dispose(); return; }
        pipe = p;
        if (off) Send(new { cmd = "stop" });
        // Switched while an engine was starting: it may have come up as it was before.
        else if (sound is { } on) Send(new { cmd = "audio", on });
        _ = Task.Run(() => Read(p));
    }

    async Task Read(NamedPipeClientStream p)
    {
        using var reader = new StreamReader(p);
        try
        {
            while (await reader.ReadLineAsync() is { } line)
            {
                var status = JsonSerializer.Deserialize<ShareStatus>(line);
                ui.TryEnqueue(() => { if (off) return; Status = last = status; longQuiet = false; Changed?.Invoke(); });
            }
        }
        catch (IOException) { }
        ui.TryEnqueue(() => { pipe = null; Status = null; quietSince = DateTime.UtcNow; Changed?.Invoke(); Look(now: true); });
    }

    public void Send(object command)
    {
        if (pipe is null) return;
        var bytes = JsonSerializer.SerializeToUtf8Bytes(command);
        try { pipe.Write([.. bytes, (byte)'\n']); pipe.Flush(); }
        catch (IOException) { }
    }

    /// The earlier host's folder. LAMINAR_SHARE_OLD points a test profile at a copy.
    /// A test profile without one never looks at the real folder or its host.
    static string OldFolder => Environment.GetEnvironmentVariable("LAMINAR_SHARE_OLD")
        ?? (TestHome is not null ? Path.Combine(TestHome, "no-old-host")
            : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "laminar"));
    // A test profile records the task in task.json and never registers or starts it.
    static IHostTask HostTask => TestHome is null ? new LogonTask(TaskName) : new RecordedTask(Home);
    static string Engine => Path.Combine(AppContext.BaseDirectory, "laminar-host.exe");
    /// The one program that asks for an administrator: unsigned, Windows' question
    /// names it by its file. It runs the engine's set-up with the same words.
    public static string Setup => Path.Combine(AppContext.BaseDirectory, "Laminar Setup.exe"); // English
    /// Laminar Setup.exe's own failures are negative exit codes; -1 is a No.
    static string Broken => T("Setup failed. Reinstall Laminar.");

    public static ShareSettings? Existing() => new Move(OldFolder, Home, HostTask).Existing();

    /// Share on: carry over an existing host's pairings and settings, register
    /// the logon task, then hand over from the old host to it (see Move.cs).
    public async Task Start(ShareSettings settings)
    {
        Error = "";
        off = false;
        Settings = settings;
        startedHere = DateTime.UtcNow;
        whyNot = null;
        try
        {
            await Task.Run(() => new Move(OldFolder, Home, HostTask).Run(settings, Engine));
            // Switched off meanwhile: the task may have come after that.
            if (off) { Stop(); return; }
            if (TestHome is not null) Error = "Test profile: sharing isn’t started.";
            Installed = true;
        }
        catch (Exception e) { Error = F($"Couldn’t start sharing: {e.Message}"); }
        quietSince = DateTime.UtcNow;
        longQuiet = false;
        Changed?.Invoke();
        Look(now: true);
    }

    /// Windows Firewall lets viewers on this network in, or does after asking an
    /// administrator here. False when that was declined: sharing doesn't start then.
    /// The same question installs the display and controller drivers. They are asked
    /// for once, and sharing works without them.
    public static async Task<bool> OpenFirewall(ShareSettings settings)
    {
        if (TestHome is not null) return true;
        var missing = await Ran("--missing", settings.Lan, false);
        var shut = missing < 0 || (missing & 1) != 0;
        if (shut || (missing & 2) != 0 && !settings.Drivers)
        {
            var left = await Ran("--drivers", settings.Lan, true);
            shut = (left < 0 || (left & 1) != 0) && shut;
            settings.Drivers = true;
        }
        if (settings.Lan) settings.Firewall = !shut;
        return !shut || !settings.Lan;
    }

    public Task<Move.Permission> OpenPhoneFirewall() => TestHome is not null
        ? Task.FromResult(Move.Permission.Failed)
        : new Move(OldFolder, Home, HostTask).PhoneFirewall(Settings, () => Ran("--firewall", false, true));

    /// Runs laminar-host.exe for one answer, as an administrator if asked (Windows asks).
    static async Task<int> Ran(string what, bool lan, bool ask)
    {
        try
        {
            // Hidden: it would show an empty console window otherwise.
            var start = new ProcessStartInfo(ask ? Setup : Engine, (lan ? "--lan " : "") + what)
                { UseShellExecute = ask, CreateNoWindow = true, WindowStyle = ProcessWindowStyle.Hidden };
            if (ask) start.Verb = "runas";
            return await Finished(start);
        }
        catch (System.ComponentModel.Win32Exception e) { return e.NativeErrorCode == 1223 ? -1 : -2; }
    }

    /// The program's exit code. Starting it can take many seconds, while Windows checks a new
    /// file or asks its question, so never on the window's own thread: it would stand still.
    public static Task<int> Finished(ProcessStartInfo start) => Task.Run(() =>
    {
        using var p = Process.Start(start)!;
        p.WaitForExit();
        return p.ExitCode;
    });

    /// The display and controller drivers, for a PC where they were declined or are
    /// gone. The engine looks for them when it starts, so it starts again.
    public async Task<string?> InstallDrivers()
    {
        if (TestHome is not null) return "Test profile: nothing is installed.";
        var left = await Ran("--drivers", Settings.Lan, true);
        if (left < -1) return Broken;
        if (left < 0) return null;
        if ((left & 2) != 0) return T("Try again and choose Install if Windows asks.");
        if (Status is { Viewer: null }) await Restart(Settings);
        return (left & 4) != 0 ? T("Restart this PC to finish setup.") : null;
    }

    /// Change where viewers can reach this PC: the engine restarts with it,
    /// so a connected viewer reconnects.
    public async Task Apply(ShareSettings settings)
    {
        await OpenFirewall(settings);
        await Restart(settings);
    }

    public Task SetPage(bool on)
    {
        Settings.Page = on;
        return Restart(Settings);
    }

    async Task Restart(ShareSettings settings)
    {
        if (!On) { Settings = settings; return; }
        var mine = Busy is null;
        if (mine) Begin(T("Restarting sharing…"));
        try
        {
            await RestartNow(settings);
            // The page keeps what it showed until the engine answers again.
            for (var i = 0; i < 150 && On && Status is null && Error.Length == 0; i++) await Task.Delay(100);
        }
        finally { if (mine) End(); }
    }

    async Task RestartNow(ShareSettings settings)
    {
        if (Status is not null)
        {
            // Or its every-minute try could start the engine as it was. Start registers it again.
            try { HostTask.Remove(); }
            catch (Exception e) { Error = F($"Couldn’t apply this change: {e.Message}"); Changed?.Invoke(); return; }
            Send(new { cmd = "stop" });
            for (var i = 0; i < 50 && pipe is not null; i++) await Task.Delay(100);
        }
        await Start(settings);
    }

    /// Whether viewers hear this PC: at once, and from the next start on.
    public void Sound(bool on)
    {
        Settings.Audio = on;
        sound = on;
        Send(new { cmd = "audio", on });
        try { new Move(OldFolder, Home, HostTask).Save(Settings, Engine); }
        catch (Exception e) { Error = F($"Couldn’t save this setting: {e.Message}"); Changed?.Invoke(); }
    }

    /// Sharing wasn't started, or something wasn't set up, and why.
    public void Refuse(string why) { Error = why; Changed?.Invoke(); }
    /// Not a fault, but worth saying: it goes in the same place, without the red.
    public void Tell(string what) { told = what; Refuse(what); }
    string told = "";
    public bool Noted => Error.Length > 0 && Error == told;

    public void Stop()
    {
        Error = "";
        off = true;
        // The task first: it would start the engine again.
        try { HostTask.Remove(); Installed = false; }
        catch (Exception e) { Error = F($"Sharing may start again automatically: {e.Message}"); }
        Send(new { cmd = "stop" });
        Status = null;
        Changed?.Invoke();
        Look(now: true);
    }

    /// The firewall rule again, for a PC where it was declined or is gone. Also takes
    /// out the rules that block Laminar, which Windows adds after a Cancel.
    public async Task AllowFirewall()
    {
        await OpenFirewall(Settings);
        Send(new { cmd = "install", id = "firewall" });
    }

    /// The virtual microphone: laminar-host.exe --install-mic (through Laminar Setup.exe) with
    /// administrator rights (Windows asks), then the engine checks again.
    public async Task<string?> InstallMicrophone()
    {
        try
        {
            var start = new ProcessStartInfo(Setup, "--install-mic") { UseShellExecute = true, Verb = "runas", WindowStyle = ProcessWindowStyle.Hidden };
            var code = await Finished(start);
            Send(new { cmd = "install", id = "mic" });
            return code == 0 ? null : code < 0 ? Broken : T("Install Steam and try again.");
        }
        catch (System.ComponentModel.Win32Exception) { return null; } // declined at the Windows prompt
    }

    public string Summary => Status is null ? (!Installed ? T("Not sharing") : longQuiet ? (whyNot is null ? T("Not running yet") : T("Couldn’t start")) : T("Starting…"))
        : Status.Viewer is { } v ? F($"Sharing with {v}") : Unreachable is not null ? T("Unreachable")
        : Missing is not null ? T("Needs attention") : T("Sharing");

    /// The first thing sharing can't do without that isn't there. Not said while
    /// someone is connected, as it works for them.
    public ShareStep? Missing => Status is not { Viewer: null } ? null : Status.Steps.Find(s => !s.Done && !s.Optional);

    /// Why no viewer can reach this PC, or null when one can.
    public string? Unreachable => Status is not { Viewer: null, Addresses.Count: 0 } ? null : Status.Waiting switch
    {
        "tailscale" => T("Start Tailscale or share on local networks."),
        "network" => T("Connect this PC to a network."),
        "public" => T("Windows calls this network public. Turn on “Share on public networks” to share here."),
        "address" when Kept is null => T("The saved address is unavailable. Start Tailscale or share on local networks."),
        "address" => F($"{Kept} is unavailable. Start Tailscale or share on local networks."),
        "local" => T("Only this PC can connect."),
        _ => null,
    };

    /// What was set but isn't used, though viewers can reach this PC.
    public string? Note => Status is not { Viewer: null, Addresses.Count: > 0 } ? null : Status.Waiting switch
    {
        "public" => T("Windows calls this network public. Turn on “Share on public networks” to share here."),
        "address" when Kept is null => T("The saved address is unavailable. Use an address below."),
        "address" => F($"{Kept} is unavailable. Use an address below."),
        _ => null,
    };
    string? Kept => Settings.Bind.StartsWith("auto:") ? null : Settings.Bind.Split(':')[0];

    /// The line under the page's title.
    public string Line => Status is null
        ? !Installed ? T("Use this PC from other devices.")
            : whyNot is not null && longQuiet ? F($"Couldn’t start: {whyNot}. Windows will retry in a minute.")
            : longQuiet ? T("Not running yet. Windows will retry in a minute.") : T("Starting…")
        : Status.Viewer is { } v ? (Status.Stats.Length > 0 ? $"{v} · {Status.Stats}" : v)
        : Unreachable ?? (Missing is not { } m ? null
            : m.Id == "firewall" ? T("Windows Firewall is blocking Laminar.")
            : F($"Set up {m.Called} first.")) ?? Note ?? T("No device connected");

    public void Dispose() { retry.Stop(); pipe?.Dispose(); }

    // ---- The engine at the other end must run as this user.

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetNamedPipeServerProcessId(IntPtr pipe, out uint id);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr OpenProcess(uint access, bool inherit, uint id);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr h);

    static bool ServerIsMe(NamedPipeClientStream p)
    {
        if (!GetNamedPipeServerProcessId(p.SafePipeHandle.DangerousGetHandle(), out var pid)) return false;
        var process = OpenProcess(0x1000 /* QUERY_LIMITED_INFORMATION */, false, pid);
        if (process == IntPtr.Zero) return false;
        try
        {
            if (!OpenProcessToken(process, 0x0008 /* TOKEN_QUERY */, out var token)) return false;
            try { using var who = new WindowsIdentity(token); return who.User == WindowsIdentity.GetCurrent().User; }
            finally { CloseHandle(token); }
        }
        finally { CloseHandle(process); }
    }
}
