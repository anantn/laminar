# Clipboard and files

Copy on one computer, paste on the other: text, images and files, both ways, for every host and viewer. What a viewer can't do yet is in the table and under Known gaps.

## Design

| Question | Decision |
|---|---|
| **When is it shared** | While a viewer controls the host. Never with a view-only viewer, and never outside a session. |
| **What crosses when somebody copies** | Text, up to 4 MiB. Of an image or files only the size and names. |
| **What crosses when somebody pastes** | The image (PNG, up to 64 MiB) or the files. |
| **At the start of a session** | The viewer's clipboard goes to the host, not the other way: a person arrives with what they copied. |
| **Passwords** | What an app marks as concealed or transient is not sent, and nobody is told that there was something. On Linux that is KDE's mark for passwords. It was tried with a test window made with GTK 4, on X11, Sway, Hyprland, KDE and GNOME, and with KeePassXC on X11 and Sway. |
| **Logs** | Never contents, names or sizes. |
| **Where files go** | Where they are pasted or dropped, under the first free name. They appear when all of them are complete, or not at all. |
| **Links and devices in a folder** | Left out: a link may lead anywhere. |

The core (`core/live/src/clip.rs`) owns all of it. A platform only watches its clipboard, tells the core what was copied (`Clip::copied`) and puts there what comes (`Clip::next`), on a thread of its own (`core/live/src/clip/`).

| | Text | Images | Files | How |
|---|---|---|---|---|
| Linux host and viewer on X11 | both ways | both ways | both ways | `x11.rs`. A file manager that pastes gets addresses in `~/.cache/laminar`, so files are fetched there first. |
| Linux host on Wayland | both ways | both ways | both ways | `wayland.rs` uses data control on Hyprland and KDE, and the Clipboard portal on GNOME. Tried with Chromium on all three, Nautilus on GNOME and Thunar on KDE. Files wait in the same folder as on X11. On all three desktops, text went both ways in three sessions on the same host process, from a separate display to the computer’s own screen and back. |
| Linux viewer on Wayland | both ways | both ways | both ways | `wayland.rs` uses data control on Hyprland and KDE. On GNOME the viewer reads and sets the clipboard when its window has the keyboard. |
| Windows host and viewer | both ways | both ways | both ways | `windows.rs`. An OLE object: Explorer reads the files straight from the session and shows its own progress. |
| Mac host and viewer | both ways | both ways | both ways | `mac.rs`. Promises: fetched to a temporary folder when a program pastes. |
| iPhone and iPad | both ways | both ways, up to 16 MB from the computer | both ways, chosen and saved by hand | `ios.rs`. To the phone at once, as the session ends when the person leaves the app. From it when the person pastes in the session, and with Paste in More: `Link.paste` in `Client.swift`. |
| Android | both ways | both ways, up to 16 MB from the computer | both ways, chosen and saved by hand | `Main.kt`, `Copies.kt`. To the phone when the person leaves the app, from it when they come back or copy something, so a normal paste there has it. |
| Browser | both ways | both ways, up to 16 MB from the computer | both ways, also dropped on the picture | `clip/page.rs`, `clients/web`. From the page when the person pastes with the computer's own paste keys. |
| Apple TV | no | no | no | It has no clipboard. |

**The paste keys wait for what they paste** on a Windows or Linux host. Many programs take only what is there at once: Firefox on Linux pasted nothing when a large picture was still on its way. So when Ctrl+V, Ctrl+Shift+V or Shift+Insert comes from the viewer and the clipboard promises an image or files that aren't here yet, the host fetches them first and then presses the keys, after 3 s at the latest. Keys and clicks behind them wait too, in order. Nothing waits in a game, at the end of a session or when much input is queued already. If something else is copied while the keys wait, or somebody presses Stop copying, they are dropped, so that a password that was just copied at the host can't land in a document. That also happens if a program there writes the clipboard twice for one copy, or a clipboard manager takes the picture over: then the person has to paste again. Windows gets files in two forms: the one that Explorer reads (`FileContents`), and, up to 64 MB in all, real files in the temporary folder (`CF_HDROP`), because Edge takes only those. The files of the last two pastes stay there, since a page may still be uploading them.

