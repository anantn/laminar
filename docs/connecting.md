# Connecting

On this page, the host is the computer whose screen is shared, and the viewer is the device you use it from. Check the sections below if your first connection didn't work, or if you want to connect from outside your home or from a browser.

## If the viewer can't find the host

Viewers on Mac, iPhone, iPad, Apple TV, and Android search the network for hosts. On Windows, Linux, and Steam Deck viewers, type the host's address.

On a Mac or Windows host, the address is shown on the page where you turned on sharing. On a Linux host, `ip -4 -brief address` lists it. The port is 8789 and doesn't need to be typed.

On a Mac or Windows host, "Share on" must be set to "Tailscale and local networks," which is the default. Windows treats a new network as Public, and Laminar doesn't share on public networks on its own. Mark your home network as Private in Windows settings, or open *This PC*, choose *More* beside *Address* and turn on *Share on public networks*.

A Linux host with a firewall needs TCP port 8789 open to your network. For example, run this command with your own network's address:

```sh
sudo ufw allow from 192.168.1.0/24 to any port 8789 proto tcp
```

To be found by name, a Linux host also needs UDP port 5353 open.

## If pairing works but no picture appears

The picture travels directly between the host and the viewer over UDP on changing ports. Guest Wi-Fi networks often block the host and the viewer from reaching each other this way. Use a network that lets them talk to each other.

## Away from home

Install [Tailscale](https://tailscale.com) on both the host and the viewer, sign in to the same account, and use the host's Tailscale name or address in the viewer. After installing Tailscale on a Linux host, run `laminar` again.

## If no one is signed in to the Mac

After a restart, or after someone signed out, a Mac shows its login window, and sharing hasn't started yet. To sign in there from a paired device, first open *This Mac* in Laminar on the Mac, turn on *Sign in remotely* and answer macOS’s administrator question. Connect once from each device while someone is signed in. This works from Mac, iPhone, iPad, Android, Windows, Linux and Steam Deck viewers.

If FileVault is on, someone first has to type the password at the Mac after a restart. Until then the disk is locked, and Laminar can't run.

Before deleting Laminar, turn off *Sign in remotely* in every account that uses it. Check that the switch stays off. Deleting the app alone leaves the login helper and enabled accounts on the Mac.

## If no one is signed in to a Linux computer

On the [Linux host](linux-login.md), run `laminar sign-in on` and connect once from each paired device with control. When the sign-in screen is available, choose *Sign in*. Check the keyboard layout shown above the picture before typing.

On a Steam Deck, press A on the password field to open Steam’s keyboard. Steam + X also opens it. Use the D-pad to move between the field, Send, the row of keys and Close. Press A to choose or B to close. After signing in to a Mac or Linux computer, Laminar keeps trying to reach the desktop for 90 seconds.

## In a browser

A host can serve a web page that acts as a viewer. The host and the viewer both need [Tailscale](https://tailscale.com), signed in to the same account, because browsers only decode video on a secure page. If Tailscale has never made a secure address for you, turn on [HTTPS certificates](https://tailscale.com/docs/how-to/set-up-https-certificates) first. The page has been tested mostly in Chrome.

With a Windows host, the viewer needs hardware that decodes HEVC or AV1. If the browser can't use any, as with Chrome on some Linux computers, the page says that it can't show the picture.

**Mac and Windows hosts:** choose *This Mac* or *This PC* in Laminar and turn on *Use from a browser*. Open the *Web address* on the viewer.

**Linux hosts:** allow Laminar to use Tailscale once, then stop normal sharing and start it with the page:

```sh
sudo tailscale set --operator=$USER
laminar off
laminar share --page 0
```

Leave the terminal open. On the viewer, open `https://my-host.example.ts.net:8790` with your host's own Tailscale name in place of `my-host.example`.
