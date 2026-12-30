# Easier pairing

Two ways to let a new device in (`core/live/src/ask.rs` and `vouch.rs`): a 4-digit code shown on the new device and typed on the computer, and a QR code on the new device that a paired phone scans and allows. Saved pairings stay as they are. The way before these, 8 digits shown on the computer and typed on the device, went with 0.12. A pairing made with them stays good.

## 1. Code on the new device

1. The person picks a computer. The device makes a random 4-digit code, shows it, and dials with `R`, its 33-byte SPAKE2 message made from that code, and its name in clear. The card shows none of that name, only a kind of device from a fixed list, since a stranger could write a code into it. An idle or busy host answers `+` (a card is up), `-` (pairing is off or paused) or `#` (list full). A host from before 0.10 closes or says `!`, and the device says that the computer needs a newer Laminar.
2. The computer shows "An Apple TV wants to connect. Type the code it shows", with four digits to fill in. The same from its menu bar, the Laminar window, or `--pair 1234` given to the host program (over SSH, or in a session) where nobody sits. "Pair over SSH" beside the code lists that command for a Mac, Windows and Linux with the code already in it. Its words are in `clients/icons/icons.json` ("ssh") for every app. The commands name the program where an install puts it. For a host you built yourself, give its own path: `--pair 1234` is the same. The card never takes the keyboard: it needs a click into the field, and Return or the button to send. The code is on the new device's screen only, never on the computer's.
3. Only then does the host make its own SPAKE2 message, from the typed digits, and answer. The rest is the exchange that every connection starts with: sealed hellos that carry both fingerprints, then the pairing is stored. An idle host goes straight on to the picture; a busy one stores the pairing and the device dials again.

**Why 4 digits are enough.** SPAKE2 gives an attacker one guess for each run of the exchange and nothing to test later, so what counts is how many runs they can cause. In this direction a run needs a person to type a code. Nobody can guess at a host by dialing it.

| Attack | What stops it |
|---|---|
| Dial the host and guess | Nothing happens until someone types a code there. That code is tried once, against one request: 1 in 10,000 |
| Answer in the computer's place | A code meets one answer. After a wrong one the device makes a new code: 1 in 10,000 |
| Sit in between | Both of the above, so 2 in 10,000 each time the person types a code, and a failure shows on both screens |
| Record it and try codes offline | SPAKE2 leaves nothing to try against |
| Ask with the same name at the same moment | Two requests are listed with their addresses, none is chosen beforehand, and the host says that two devices are asking |
| Make cards pop up | One waiting request per address, four in all. After 5 from this network that nobody answered, none for 10 minutes, or until someone opens pairing on the computer. Off with "Allow new pairings" |

Limits, kept on disk and counted over all requests at that host: three wrong codes are free, then a wait of 10 s that doubles up to an hour; a pairing or a day resets it. A request and its code last 3 minutes. The device stops after three failures in a row and says that something may be in between. A stranger can't lock anyone out: only codes that a person typed count. So a person who retries until the first wait has given an attacker who sits in between 6 chances in 10,000.

## 2. QR code and a paired phone

The QR code holds a one-time 128-bit key K, the SHA-256 of the new device's certificate, a port and its private addresses. It is good for one use and 5 minutes. The device listens on that port only while the code is on screen.

1. The phone scans it **inside Laminar** and connects to the new device. SPAKE2 with K and the fingerprint as password; the device sends its name, sealed.
2. The phone shows "Let Sam's Apple TV use your computers?" with their names. Nothing happens without the tap on Allow.
3. For each computer the phone dials the host with `G`, its viewer ID and the usual exchange, and sends, sealed, the new device's fingerprint and name, **signed with the phone's own certificate key** over this exchange. The host checks the signature against the fingerprint it has for the phone, makes a new ID and a new random secret, stores the device with "added by Sam's Duo", shows a notice, and answers with ID, secret, name and addresses. Works during a session without touching it.
4. The phone passes those and the hosts' fingerprints to the device, which stores one ordinary pairing per computer. The phone lists what worked and why the rest didn't (off, full, not reachable, too old).