**Files on phones and in the browser.** Their clipboards can't promise a file that comes later, so no file is fetched by itself. Save fetches what the notice named, and is refused if something else was copied in the meantime. An image has no notice: up to 16 MB it is fetched at once, also over mobile data. When somebody copies files on the computer, a notice names them and offers Save. Android puts them in Downloads, an iPhone in the Laminar folder of the Files app, and the browser downloads the file, or a ZIP of several files or a folder (up to 4 GB). A phone first makes a copy of what it sends, because the right to read a chosen file ends sooner than the session. It keeps the last two.

**Several windows on a Mac.** A copy goes to the computer whose window was last in front. Copy text, a picture or a folder on one computer and bring another to the front. It gets the offer even if it arrives after the switch. Only a paste asks the first computer for the picture, the list of files or their contents. Keep that session open until the paste ends. Text stays on the Mac when the session ends. Nothing goes back to the computer it came from on redial. Switching windows leaves transfers running. A drop belongs to its own window.

On Linux and Windows each window runs in a process of its own. Only the one in front passes on a copy (`viewer::clipboard_front`). A small mark on the clipboard tells it which window has the picture or files. On a paste the windows pass the bytes straight from one session to the other. No copy has to wait on disk here. Stop copying in either window stops both halves.

**A normal paste takes what was copied last**, here or there. Android gives the computer each new copy as soon as the app may see it. An iPhone or iPad may ask the person when an app reads its clipboard, so Laminar only compares how often it has changed, which asks nothing, and reads it when the person pastes: with Command+V or Ctrl+V on a keyboard (also Command+V for a Windows or Linux computer), with the same keys above the on-screen keyboard, or with Paste in More, which is there while the phone has the newer copy. Then the text or image goes to the computer and the computer presses its own paste keys. Keys typed meanwhile wait, for 3 s at most. If nothing newer was copied here, or iOS or the person says no, the computer pastes what it has. The count is remembered for each computer (`clip/ios.rs`), so an old copy doesn't come back in the next session. An image goes upright and with at most 16 million pixels, which always fits into the 64 MiB. In a game the keys go through as they are.

**Send photos or files** (More, on phones, iPads and in the browser) opens the system's picker, which shows the app only what is chosen, and the computer pastes them where the person last typed or clicked, like a drop from a Mac. It is only there while the computer takes them (`takes_copies`): not when the phone only watches, or when the computer has no clipboard to share. Photos never go as HEIC, which a Windows PC may not open: an iPhone's picker gives JPEG, and Android's are made into one. Nobody can tell whether the program there took them, so they stay on the computer's clipboard, and the phone says so. What was chosen belongs to that computer: if the session is being dialled again, the phone waits up to 15 s for it, and if it has ended, they go nowhere and it says that.

**Drop files on the picture** (Mac, Windows and Linux viewers): the viewer clicks there, offers them and says `Paste` in line with the click. Once the host has had the click and its clipboard has the files, it presses its own paste shortcut, within 5 s or not at all. So they land in the window or document under the pointer, and take the place of what was on the host's clipboard. A drop belongs to its session: a later one gets what the person copied last, never what they dropped.

**A drop is a real click**, because nothing else gives the window under the pointer the keyboard. So a drop on a button presses it, and a drop on a folder's icon goes into the folder that is open, not into the one under the pointer. Drop on an empty part of the window.

**Two computers that control each other** would pass a text round for ever. A text that comes back within 3 s is not sent on, or later if it is long: the time it takes at 1 Mb/s, up to a minute, comes on top. Images and files are marked so clipboard histories and other hosts leave them alone. A text can go through a chain of computers.

**What asks the person something.** Nothing here may raise a system dialog by itself.

