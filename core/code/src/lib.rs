//! Two computers that a person joins with a short code (docs/pairing.md): a
//! SPAKE2 exchange, then exactly one sealed record each way under its key.
//! Nothing here reads a socket. Never send the code, the secret that comes out,
//! or anything a code can be tested against.
use aes_gcm::{AeadInOut, Aes256Gcm, KeyInit};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};

/// Digits in a code a device shows.
pub const DIGITS: usize = 4;
/// Bytes in one half of the exchange.
pub const HALF: usize = 33;

pub fn valid(code: &str) -> bool {
    code.len() == DIGITS && code.bytes().all(|c| c.is_ascii_digit())
}
/// A new code, for the device that shows it.
pub fn code() -> String {
    use rand::Rng;
    format!("{:0w$}", rand::rngs::OsRng.gen_range(0..10u32.pow(DIGITS as u32)), w = DIGITS)
}

/// Who asks, on the card where the code is typed. The name is a stranger's
/// own words until the code is typed ("enter four two zero one"), so none of
/// them is shown: only the kind of device it may be, from this list. Its
/// address stands beside it, and the full name shows once it is paired.
pub fn kind(name: &str) -> &'static str {
    const KINDS: [(&str, &str); 13] = [
        ("iphone", "An iPhone"),
        ("ipad", "An iPad"),
        ("apple tv", "An Apple TV"),
        ("appletv", "An Apple TV"),
        ("macbook", "A Mac"),
        ("imac", "A Mac"),
        ("mac mini", "A Mac"),
        ("mac studio", "A Mac"),
        ("steam deck", "A Steam Deck"),
        ("steamdeck", "A Steam Deck"),
        ("android", "An Android device"),
        ("pixel", "An Android device"),
        ("galaxy", "An Android device"),
    ];
    let name = name.to_lowercase();
    if name.trim() == "browser" {
        return "A browser";
    }
    KINDS.iter().find(|(word, _)| name.contains(word)).map_or("A new device", |(_, kind)| kind)
}

/// One side's own half, until the other's arrives. It works once.
pub struct Half(Spake2<Ed25519Group>);

/// Starts an exchange, and gives the message for the other side. The names keep
/// different uses apart: both sides must give the same two.
pub fn begin(password: &[u8], host: bool, client: &[u8], server: &[u8]) -> (Half, Vec<u8>) {
    let (a, b) = (Identity::new(client), Identity::new(server));
    let password = Password::new(password);
    let (state, message) = if host {
        Spake2::<Ed25519Group>::start_b(&password, &a, &b)
    } else {
        Spake2::<Ed25519Group>::start_a(&password, &a, &b)
    };
    (Half(state), message)
}

/// The other side's message is no half of an exchange.
#[derive(Debug)]
pub struct Invalid;
impl Half {
    /// The key both sides have if they had the same password. Neither knows yet.
    pub fn finish(self, theirs: &[u8]) -> Result<Vec<u8>, Invalid> {
        self.0.finish(theirs).map_err(|_| Invalid)
    }
}

pub struct Keys {
    /// For keeping: lets the same two find each other again.
    pub secret: Vec<u8>,
    pub tx: Record,
    pub rx: Record,
}
pub fn derive(key: &[u8], host: bool) -> Keys {
    let hk = hkdf::Hkdf::<Sha256>::new(None, key);
    let mut secret = vec![0; 32];
    let mut session = [0; 32];
    hk.expand(b"laminar/5/vault", &mut secret).expect("32 bytes");
    hk.expand(b"laminar/5/hello", &mut session).expect("32 bytes");
    let record = |direction: bool| Record {
        cipher: Aes256Gcm::new(&session.into()),
        nonce: [direction as u8; 12],
    };
    Keys { secret, tx: record(host), rx: record(!host) }
}

/// Seals or opens one record, and is used up by it: each direction has its own
/// nonce under a fresh key, so no cipher can seal twice.
pub struct Record {
    cipher: Aes256Gcm,
    nonce: [u8; 12],
}
/// It didn't open. Almost always: the passwords differ.
#[derive(Debug)]
pub struct Unopened;
/// What sealing adds to a record's length.
pub const TAG: usize = 16;
impl Record {
    pub fn seal(self, mut bytes: Vec<u8>) -> Vec<u8> {
        self.cipher.encrypt_in_place(&self.nonce.into(), b"", &mut bytes).expect("short enough");
        bytes
    }
    pub fn open(self, mut bytes: Vec<u8>) -> Result<Vec<u8>, Unopened> {
        self.cipher.decrypt_in_place(&self.nonce.into(), b"", &mut bytes).map_err(|_| Unopened)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn both(device: &str, typed: &str, names: [&[u8]; 2]) -> (Keys, Keys) {
        let (a, to_host) = begin(device.as_bytes(), false, names[0], b"host");
        let (b, to_device) = begin(typed.as_bytes(), true, names[1], b"host");
        assert_eq!(to_host.len(), HALF);
        (derive(&a.finish(&to_device).unwrap(), false), derive(&b.finish(&to_host).unwrap(), true))
    }

    #[test]
    fn the_same_code_opens_one_record_each_way() {
        let (device, host) = both("4821", "4821", [b"phone"; 2]);
        assert_eq!(device.secret, host.secret);
        let sealed = device.tx.seal(b"from the device".to_vec());
        assert_eq!(sealed.len(), 15 + TAG);
        assert_eq!(host.rx.open(sealed).unwrap(), b"from the device");
        assert_eq!(device.rx.open(host.tx.seal(b"from the host".to_vec())).unwrap(), b"from the host");
    }

    #[test]
    fn another_code_or_name_opens_nothing() {
        for (typed, name) in [("4822", &b"phone"[..]), ("4821", b"other")] {
            let (device, host) = both("4821", typed, [b"phone", name]);
            assert_ne!(device.secret, host.secret);
            assert!(host.rx.open(device.tx.seal(b"x".to_vec())).is_err());
        }
    }

    /// What every paired computer already has on disk and sends: never changes.
    #[test]
    fn keys_and_nonces_stay_what_they_were() {
        let (host, device) = (derive(&[9; 32], true), derive(&[9; 32], false));
        let hk = hkdf::Hkdf::<Sha256>::new(None, &[9; 32]);
        let (mut hello, mut vault) = ([0; 32], [0; 32]);
        hk.expand(b"laminar/5/hello", &mut hello).unwrap();
        hk.expand(b"laminar/5/vault", &mut vault).unwrap();
        assert_eq!((host.secret, device.secret), (vault.to_vec(), vault.to_vec()));
        assert_ne!(vault, hello);
        assert_eq!((host.tx.nonce, device.rx.nonce), ([1; 12], [1; 12]));
        assert_eq!((host.rx.nonce, device.tx.nonce), ([0; 12], [0; 12]));
        let mut sealed = host.tx.seal(b"hello".to_vec());
        Aes256Gcm::new(&hello.into()).decrypt_in_place(&[1; 12].into(), b"", &mut sealed).unwrap();
        assert_eq!(sealed, b"hello");
    }

    #[test]
    fn a_record_is_not_its_own_answer() {
        let (device, _) = both("4821", "4821", [b"phone"; 2]);
        let sealed = device.tx.seal(b"x".to_vec());
        assert!(device.rx.open(sealed).is_err());
    }

    #[test]
    fn codes_are_four_digits() {
        assert!((0..100).all(|_| valid(&code())));
        assert!(["", "123", "12345", "12a4", "١٢٣٤"].iter().all(|c| !valid(c)));
        assert!(begin(b"1", false, b"", b"").0.finish(&[0; 5]).is_err());
    }
}
