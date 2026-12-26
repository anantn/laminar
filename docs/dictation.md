# Dictation

You speak at the viewer and the words are typed into whatever has focus on the host, so it works in apps that have no dictation of their own.

**The host does the recognizing** (it usually has the better hardware). The viewer sends its microphone's sound, the host turns it into text and types it. Every viewer that can send a microphone can dictate, and no viewer recognizes anything itself.

## Design

| Question | Decision |
|---|---|
| **Which side recognizes** | The host. Without dictation turned on there, viewers show no Dictate button. |
| **Turning it on** | Off until someone turns it on while setting up the host. That downloads the model, with progress, its licence and a way to remove it. Nothing downloads by itself. |
| **Recognizer** | `parakeet-unified-en-0.6b` on every host, Mac included (one for all, so that it behaves the same everywhere), run by transcribe.cpp. |
| **When it types** | When the recognizer settles a phrase. For Parakeet that is a pause of about 0.5 s, so it can use the whole phrase, which is its most accurate mode. |
| **How it types** | As keys, one after the other. |
| **How sound travels** | Opus on the reliable, ordered control channel, resent until it arrives. Not on the live microphone path. |
| **Virtual microphone** | Never gets dictation sound. With both on, each gets its own copy. |

### Sound

Dictation can wait 100 ms and live voice can't, so they shouldn't share a path. On the control channel nothing is lost, and speech and keys arrive in the order they happened, so "…on Friday" then Return needs no extra bookkeeping. The cost is under 100 kb/s while dictating (calculated). A stall delays the words.

Scattered loss hardly harms speech. Loss in bursts, which is how Wi-Fi loses packets, costs words, even with the copies that the live path sends. `core/audio/examples/speech_loss.rs` makes the sound that arrives over a lossy link from any recording, to give to a recognizer.

### Typing or pasting

**Type.** A paste overwrites the person's clipboard (and lands in clipboard managers), does nothing or something else in terminals and some games, and needs to know the app's shortcut. Typing works wherever a keyboard does. On the host there is no network limit on typing speed, so a sentence appears in a fraction of a second. The Mac and Windows hosts type any character. The Linux host puts characters its keyboard layout lacks on key codes that have no meaning, up to 16 in turn, as xdotool does with one (`tests/conform/linux_type.cpp`).

### Order and safety

- **Never Delete, Return, Tab or a shortcut.** Recognizers revise the last few words as they hear more. We wait instead of typing early and correcting, because the host can't know what is around the caret: a delete could take the person's own text. Unsettled words exist only in the caption.
- **Order:** if the person presses a key or clicks while words are unsettled, the host holds that input, finishes the phrase, types it, then lets the input through. The hold is capped at 1.5 s. With nothing unsettled no input is touched, and a mouse move never is.
- **Spaces:** one goes before a phrase when the last character sent to that spot is known and isn't a space. After a click or shortcut the spot is unknown, so nothing is added.
- **What the host remembers of typed text** may be a password. So it's at most the last 200 characters, only while someone dictates, only in memory and never in a log. Return, Tab, a lock, a click and the end of dictation wipe it. Otherwise the host knows only whether words typed next need a space first.
- **Delete** keeps the spot known, as far back as the host saw the text being typed. The next words go on in the same sentence: with a space only if one is missing, and without the capital the recognizer gives every start, except "I" and words like "NASA". A name loses its capital there too, since nothing tells it from another word. Deleting more than the host saw, a whole word at once (Option or Control), a line break or an accent of its own makes the spot unknown again. So does holding a physical Backspace, which some hosts repeat by themselves.
- **End while speaking:** the viewer sends the last of the sound and says that it's leaving. The host gives the recognizer 0.3 s for it, types what is settled by then and only then ends the session, after at most a second. It is the same session on the same screen, so the words go where they were meant to. The viewer closes at once and doesn't wait.
- **Lock screen, no permission to control, or a dropped connection:** dictation ends and unsent words are thrown away. A phone that puts the app away counts as dropped.
- **Sessions share nothing.** When a session ends its sound, words and recognizer go with it, and the next one's takes have new numbers. A viewer that gets a new connection by itself stops with a reason and doesn't carry on.
- **Knowing it's locked:** the Mac says so at once. Windows is asked for the session's lock state, at most every quarter of a second. Linux asks logind's `LockedHint` and looks for a running lock screen (i3lock, swaylock, KDE's and others, listed in `hosts/linux/locked.h`) on a thread of its own, about once a second. Before it types words it asks again unless that answer is at most a quarter of a second old, and the words wait for it. Without an answer for two seconds dictation stops. A Linux lock screen that does neither isn't noticed.
- **A link too slow for speech:** once 30 s of sound wait, dictation stops, says why, and drops what waits. The session goes on.
- **A recognizer that fails after the person stopped** still says so, if they spoke before it was ready: those words were never typed.
- **Stops itself** after 30 s without words, and when the viewer window loses focus. If the window isn't in front when the host starts listening, it waits 3 s for it and then stops. Nothing is sent meanwhile.
- Sound is held in memory only while its phrase is recognized. It is never written to disk or logged, and neither is the text.