- macOS can ask when a program reads the clipboard, unless "Paste from Other Apps" is allowed for it. macOS 27.3 doesn't: it says "always allowed" to every program, even one that never asked, and has nothing to allow in System Settings (checked on two Macs on 2026-12-23). Where it does ask, a program is listed there only after its first question. So Laminar reads at the first copy in a session, which raises it, and after that only once it is allowed (`may_read`). Until then such a Mac gets what was copied elsewhere and gives nothing. Files that somebody copied from Desktop, Documents or Downloads may raise the question for those folders on the host when they are pasted.
- An iPhone or iPad gives without a question what the person pastes with the system's own Paste: Paste in More, and Command+V on a keyboard. With Ctrl+V, or with the keys above the on-screen keyboard, iOS may ask once for each copy. Settings > Apps > Laminar > Paste from Other Apps turns that off. A no is remembered for that copy, so nothing asks again. The app reads the clipboard at no other time.
- A page can't see that something is marked as a password, so it never reads the clipboard by itself. It gets only what the person pastes into the session with the paste keys, and no question from the browser. On a Mac, Ctrl+V for a Windows computer isn't a paste to the browser, so the page asks for the clipboard then, and the browser may ask the person once. Pasting from a menu on the computer pastes what that computer has.
- Android shows a line on the screen each time the app reads what another app copied. It is read once per copy.

**Other devices of the owner.** What came from the other side is put on Apple's clipboards for this device only, so Universal Clipboard doesn't pass it on. Images and files are marked so that clipboard histories don't fetch them before somebody pastes.

**Known gaps.** Paste from a menu on the computer, or with other keys such as Ctrl+Shift+V, takes what the computer has, not what was copied on an iPhone or iPad or in front of a web page. Videos can't be chosen under Photos, only sent as files. On a Linux host Firefox takes only the first of several files (tried with two photos on X11, Firefox 153); Thunar takes them all. On a Windows host, more than 64 MB of files don't paste into a web page, only into a folder. Files and photos from a phone have been tried in a simulator and an emulator, not on a real phone. On GNOME a screen shared with an older permission has no clipboard. Run `laminar ask` on that desktop to give permission again. On GNOME only the window with the keyboard can set the clipboard. If a copy arrives after the switch, bring the first window forward again, then the second. Until then the second computer still has its previous copy. Files can't be dragged out of the picture. When a picture and text are copied together between two connected computers, the Mac passes on both. Linux and Windows pass on only the picture. On a Mac, when a program copies several files and quits at once, as a script can, the last of them may be missing on the other computer. Seen with a script, never with Finder.

## Dragging files out: Mac to Mac

Somebody holds a file on the computer and pulls it past the edge of the viewer's window. In fullscreen there is no edge, so there it stays copy and paste. Built for a Mac viewer and a Mac host (capability `drag_out`); the other rows below are a plan.

1. The pointer leaves the picture with only the left button down: the viewer asks the host what is being dragged (`DRAG`).
2. The host looks for half a second, as the pointer may be ahead of the program that begins the drag. If there are files, it offers them, marked as dragged, so that no clipboard changes, and ends the drag there with one Esc. If not, nothing happens and the drag goes on as before.
3. The viewer starts a drag of its own under the pointer. The files are fetched when they are dropped, with the transfer that a paste uses.

The host tells only about a drag that began while this viewer held the button: it compares the pasteboard's change count with the one at the press. It presses Esc once for each drag, and only while the button is down there with no release waiting. The names are read on a thread of their own, as a program may take a second to say them. More than 1,000 files at once, or names of more than 128 kB, are not offered.

Tried with real drags between two programs of the test's own on one Mac. After Esc during the drag nothing is offered.

On a slow link the answer comes when the pointer is already over the person's own desktop. Until then they see their usual pointer with nothing under it, and the drag still shows on the host at the picture's edge. Then the files' icons appear under the pointer and the drag goes on from there. Letting go before that drops nothing here, and the host gets the release at the edge as it always did. The files themselves come after the drop: the program that took them says how, and the viewer's own line shows a copy that takes longer than a second. Tried with the pointer outside and the answer held back in the test by 0, 100 and 300 ms (`LATE=300`, one run each): all arrived whole. That is not a real link with delay.

Not tried: Finder at either end, another Mac, a real far link.

| Host | How it learns what is dragged |
|---|---|
| Mac | The pasteboard named `drag`: any program may read it. |
| Linux, X11 | The owner of `XdndSelection` gives `text/uri-list` to any program that asks. |
| Windows | Only the window under the pointer is told. So the host puts a small one there that takes no drop and reads the names. |

