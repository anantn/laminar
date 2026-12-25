using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;

namespace Laminar;

/// New versions, by WinSparkle: once it may look for them (it asks at the second start, and
/// Settings has the switch), it reads the list of our releases once a day, asks before it loads
/// one, and takes only a file signed with our key. The next version comes as the whole installer.
/// Only what tools/installer/build.sh packs has updates.txt with the list's address and the
/// key; a build without that file never looks.
static partial class Updates
{
    static readonly string File = Path.Combine(AppContext.BaseDirectory, "updates.txt"); // English
    /// It has the key and looks. Without that nothing here may ask for a version.
    public static bool On { get; private set; }
    /// Long enough for a device to come back after its network was gone for a moment.
    const int Quiet = 60;

    static Func<bool> busy = () => false;
    static Action close = () => { };
    static readonly DispatcherQueue ui = DispatcherQueue.GetForCurrentThread();
    static DispatcherQueueTimer? timer;
    static string ready = "";
    /// Open as long as it waits, so that no other program can change or delete it.
    static FileStream? held;
    /// Seconds in which nobody used Laminar here, up to the ones it takes.
    static int quiet;

    /// The version that waits until no session is open, and whoever shows it.
    public static string? Waiting { get; private set; }
    public static event Action? Changed;

    public static unsafe void Start(Func<bool> busy, Action close)
    {
        if (!System.IO.File.Exists(File) || System.IO.File.ReadAllLines(File) is not [var list, var key, ..]) return;
        (Updates.busy, Updates.close) = (busy, close);
        timer = ui.CreateTimer();
        timer.Interval = TimeSpan.FromSeconds(1);
        timer.Tick += (_, _) => Install();
        timer.Start();
        win_sparkle_set_registry_path(@"Software\Laminar\Updates");
        win_sparkle_set_app_details("Laminar", "Laminar", Own.ToString(2));
        win_sparkle_set_appcast_url(list);
        // Without a key it would take unsigned files.
        if (win_sparkle_set_eddsa_public_key(key) != 1) return;
        win_sparkle_set_user_run_installer_callback(&Loaded);
        win_sparkle_init();
        On = true;
    }
    static Version Own => typeof(App).Assembly.GetName().Version!;

    public static bool Automatic
    {
        get => On && win_sparkle_get_automatic_check_for_updates() == 1;
        set { if (On) win_sparkle_set_automatic_check_for_updates(value ? 1 : 0); }
    }
    public static void Look() { if (On) win_sparkle_check_update_with_ui(); }
    public static void Stop() { if (On) win_sparkle_cleanup(); }

    /// The file is here and its signature is right. That doesn't say which version it is, so
    /// an old installer can't come as a new one. 1: it is ours to start, -1: refused.
    [UnmanagedCallersOnly(CallConvs = [typeof(System.Runtime.CompilerServices.CallConvCdecl)])]
    static int Loaded(nint path)
    {
        try
        {
            var file = Marshal.PtrToStringUni(path)!;
            var hold = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.Read);
            if (!Version.TryParse(FileVersionInfo.GetVersionInfo(file).FileVersion, out var version) || version <= new Version(Own.ToString(2))) { hold.Dispose(); return -1; }
            ui.TryEnqueue(() =>
            {
                held?.Dispose();
                (ready, held, Waiting) = (file, hold, version.ToString(2));
                Changed?.Invoke();
            });
            return 1;
        }
        catch (Exception e) { App.Log(e); return -1; }
    }

    /// The installer ends every session, so it waits until there is none.
    static void Install()
    {
        quiet = busy() ? 0 : Math.Min(quiet + 1, Quiet);
        if (quiet < Quiet || ready == "") return;
        var file = ready;
        (ready, Waiting) = ("", null);
        try { Process.Start(new ProcessStartInfo(file) { UseShellExecute = true })?.Dispose(); }
        catch (System.ComponentModel.Win32Exception e) { App.Log(e); Changed?.Invoke(); return; }
        close();
    }

    const string Dll = "WinSparkle.dll"; // English
    [LibraryImport(Dll, StringMarshalling = StringMarshalling.Utf8)] private static partial void win_sparkle_set_registry_path(string path);
    [LibraryImport(Dll, StringMarshalling = StringMarshalling.Utf16)] private static partial void win_sparkle_set_app_details(string company, string app, string version);
    [LibraryImport(Dll, StringMarshalling = StringMarshalling.Utf8)] private static partial void win_sparkle_set_appcast_url(string url);
    [LibraryImport(Dll, StringMarshalling = StringMarshalling.Utf8)] private static partial int win_sparkle_set_eddsa_public_key(string key);
    [LibraryImport(Dll)] private static unsafe partial void win_sparkle_set_user_run_installer_callback(delegate* unmanaged[Cdecl]<nint, int> call);
    [LibraryImport(Dll)] private static partial void win_sparkle_set_automatic_check_for_updates(int on);
    [LibraryImport(Dll)] private static partial int win_sparkle_get_automatic_check_for_updates();
    [LibraryImport(Dll)] private static partial void win_sparkle_check_update_with_ui();
    [LibraryImport(Dll)] private static partial void win_sparkle_init();
    [LibraryImport(Dll)] private static partial void win_sparkle_cleanup();
}
