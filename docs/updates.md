# Updates

How somebody who downloaded Laminar gets the next version. There is no server of ours: everything is a file on the GitHub release. One Ed25519 key signs what the apps and the Flatpak source fetch by themselves. The `.deb`, the Arch package and the single Flatpak file, which people download by hand, are only in `SHA256SUMS`. The Android app goes through Google Play, so a release has no APK.

| Where | How | Code |
|---|---|---|
| Mac | [Sparkle](https://sparkle-project.org) reads `appcast.xml`, loads `Laminar-VERSION.dmg` and replaces the app | `clients/apple/Updates.swift`, `ShareModel.renew` |
| Windows | [WinSparkle](https://winsparkle.org) reads the same file and loads `Laminar-VERSION-Setup.exe`, which replaces the program folder | `clients/windows/app/Updates.cs`, `tools/installer/laminar.nsi` |
| Steam Deck, Linux Flatpak | a Flatpak source at `https://laminardesktop.org/flatpak/`. The system updates it, on the Deck with Discover | `clients/deck/flatpak`, `tools/updates/flatpak.py`, `.github/workflows/flatpak.yml` |
| Ubuntu, Debian and Arch | Settings in the app, `laminar` and `laminar status` lead to the download. Install the new download with `sudo apt install ./FILE.deb` or `sudo pacman -U ./FILE.pkg.tar.zst` | `hosts/linux/package/laminar` |
| Android APK outside Google Play, only when built with `UPDATES=1` and the keystore | a note with a link | `Updates.kt` |
| App Store, TestFlight, Google Play | they do it themselves | |

From 0.14 on, `laminar-desktop` updates the host and viewer together. It replaces `laminar-host` and, on Arch, `laminar-viewer` too. On Arch answer `y` to remove each old package, including the `-git` ones. Pairings and the choice to share stay. A host sharing on 0.12 or newer changes over by itself once the last device disconnects and the programs started through Laminar have closed. Open the viewer again to use the new version.

The Flatpak stays viewer only, with pairings of its own. The `.flatpak` on the release is one file without a source, so it never updates. Links for people go to `https://laminardesktop.org/flatpak/Laminar.flatpakref`: that file says which key to trust, so it has to come over https all the way. It can't take over an installed single file: it says "already installed" and adds only the source, so `flatpak update` finds nothing. `flatpak uninstall --user com.dreambard.laminar` comes first then, and keeps the paired computers.

## Check a download

Every release has a file `SHA256SUMS` with the checksum of each download. Compare yours with the line that has its name:

| On | Command |
|---|---|
| Mac | `shasum -a 256 FILE` |
| Windows, in PowerShell | `Get-FileHash FILE` |
| Linux | `sha256sum FILE` |

The Windows installer isn't signed yet, so Windows warns when you open the one you downloaded. Updates are different: the Mac and Windows apps check our signature on every update before they install it.

## What holds

- **No session ends** on a Mac or Windows. The new version waits until no session is open and, on Windows, no device has used the PC for a minute. The Mac app says so over the session after the click on Install and Relaunch, and again when somebody looks for updates meanwhile. Only a device that connects in the few seconds in which the update begins is cut off. On a Mac the app is replaced first, and its sharing part, which runs on its own, when nobody has used the Mac for a minute.
- **Sharing is on again afterwards.** If the new version doesn't stay up for 10 seconds and answer (Mac) or listen (Windows), the one before comes back: after 90 seconds on Windows, after 60 on a Mac. That version isn't offered again by itself. So a new version may not write its settings (`share.json`) in a form that the one before can't read. In two cases on Windows sharing stays off until somebody at the PC runs the installer again, which repairs it: the new version doesn't start and another program, such as a virus scanner, keeps one of its files open for more than 30 seconds, or the PC loses power in the seconds in which the installer unpacks. If the Mac app ends in the minute in which it watches its new sharing part, nobody brings the old one back.
- **Pairings, settings and the Mac's permissions stay.** They are outside of what is replaced, and macOS keeps a permission for our team's app, whatever its version.
- **Only what our key signed is installed.** On the Mac also the list itself is signed, and the app has to be from the same team. WinSparkle doesn't sign its list, so the app compares the installer's own version: an older one, signed long ago, is refused.
- **The Windows service for locked screens is never touched by an update.** It has the system's rights, and it is in Program Files. When a new version has a newer one, This PC says so, and an administrator renews it, as before.
- **The Mac's helper for signing in remotely isn't touched either.** It is in `/Library/Application Support/Laminar/Login`, and only if a device was allowed. This Mac says when a newer one is ready, and an administrator installs it. An update never installs the helper where it wasn't.
- **People are asked first** on a Mac, Windows and Android, at the second start (on Android the second time the list of computers opens), and Settings has the switch. It looks once a day. On Android a look that failed is repeated the next time the list opens. [What GitHub sees](privacy.md).
- **Builds for yourself don't look.** Only the release's builds do: `UPDATES=1` for the Windows installer, the .deb, the Arch package and Android (there also with `LAMINAR_KEYSTORE`), and `clients/apple/release.sh` for the Mac. Without `tools/updates/public.key` none does, and nothing about updates is shown.

## The key

Once, on the computer that makes the releases, in a terminal:

```
tools/updates/key.sh key
```

It asks for a passphrase and writes the public half to `tools/updates/public.key`, which goes into the repository. The private half stays in `~/Documents/Laminar signing`. Back it up as it says, and check the copy with `key.sh proof COPY`: no list is made before that. Whoever loses the key can't update anybody. People would then have to download Laminar once by hand, and on Linux add the source again.

## The website and the Flatpak source

Both are on GitHub Pages at `https://laminardesktop.org`, the source under `/flatpak/`. GitHub knows only one upload for a repository, so `.github/workflows/flatpak.yml` puts both up together: `www/` from the branch `website`, and the source from the newest release that has one. If one of them is missing or isn't signed it uploads nothing, and what is up stays.

Once, before the first release that people update from, in the repository's settings: Pages, Source: GitHub Actions, the custom domain, and Enforce HTTPS. Then Environments, github-pages, and under the deployment branches and tags the tag rule `v*` and the branch `website`, because a release runs on its tag. The branch `website` holds the finished pages in `www/`, without a folder `flatpak` there, and this file as `.github/workflows/website.yml`, because GitHub reads the workflows of the branch that was pushed:

```yaml
name: Website
on:
  push: { branches: [website] }
  workflow_dispatch:
permissions: { contents: read, pages: write, id-token: write }
jobs:
  up:
    uses: anantn/laminar/.github/workflows/flatpak.yml@main
```

## A release

`main` reads as a list of milestones. Each version is one to three commits: what is new, with its tests, repairs and texts, and the version number in the last. Small repairs wait for the next version, and only what can't, such as a wrong download link or a security hole, goes out by itself.

1. Raise the version with `tools/version.sh 0.14`, which writes it into every file that has to say it, land it, and push the tag `v0.14`. The workflow makes a draft with the Windows installer, the Flatpak, `laminar-desktop_0.14_amd64.deb` and `laminar-desktop-0.14-1-x86_64.pkg.tar.zst` for Arch and Omarchy. All are in `SHA256SUMS`.
2. On the Mac with the keys, build `Laminar-0.14.dmg` (`SEND=1 clients/apple/release.sh mac`, which also has Apple notarize it). Put `Laminar-0.14-Setup.exe` and `flatpak-source.tar` beside it from the tag's workflow run (`gh run download RUN -n download-windows`, then the same with `download-flatpak`), not from the draft: whoever may write to releases could have changed them there. Take only `SHA256SUMS` from the draft.
3. `tools/updates/key.sh list VERSION FOLDER [NOTES.txt]` writes `appcast.xml` and `Laminar.flatpakref`, signs `flatpak-source.tar` and renews those files' lines in `SHA256SUMS`.
4. Put `Laminar-0.14.dmg`, `appcast.xml`, `Laminar.flatpakref`, the signed `flatpak-source.tar` and `SHA256SUMS` on the draft.
5. Publish it. Each file has the version in its name, but for `appcast.xml`, `Laminar.flatpakref` and `flatpak-source.tar`, which are asked for by name. From then on installed copies find it, and the workflow puts the Flatpak source up beside the website.

Without `appcast.xml` on the newest release the apps say nothing about it. The Flatpak source doesn't need that file.

The address of the Flatpak source is written into every installed copy, so `key.sh` signs the source only if it answers over https and doesn't forward. Until then `key.sh list` signs the rest, which can be published. Later `key.sh flatpak FOLDER` signs the source for the same version: put `flatpak-source.tar`, `Laminar.flatpakref` and `SHA256SUMS` on the published release, and push a commit to the branch `website`, an empty one will do. GitHub publishes only once for a commit, and calls a second time a success too. If it has to change, `flatpak build-update-repo --redirect-url=NEW repo` before signing tells installed copies the new address, as long as the old one stays up for a while (tried on 24 December 2026).
