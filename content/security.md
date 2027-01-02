---
title: How Laminar protects a session
nav: Security
description: Laminar encrypts every session end to end, pairs with a four-digit code instead of an account, and sends nothing to its makers. See what protects each part, which parts resist quantum computers, and what has not been checked.
updated: 2026-12-30
---

# How Laminar protects a session

A remote desktop can do everything you can do at your computer. This page explains what protects your computer from others and what we can’t promise.

## In short

- Every session is encrypted end to end, even on your local network and over Tailscale.
- There are no accounts, no servers of ours, and no relays.
- Unpaired devices can’t connect. A computer accepts one connection at a time and remembers up to 16 paired devices.
- Laminar sends us nothing and never uploads its logs. If you allow update checks, it fetches a small file from GitHub once a day, and GitHub sees your internet address. On Linux, the app checks when you open it and once a day, and so does `laminar` when you run it, unless you turn that off.
- No outside party has audited Laminar. The code is open, so you can inspect it yourself.

## Pairing with four digits

1. The viewer generates a four-digit code and displays it.
2. You type the code on the host.
3. Both sides use the code to verify each other with SPAKE2. The code itself is never sent, and a recording of the exchange gives nothing to guess against.

Four digits are enough because a stranger can’t guess by connecting; every attempt requires someone to type a code at your computer. Each code works for one attempt and expires after three minutes. After three wrong codes, the computer waits 10 seconds, doubling the wait after each additional wrong code up to an hour.

A paired phone or iPad can also approve a new Mac, Apple TV, Linux computer, or Steam Deck: scan its QR code in Laminar and tap Allow. If you remove a device from the list on the computer, it can’t connect again.

## Encryption

| Part | Protected by |
|---|---|
| Picture, sound, keyboard, mouse, clipboard, and files | DTLS and SRTP, tied to each side’s own certificate |
| Keys, when both apps are new enough | DTLS 1.3 with X25519 and ML-KEM-768, designed to resist a future quantum computer |
| Keys in a browser | The browser’s standard ones, not post-quantum |
| Pairing | SPAKE2, not post-quantum |

## What Laminar can do on your computer {#on-the-computer}

- **Mac:** Laminar can record the screen and control the computer. macOS asks your permission for both.
- **Windows:** Laminar runs under your user account, without administrator rights.
- **Sign in remotely:** This is off by default. One switch on the computer, confirmed by an administrator, installs a small helper with system rights. Paired devices can then see the sign-in screen after a restart or after someone signs out, and unlock a locked Windows PC. Signing in still takes the account’s password. A paired device can see the names of the accounts and restart the computer without one, like anyone standing in front of it. Turn the switch off in every account that uses it before you delete Laminar, or the helper stays on the computer. This is a young feature, tried mostly on virtual computers.
- **Administrator access on a Windows PC:** With “Sign in remotely” on, a device can also answer Windows permission prompts and control windows that run as administrator. The switch gives this to the devices already paired, so check that list first. You allow each later device on its own at the PC. Control of an administrator window ends with the session, when the PC locks, and after five minutes without use.
- **Linux:** Laminar controls one X11 screen, or your Wayland desktop on Hyprland, KDE, and GNOME (KDE and GNOME prompt you first). Anyone you pair can use everything on it.

## Microphone, speech, and clipboard

- Your microphone stays off until you enable it for a computer. Even then, it is meant to open only while an app on that computer is listening or while you dictate. If the app on Windows, Steam Deck, or Android hangs, the microphone can stay open, though any audio captured then is discarded.
- Speech is converted to text on the computer you are controlling. Neither the audio nor the text is stored.
- Anything an app marks as a password isn’t copied across. Because a browser can’t see that mark, it sends whatever you paste.

## Logs

Laminar stores session numbers such as delay, frame rate, and data used locally on your devices and computers. The logs also record hardware and system details for each side: model, processor, graphics card, memory, system version, and screen size. During a session, the computer and your device exchange some of these numbers, and the computer sends those details to your device. Session logs contain no pictures, sound, typed or copied text, keys, window titles, addresses, or names of people or computers. You can delete them or turn logging off.

Terminal output from the sharing program is different: it lists addresses and devices, so review it before showing it to anyone.

## Report a problem

Please [report security problems privately on GitHub](https://github.com/anantn/laminar/security/advisories/new).