| Attack | What stops it |
|---|---|
| Someone sends the owner a link or a picture of a QR code | No link opens this page. The phone must reach the device at a private address first, then a person taps Allow under its name |
| Someone photographs the QR code | The hosts admit only the certificate in it, whose key never leaves the device. Someone on the same network could still answer first and give the device a list of false computers, so the device shows who paired it |
| A stolen secret without the key (a page server can read a browser's) | The signature. A browser can't sign with its key, so a browser can't add devices |
| A view-only host, or "Allow new pairings" off | Refused: that phone couldn't have typed a code there either |
| A lost phone that added others | Its additions are named in the list. Removing it removes them and what they added too, unless the person keeps them |

A paired phone gains nothing it couldn't do by opening the computer and typing the code there, with one exception: a locked computer. A grant works there too, since the phone's owner may be far from it. So the computer keeps a notice, "Sam's Duo let Sam's Apple TV use this Mac", until someone at the unlocked screen has seen it.

## How it is built

- **A grant is on file before anyone hears of it.** The host's app stores the new device (prompt event 6: 1 stored, 0 refused, -1 couldn't be saved), and only then the phone and the device get their yes. An answer that got lost and a second ask leave one pairing.
- **The list on file counts, not a host's copy.** Before a host saves anything it reads the file again and changes only what this connect or this removal is about (`live_settle_pairings`, `live_paired_now`). So one that was let in and removed while the host waited is gone, one that another program let in stays, and a known device that brings a new login key is updated only while it is still on file. Reading, changing and writing happen under one lock, which `--remove-viewer` takes too: a second file on Windows (`phone.dpapi.lock`) and Linux (`host-….lock`), `laminar-pairings.lock` in the account's temporary folder on a Mac.
- **A list that can't be read is never written over.** The host tries a few times, saves nothing, and goes on with the list it had. Only a file or Keychain entry that doesn't exist counts as an empty list.
- **Limits at the host:** four requests at once, three of them from the local network; two checks at once from one address, and a crowded host says so (33 `~` bytes) instead of closing.
- **C interface:** `live_desk_*` for the card, `live_invite_*` for the QR code, `live_vouch_*` for the phone, prompt event 5 for the list of requests (on a host) or the code to show (on a new device).
- **QR text:** `LAMINAR:` and base32, so it fits the QR code's compact letters. The camera app does nothing with it.
- **Windows Firewall.** The bridge starts the copy of `laminar-host.exe` beside it with `--invite NAME`. That program checks for inbound TCP access before listening on a random port. If it can’t read the firewall rules, it listens anyway. If blocked, the app offers Allow… to run `Laminar Setup.exe --firewall` as administrator. This adds sharing’s rule for that program on the local subnet and Tailscale (`100.64.0.0/10`), without installing drivers or turning on sharing. Declining leaves the listener closed. Closing the dialog closes the host’s stdin. The bridge saves any valid answer it reads through the private pipe, even if the dialog has closed or the app quits during the address checks.
- **Tests:** `cargo test -p laminar-live --lib` (`ask`, `vouch`, `gate`, `pair`), `tests/conform/letting-in.sh` (a whole Linux host: wrong code, right code, a phone that lets a device in, removing the phone), `clients/web/pairing.mjs` (the page in Chrome).

| | Shows a code | Shows a QR code | Scans and allows | Takes the code as a host |
|---|---|---|---|---|
| iPhone, iPad | yes | - | yes | - |
| Apple TV | yes | yes, on its home page | - | - |
| Mac | yes | yes | - | card, menu bar, `--pair` |
| Steam Deck, Linux | yes | yes | - | `--pair` |
| Windows | yes | yes | - | card, `--pair` |
| Android | yes | - | yes | - |
| Web page | yes | no, a page can't listen | no, it can't sign | - |

A test host can still open a code of its own (`live_show_code`): the Linux hosts with both `--pair` and `--pair-auto`, a Mac trial build with `--trial-pipe`. The exchange for it is `P` in [the protocol](protocol.md). No installed host opens one, and then it answers no `P`.
