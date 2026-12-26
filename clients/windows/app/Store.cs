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
        try { return JsonSerializer.Deserialize<Store>(File.ReadAllText(FilePath), Json) ?? new(); }
        catch (Exception e) when (e is FileNotFoundException or JsonException) { return new(); }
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
        try
        {
            var current = Load();
            edit(current);
            var temp = FilePath + ".tmp";
            File.WriteAllText(temp, JsonSerializer.Serialize(current, Json));
            File.Move(temp, FilePath, overwrite: true);
            (Computers, Preferences) = (current.Computers, current.Preferences);
        }
        finally { gate.ReleaseMutex(); }
    }

    public static string[] SessionArgs(string address, Preferences p)
    {
        var args = new List<string> { $"--session={address}" };
        if (p.FrameRate > 0) args.Add($"--game-hz={p.FrameRate}");
        return [.. args];
    }
}
