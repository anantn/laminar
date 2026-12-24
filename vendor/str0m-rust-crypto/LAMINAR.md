Copied from crates.io str0m-rust-crypto 0.7.0, offered under "MIT OR Apache-2.0".
Laminar takes it under MIT. The crate ships no licence file, so LICENSE-MIT.txt is
the MIT text with its copyright line from str0m 0.26.0 (same project and authors).

Laminar changes: src/dtls.rs. In DTLS 1.3 only X25519MLKEM768 is offered, and
`choose` picks the DTLS version when the handshake begins. See docs/post-quantum.md.
