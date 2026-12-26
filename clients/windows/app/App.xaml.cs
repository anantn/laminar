using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;

namespace Laminar;

public partial class App : Application
{
    MainWindow? window;

    public App()
    {
        ForwardPairing();
        // Same AppUserModelID as laminar-viewer.exe, so the app and its stream
        // windows share one taskbar button.
        SetCurrentProcessExplicitAppUserModelID("Laminar.App");
        // A language from a file, only for pictures of the pages (tools/texts.py --made-up).
        if (MainWindow.Argument("shot") is not null && MainWindow.Argument("texts") is { } file) Say.Set(File.ReadAllText(file));
        InitializeComponent();
        if (MainWindow.Argument("theme") is { } theme) RequestedTheme = theme == "light" ? ApplicationTheme.Light : ApplicationTheme.Dark;
        // A crash leaves its reason beside the app, since there is no console.
        UnhandledException += (_, e) => Log(e.Exception);
    }

    /// `Laminar.exe --pair CODE` over SSH: the sharing engine beside the app
    /// answers, and its words come back here, so the command people type says
    /// only "Laminar". The app itself never opens.
    static void ForwardPairing()
    {
        var args = Environment.GetCommandLineArgs().Skip(1).ToArray();
        if (args.Length == 0 || !args[0].StartsWith("--pair", StringComparison.Ordinal)) return;
        AttachConsole(-1); // typed in a console window: answer there
        var engine = Path.Combine(AppContext.BaseDirectory, "laminar-host.exe");
        int code = 1;
        try
        {
            var start = new System.Diagnostics.ProcessStartInfo(engine)
            {
                UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardOutput = true, RedirectStandardError = true,
            };
            foreach (var a in args) start.ArgumentList.Add(a);
            using var p = System.Diagnostics.Process.Start(start)!;
            var stdout = Console.OpenStandardOutput();
            var stderr = Console.OpenStandardError();
            var copies = Task.WhenAll(p.StandardOutput.BaseStream.CopyToAsync(stdout), p.StandardError.BaseStream.CopyToAsync(stderr));
            p.WaitForExit();
            copies.Wait();
            stdout.Flush(); stderr.Flush();
            code = p.ExitCode;
        }
        catch (Exception e)
        {
            Console.Error.WriteLine(Say.F($"Couldn’t start Laminar’s sharing: {e.Message}"));
        }
        Environment.Exit(code);
    }

    [System.Runtime.InteropServices.LibraryImport("kernel32.dll")]
    [return: System.Runtime.InteropServices.MarshalAs(System.Runtime.InteropServices.UnmanagedType.Bool)]
    private static partial bool AttachConsole(int process);

    public static void Log(Exception e)
    {
        try { File.AppendAllText(Path.Combine(Store.Folder, "app.log"), $"{DateTimeOffset.Now:O} {e}\n"); }
        catch (IOException) { }
    }

    protected override async void OnLaunched(LaunchActivatedEventArgs args)
    {
        try
        {
            if (MainWindow.Argument("shot") is null)
            {
                var current = AppInstance.GetCurrent();
                var ui = Microsoft.UI.Dispatching.DispatcherQueue.GetForCurrentThread();
                current.Activated += (_, activation) =>
                {
                    var command = (activation.Data as Windows.ApplicationModel.Activation.ILaunchActivatedEventArgs)?.Arguments;
                    ui.TryEnqueue(() => window?.Reopen(command));
                };
                var owner = AppInstance.FindOrRegisterForKey("Laminar.List");
                if (!owner.IsCurrent)
                {
                    await owner.RedirectActivationToAsync(current.GetActivatedEventArgs());
                    Exit();
                    return;
                }
            }
            window = new MainWindow();
            if (!window.Unseen()) window.Activate();
        }
        catch (Exception e)
        {
            Log(e);
            throw;
        }
    }

    [System.Runtime.InteropServices.LibraryImport("shell32.dll", StringMarshalling = System.Runtime.InteropServices.StringMarshalling.Utf16)]
    private static partial int SetCurrentProcessExplicitAppUserModelID(string id);
}
