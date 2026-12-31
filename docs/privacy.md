# Privacy

Laminar has no account and no server of its own. The app sends its maker nothing: no usage numbers, no crash reports, no advertising identifier. It shows no ads.

**What crosses, and to whom.** Picture, sound, keyboard, mouse, touch, controllers, the clipboard, files you send and, if you turn it on, your microphone go between your device and the computer you paired it with. They are encrypted from one end to the other, so nobody in between can read them, and neither can we. Laminar doesn't record them. Files and pictures that you send or paste are stored where you put them, and some for a while in the app's own folder.

**The clipboard** goes to the computer that you are using at that moment. The apps for Mac, Windows, Linux and Android send what you copy by themselves while you control a computer, also what you had copied before. An iPhone, an iPad and a browser send only what you paste. What a password manager marks as secret isn't sent by itself. A password copied from a program that doesn't mark it goes like any other text. There is no switch for this yet. [How it works](clipboard.md).

**The microphone** is used only while you turn it on or dictate. Dictated speech is turned into text on the computer you are using.

**The camera** is used only to read the QR code of a new device. The pictures stay on the phone and aren't kept.

**What stays on your devices.** The pairings, your settings, and a log of each session with numbers such as delay, frame rate and data used. The logs hold no pictures, sound, typed or copied text, window titles, addresses or names of people or computers. They do say what each device is: model, processor, graphics card, memory, system version and screen size. The computer you watch sends that about itself to the viewing device, also if it keeps no logs. [Where they are](logs.md). On Android they go when you remove the app. On an iPhone, iPad or Apple TV forget your computers in Laminar first, because the system's keychain can keep a pairing after the app is gone.

**Updates.** The downloads from our release page can look for a newer version. On a Mac, Windows and Android Laminar asks first, and Settings has the switch. Once a day it then fetches a small file from GitHub. GitHub sees your internet address, as with any page, and the name and version of the program that asks (on Android and Linux only the name). A Mac adds the language you use, as with every request. Nothing else is sent: no number for you or your computer, and nothing about the computer itself. With our packages for Ubuntu, Debian and Arch, the app asks when you open it and once a day while it stays open, without a question first. The commands `laminar` and `laminar status` ask when you run them. `LAMINAR_NO_UPDATE_CHECK=1` in `~/.config/laminar.conf` turns all of that off. On a Steam Deck and with Flatpak, the system looks for updates of all its apps, and ours come from GitHub too. What you build yourself never looks. The App Store, TestFlight and Google Play update what you got from them.

**On your network.** A computer that shares on the local network announces itself there, as printers do, with its name and a number that stays the same, so that your devices can find it. Others on that network can see both, in a café too. They can't connect without pairing. Choose *Tailscale only* under *Share on* and it stops. On Linux leave out `--lan`.

**Keys on a Mac that is being controlled.** While someone is connected with control, every key pressed on that Mac passes through Laminar, because macOS marks the keys that Laminar types and some programs refuse marked ones. Laminar looks only at who sent a key, changes only its own, and keeps none. [Why](dictation.md#keys-on-a-mac-host).

**The lock screen of a Windows PC.** If you let a device in there, Windows' own event log on that PC notes which device came and went, by its name, and which button it pressed in a permission prompt. That log is for the PC's administrator, and Windows decides how long it stays.

**The login window of a Mac.** When you turn on *Sign in remotely*, your Mac keeps the names and public keys of paired devices in a file private to your account. Older versions kept a list of device names that every account could read. Updating the login helper or turning the switch on or off removes that list. The system log notes which device came and went, by its name. Laminar sends neither file nor log anywhere, and neither holds what was typed.

**Other services.** Apple's TestFlight and Google Play tell every maker how often an app is installed, and pass on crash reports if your device's settings allow it. If you turn dictation on, the computer downloads the speech model once from huggingface.co, and a Windows PC also the program that runs it from github.com. They see that computer's internet address as with any download. If you use [Tailscale](https://tailscale.com/privacy-policy), its own policy applies to it. If you report a problem on GitHub, what you write there is public.

Questions: write to hello@laminardesktop.org, or [open an issue](https://github.com/anantn/laminar/issues), which everybody can read. Changes to this page are in its history.
