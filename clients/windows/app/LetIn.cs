using System.Diagnostics;
using System.Text.Json;

namespace Laminar;

/// Only the elevated helper changes remote sign-in.
static class LetIn
{
    static string Program => Path.Combine(AppContext.BaseDirectory, "laminar-allow.exe");
    static string List => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Laminar", "allowed.json"); // English
    /// For screenshots: made-up devices, never those of the PC that draws them.
    static bool Shot => MainWindow.Argument("shot") is not null;
    /// What the service's setup put there. Only administrators can change it.
    static string Installed => Path.Combine(Path.GetDirectoryName(List)!, "laminar-allow.exe"); // English
    static string Sid => System.Security.Principal.WindowsIdentity.GetCurrent().User!.Value;
    public static bool Login => Paired || Listed;
    public static bool Paired => Shot ? MainWindow.Argument("screen") is "share-ask-admin" or "share-pending" or "share-more" or "share-login-on" or "share-off-login" or "share-login-update"
        : Open(Path.Combine(Path.GetDirectoryName(List)!, "Paired", Sid)); // English
    // Access denied means setup closed the list. A busy or damaged list may still let someone in.
    public static bool Listed
    {
        get
        {
            if (Shot) return false;
            try
            {
                using var list = JsonDocument.Parse(File.ReadAllBytes(List));
                return list.RootElement.GetProperty("devices").GetArrayLength() != 0;
            }
            catch (Exception e) when (e is FileNotFoundException or DirectoryNotFoundException or UnauthorizedAccessException) { return false; }
            catch (Exception e) when (e is IOException or JsonException or InvalidOperationException or KeyNotFoundException) { return true; }
        }
    }
    // Switched off while a program had a file in it open, the folder stays, closed to everybody.
    static bool Open(string folder) { try { Directory.GetFileSystemEntries(folder); return true; } catch (Exception) { return false; } }

    // Cancellation happens before Windows starts the elevated program.
    public static async Task<int> Switch(bool on, string? key = null)
    {
        if (key != null && !System.Text.RegularExpressions.Regex.IsMatch(key, @"\A[A-Za-z0-9+/]{43}=\z")) return 1;
        try
        {
            var words = key == null ? (on ? "on " : "off ") + Sid : $"prompts {Sid} {key}";
            var tool = File.Exists(Share.Setup) || words.StartsWith("on ") ? Share.Setup : Installed;
            return (await Share.Finished(new ProcessStartInfo(tool, words)
            {
                UseShellExecute = true, Verb = "runas", WindowStyle = ProcessWindowStyle.Hidden,
            })) switch { 0 => 0, 2 => 2, _ => 1 };
        }
        catch (System.ComponentModel.Win32Exception e) { return e.NativeErrorCode == 1223 ? 2 : 1; }
        catch (Exception) { return 1; }
    }

    public static async Task<bool> Old() =>
        Shot ? MainWindow.Argument("screen") == "share-login-update" : await Version(Installed) < await Version(Program);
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
}
