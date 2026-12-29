# Session logs

Laminar keeps a log of each session on both computers, and it helps to describe what it says. In a viewer, **Sessions** shows it as a chart. The logs hold numbers such as delay, frame rate and data used, and the names of the system, the hardware and the codec. They never hold pictures, sound, text you typed or copied, which keys you pressed, window titles, addresses, or the names of people or computers. A host's own output is different: it names the addresses it listens on and the devices it lets in. On a Mac that is `host.err` and `host.out` in the same folder, so look them over before you share them.

During a session the two computers exchange these numbers over the encrypted connection, so that the log of each has both sides. A viewer on a Mac hands over numbers of its last session at the next one, if the connection broke before they had gone. They go to no one else, and nothing goes to the people who make Laminar.

| Where | Folder |
|---|---|
| Mac viewer | `~/Library/Caches/com.dreambard.laminar`, or `in.kix.laminar.live` there if you built it yourself |
| iPhone and iPad | Files, On My iPhone (or iPad), Laminar |
| Android | inside the app, shown under Sessions |
| Windows viewer | `%LOCALAPPDATA%\Laminar\Viewer` when it was installed, otherwise the folder that `laminar-viewer.exe` is in |
| Linux and Steam Deck viewer | `~/.local/share/Laminar/Desktop` |
| Browser | the browser's own storage for the page |
| Mac host | `~/Library/Logs/laminar-host` |
| Windows host | `%LOCALAPPDATA%\Laminar\Share` with the app, otherwise the folder you start `laminar.exe` from |
| Linux host | `~/.laminar` |

On a host, `laminar.log` also says when a paired device was removed, by its ID: in the app, with `--remove-viewer`, together with the device that let it in, or because it paired again. `--list-viewers` shows which ID belongs to which device that is still paired.

The Windows and Linux folders hold the pairings too, so never share a whole folder, and delete only files that start with 16 digits, `session-` or `frames-`. Laminar keeps all its logs on a device to about 1 GB together, from viewing and from sharing (64 MB in a browser): it looks when a session starts and every hour, and the oldest go first. A host started from a folder of its own keeps a limit of its own. To delete them sooner, use Delete or Delete all under Sessions. That leaves a few small things: the list of recent attempts to connect (`attempts.events`), on an iPhone or iPad sometimes the folder with a session's timing, because Laminar finds it by its time, and beside a host's logs `laminar.log` and `laminar.log.1`, at most 8 MB each, with the time of each input and picture. When a host turns away a device that says it is paired, `laminar.log` says so with the device's ID and the reason, such as `Device 00000000000000ab not let in: it isn't on the list`: at most ten lines a minute, and never a key. Anyone who reaches the host can send an ID that is on its list, so "the key didn't match" doesn't prove that it was that device. To keep no logs, turn off *Keep session logs* there or in the Mac host's menu, or start a Windows or Linux host with `LAMINAR_LOGS=0`.
