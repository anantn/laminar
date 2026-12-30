// Moving an existing host (C:\Users\NAME\laminar: laminar.exe started by
// start.cmd, pairings in phone.dpapi) to the app's sharing task. No WinUI
// here, so clients/windows/movetest can run it against scratch folders.
//
// Order, so that running it twice or stopping at any point is safe:
//   1. Copy the pairings and write the settings while the old host keeps
//      running. Each file is written whole or not at all.
//   2. Register the logon task (it does not start yet).
//   3. Stop the old host, then start the task. If starting fails, the old
//      host is started again.
// Stopped between 2 and 3: the old host still runs; Share-on again carries
// on. Stopped between stopping and starting: nothing runs until the app
// opens again (it starts the registered task) or the next sign-in.
// The old folder is never changed, so rolling back is: remove the task,
// run start.cmd.
using System.Diagnostics;
using System.Text.Json;

namespace Laminar;

/// How the engine is started; the page's choices. Kept in share.json.
public sealed class ShareSettings
{
    /// "auto:PORT": Tailscale while it runs, and this network if Lan. Else the one address to use.
    /// Saved settings that name none are from before 8789, and keep that PC's port.
    public string Bind { get => bind; set => bind = value.Length > 0 ? value : "auto:49790"; }
    string bind = "auto:8789"; // laminar_live::viewer::PORT
    public bool Control { get; set; } = true;
    public bool Audio { get; set; } = true;
    public bool VirtualDisplay { get; set; } = true;
    /// Listen on this network (Ethernet and Wi-Fi) too. On for a PC that shares
    /// for the first time (First). Settings that don't mention it mean no.
    public bool Lan { get; set; }
    public bool Page { get; set; }
    public static ShareSettings First => new() { Lan = true };
    /// Also on networks Windows marks Public (a café, a hotel). Off unless chosen.
    public bool PublicNetworks { get; set; }
    /// The app added its firewall rule, for sharing or pairing.
    public bool Firewall { get; set; }
    /// Windows was asked for the display and controller drivers once. Never again by itself.
    public bool Drivers { get; set; }

    public string[] Arguments
    {
        get
        {
            // The engine finds its own addresses and follows them (listen.rs), so
            // Tailscale installed later, or a new address, needs nothing here.
            // Control, sound and a display at the viewer's size are its defaults.
            return [
                "--share", "--bind", Bind,
                .. Lan ? new[] { PublicNetworks ? "--lan-public" : "--lan" } : [],
                .. Page ? new[] { "--page", "0" } : [],
                .. VirtualDisplay ? [] : new[] { "--primary" },
                .. Control ? [] : new[] { "--view-only" },
                .. Audio ? [] : new[] { "--no-audio" },
            ];
        }
    }

    /// The flags of an existing start.cmd, so moving to the app keeps them.
    public static ShareSettings FromCommand(string text)
    {
        var words = text.Split((char[])[' ', '\t', '\r', '\n'], StringSplitOptions.RemoveEmptyEntries);
        var s = new ShareSettings
        {
            Control = !words.Contains("--view-only"),
            Audio = !words.Contains("--no-audio"),
            VirtualDisplay = !words.Contains("--primary") && !words.Contains("--output"),
            Lan = words.Contains("--lan") || words.Contains("--lan-public"),
            Page = words.Contains("--page"),
            PublicNetworks = words.Contains("--lan-public"),
        };
        var at = Array.IndexOf(words, "--bind");
        if (at >= 0 && at + 1 < words.Length) s.Bind = words[at + 1];
        return s;
    }
}

public interface IHostTask
{
    void Register(string exe, string arguments, string workingFolder);
    void Start();
    void Remove();
    /// The task is there, so sharing is on or will be by itself.
    bool Installed();
}

public sealed class Move(string old, string home, IHostTask task)
{
    public enum Permission { Yes, No, Failed }

