using System.Text.Json;
using System.Text.Json.Serialization;

namespace Laminar;

/// What the app keeps for each computer. Pairing secrets (computers.dpapi) and what
/// to connect with (ui.json, the same choices as in More) stay with laminar-viewer.exe.
public sealed class Options
{
    public string Nickname { get; set; } = "";
    public DateTimeOffset? LastConnected { get; set; }

    // The connect choices were here until 2026-12-23. The viewer takes them over once.
    public bool? Mute { get; set; }
    public bool? HostScreen { get; set; }
    public string[][]? Launchers { get; set; }
    public string? StartIn { get; set; }
    public int? MaxMbps { get; set; }

    public object? Old()
    {
        if (Mute is null && HostScreen is null && Launchers is null && StartIn is null && MaxMbps is null) return null;
        var old = new { Mute, HostScreen, Launchers, StartIn, MaxMbps };
        (Mute, HostScreen, Launchers, StartIn, MaxMbps) = (null, null, null, null, null);
        return old;
    }
}

public sealed class Preferences
{
    /// 0 is automatic; 60 or 120 asks game streams for that rate.
    public int FrameRate { get; set; }
}

public sealed class Store
{
    public Dictionary<string, Options> Computers { get; set; } = [];
    public Preferences Preferences { get; set; } = new();

    /// Beside the app. The installer replaces that folder with each update, so an installed
    /// copy has a folder of its own, as laminar-viewer.exe does (windows.rs).
    public static readonly string Folder = Own();
    static string Own()
    {
        if (!File.Exists(Path.Combine(AppContext.BaseDirectory, "Remove Laminar.exe"))) return AppContext.BaseDirectory; // English
        return Directory.CreateDirectory(Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Laminar", "Viewer")).FullName; // English
    }
    static string FilePath => Path.Combine(Folder, "app.json");
    static readonly JsonSerializerOptions Json = new()
    {
        WriteIndented = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
    };

    public static Store Load()
    {
        try { return Read(); }
        catch (Exception e) when (Held(e) || e is JsonException) { return new(); }
    }

    static Store Read()
    {
        try { return JsonSerializer.Deserialize<Store>(Soon(() => File.ReadAllText(FilePath)), Json) ?? throw new JsonException(); }
        catch (FileNotFoundException) { return new(); }
    }

    /// A file that is no longer JSON is never written over, nor is one put aside before it.
    static Store Aside()
    {
        var free = Enumerable.Range(0, int.MaxValue).Select(i => Path.Combine(Folder, i == 0 ? "app.bad" : $"app.bad{i}")).First(f => !File.Exists(f));
        Soon(() => { File.Move(FilePath, free); return true; });
        return new();
    }

    /// Another program, such as a virus scanner or a backup, may hold a file for a moment.
    static bool Held(Exception e) => e is UnauthorizedAccessException or (IOException and not FileNotFoundException and not DirectoryNotFoundException);
    internal static T Soon<T>(Func<T> act)
    {
        for (int tries = 0; ; tries++)
        {
            try { return act(); }
            catch (Exception e) when (tries < 20 && Held(e)) { Thread.Sleep(25); }
        }
    }

    public Options For(string address)
    {
        if (!Computers.TryGetValue(address, out var options))
            Computers[address] = options = new Options();
        return options;
    }

    public void Change(Action<Store> edit)
    {
        using var gate = new Mutex(false, @"Local\Laminar.Viewer.Store");
        try { gate.WaitOne(); }
        catch (AbandonedMutexException) { }
        Store? current = null;
        try
        {
            try { current = Read(); }
            catch (JsonException) { current = Aside(); }
            edit(current);
            (Computers, Preferences) = (current.Computers, current.Preferences);
            var temp = FilePath + ".tmp";
            var text = JsonSerializer.Serialize(current, Json);
            Soon(() => { File.WriteAllText(temp, text); File.Move(temp, FilePath, overwrite: true); return true; });
        }
        // Held for longer: the change shows, but isn't saved. Never a reason for the app to close.
        catch (Exception e) when (Held(e)) { App.Log(e); if (current is null) edit(this); }
        finally { gate.ReleaseMutex(); }
    }

    public static string[] SessionArgs(string address, Preferences p)
    {
        var args = new List<string> { $"--session={address}" };
        if (p.FrameRate > 0) args.Add($"--game-hz={p.FrameRate}");
        return [.. args];
    }
}