| Viewer | How it starts a drag |
|---|---|
| Mac | `beginDraggingSession` with `NSFilePromiseProvider`: Finder says where to write. |
| Windows | `DoDragDrop` with the object that a paste uses already (`windows.rs`). It holds up its thread until the drop, so it needs one of its own, or the picture stops. |
| Linux, X11 | SDL can't start a drag: a source of our own, about as long as the one in `tests/conform/drop.py`, with the pointer grabbed. |
| iPad | `UIDragInteraction`, to another app beside Laminar. |
| Phones, browser, Apple TV | No. Save is there instead, except on Apple TV. |

To be found out first for Windows: whether step 3 can take over a button that is already down, as it can on a Mac.

## Messages

Both sides need the `clipboard` capability. Messages have a reliable stream of their own (below), so they never hold back control. Each message is a kind (one byte), a number (u32, little endian) and the rest. Each side numbers its own offers and its own transfers.

| Kind | Number | Rest |
|---|---|---|
| 1 Offer | offer | JSON: `text` and `image` sizes, the first ten `files` names and their `count`. The latest replaces the ones before. |
| 2 Text | offer | The next part of its text |
| 3 Want | transfer | JSON: `offer`, `what` (`Image`, `List`, `Files`), `from`, `length` |
| 4 Data | transfer | Bytes |
| 5 More | transfer | u32: how many more bytes may come. A transfer starts with 1 MiB. |
| 6 End | transfer | From who sends it: complete (empty), or why not |
| 7 Stop | transfer | From who gets it: no more, please |
| 8 Drag | question | From a viewer with `drag_out`: which files are dragged there? The answer is an offer with `drag`, that number, and all names, a folder's with a `/` at the end. |

A side answers only for what it offered in this session, and nothing read for one session goes to the next.

`Files` is the contents of all files, one after the other in the order of `List`, so a folder of small files doesn't cost a round trip for each. Every part of a path is cleaned on both sides: no separators, `..`, device names, streams or control characters.

A message that makes no sense turns the clipboard off for that session. The session goes on.

## Never in the way

`core/live/src/pipe.rs` carries the messages in plain packets, `LMF1` for data and `LMF2` for what arrived, with repeats of its own. A second data channel was tried first. All channels share one flow control, so on Wi-Fi that loses packets a control message waited up to 1.7 s behind a file, and the file got 5 Mb/s.

- It measures how long whole packets take one way. Once that is 4 ms more than on an empty link (or a sixteenth of a long round trip), it sends less, and at most 200 Mb/s ever. Its packets go evenly spread over the round trip. The time that counts is when a thread of its own read the packet from the socket, so a viewer that draws slowly isn't taken for a slow link. A packet that a round of reading left lying counts from that round on: a viewer that falls behind gets less, or pictures would wait behind the file in there. The test `a_file_never_piles_up_in_a_slow_viewer` keeps it so.
- While a picture moves it takes a third of its share, on any link.
- For 0.4 s after a key or click it takes half its share and allows half that delay.
- **On a slow link the picture comes first.** The engine measures the link and gives way to a file, so a file that only avoids queues still makes the picture worse at 10 Mb/s and less. So on a link where the file alone doesn't get 15 Mb/s without a queue, it takes a 32nd of the link until no packet of the picture has gone for half a second. It looks for more room again after 1 s, then 4, 16 and every 30 s, but not while somebody types.
- **A bandwidth limit holds for the picture and files together**, both ways. A file gets what the picture leaves of it, and a 32nd when it leaves nothing. Sound and control messages count too: a file waits while more is sent than the limit pays for in a sixtieth of a second.
- Loss alone doesn't slow it, unless a tenth is lost. A packet counts as lost once one sent more than a quarter of a round trip later has arrived, so a link whose delay varies loses nothing.
- Disks are read and written on other threads.

Files and images that take longer than a second show on the viewer's screen: "Copying from desk: 10%, 3 min left, slower to keep the video smooth", with a × that stops them on both sides (`Clip::copying` and `Clip::cancel`, `live_copying` and `live_copying_stop` for Apple's viewers). The hosts' own screens don't show it yet.