    // The uninstaller needs to know even if the app exits while Setup runs.
    // Creating share.json would skip the old host's settings on first share.
    public async Task<Permission> PhoneFirewall(ShareSettings settings, Func<Task<int>> run)
    {
        var marker = Path.Combine(home, "firewall");
        try
        {
            var first = !File.Exists(SettingsPath) && !File.Exists(marker);
            if (first) { Directory.CreateDirectory(home); File.WriteAllText(marker, ""); }
            var result = await run();
            if (result == 0) { settings.Firewall = true; return Permission.Yes; }
            if (first) File.Delete(marker);
            return result == -1 ? Permission.No : Permission.Failed;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return Permission.Failed; }
    }

    public List<string> Log { get; } = [];
    public string Vault => Path.Combine(home, "phone.dpapi");
    public string SettingsPath => Path.Combine(home, "share.json");

    /// The old host's flags, from its start.cmd.
    public ShareSettings? Existing()
    {
        var start = Path.Combine(old, "start.cmd");
        return File.Exists(start) ? ShareSettings.FromCommand(File.ReadAllText(start)) : null;
    }

    static readonly object saving = new();

    /// The settings, and the task with them. An engine that runs is left alone.
    /// One at a time: sharing starts beside the window, where the sound can be switched
    /// meanwhile. Whoever comes last writes the settings as they are by then.
    public void Save(ShareSettings settings, string engine)
    {
        lock (saving)
        {
            WriteWhole(SettingsPath, JsonSerializer.Serialize(settings));
            task.Register(engine, string.Join(' ', settings.Arguments), home);
        }
        Log.Add("task registered");
    }

    public void Run(ShareSettings settings, string engine)
    {
        Directory.CreateDirectory(home);
        CopyOnce(Path.Combine(old, "phone.dpapi"), Vault);
        Save(settings, engine);
        var stopped = StopOld();
        try
        {
            task.Start();
            Log.Add("task started");
        }
        catch when (stopped > 0)
        {
            StartOld();
            throw;
        }
    }

    /// The old host's processes: its laminar.exe and the cmd.exe running start.cmd.
    public List<Process> OldHost(string program = "laminar.exe")
    {
        var exe = Path.GetFullPath(Path.Combine(old, program));
        var found = new List<Process>();
        foreach (var p in Process.GetProcesses())
        {
            try
            {
                if (string.Equals(p.MainModule?.FileName, exe, StringComparison.OrdinalIgnoreCase)) found.Add(p);
            }
            catch (Exception e) when (e is System.ComponentModel.Win32Exception or InvalidOperationException) { }
        }
        return found;
    }

    int StopOld()
    {
        var old = OldHost();
        foreach (var p in old)
        {
            // start.cmd's cmd.exe first: once laminar.exe is gone it would
            // reach "pause" and wait forever.
            if (Parent(p) is { } cmd && cmd.ProcessName.Equals("cmd", StringComparison.OrdinalIgnoreCase))
                try { cmd.Kill(); } catch (InvalidOperationException) { }
            // Only the host: its guard is a child that puts the displays back.
            try { p.Kill(); p.WaitForExit(5000); } catch (InvalidOperationException) { }
        }
        // The new host can't start while the guard does that.
        foreach (var guard in OldHost("laminar-guard.exe")) guard.WaitForExit(20000);
        Log.Add($"old host stopped ({old.Count})");
        return old.Count;
    }

    [System.Runtime.InteropServices.DllImport("ntdll.dll")]
    static extern int NtQueryInformationProcess(IntPtr process, int cls, ref Basic info, int size, out int length);
    struct Basic { public IntPtr Reserved1, Peb, Reserved2a, Reserved2b, Id, Parent; }

    static Process? Parent(Process p)
    {
        try
        {
            var info = new Basic();
            if (NtQueryInformationProcess(p.Handle, 0, ref info, System.Runtime.InteropServices.Marshal.SizeOf(info), out _) != 0) return null;
            var parent = Process.GetProcessById((int)info.Parent);
            // A reused id would belong to a process started after this one.
            return parent.StartTime <= p.StartTime ? parent : null;
        }
        catch (Exception e) when (e is ArgumentException or InvalidOperationException or System.ComponentModel.Win32Exception) { return null; }
    }

