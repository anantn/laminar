using System.Diagnostics;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Laminar;

/// The devices that may use this PC's lock screen, sign-in screen and permission
/// prompts. A service of its own does that, which is there only
/// once a device was let in. Everything about it is an administrator's to change:
/// here we only read its list and start laminar-allow.exe, for which Windows asks.
static class LetIn
{
    public sealed class Device
    {
        [JsonPropertyName("id")] public uint Id { get; set; }
        [JsonPropertyName("name")] public string Name { get; set; } = "";
    }
    sealed class Known
    {
        [JsonPropertyName("devices")] public List<Device> Devices { get; set; } = [];
    }

    static string Program => Path.Combine(AppContext.BaseDirectory, "laminar-allow.exe");
    static string List => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Laminar", "allowed.json"); // English
    /// For screenshots: made-up devices, never those of the PC that draws them.
    static bool Shot => MainWindow.Argument("shot") is not null;
    /// What the service's setup put there. Only administrators can change it.
    static string Installed => Path.Combine(Path.GetDirectoryName(List)!, "laminar-allow.exe"); // English
    /// Also without the program beside us: the service may be there and let people in.
    public static bool Here => Shot || File.Exists(Program) || File.Exists(Installed) || File.Exists(List);

    static string Sid => System.Security.Principal.WindowsIdentity.GetCurrent().User!.Value;
    public static bool Login => Shot ? MainWindow.Argument("screen") is "share-more" or "share-off-let-in" : Open(Path.Combine(Path.GetDirectoryName(List)!, "Paired", Sid)); // English
    // Switched off while a program had a file in it open, the folder stays, closed to everybody.
    static bool Open(string folder) { try { Directory.GetFileSystemEntries(folder); return true; } catch (Exception) { return false; } }

    // Cancellation happens before Windows starts the elevated program.
    public static async Task<int> Switch(bool on, string? key = null)
    {
        if (key != null && !System.Text.RegularExpressions.Regex.IsMatch(key, @"\A[A-Za-z0-9+/]{43}=\z")) return 1;
        var words = key == null ? (on ? "on " : "off ") + Sid : $"prompts {Sid} {key}";
        try
        {
            return (await Share.Finished(new ProcessStartInfo(File.Exists(Share.Setup) ? Share.Setup : Installed, words)
            {
                UseShellExecute = true, Verb = "runas", WindowStyle = ProcessWindowStyle.Hidden,
            })) switch { 0 => 0, 2 => 2, _ => 1 };
        }
        catch (System.ComponentModel.Win32Exception e) { return e.NativeErrorCode == 1223 ? 2 : 1; }
    }

    /// Null when there is a list but it can't be read: then nobody can say who is let in,
    /// and that must never look like nobody.
    public static List<Device>? Devices()
    {
        if (Shot) return MainWindow.Argument("screen") is "share-let-in" or "share-off-let-in" ? [new() { Id = 1, Name = "Sam’s iPhone" }] : [];
        try
        {
            var devices = JsonSerializer.Deserialize<Known>(File.ReadAllText(List))?.Devices;
            return devices?.Any(d => d?.Name is null) == false ? devices : null;
        }
        catch (Exception e) when (e is FileNotFoundException or DirectoryNotFoundException) { return []; }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or JsonException) { return null; }
    }

    /// The service's copy of the programs is older than ours, and an administrator has to renew it.
    public static async Task<bool> Old() =>
        !Shot && (Login || Devices() is { Count: > 0 }) && await Version(Installed) < await Version(Program);
    static async Task<int> Version(string program)
    {
        try
        {
            using var p = Process.Start(new ProcessStartInfo(program, "version") { CreateNoWindow = true, RedirectStandardOutput = true })!;
            var told = await p.StandardOutput.ReadToEndAsync();
            return int.TryParse(told, out var n) ? n : 0; // one from before they had numbers
        }
        catch (System.ComponentModel.Win32Exception) { return 0; }
    }

    /// Waits until it has ended. Laminar Setup.exe is a console program, so it starts
    /// hidden for every word.
    /// True when it wasn't started because it isn't the one that came with this app.
    public static async Task<bool> Run(string words)
    {
        try
        {
            // Laminar Setup.exe starts laminar-allow.exe with these words, so that
            // Windows' question names Laminar.
            // Without ours the installed one can still take devices off the list.
            var ours = File.Exists(Program) && File.Exists(Share.Setup) || words == "setup";
            return await Share.Finished(new ProcessStartInfo(ours ? Share.Setup : Installed, words)
            {
                UseShellExecute = true,
                Verb = "runas",
                WindowStyle = ProcessWindowStyle.Hidden,
            }) is -7 or -4;
        }
        catch (System.ComponentModel.Win32Exception e) { return e.NativeErrorCode != 1223; } // 1223: declined at the Windows prompt
    }
}