Simulated link, pictures 60 times a second beside a file that never ends (`cargo run --locked --release -p laminar-live --example pipe -- tests/profiles/lan.toml 30`: the link and the pictures' Mb/s, and somebody types unless `KEYS=calm` is set). Milliseconds from sending to the last packet's arrival, as p50, p95, p99. Keys are the first of the ordered message and its copies. Control is an ordered message without copies, in the file's direction.

| Link | File | Pictures | Keys | Control | File Mb/s |
|---|---|---|---|---|---|
| Home Wi-Fi with Tailscale (`wifi-tailnet`), 25 Mb/s of pictures | none | 9.5, 18.5, 19 | 2, 11, 12.5 | up 3, 12.5, 14; down 4, 13, 16.5 | |
| | to the viewer | 9.5, 18.5, 19 | 1.5, 10.5, 12 | 3.5, 13, 16 | 3.7 |
| | to the host | 9.5, 18.5, 19 | 2, 11, 13 | 3, 12.5, 13.5 | 12.6 |
| | to the viewer, while somebody types | 9.5, 18.5, 19 | 2, 11.5, 12.5 | 3.5, 13.5, 16 | 3.0 |
| | to the host, while somebody types | 9.5, 18.5, 19 | 2, 11, 12.5 | 3, 12.5, 13.5 | 8.8 |
| Cable, 200 Mb/s (`lan`), 30 Mb/s of pictures | none | 4.5, 4.5, 4.5 | 1.5, 1.5, 1.5 | up 1.5, 1.5, 1.5; down 1.5, 3, 3.5 | |
| | to the viewer | 4.5, 5, 5 | 1.5, 1.5, 1.5 | 2.5, 5, 5 | 150.0 |
| | to the host | 4, 4, 4 | 4, 5, 5.5 | 4, 5, 5.5 | 179.6 |
| | to the viewer, while somebody types | 4, 4.5, 4.5 | 1.5, 1.5, 1.5 | 1.5, 4, 4 | 103.4 |
| | to the host, while somebody types | 4, 4, 4 | 2.5, 3, 3.5 | 2.5, 3, 3.5 | 171.1 |
| Cellular (`cell-good`), 5 Mb/s of pictures | none | 35, 35, 35 | 26, 26, 26 | up 26, 26, 26; down 26, 33.5, 34 | |
| | to the viewer | 35, 35.5, 53.5 | 26, 26, 26 | 27, 34, 52.5 | 0.5 |
| | to the host | 35, 35, 35 | 28.5, 34.5, 36.5 | 28.5, 34.5, 36.5 | 2.3 |
| | to the viewer, while somebody types | 35, 35, 35.5 | 26, 26, 26 | 26.5, 34, 182.5 | 0.3 |
| | to the host, while somebody types | 35, 35, 35 | 28, 29.5, 30.5 | 28, 29.5, 32 | 2.3 |

These are models, with the same numbers on every run.

The whole Linux host and viewer, with a real session between two private displays on one computer (`tests/conform/clipboard-app.sh`, RTX 2080 Super, Ubuntu 26.04, 1280x720, moving pictures, 200 MB each way). The middle of three runs on 25 December 2026. They differed by at most 0.7 ms and 1 Mb/s:

| | Pictures/s | Capture to decoded, p50/p95/p99 ms | Time between pictures, p50/p95/p99/longest ms | File Mb/s |
|---|---|---|---|---|
| No copy | 60.0 | 6.1/6.7/7.0 | 16.7/17.6/18.1/18.7 | |
| To the host | 60.0 | 6.2/6.9/7.2 | 16.7/17.7/18.1/18.6 | 150 |
| To the viewer | 60.0 | 6.5/7.4/7.7 | 16.6/17.7/18.3/19.1 | 185 |

Text arrived after 11 to 13 ms. An earlier run with 300 MB had one gap of 33 ms while copying to the host. When the viewer was killed in the middle of a paste on the host, the paste ended after 15 s, when the host gave the session up, and left nothing.
