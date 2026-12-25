#!/usr/bin/env python3
"""Signs a Flatpak source with the key of our updates, so that the person who publishes needs no Linux and no second key.

    flatpak.py REPO URL PUBLIC SIGN... <KEY     (key.sh calls it)

REPO is the unsigned source that clients/deck/flatpak/flatpak.sh makes, URL where it will be. PUBLIC is the public key, and
SIGN FILE prints the signature of FILE, both in base64. It gets the private key as its input, as this does. Flatpak knows
only OpenPGP: this writes the few packets that it reads (RFC 4880 with the Ed25519 keys of RFC 9580, 5.5.5.5) and puts
them where OSTree looks for them. Beside the source comes Laminar.flatpakref, the file that people open.
"""
import base64, hashlib, pathlib, struct, subprocess, sys, tempfile, time

repo, url, public, sign = pathlib.Path(sys.argv[1]), sys.argv[2], base64.b64decode(sys.argv[3]), sys.argv[4:]
secret = sys.stdin.buffer.read()


def number(raw):
    raw = raw.lstrip(b"\0")
    return struct.pack(">H", int.from_bytes(raw, "big").bit_length()) + raw


def packet(tag, body):
    return bytes([0xC0 | tag, 0xFF]) + struct.pack(">I", len(body)) + body


# The time belongs to the key's fingerprint, so it is always the same.
BORN = 1798099200
key = b"\4" + struct.pack(">I", BORN) + b"\x16\x09" + bytes.fromhex("2b06010401da470f01") + number(b"\x40" + public)
whole = b"\x99" + struct.pack(">H", len(key)) + key
finger = hashlib.sha1(whole).digest()
name = b"Laminar"


def signature(kind, data, when, more=b""):
    known = b"\5\2" + struct.pack(">I", when) + b"\x16\x21\4" + finger + more
    head = bytes([4, kind, 22, 8]) + struct.pack(">H", len(known)) + known
    digest = hashlib.sha256(data + head + b"\4\xff" + struct.pack(">I", len(head))).digest()
    with tempfile.NamedTemporaryFile() as f:
        f.write(digest)
        f.flush()
        raw = base64.b64decode(subprocess.run([*sign, f.name], input=secret, check=True, capture_output=True).stdout)
    assert len(raw) == 64, "no signature"
    return packet(2, head + b"\0\x0a\x09\x10" + finger[-8:] + digest[:2] + number(raw[:32]) + number(raw[32:]))


def framed(body, *ends):
    """GVariant's end marks, as wide as the whole needs."""
    for size, form in (1, "<B"), (2, "<H"), (4, "<I"):
        if len(body) + size * len(ends) < 1 << 8 * size:
            return body + b"".join(struct.pack(form, e) for e in ends)


def beside(path, to):
    """OSTree's form for signatures: a dictionary with a list of them, {"ostree.gpgsigs": <[SIGNATURE]>}."""
    by = signature(0, path.read_bytes(), int(time.time()))
    entry = framed(b"ostree.gpgsigs\0\0" + framed(by, len(by)) + b"\0aay", 15)
    to.write_bytes(framed(entry, len(entry)))


refs = [f for f in (repo / "refs/heads").rglob("*") if f.is_file()]
(app,) = [f.parts[-3] for f in refs if f.parts[-4] == "app" and f.parts[-2:] == ("x86_64", "stable")]
for ref in refs:
    commit = ref.read_text().strip()
    path = repo / "objects" / commit[:2] / commit[2:]
    beside(path.with_suffix(".commit"), path.with_suffix(".commitmeta"))
for f in (repo / "summary", repo / "summary.idx"):
    if f.exists():
        beside(f, f.with_name(f.name + ".sig"))
# It may sign, and nothing else.
own = signature(0x13, whole + b"\xb4" + struct.pack(">I", len(name)) + name, BORN, b"\2\x1b\2")
ring = packet(6, key) + packet(13, name) + own
(repo / "Laminar.flatpakref").write_text(f"""[Flatpak Ref]
Title=Laminar
Name={app}
Branch=stable
IsRuntime=false
Url={url}
SuggestRemoteName=laminar
Homepage=https://github.com/anantn/laminar
RuntimeRepo=https://dl.flathub.org/repo/flathub.flatpakrepo
GPGKey={base64.b64encode(ring).decode()}
""")
