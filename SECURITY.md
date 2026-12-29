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
- **Sign in remotely** runs a helper with system rights after administrator approval. A paired device can see account names, restart the computer or open passwordless accounts. Passwords still apply. A program running as you can add a login key.
  - On Windows, enabling the switch also approves eligible paired devices for permission prompts. Later devices need individual approval. Check the devices carefully. A program could plant a key before approval. A registered person key must sign each prompt connection. Anyone holding an unlocked viewer approved without one can answer prompts.
  - On Mac, the helper serves the login window. A program that can change the app could replace the helper between verification and launch.
  - **Before deleting Laminar**, turn off the switch in every enabled account. Deleting the app alone can leave remote access active. Updating the app alone can also leave an older helper running. Approve the service update separately.

## Which versions

Laminar is young. Fixes go into `main` and the next release, and only the newest release gets them.
