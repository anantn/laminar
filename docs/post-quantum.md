# Post-quantum keys

Goal: a session recorded today stays private even if someone later has a
quantum computer, and nobody can force a weaker key exchange. This holds
on your own network without Tailscale too.

## What protects a session

| Part | Before 23 December 2026 | Now |
|---|---|---|
| Picture, sound, input, control | DTLS 1.2, classical ECDHE (X25519/P-256), then SRTP and SCTP | DTLS 1.3 with **X25519MLKEM768 only**, when both ends can. The SRTP and SCTP around it are unchanged |
| Pairing (once per device) | SPAKE2 over Ed25519 | unchanged, so classical. See below |
| Later dials | SPAKE2 with the 32-byte pairing secret | unchanged |
| Browser client | the browser's own DTLS, classical | unchanged. The host answers a page with DTLS 1.2, so it stays classical even where a browser could do more |

Tailscale is post-quantum from v1.106 (December 2026), but only when both
ends run it. Its link to the coordination server is still classical. The
browser client and older Tailscale versions are not covered, so not everything over Tailscale
is post-quantum.

## Media: DTLS 1.3 with X25519MLKEM768

- **Library:** dimpl 0.10 (str0m's DTLS library) has the hybrid group 0x11EC
  in DTLS 1.3. Its RustCrypto backend uses the `ml-kem` crate, which as far
  as we know has not been independently audited. X25519 stays in the hybrid,
  so a fault in ML-KEM alone should leave a session as safe as X25519 makes it.
- **Patch:** str0m 0.26 still pins dimpl 0.9. `vendor/dimpl` is dimpl 0.10.0
  unchanged except for its version number, 0.9.100, so that str0m and
  str0m-proto build against it. `vendor/str0m-rust-crypto` is str0m's
  wrapper, 0.7.0, with one change: in DTLS 1.3 it offers only the hybrid and
  no 1.2 suites. Both are MIT OR Apache-2.0. The wrapper came
  without a licence file, so str0m's MIT text is beside it. The test `vendored_dtls_still_needed` fails when str0m moves past
  0.26: drop both copies once it brings dimpl 0.10 itself.
- **Who picks:** both ends, from the sealed hellos, before any DTLS.
  - The host is made with what both hellos agreed: 1.3 with the hybrid when
    both carry `post_quantum`, otherwise 1.2.
  - The viewer offers, and in Laminar it is then the DTLS client. It
    learns the host's capabilities from the sealed response, and DTLS only
    starts inside `Peer::accept(answer, keys)`: str0m's `accept_answer` calls
    `set_active(true)` on the wrapper on the same thread. So the wrapper in
    vendor/str0m-rust-crypto builds the dimpl instance again for the version
    chosen for that call (`choose`, a thread-local cleared afterwards, even
    on failure). The first hello already carries the hybrid share, from the
    first connect on, with no HelloRetryRequest and nothing to remember. A
    host put back to an older build gets 1.2 at home or over Tailscale.
  - `accept` also records what was chosen, and a handshake that finishes
    with other keys ends the session before any data. Changing the choice in
    flight would take the pairing secret, because the hellos are sealed and
    the DTLS fingerprints are pinned.
  - dimpl's auto mode, which offers a classical share first, isn't used.
  - A web page speaks a browser's classical keys, so it connects at home
    or over Tailscale only (`page_keys`).
- **Every path:** the hybrid is used whenever both apps can, on a local
  network and over Tailscale alike.
  - ICE can move a session from the tailnet to another path while its keys
    stay those of the start.
  - Whether Tailscale is post-quantum depends on versions this program
    can't check.
  - It costs about 3 KB once per connect, shown below.
- **Devices from before:**
  - A viewer or host without `post_quantum` still connects on a local
    network or over Tailscale, with the old DTLS 1.2.
  - A later release can refuse old peers everywhere. That is decided by a
    protocol version, never by a date.
- **Proof:** `post_quantum_keys_are_the_ones_used` (core/net) reads the
  protocol version of the finished DTLS on both ends. 1.3 means the hybrid,
  because it is the only group offered there:
  - hybrid against hybrid;
  - a new viewer with an old host (classical);
  - a host asking for the hybrid gets no connection at all with a
    classical-only viewer;
  - a viewer that agreed on the hybrid ends a 1.2 handshake.

### Time to connect (core/net `connect_times`, 80 ms round trip, 200 seeds)

| Loss | Keys | Median | p90 | p99 | Bytes and packets per handshake |
|---|---|---|---|---|---|
| 0% | classical | 329 ms | 329 ms | 329 ms | 2,285 B in 16 |
| 0% | hybrid | 247 ms | 247 ms | 247 ms | 4,542 B in 17 |
| 3% | classical | 329 ms | 1,064 ms | 3,328 ms | 2,529 B in 17 |
| 3% | hybrid | 247 ms | 1,291 ms | 3,246 ms | 5,300 B in 20 |
| 5% | classical | 329 ms | 2,735 ms | 6,082 ms | 2,817 B in 20 |
| 5% | hybrid | 456 ms | 3,083 ms | 4,346 ms | 5,997 B in 23 |

- With the viewer's choice made before its first hello (no retry), DTLS 1.3
  needs one round trip fewer than 1.2, so without loss the post-quantum connect
  is the faster one, even though its key share takes more than one packet.
  At 5% loss its median is 127 ms slower.
- dimpl resends a lost flight after 1 s, doubling each time, the same as
  before.
- Starting at 250 ms resent flights that weren't lost and made the hybrid's
  5% tail worse, so the default stays.

### What DTLS 1.3 changed in our own path code

- Records: 1.3 encrypts everything after the hellos under a short header
  (first byte 001xxxEE). The handshake copies (`Timing::setup_packet`,
  `repeat_first`) and the control channel's first records now recognise
  those (`handshake()`, `application()` in session.rs). Before this, one
  lost packet cost a second.
- The client's Finished is the last flight in 1.3, and the client counts as
  connected before the other end has it. So it gets four copies, and
  copying to other pairs and giving up a silent pair (core/net) now wait
  until the session is settled, not merely connected.
- A 1.3 client can be connected before ICE has confirmed the other pair. So
  records that came on a pair before it answered a check count when
  choosing where to go (`Paths::early`).
- The first data after the handshake (the control channel opening) is
  copied to the other pairs even when the copy queue is full, and handshake
  records resent after connecting have their own budget. In 1.3 the host
  resends its flight while copies of the viewer's Finished are still coming,
  and those copies filled the queue; a lost first data record then waited for
  SCTP's 3 s retry (`ice::a_bad_lan…`, 30–50% loss, 4 of 600 runs). dimpl was
  not at fault.

## Pairing is still classical

Pairing uses SPAKE2 over Ed25519 and AES-256-GCM. The recorded traffic of a
session that used the hybrid is safe whatever its pairing was. What remains:
someone who recorded a pairing could use a later quantum computer to work out
its secret, and with it pose as one of the two devices.

The plan is to exchange an ML-KEM-768 secret inside the sealed hellos and mix
it into the stored one. That would be a construction of our own, so it isn't
built before a cryptographer has read it. If you are one, please write to us.
Until then, a device paired through another one (a QR code and a tap on a
paired phone) is as safe as the session that carried the new pairing.