    void StartOld()
    {
        Process.Start(new ProcessStartInfo("cmd.exe", $"/c \"{Path.Combine(old, "start.cmd")}\"")
        {
            WorkingDirectory = old,
            UseShellExecute = false,
            CreateNoWindow = true,
        });
        Log.Add("old host started again");
    }

    void CopyOnce(string from, string to)
    {
        if (File.Exists(to)) { Log.Add("pairings already here"); return; }
        if (!File.Exists(from)) { Log.Add("no pairings to carry over"); return; }
        var part = to + ".part";
        File.Copy(from, part, overwrite: true);
        File.Move(part, to);
        Log.Add("pairings copied");
    }

    static void WriteWhole(string path, string text)
    {
        var part = path + ".part";
        File.WriteAllText(part, text);
        File.Move(part, path, overwrite: true);
    }
}

/// A test profile's task: written down, never registered or started.
public sealed class RecordedTask(string home) : IHostTask
{
    string File => Path.Combine(home, "task.json");
    public void Register(string exe, string arguments, string workingFolder) =>
        System.IO.File.WriteAllText(File, JsonSerializer.Serialize(new { exe, arguments, workingFolder, started = false }));
    public void Start()
    {
        if (!System.IO.File.Exists(File)) throw new InvalidOperationException("no task");
        System.IO.File.WriteAllText(File, System.IO.File.ReadAllText(File).Replace("\"started\":false", "\"started\":true"));
    }
    public void Remove() => System.IO.File.Delete(File);
    public bool Installed() => System.IO.File.Exists(File);
}

/// The real task: a per-user logon task, not a service, so the engine runs in
/// the interactive session it captures. Task Scheduler doesn't notice a crash
/// (its restart setting is for a task that can't start), so it also tries every
/// minute, which does nothing while the engine runs. Whoever ends the engine for
/// good removes the task first.
public sealed class LogonTask(string name) : IHostTask
{
    public void Register(string exe, string arguments, string workingFolder) => PowerShell(
        // The engine is a console program. Started on its own it would open a
        // window, and closing that would end sharing.
        $"$a = New-ScheduledTaskAction -Execute 'conhost.exe' -Argument '--headless \"{Q(exe)}\" {Q(arguments)}' -WorkingDirectory '{Q(workingFolder)}'; " +
        "$t = @((New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME), " +
        "(New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 1))); " +
        "$p = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited; " +
        "$s = New-ScheduledTaskSettingsSet -ExecutionTimeLimit 0 -MultipleInstances IgnoreNew -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries; " +
        $"Register-ScheduledTask -TaskName '{Q(name)}' -Action $a -Trigger $t -Principal $p -Settings $s -Force | Out-Null");

    public void Start() => PowerShell($"Start-ScheduledTask -TaskName '{Q(name)}'");

    /// Throws if the task is still there: it would start the engine again.
    public void Remove() => PowerShell(
        $"Unregister-ScheduledTask -TaskName '{Q(name)}' -Confirm:$false -ErrorAction SilentlyContinue; " +
        $"if (Get-ScheduledTask -TaskName '{Q(name)}' -ErrorAction SilentlyContinue) " +
        "{ [Console]::Error.Write('Windows kept the task'); exit 1 }; exit 0");

    /// A tenth of a second, so never on the window's own thread.
    public bool Installed()
    {
        var start = new ProcessStartInfo("schtasks.exe") { UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true, RedirectStandardError = true };
        foreach (var a in new[] { "/Query", "/TN", name }) start.ArgumentList.Add(a);
        using var p = Process.Start(start)!;
        p.StandardOutput.ReadToEnd();
        p.WaitForExit();
        return p.ExitCode == 0;
    }

    static string Q(string s) => s.Replace("'", "''");

    static void PowerShell(string script)
    {
        var start = new ProcessStartInfo("powershell.exe")
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardError = true,
        };
        foreach (var a in new[] { "-NoProfile", "-NonInteractive", "-Command", script }) start.ArgumentList.Add(a);
        using var p = Process.Start(start)!;
        var error = p.StandardError.ReadToEnd();
        p.WaitForExit();
        if (p.ExitCode != 0) throw new InvalidOperationException(error.Trim());
    }
}
