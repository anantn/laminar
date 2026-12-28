# Security

Laminar lets one computer see and control another, so please tell us about security problems privately first.

**[Report a security problem](https://github.com/anantn/laminar/security/advisories/new)** through GitHub. Only the maintainers and you can see it. Please don't open a public issue or pull request for it.

Without a GitHub account, write to hello@laminardesktop.org.

It helps to say:
- what somebody could do, and what they'd need first (the same network, a paired device, a file you open);
- the commit you tried it on, and which systems;
- the steps, or a small program that shows it.

Please leave out other people's data, and test only on computers that are yours.

## What counts

Above all: connecting without pairing, reading or changing a session from outside, getting more control than the person allowed, writing files outside the folder they were meant for, and anything private that ends up in a log or a report.

## What Laminar trusts

- **Programs that already run as you.** They can use your desktop without Laminar, so it doesn't defend against them. On Windows they can also use the virtual display and the virtual controllers: setting up sharing lets everybody who is signed in at the PC open these two drivers, also when another program had installed them.
- **The folder it is installed in.** Setting up the microphone on a Mac asks for an administrator and copies a sound driver out of the app. macOS checks that the driver is signed and whole, but not by whom: whoever can change the app can change the driver. If you don't trust what is in the app, don't enter the password.
- **The helpers for a computer's own lock and sign-in screens.** Both are off until an administrator approves setup. On Windows each device still needs a separate code. They run with the system's rights, so a mistake in them is serious.
  - On a Windows PC, a service shows the lock screen, the sign-in screen and permission prompts.
  - On a Mac, a helper shows the login window while no one is signed in, or when the login window covers an open session. It starts with that window and ends with it. The part that listens to the network runs without rights, in a sandbox. With *Sign in remotely* on, each paired device can reach the login window after it connects once. It can see account names, restart or shut down the Mac, and use Guest or an account without a password. An account with a password still requires it. The app checks the helper's signature before it asks for an administrator, but a program that can change the app could still replace the helper in the moment after that.
  - **Before deleting Laminar from a Mac**, open *This Mac* and turn off *Sign in remotely* in every account that uses it. Remove any devices still listed under *Allowed with a code*. If you only delete the app, the helper stays, and the devices can still reach the login window. In that case, install Laminar again to turn off access.

## Which versions

Laminar is young. Fixes go into `main` and the next release, and only the newest release gets them.