### Messages

All need the `dictation` capability from both sides, and travel on the control channel. Older peers never see them.

| Message | Direction | Meaning |
|---|---|---|
| `Dictate(run, bool)` | Viewer to host | Start, or finish the last words and stop |
| `Speech(run, base64)` | Viewer to host | Opus packets of 20 ms, each after its length as a u16 |
| `Heard(run, state, text)` | Host to viewer | 0 off, 1 getting ready, 2 listening, with the caption or the reason it stopped |

`run` counts the viewer's starts, so a late message from an earlier one is ignored.

Input is normally also repeated outside the control channel until the host confirms it. That is off for 3 s after the last speech, and until that speech is confirmed, because a repeat could overtake it.

The core (`core/live/src/dictate.rs`) owns the order, holding, typing and stopping for every host. A recognizer hears one take at a time. A key pressed over unsettled words ends the take and starts the next.

### Recognizing

`core/live/src/recognize.rs`. A host calls `live_recognize()` first in its main and `live_recognizer(l, NULL)` once.

- **A process of its own.** The host starts itself again to run the model, so a crash in a graphics driver ends one dictation and not the session. It starts at the first dictation, and is gone 5 minutes after the last, when the session ends, or within a second of dictation being turned off. Starting, feeding and ending it happen on threads of their own, never on the session's.
- **transcribe.cpp 0.6.0** (MIT, built on ggml) uses four processor threads on Windows and Linux, and the graphics card on a Mac. A processor that needs over 0.6 s for 6 s of speech hands over to the graphics card, through Vulkan, if that is faster. The choice is explained under "Cost to a game". `tools/speech.sh` unpacks the release for each system and checks its hash. It is in `Contents/Frameworks` of the Mac app and in `speech-0.6.0` beside a Linux host, 9 MB on a Mac and about 60 MB elsewhere. The Windows installer goes without it: the host fetches the same archive (18 MB) from the project's releases together with the model, checks its hash and unpacks it beside the model. A Windows host that finds `speech-0.6.0` beside itself uses that one.
- **Whole phrases.** Every 0.3 s, or less often if that would take more than a third of the time, the model hears everything since the last settled word. A phrase settles at a pause of 0.6 s, at a finished sentence with more words after it, or after 15 s.
- **The word ends with its last letter.** The model often puts a full stop where the silence after a word ends, which hid the pause: 1 in 5 single words then took over 2.5 s. When the sound drops to a sixteenth of the phrase's power, a look comes at once instead of waiting its turn.
- **Half a second of silence goes in front** of what the model hears. Without it single words such as "OK" and "stop" went missing (13 of 48 with 0.1 s around them, none with 0.5 s).
- **Getting ready.** The first run of each kind of length makes a graphics driver prepare. That happens before state 2. The viewer says "Getting ready…" until then and "Listening…" after it. The host keeps the sound from the first moment, so words said while it gets ready are not lost, only typed late. If it never gets ready, the reason ends with "Nothing you said was typed". On the RTX 4090 with Linux it took 8 to 17 s once, and then the driver has it saved, if `~/.cache` exists. The processor needs nothing like it.

### Speech and keys on one channel

Speech goes out every 100 ms, and only while under 1000 bytes are unconfirmed, so a backlog never builds in front of a key. Speech still waiting goes out just ahead of a key pressed after it. Delay of a key in ms, in simulated time. `cargo run --locked --release -p laminar-harness --example dictation_keys -- tests/profiles/wifi-tailnet.toml` prints the first link, with `cell-choppy.toml` the second:

| Link | | p50 | p95 | p99 | p99.9 |
|---|---|---|---|---|---|
| Home Wi-Fi | keys alone | 7 | 33 | 56 | 318 |
| | with speech | 7 | 33 | 56 | 216 |
| Choppy cellular | keys alone | 46 | 329 | 638 | 1587 |
| | with speech | 56 | 322 | 856 | 1257 |
| | speech without the pacing | 50 | 738 | 1168 | 2768 |

This is the ordered channel by itself. The fast copies cut the tail further whenever nobody has just spoken. It models the link and not the Wi-Fi radio.

### Turning it on

`dictation_setup(NULL, action, &out)` in `Live.h` is all a setup window needs. `NULL` is the usual folder. In a terminal, `--dictation`, `--dictation on`, `off` and `remove` on any host do the same. It returns at once, so the window can call it a few times a second to draw progress.

| Action | | Returns | |
|---|---|---|---|
| 0 | Look | 0 | Off |
| 1 | Turn on, and download what is missing | 1 | Downloading: `have` of `total` bytes |
| 2 | Turn off, keep the model | 2 | On and ready |
| 3 | Turn off and remove the model | 3 | Failed: `why` is a sentence for the person, and action 1 tries again |

