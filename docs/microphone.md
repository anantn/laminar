# Microphone forwarding

The viewer's voice arrives on the host as an ordinary input device. Nothing is recorded or sent unless the person has switched the microphone on.

The virtual device is there all the time. The person's own microphone is not open all the time: the host says when an app there starts and stops listening to the virtual one, and the viewer opens the real one only for that.

| Switch | App on the host | Real microphone |
| --- | --- | --- |
| Off | any | closed |
| On | none listens | closed |
| On | listens | open, with the coral badge |

- The switch is kept for each computer, off until the person turns it on there. A new computer never inherits it.
- The microphone closes when the last app stops, when the switch goes off, when the session ends, when the host has been silent for 4 s, and on Apple's viewers when the viewer's own session loop has hung for 1.5 s. On Apple's viewers silence therefore always means closed. The Windows, Steam Deck and Android viewers have no such watch yet: while their loop hangs the device can stay open, and the system shows it, but nothing leaves the computer. What was said during a hang is dropped.
- The core of the viewer drops voice while no app listens, whatever the app around it does.
- Only yes or no crosses the network. Which app it is stays on the host.
- The first time an app opens it in a session, the viewer says so in words too.
- It opens too while the viewer is behind other windows, as a call does. macOS, iOS and Windows then show their own sign for an open microphone, and on Windows and Linux the window's title says "Microphone on". Steam's Game Mode has no such sign, nor has Android 11: on the Deck in Game Mode and on Android it is open only while the viewer is in front.
- The first moment is lost: opening a microphone takes a viewer 0.1 to 0.3 s after the app begins to listen.
- A program that listens all day, as some voice assistants do, keeps it open all day. The badge shows that.
- An older host can't tell. There the switch opens the microphone at once, and the saved yes doesn't count. If a computer comes back with such a host, the switch starts off.

## In the viewer

| Viewer | Switch |
| --- | --- |
| Mac | Use microphone when connecting; Microphone in More during the session |
| iPhone, iPad | The same, or hold to talk |
| Browser | The same. The browser asks the first time, at the click, and shows its own sign while the microphone is open. |
| Windows, Steam Deck | The same; with a controller, **A** on More's row |

The microphone has no key of its own: it is chosen when connecting and stays as chosen. Dictation keeps **D**.

The switch is off and greyed out (Apple) or absent (Windows, Deck) when the host has no virtual microphone. While it is open, a coral microphone badge stays over the picture, also with the menu closed: on the puck, or in the top right corner on a Mac. Dictation is a switch of its own: what it hears goes to the host's recognizer and never to an app there. The two can run together.

## On the host

| Host | What apps see | How it gets there |
| --- | --- | --- |
| Mac | **Laminar Mic** | Our audio plug-in, `core/audio/hal`. Needs an administrator once. |
| Windows | **Microphone (Steam Streaming Microphone)** | Steam's signed driver. Already there if Steam's streaming has been used, otherwise installed once from Steam's own folder. |
| Linux | **Laminar-Mic** | A PulseAudio or PipeWire source the host makes for itself. Nothing to install. |

The host says it can take a voice (`microphone` in [protocol.md](protocol.md)) only while that device exists. Pick the device in the app, or make it the default yourself. The host makes it the default for you while a viewer has its microphone switched on, see below.

**The default input.** Many apps record from the default input and offer no choice. So while a viewer has its microphone switched on, the host makes the virtual device the default, and puts the person's own back when the switch goes off or the session ends. The viewer tells it with `MicSwitch`. The rules, on every host:

- The old default is on disk before the change. If the host dies, its next start puts it back. On a Mac a process of its own makes the change and undoes it at once when the host ends or is killed.
- It goes back only while the virtual device is still the default: another choice made meanwhile stays. If the old device is gone, the choice is the system's. Windows keeps a default for each of three roles, and each is followed by itself.
- The virtual device already the default, or absent: nothing changes.
- The switch is remembered for each computer. While it is on, the computer's default input is the viewer's microphone, also for a person who sits there.
- After a viewer that vanished without a word it takes about 30 s, until the host gives the session up.
- The switch alone opens no microphone. That still waits for an app that listens.
- An app that already records when the default changes may stay with the device it has.

**Mac.** The plug-in is one driver with two devices on one clock: the visible input, and a hidden output that the host plays into. Sound crosses inside the driver, so there is no shared file, which the audio daemon's sandbox forbids. The two run separately, so macOS's own answer to whether the visible one is in use (`MicUse`) leaves out our playing.

The default input is `DefaultInput`, with its file at `~/Library/Application Support/Laminar/input-before`.

