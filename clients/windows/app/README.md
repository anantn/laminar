# Laminar for Windows

A WinUI 3 app around `laminar-viewer.exe`. The app shows your computers, their
options, pairing and settings. The viewer exe keeps the pairing secrets
(`computers.dpapi`, DPAPI) and draws each stream in its own window:

- `laminar-viewer.exe --bridge` answers JSON lines on stdin and stdout: list,
  probe, find, forget, invite, invite-stop, and the choices for each computer (see `../src/bridge.rs`).
- `laminar-viewer.exe --session=ADDRESS` runs one stream and reports events
  such as `connecting`, `connected` and `ended` as JSON lines. To pair, the app
  adds `--code=new`. The viewer sends a `code` event with four digits that the
  app shows on this PC. Type them in Laminar on the computer you want to use.

What a session connects with (speakers, microphone, screen, start in, resolution,
bandwidth) is the viewer's: it gives the page its rows, in order and with their words,
in `ui.json`, so that a choice made here or in More is the same one. The app keeps the
rest in `app.json`: each computer's nickname and last connected, and the frame rate.

## Build

Needs the .NET 10 SDK (`winget install Microsoft.DotNet.SDK.10`); no Visual Studio. Build on Windows, from this folder:

```powershell
dotnet publish -c Release -p:IncludeSourceRevisionInInformationalVersion=false "-p:InformationalVersion=laminar-source $(git rev-parse HEAD)%3B"
```

The app lands in `bin\Release\net10.0-windows10.0.26100.0\win-x64\publish`, self-contained (.NET and the Windows App SDK ship beside it; users install nothing). Publishing leaves out what the app doesn't use of both and compiles the rest ahead, so a class that is only found by its name at run time can be missing there: try a change with the published app. `dotnet build` is quicker and leaves nothing out. Then copy `laminar-viewer.exe` (from `clients/windows/windows.sh`) into the
same folder. Both must sit together in a private, writable folder.

For **Pair with your phone**, also put `laminar-host.exe` (the renamed
`laminar.exe` from `hosts/windows/build.sh`) and its matching `Laminar Setup.exe`
beside the viewer. The bridge runs the host with `--invite NAME` while the
dialog is open. It saves the pairings and gives the app the results without
the secrets. If Windows Firewall blocks the phone, Allow… runs Setup with
`--firewall`. This neither enables sharing nor installs drivers. Before first share,
`Share\firewall` tells the uninstaller to remove the rule.
`--screen=invite|invite-phone|invite-over|invite-blocked|invited` shows made-up
examples without starting a listener.

To share this PC from the app (the This PC page), copy the same host and Setup
plus `laminar-guard.exe` and `laminar-allow.exe`, which has the service for
locked screens inside (`hosts/windows/locked`). Share-on registers a per-user logon task "Laminar Share"
that runs the host with `--share`; the page talks to it over the named pipe
`laminar-share-<your SID>`, which only your own account can open.
`LAMINAR_SHARE_HOME=<folder>` makes a test profile that never registers the
task or starts the host; `--screen=share-off|share-ready|share-ask|share-more|share-streaming|share-needs|share-refused`
with `--share-fixture=share-status.json` draws the page for screenshots.

## The installer

Use the publish folder above for `APP`. The installer checks that `Laminar.dll`,
the host and the viewer all carry the same commit.

`tools/installer/build.sh APP HOST VIEWER GUARD DRIVERS OUT.exe` packs all of it into one
file (about 35 MB, not signed), with the two drivers. The host fetches the speech recognizer
itself, together with its model, when somebody turns dictation on. It needs
`makensis` (`brew install makensis`). The drivers are the signed copies.
`tools/installer/drivers.sh DIR` fetches them, and their hashes are in `tools/installer/drivers.sha256`.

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