- `total` is known before anything is downloaded, so the window can say "541 MB" beside the switch. Show the [licence](https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/) there too. After the download, `LICENSE` and `NOTICE` are in `dir`.
- A stopped download carries on where it left off, checks every file, and never uses a damaged one. The system's curl does the transfer.
- The files are the only record, so the setup window and the host can be different programs. The host looks before each connection and offers dictation only when the answer is 2.
- The file list is in `core/live/src/model.rs`. It names the 5-bit version, 541 MB. A later upgrade changes only that list.

### What it costs

The tests speak with computer voices, not with people's.

- **Time and memory:** `tests/harness/examples/recognize.cpp` times the model alone, on the processor or the graphics card. A sentence of 2 to 3 s took well under 0.2 s on the fast computers we tried, and about half a second on four threads of a laptop's processor from 2019. It needs 0.3 to 1.4 GB while someone dictates.
- **From the last word to the text:** `tests/harness/examples/dictate.cpp` measures it with a real host and viewer on one computer. Over 0.6 s of it is the pause that ends a phrase.
- **A game on the same computer:** on Windows and Linux the model runs on the processor, below the priority of a game. On the graphics card it took frames from a game that filled the card.
- **The picture:** `tests/harness/examples/dictate_delay.cpp` compares its delay with and without someone dictating. We saw no difference beyond the spread between two runs.

### Model licence

Parakeet's card puts it under the NVIDIA Open Model License (24 October 2025). Commercial use and redistribution are allowed. It isn't an open-source licence, so the model stays separate from our code.

- **If we ship the file or host it,** we must include a copy of the agreement and a "Notice" file saying "Licensed by NVIDIA Corporation under the NVIDIA Open Model License".
- **Decided:** turning dictation on downloads it, after showing its size and licence. Both texts are stored beside it.
- The licence ends if you sue over the model or bypass its guardrails, NVIDIA may update it for legal reasons, and use must follow NVIDIA's Trustworthy AI terms.
- This is a reading of the text, not legal advice.

### Open

- More real voices through real microphones.
- The model is English only. Parakeet v3 covers 25 languages.
- On a phone with a hinge, with a headset plugged in while speaking, and during a call it has only been tried in simulators.
- Deck as a host isn't planned. As a viewer it only sends sound.

## Using it

- **Start and stop:** double-tap ⌘ (Ctrl on Windows and Linux), then **D**. Everywhere it's Dictate in the quick menu.
- **The end of a word isn't lost:** stopping sends the sound the microphone has already given us.
- **While it's on:** a caption at the bottom shows the words heard but not typed yet, with a stop button. Host sound is silent, so the microphone can't pick it up and type it.
- **It stops itself:** after 30 s without words, when the viewer window loses focus or the app leaves the screen, when a call takes the microphone, when the connection drops, and when the host locks. Nothing is typed unseen, and nothing into a lock screen once the host knows about it: at once on a Mac, within a quarter of a second on Windows and Linux.

### Permission

The Mac and the phone each ask once for the **microphone**, the first time dictation or microphone forwarding starts. Nothing asks for speech recognition.

### Tests

- `cargo test --locked -p laminar-live -- dictate recognize model`: order, holding, phrases, the download, and a recognizer that dies, two sessions one after the other, a stalled link and the lock.
- `starting_and_ending_cost_the_session_nothing` (ignored by default) times the session's thread with the real model.
- `hosts/linux/locked_test.cpp`: the Linux lock check. `hosts/windows/locked_test.cpp`: the Windows one, in an open session and with a locked session's answer made up. It has not been tried at a real lock screen.
- `clients/apple/dictation-test.sh`: the Mac viewer through a loopback session into text views the test owns, with a stand-in recognizer, or the real one with `SPEECH_LIBRARY` set. It also ends a session, drops one, replaces one with the next, and looks away, and checks that the microphone closes. No microphone, permission or OS input.
- `tests/harness/examples/dictate.cpp`: one machine, end to end with the real model. `recognize.cpp` beside it times the model alone, and `dictate_delay.cpp` the picture while someone dictates.

### Keys on a Mac host

macOS notes on every key which process posted it, and some programs refuse keys that have such a note. A person types and dictates through Laminar, so during a session the Mac host takes the note off its own keys (`hosts/mac/KeyFilter.swift`). For that, every key on this Mac passes through Laminar's process while someone is connected with control, also those from its own keyboard. It looks only at who sent a key, changes only its own, and stores or logs none.

- In password fields macOS shows the keys to no filter. Laminar's arrive there with the note.
- OpenEmu takes keys only with the note, so they keep it while OpenEmu is in front.
- Not tried: password managers, text expanders and programs that remap keys.