The session loop that fetches the voice also compresses the pictures. So the host keeps as much voice ready as its rounds take, from 20 to 80 ms (`live_sound_ahead`, as for the viewers' speakers). Until 25 Dec 2026 it fetched one block of 10 ms a round, and half the voice was lost while 47 pictures a second took 21 ms each.

**Windows.** Windows has no virtual microphone without a kernel driver signed by Microsoft. Steam's cable copies raw samples from its speaker end to its microphone end whatever their formats, so the host opens the speaker end exclusively in the microphone end's own format. It keeps about 40 ms queued; at 25 ms the driver sometimes repeats old sound. Blocks leave the jitter buffer at a steady 10 ms: taking the 40 ms in one burst made the first 0.6 s after switching on weak. `Listeners` looks at the audio sessions on the microphone end 20 times a second. The default is chosen with the interface that Windows' own sound settings use (`DefaultInput`), as there is no public one; file `%LOCALAPPDATA%\Laminar\microphone-before`.

**Linux, X11 and Wayland.** `module-pipe-source`, fed every 10 ms. Not a null sink: that would unload the container's fallback output, which is the sound being streamed. `Listeners` asks Pulse who records from it. Paused streams and level meters don't count. The default source is `DefaultSource`, with its file at `~/.laminar/mic-before`.

On hidden Wayland desktops with Hyprland, KDE Plasma and GNOME, Chromium and `parec` recorded a tone from the Linux viewer through both PipeWire-Pulse and PulseAudio. The viewer closed its microphone after each program stopped recording. The previous default came back when the viewer left, or on the next host start after a forced exit.

## Install point for the app

For the step that offers the virtual microphone.

- **Mac:** `MicDriver` in `hosts/mac/Microphone.swift`, inside the sharing engine, whose bundle carries the driver and its script. `needsInstall` says whether to offer the step, `install()` does it, `remove()` undoes it. macOS shows its own administrator prompt, and all sound stops for a second or two while the audio daemon restarts. Call them off the main thread. macOS makes a new microphone the default input; both calls put the previous one back. The restart also ends sound in any open session and changes the device numbers, so the host starts sound capture again after 3 s without a buffer, reopens the feed after 0.5 s, and unmutes the speakers by name. `tests/conform/sound-mac.sh` and `mic-mac.sh` simulate that loss.
- **Windows:** `laminar.exe --install-mic`, elevated, together with the display driver. Exit code 0 means it is ready. Without Steam it fails and the host simply offers no microphone.
- **Linux:** nothing.

A session that is already open picks the device up when it next connects.

## Tests

- `core/live`: `voice_reaches_the_host_only_while_on`, `voice_leaves_only_while_an_app_listens`, `a_host_knows_the_microphone_switch`.
- `hosts/mac/SpeakerTests.swift` checks the default input's rules on made-up devices, and that the process behind them puts things back however the host ends.
- `tests/conform/voice-busy-mac.sh` sends known speech into the Mac host's own code while pictures of 0 to 35 ms hold its loop up, and compares what an app would record. It touches no sound device.
- `tests/conform/mic.sh` does the same for Linux with real sessions, and `tests/conform/default-input.cpp` for Windows without one.
- `core/audio/hal/build.sh` loads the built driver in a test process and checks its devices, shared clock, loopback and off switch.
- `clients/apple/dictation-test.sh` runs dictation with forwarding off, then on and off mid-speech, with a synthetic voice: no sound reaches the host while it is off. Its `onUse` drives the Apple viewers' switch against a host whose app comes and goes. It does not cover two real recordings of one microphone at once.
- `tests/conform/mic.cpp` speaks a generated tone through a real viewer, transport and host into this machine's virtual microphone and records it the way an app would. `tests/conform/mic.sh` runs it against a private Pulse server, and `tests/conform/mic-mac.sh` is the same test for macOS, with the driver installed. Both also run with a recorder that comes and goes while the viewer speaks (`USE=1`, `--use`).
- `clients/windows/examples/mic.rs` is the Windows and Deck viewer's own capture code (`clients/windows/src/mic.rs`) recording a named virtual input, sending it through a real viewer to a host in the same process. It switches the microphone on, off, on and off, and checks for the tone while on, silence after, and few concealed packets: a steady tone hides lost ones. On Linux and the Deck `tests/conform/mic-viewer.sh` gives it a sound server of its own. On Windows `tests/conform/mic-tone.cpp` plays the tone into Steam's cable, which the test then records.

Measured with a generated tone, from the first spoken sample to an app receiving it, both ends on one machine:

| Host | Delay | Sound after switching off |
| --- | --- | --- |
| Linux, private container | 46 to 60 ms | 67 to 80 ms |
| Windows | 95 to 97 ms | 115 to 127 ms |
| Mac | 67 to 78 ms | 87 to 101 ms |

The viewer's half: from switching on, device opening included, to the voice leaving the host's jitter buffer, both in one process.

| Viewer | Input | Delay | Runs |
| --- | --- | --- | --- |
| Windows | Steam's cable | 71 to 92 ms | 15 |
| Steam Deck | a private PipeWire server | 70 to 81 ms | 5 |

No run used a real microphone. The Linux host was measured in six runs on 25 December 2026. The other rows are from 21 December 2026, on one computer each, and weren't repeated.

### When a computer is busy

A viewer whose loop stops reads everything it missed at once, so up to 200 ms of voice waits there. A host whose loop stops decodes everything it missed and plays the newest 40 ms, so each pause costs sound once and the delay does not grow. `PAUSE=viewer` and `PAUSE=host` make `mic.cpp` stop that side for 120 ms twice a second while the tone plays.

The other direction has the same trouble and a stricter limit: game sound must stay in step with the picture. So sound goes out as soon as it is read, before the picture, and the host keeps up to 160 ms of it. `tests/conform/sound.cpp` (`sound.sh` on Linux) and `sound-busy-mac.sh` play a generated tone through each host's own capture code while pictures hold its loop up, and print the packets that arrived and the delay of the sound. After 100 ms without sound the core restarts the sound clock, so a longer pause is heard once.
