---
title: Laminar privacy policy
nav: Privacy
description: Laminar has no account and no server of its own, and sends its maker nothing. See what passes between your devices, what stays on them, and what other services can see.
updated: 2026-12-25
---

# Privacy policy

Laminar has no account and no server of its own. The app sends its maker nothing: no usage numbers, crash reports, or advertising identifiers. It shows no ads.

This policy covers the Laminar apps on every system and this website. Laminar is made and published by Anant Narayanan, one developer.

**What crosses, and to whom.** Picture, sound, keyboard, mouse, touch, controllers, the clipboard, files you send, and (if you turn it on) your microphone pass between your device and the computer you paired it with. Everything is encrypted end to end, so neither we nor anyone in between can read it, and Laminar doesn’t record it. Files and pictures you send or paste are saved where you put them, and some are stored temporarily in the app’s own folder.

**The clipboard** is sent to the computer you are currently controlling. On Mac, Windows, Linux, and Android, Laminar automatically sends what you copy while controlling a computer, including whatever you copied beforehand. iPhone, iPad, and browsers send only what you paste. Items a password manager marks as secret aren’t sent automatically, though a password copied from a program that doesn’t mark it is sent like any other text. There is no setting to turn this off yet. [How it works](https://github.com/anantn/laminar/blob/main/docs/clipboard.md).

**The microphone** is used only while you have it turned on or while you dictate. Dictated speech is converted to text on the computer you are controlling.

**The camera** is used only to scan the QR code of a new device. Camera images stay on your device and aren’t saved.

**What stays on your devices.** Laminar stores your pairings, your settings, and a log of each session containing numbers such as delay, frame rate, and data used. Session logs hold no pictures, sound, typed or copied text, window titles, addresses, or names of people or computers. They do record hardware and system details for each side: model, processor, graphics card, memory, system version, and screen size. The computer you control sends those details about itself to your device even if that computer keeps no logs. See [where they are stored](https://github.com/anantn/laminar/blob/main/README.md#reporting-a-problem). On Android, they are deleted when you uninstall the app. On iPhone, iPad, or Apple TV, forget your computers in Laminar first, because the system keychain can retain a pairing after the app is removed.

**Updates.** Builds downloaded from our release page can check for newer versions. On Mac, Windows, and Android, Laminar asks your permission first, and you can toggle it later in Settings. Once a day, it fetches a small file from GitHub. As with any web page, GitHub sees your internet address along with the name and version of the app making the request (on Android and Linux, just the name). On a Mac, requests also name the language you use, as every request does. Nothing else is sent: no identifier for you or your computer, and nothing about the computer itself. On Linux with our .deb package, `laminar` and `laminar status` check for updates when you run them; set `LAMINAR_NO_UPDATE_CHECK=1` in `~/.config/laminar.conf` to turn that off. On Steam Deck and with Flatpak, the system checks for updates for all installed apps, and Laminar’s updates come from GitHub too. Builds you compile yourself never check for updates. Apps installed from the App Store, TestFlight, or Google Play are updated through those services.

**On your network.** A computer sharing on your local network announces itself there, much like a printer, with its name and a number that doesn’t change so your devices can find it. Anyone else on that network can see both, even in a café, though they can’t connect without pairing. To turn off local announcements, choose *Tailscale only* under *Share on*, or omit `--lan` on Linux.

**Keystrokes on a controlled Mac.** While someone is connected with control, every key pressed on that Mac passes through Laminar. This is needed because macOS marks keys typed by Laminar, and some programs reject marked keys. Laminar looks only at who sent a key, changes only its own, and stores none. Read [why this is needed](https://github.com/anantn/laminar/blob/main/docs/dictation.md#keys-on-a-mac-host).

**The Windows lock screen.** If you allow a device to access a locked Windows PC, Windows’ event log on that PC records the device’s name when it connects and disconnects, as well as which button it pressed in a permission prompt. That log is for the PC’s administrator, and Windows decides how long it is kept.

**Other services.** Apple’s TestFlight and Google Play report install counts to app makers and share crash reports if your device settings allow it. When you turn on dictation, the computer downloads [the speech model](https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf) once from huggingface.co; as with any download, huggingface.co sees that computer’s internet address. If you use [Tailscale](https://tailscale.com/privacy-policy), Tailscale’s privacy policy applies. If you report a problem on GitHub, what you write there is public.

**This website.** It sets no cookies, counts no visits, and loads nothing from other places. GitHub hosts it and [logs the internet address of every visitor](https://docs.github.com/en/pages/getting-started-with-github-pages/what-is-github-pages#data-collection) for security.

{{signup}}**The TestFlight list.** If you leave your email on this website to get the TestFlight link, a service called [FormSubmit](https://formsubmit.co) sends it to us by email. By its own account it keeps a copy for 30 days. We use the address for that link and nothing else, and delete it once Laminar is in the App Store, or sooner if you ask.

{{end}}**Deleting your data.** What Laminar stores is on your own devices and computers, so you delete it there: remove a pairing from the list, delete the session logs, or remove the app. We have no copy{{signup}}, apart from an email address you left for TestFlight{{end}}.

**Questions and changes.** For questions, write to [hello@laminardesktop.org](mailto:hello@laminardesktop.org) or [open an issue](https://github.com/anantn/laminar/issues), which everybody can read. Please [report security problems privately](https://github.com/anantn/laminar/security/advisories/new). When this policy changes, the date at the top changes too, and earlier versions stay in the page’s [history](https://github.com/anantn/laminar/commits/website/content/privacy.md).
