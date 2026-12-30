// Runs Move.cs against scratch copies of an old host folder. The old host is
// a stand-in (ping.exe copied as laminar.exe), so nothing real is stopped,
// registered or started. Optional argument: a folder holding copies of a real
// start.cmd and phone.dpapi, checked as the last case. Or --task: about four
// minutes with the real Task Scheduler and a stand-in engine, under a name of
// its own.
using System.Diagnostics;
using System.Security.Cryptography;
using Laminar;

var root = Path.Combine(Path.GetTempPath(), $"laminar-movetest-{Environment.ProcessId}");
var failures = 0;
void Check(bool ok, string what)
{
    Console.WriteLine($"{(ok ? "ok  " : "FAIL")} {what}");
    if (!ok) failures++;
}

const string Flags = "--virtual --control --audio --bind 100.64.0.23:49790";

string Old(string name, byte[]? vault = null)
{
    var old = Path.Combine(root, name, "old");
    Directory.CreateDirectory(old);
    File.Copy(Path.Combine(Environment.SystemDirectory, "PING.EXE"), Path.Combine(old, "laminar.exe"));
    // The stand-in ignores the host's flags; the line keeps them for Existing().
    File.WriteAllText(Path.Combine(old, "start.cmd"),
        $"@echo off\r\ncd /d \"%~dp0\"\r\nlaminar.exe -n 600 127.0.0.1 >nul & rem {Flags} %*\r\n");
    File.WriteAllBytes(Path.Combine(old, "phone.dpapi"), vault ?? RandomNumberGenerator.GetBytes(900));
    return old;
}

Process RunOld(string old)
{
    var shell = Process.Start(new ProcessStartInfo("cmd.exe", $"/c \"{Path.Combine(old, "start.cmd")}\"")
    { WorkingDirectory = old, UseShellExecute = false, CreateNoWindow = true })!;
    var m = new Move(old, old, new FakeTask());
    for (var i = 0; i < 50 && m.OldHost().Count == 0; i++) Thread.Sleep(100);
    return shell;
}

string Hash(string folder) => string.Join(",", Directory.GetFiles(folder).Order()
    .Select(f => Path.GetFileName(f) + ":" + Convert.ToHexString(SHA256.HashData(File.ReadAllBytes(f)))));

bool Running(Move m) { Thread.Sleep(300); return m.OldHost().Count > 0; }

