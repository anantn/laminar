# Laminar for Windows

A WinUI 3 app around `laminar-viewer.exe`. The app shows your computers, their
options, pairing and settings. The viewer exe keeps the pairing secrets
(`computers.dpapi`, DPAPI) and draws each stream in its own window:

- `laminar-viewer.exe --bridge` answers JSON lines on stdin and stdout: list,
  probe, knock, forget, and the choices for each computer (see `src/bridge.rs`).
- `laminar-viewer.exe --session=ADDRESS [--code=8DIGITS]` runs one stream and
  reports `connecting`, `words`, `connected` and `ended` as JSON lines.

What a session connects with (speakers, microphone, screen, start in, resolution,
bandwidth) is the viewer's: it gives the page its rows, in order and with their words,
in `ui.json`, so that a choice made here or in More is the same one. The app keeps the
rest in `app.json`: each computer's nickname and last connected, and the frame rate.

## Build

Needs the .NET 10 SDK (`winget install Microsoft.DotNet.SDK.10`); no Visual Studio. Build on Windows, from this folder:

```
dotnet build -c Release
```

The app lands in `bin\Release\net10.0-windows10.0.26100.0\win-x64`, self-contained (.NET and the Windows App SDK ship beside it; users install nothing). `dotnet publish` leaves out the app's .pri and .xbf files, so copy the build output. Then copy `laminar-viewer.exe` (from `clients/windows/windows.sh`) into the
same folder. Both must sit together in a private, writable folder.

To share this PC from the app (the This PC page), also copy the host from
`hosts/windows/build.sh`: `laminar.exe` renamed to `laminar-host.exe`, and
`laminar-guard.exe`, and beside them `laminar-keeper.exe`, `laminar-door.exe` and
`laminar-allow.exe`, the service for locked screens (`hosts/windows/locked`),
and `Laminar Setup.exe`, which asks for an administrator. Share-on registers a per-user logon task "Laminar Share"
that runs the host with `--share`; the page talks to it over the named pipe
`laminar-share-<your SID>`, which only your own account can open.
`LAMINAR_SHARE_HOME=<folder>` makes a test profile that never registers the
task or starts the host; `--screen=share-off|share-ready|share-ask|share-more|share-streaming|share-needs|share-refused`
with `--share-fixture=share-status.json` draws the page for screenshots.

## The installer

`tools/installer/build.sh APP HOST VIEWER GUARD DRIVERS OUT.exe` packs all of it into one
file (about 70 MB, not signed), with the two drivers and the speech recognizer. It needs
`makensis` (`brew install makensis`). The drivers are the copies their author had signed.
Their hashes are in `tools/installer/drivers.sha256`, and the files themselves aren't in
the repository. So you can't build it from this source alone: use the folder above, which shares your own screen without the drivers.

It installs into `%LOCALAPPDATA%\Programs\Laminar` for the person who runs it, without an
administrator, adds a Start menu entry and opens Laminar. Pairings, settings and logs are in
`%LOCALAPPDATA%\Laminar\Viewer`, because running a newer installer replaces the whole program folder.
Sharing goes on afterwards. If the new version can't share within 90 seconds, the installer brings the one before back. `/S` installs without a window. Windows Settings removes
it: sharing's task goes too, and with an administrator the firewall rule and the drivers
that Laminar itself had added.

What Windows shows for it, since it isn't signed: a warning first, where *More info* and
then *Run anyway* go on. When sharing is turned on, the administrator question names no
known publisher, and a second one asks for the drivers. That one says "Sunshine Display
adapters" from SignPath Foundation: it is the virtual display's driver, by another
project. Sharing works without it too.

With `UPDATES=1` and a public key in `tools/updates/public.key` the installer also brings WinSparkle and
`updates.txt`, and the app then looks for new versions (`Updates.cs`, [docs/updates.md](../../../docs/updates.md)).
