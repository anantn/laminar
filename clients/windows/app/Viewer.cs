using System.Diagnostics;
using System.Text.Json;
using Microsoft.UI.Dispatching;

namespace Laminar;

/// One laminar-viewer.exe child process, speaking JSON lines on stdout.
/// `--bridge` answers requests about saved computers; `--session=ADDRESS`
/// runs one stream in its own window and reports how it goes.
public sealed class Viewer : IDisposable
{
    readonly Process process;
    readonly DispatcherQueue ui = DispatcherQueue.GetForCurrentThread();

    public event Action<JsonElement>? Line;
    public event Action? Exited;

    public static string ExePath => Path.Combine(AppContext.BaseDirectory, "laminar-viewer.exe");

    Viewer(IEnumerable<string> args, bool session = false)
    {
        var start = new ProcessStartInfo(ExePath)
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            // Otherwise the PC's own code page, and names with accents break.
            StandardInputEncoding = new System.Text.UTF8Encoding(false),
            StandardOutputEncoding = System.Text.Encoding.UTF8,
            WorkingDirectory = AppContext.BaseDirectory,
        };
        if (session) start.Environment["LAMINAR_LIST"] = "1";
        foreach (var a in args) start.ArgumentList.Add(a);
        process = new Process { StartInfo = start, EnableRaisingEvents = true };
        process.Start();
        _ = Task.Run(ReadAsync);
    }

    public static Viewer Bridge() => new(["--bridge"]);
    public static Viewer Session(IEnumerable<string> args) => new(args, session: true);

    async Task ReadAsync()
    {
        try
        {
            while (await process.StandardOutput.ReadLineAsync() is { } line)
            {
                JsonElement message;
                try { message = JsonDocument.Parse(line).RootElement.Clone(); }
                catch (JsonException) { continue; }
                ui.TryEnqueue(() => Line?.Invoke(message));
            }
        }
        catch (IOException) { }
        ui.TryEnqueue(() => Exited?.Invoke());
    }

    public void Send(object request) => Write(JsonSerializer.Serialize(request));

    public void Front(bool on) => Write(on ? "front" : "behind");

    void Write(string line)
    {
        try
        {
            process.StandardInput.WriteLine(line);
            process.StandardInput.Flush();
        }
        catch (Exception e) when (e is IOException or InvalidOperationException) { }
    }

    /// Bring the stream window forward (the process owns it).
    public void Show()
    {
        if (process.HasExited) return;
        var window = process.MainWindowHandle;
        if (window != 0) { Native.ShowWindow(window, 9); Native.SetForegroundWindow(window); }
    }

    /// It may put a window of Windows' own in front, such as Windows Hello's question.
    public void MayComeForward()
    {
        try { if (!process.HasExited) Native.AllowSetForegroundWindow(process.Id); } catch (InvalidOperationException) { }
    }

    public bool Running => !process.HasExited;

    /// End it. Exited follows.
    public void Stop()
    {
        try { if (!process.HasExited) process.Kill(); } catch (InvalidOperationException) { }
    }

    public void Dispose()
    {
        try { if (!process.HasExited) process.Kill(); } catch (InvalidOperationException) { }
        process.Dispose();
    }
}

static partial class Native
{
    [System.Runtime.InteropServices.LibraryImport("user32.dll")]
    internal static partial int ShowWindow(nint window, int command);
    [System.Runtime.InteropServices.LibraryImport("user32.dll")]
    internal static partial int SetForegroundWindow(nint window);
    [System.Runtime.InteropServices.LibraryImport("user32.dll")]
    internal static partial int AllowSetForegroundWindow(int process);
}