// Where viewers can reach the PC: an old start.cmd keeps Tailscale only, one
// with --lan keeps it, settings saved before the choice read as off, and a
// PC that shares for the first time is on this network too.
{
    var old = ShareSettings.FromCommand($"laminar.exe {Flags} %*");
    Check(!old.Lan && !old.Arguments.Contains("--lan"), "an old host keeps listening on its one address");
    var lan = ShareSettings.FromCommand($"laminar.exe {Flags} --lan %*");
    Check(lan.Lan && lan.Arguments.Contains("--lan") && !lan.Arguments.Contains("--lan-public"), "--lan is carried over");
    var saved = System.Text.Json.JsonSerializer.Deserialize<ShareSettings>("""{"Bind":"100.64.0.23:49790","Control":true}""")!;
    Check(!saved.Lan, "settings saved before the choice read as Tailscale only");
    Check(!saved.Page && !saved.Arguments.Contains("--page"), "old settings keep the browser page off");
    var fresh = ShareSettings.First;
    Check(!fresh.Page && !fresh.Arguments.Contains("--page"), "the browser page starts off");
    string At(ShareSettings s) => s.Arguments[Array.IndexOf(s.Arguments, "--bind") + 1];
    Check(fresh.Arguments.Contains("--lan") && !fresh.Arguments.Contains("--lan-public") && At(fresh) == "auto:8789", $"a new install is on this network too: {At(fresh)}");
    fresh.Page = true;
    fresh.Lan = false;
    Check(!fresh.Arguments.Any(a => a.StartsWith("--lan")) && At(fresh) == "auto:8789", $"until Tailscale only is chosen: {At(fresh)}");
    var again = System.Text.Json.JsonSerializer.Deserialize<ShareSettings>(System.Text.Json.JsonSerializer.Serialize(fresh))!;
    Check(At(again) == "auto:8789", $"and is kept when saved: {At(again)}");
    Check(again.Page && again.Arguments[3..].SequenceEqual(["--page", "0"]), "the browser page is kept when saved");
    var before = System.Text.Json.JsonSerializer.Deserialize<ShareSettings>("""{"Bind":"","Control":true}""")!;
    Check(At(before) == "auto:49790", $"a PC from before 8789 keeps its port: {At(before)}");
    fresh.Lan = true;
    fresh.PublicNetworks = true;
    Check(fresh.Arguments.Contains("--lan-public"), "public networks only when chosen");
    var off = new ShareSettings { Control = false, Audio = false, VirtualDisplay = false };
    Check(off.Arguments[3..].SequenceEqual(["--primary", "--view-only", "--no-audio"]), $"what is off is said: {string.Join(' ', off.Arguments)}");
    off.Page = true;
    var kept = ShareSettings.FromCommand(string.Join(' ', off.Arguments));
    Check(kept is { Control: false, Audio: false, VirtualDisplay: false, Page: true }, "the page and other choices are kept when read back");
    Check(ShareSettings.FromCommand("laminar.exe --bind 100.64.0.23:49790") is { Control: true, Audio: true, VirtualDisplay: true }, "an old host's defaults are kept");
}
if (args is ["--task"]) return RealTask();
try
{
    {
        var home = Path.Combine(root, "phone");
        var task = new FakeTask();
        var m = new Move(Old("phone"), home, task);
        var marker = Path.Combine(home, "firewall");
        var settings = ShareSettings.First;
        Task<Move.Permission> Ask(int code) => m.PhoneFirewall(settings, () =>
        {
            Check(File.Exists(marker), "uninstall knows before Setup runs");
            return Task.FromResult(code);
        });
        Check(await Ask(-1) == Move.Permission.No && !File.Exists(marker), "declined, nothing added");
        Check(await Ask(1) == Move.Permission.Failed && !File.Exists(marker), "failed, nothing added");
        Check(await Ask(0) == Move.Permission.Yes && File.Exists(marker), "uninstall removes the rule before first share");
        Check(settings.Firewall && !settings.Drivers && !File.Exists(m.SettingsPath) && !task.Calls.Any(),
            "no drivers, sharing settings or task");
        Check(m.Existing() is { Lan: false }, "first share can still take the old settings");
    }
    {
        Console.WriteLine("A. First move while the old host runs");
        var old = Old("a"); var home = Path.Combine(root, "a", "home");
        var shell = RunOld(old); var before = Hash(old);
        var task = new FakeTask();
        var m = new Move(old, home, task);
        Check(Running(m), "stand-in old host is running");
        var settings = m.Existing()!;
        Check(settings is { Control: true, Audio: true, VirtualDisplay: true, Bind: "100.64.0.23:49790" }, "settings taken from start.cmd");
        m.Run(settings, @"C:\App\laminar-host.exe");
        Check(File.ReadAllBytes(m.Vault).SequenceEqual(File.ReadAllBytes(Path.Combine(old, "phone.dpapi"))), "pairings copied byte for byte");
        Check(task.Calls.SequenceEqual(["register", "start"]), "task registered, then started");
        Check(task.Arguments == "--share --bind 100.64.0.23:49790", $"engine arguments: {task.Arguments}");
        Check(task.Folder == home, "engine runs in the app's folder");
        Check(!Running(m), "old host stopped");
        Check(shell.WaitForExit(3000), "start.cmd's shell stopped too (no stuck pause)");
        Check(Hash(old) == before, "old folder untouched (rollback = run start.cmd)");
        Check(!Directory.GetFiles(home, "*.part").Any(), "no partial files left");
        Console.WriteLine("   " + string.Join("; ", m.Log));

        Console.WriteLine("B. Share-on again");
        File.WriteAllBytes(m.Vault, [1, 2, 3]); // pairings made since the move
        RunOld(old);
        // A stand-in guard, three seconds from done.
        File.Copy(Path.Combine(old, "laminar.exe"), Path.Combine(old, "laminar-guard.exe"));
        var guard = Process.Start(new ProcessStartInfo(Path.Combine(old, "laminar-guard.exe"), "-n 4 127.0.0.1") { UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true })!;
        var again = new Move(old, home, task);
        again.Run(settings, @"C:\App\laminar-host.exe");
        Check(guard.HasExited && guard.ExitCode == 0, "the guard finished with the displays first");
        Check(File.ReadAllBytes(m.Vault).SequenceEqual(new byte[] { 1, 2, 3 }), "newer pairings not overwritten by the old ones");
        Check(task.Calls.SequenceEqual(["register", "start", "register", "start"]), "task re-registered and started");
        Check(!Running(again), "an old host started by hand is stopped again");
        Console.WriteLine("   " + string.Join("; ", again.Log));
    }
    {
        Console.WriteLine("C. Stopped before the task is registered");
        var old = Old("c"); var home = Path.Combine(root, "c", "home");
        RunOld(old);
        var task = new FakeTask { FailRegister = true };
        var m = new Move(old, home, task);
        try { m.Run(m.Existing()!, "x.exe"); Check(false, "should have stopped"); } catch (InvalidOperationException) { }
        Check(Running(m), "old host still running");
        Check(File.Exists(m.Vault) && File.Exists(m.SettingsPath), "pairings and settings already in place");
        task.FailRegister = false;
        new Move(old, home, task).Run(m.Existing()!, "x.exe");
        Check(task.Calls.SequenceEqual(["register", "start"]) && !Running(m), "running it again finishes the move");
    }
    {
        Console.WriteLine("D. The new task fails to start");
        var old = Old("d"); var home = Path.Combine(root, "d", "home");
        RunOld(old);
        var task = new FakeTask { FailStart = true };
        var m = new Move(old, home, task);
        try { m.Run(m.Existing()!, "x.exe"); Check(false, "should have failed"); } catch (InvalidOperationException) { }
        Check(Running(m), "old host started again");
        Console.WriteLine("   " + string.Join("; ", m.Log));
    }
    {
        Console.WriteLine("E. A copy cut off halfway");
        var old = Old("e"); var home = Path.Combine(root, "e", "home");
        Directory.CreateDirectory(home);
        File.WriteAllBytes(Path.Combine(home, "phone.dpapi.part"), [9, 9]);
        var m = new Move(old, home, new FakeTask());
        m.Run(m.Existing()!, "x.exe");
        Check(File.ReadAllBytes(m.Vault).SequenceEqual(File.ReadAllBytes(Path.Combine(old, "phone.dpapi"))), "the whole vault is copied, not the leftover");
        Check(m.Log.Contains("old host stopped (0)"), "no old host running: nothing stopped");
    }
    {
        Console.WriteLine("The sound switched again and again while sharing starts");
        var old = Old("g"); var home = Path.Combine(root, "g", "home");
        Directory.CreateDirectory(home);
        var task = new FakeTask { Slow = true };
        var settings = new ShareSettings();
        Exception? wrong = null;
        var start = Task.Run(() => { for (var i = 0; i < 20; i++) new Move(old, home, task).Run(settings, "x.exe"); });
        try
        {
            for (var i = 0; i < 40; i++) { settings.Audio = !settings.Audio; new Move(old, home, task).Save(settings, "x.exe"); }
            start.Wait();
        }
        catch (Exception e) { wrong = e; }
        try { start.Wait(); } catch (AggregateException e) { wrong ??= e; }
        Check(wrong is null, $"neither fails{(wrong is null ? "" : ": " + wrong.GetBaseException().Message)}");
        Check(task.Most == 1, $"one registers the task at a time: {task.Most}");
        var saved = System.Text.Json.JsonSerializer.Deserialize<ShareSettings>(File.ReadAllText(Path.Combine(home, "share.json")))!;
        Check(saved.Audio == settings.Audio && task.Arguments == string.Join(' ', settings.Arguments), "the last choice is saved and in the task");
    }
    if (args.Length > 0)
    {
        Console.WriteLine($"F. Copies of a real host folder ({args[0]})");
        var old = Path.Combine(root, "f", "old"); var home = Path.Combine(root, "f", "home");
        Directory.CreateDirectory(old);
        foreach (var f in new[] { "start.cmd", "phone.dpapi" }) File.Copy(Path.Combine(args[0], f), Path.Combine(old, f));
        var task = new FakeTask();
        var m = new Move(old, home, task);
        var s = m.Existing()!;
        Console.WriteLine($"   start.cmd → bind {s.Bind}, virtual {s.VirtualDisplay}, control {s.Control}, audio {s.Audio}");
        m.Run(s, @"C:\App\laminar-host.exe");
        Check(File.ReadAllBytes(m.Vault).SequenceEqual(File.ReadAllBytes(Path.Combine(old, "phone.dpapi"))), "real pairings copied byte for byte");
        Console.WriteLine($"   engine: {task.Arguments}");
        Console.WriteLine("   " + string.Join("; ", m.Log));
    }
}
finally
{
    foreach (var p in Process.GetProcesses())
        try { if (p.MainModule?.FileName.StartsWith(root, StringComparison.OrdinalIgnoreCase) == true) p.Kill(); } catch { }
    Thread.Sleep(300);
    try { Directory.Delete(root, recursive: true); } catch (IOException) { }
}
Console.WriteLine(failures == 0 ? "all passed" : $"{failures} failed");
return failures == 0 ? 0 : 1;

// Back after a crash, and off for good once switched off.
int RealTask()
{
    var home = Path.Combine(root, "task"); var exe = Path.Combine(home, "laminar.exe");
    Directory.CreateDirectory(home);
    File.Copy(Path.Combine(Environment.SystemDirectory, "PING.EXE"), exe);
    var task = new LogonTask("Laminar Share Test");
    var engine = new Move(home, home, task);
    int? Pid() => engine.OldHost().FirstOrDefault()?.Id;
    int? Within(int seconds)
    {
        for (var i = 0; i < seconds * 2; i++) { if (Pid() is { } id) return id; Thread.Sleep(500); }
        return null;
    }
    void Crash() { foreach (var p in engine.OldHost()) { p.Kill(); p.WaitForExit(5000); } }
    try
    {
        task.Remove();
        Check(!task.Installed(), "removing a task that isn't there is no error");
        task.Register(exe, "-n 3600 127.0.0.1", home);
        Check(task.Installed(), "the task is seen, so the switch shows on");
        task.Start();
        var first = Within(10);
        Check(first is not null, "started");
        Thread.Sleep(65_000);
        Check(Pid() == first && engine.OldHost().Count == 1, "the every-minute try leaves a running engine alone");
        Crash();
        Check(Within(75) is not null, "back within 75 s of a crash");
        task.Remove(); // what the switch does, then it ends the engine
        Crash();
        Check(Within(130) is null, "switched off: still off after 130 s");
        Check(!task.Installed(), "no task is left to start it at the next sign-in");
    }
    finally
    {
        task.Remove();
        Crash();
        Thread.Sleep(300);
        try { Directory.Delete(root, recursive: true); } catch (IOException) { }
    }
    Console.WriteLine(failures == 0 ? "all passed" : $"{failures} failed");
    return failures == 0 ? 0 : 1;
}

sealed class FakeTask : IHostTask
{
    public List<string> Calls { get; } = [];
    public bool FailRegister, FailStart, Slow;
    public int Most;
    int inside;
    public string Arguments = "", Folder = "";
    public void Register(string exe, string arguments, string workingFolder)
    {
        if (FailRegister) throw new InvalidOperationException("register cut off");
        if (Slow)
        {
            Most = Math.Max(Most, Interlocked.Increment(ref inside));
            Thread.Sleep(5);
            Interlocked.Decrement(ref inside);
        }
        lock (Calls) Calls.Add("register");
        Arguments = arguments; Folder = workingFolder;
    }
    public void Start() { if (FailStart) throw new InvalidOperationException("start failed"); lock (Calls) Calls.Add("start"); }
    public void Remove() => Calls.Add("remove");
    public bool Installed() => Calls.LastOrDefault() != "remove" && Calls.Count > 0;
}
