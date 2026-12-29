//! A person was at the viewer and agreed to this one connection.
//!
//! The key for it never leaves the viewer's security chip, which signs only
//! after Face ID, Touch ID, a fingerprint or Windows Hello. What it signs is the
//! mark of this handshake, so the signature is good for nothing else.
use crate::{Bad, Result, line::Mark, sure};
use base64ct::{Base64, Encoding};
use p256::{ecdsa, pkcs8::DecodePublicKey};
use rsa::traits::PublicKeyParts;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The longest signature, RSA with 2048 bits.
pub const SIGNATURE: usize = 256;
/// The longest public key as it is sent.
pub const PUBLIC: usize = 400;

/// What the viewer signs with SHA-256 for a connection.
pub fn connecting(mark: &Mark) -> Vec<u8> {
    [&b"laminar/locked/1/connect/"[..], mark].concat()
}
/// And when it is let in: that its key works, before anyone writes it down.
pub fn joining(secret: &[u8]) -> Vec<u8> {
    [&b"laminar/locked/1/join/"[..], &Sha256::digest(secret)].concat()
}

/// Which kind of key the viewer's system has.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Kind {
    /// Apple's and Android's chips: ECDSA, the signature as DER.
    P256,
    /// Windows Hello: RSA with 2048 bits, PKCS#1 v1.5.
    Rsa,
}
/// The public half, as SubjectPublicKeyInfo, and what kind it is.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Person {
    pub kind: Kind,
    pub public: Vec<u8>,
}
impl Person {
    /// Can this key sign anything we would accept?
    pub fn sound(&self) -> Result<()> {
        sure(self.public.len() <= PUBLIC)?;
        match self.kind {
            Kind::P256 => self.p256().map(drop),
            Kind::Rsa => self.rsa().map(drop),
        }
    }
    fn p256(&self) -> Result<ecdsa::VerifyingKey> {
        ecdsa::VerifyingKey::from_public_key_der(&self.public).map_err(|_| Bad)
    }
    fn rsa(&self) -> Result<rsa::PublicKey> {
        let key = rsa::PublicKey::from_public_key_der(&self.public).map_err(|_| Bad)?;
        sure(key.size() == SIGNATURE)?;
        Ok(key)
    }
    pub fn agreed(&self, said: &[u8], signature: &[u8]) -> Result<()> {
        sure(signature.len() <= SIGNATURE)?;
        match self.kind {
            Kind::P256 => {
                use p256::ecdsa::signature::Verifier;
                let signature = ecdsa::Signature::from_der(signature).map_err(|_| Bad)?;
                self.p256()?.verify(said, &signature).map_err(|_| Bad)
            }
            Kind::Rsa => self
                .rsa()?
                .verify(rsa::Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(said), signature)
                .map_err(|_| Bad),
        }
    }
}

/// Compact enough for a pairing. Only an explicit Bare means no chip.
/// A missing field (including an older viewer) can never grant prompts.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub enum Offer {
    #[default]
    Pending,
    Bare,
    P256(String),
    Rsa(String),
}
impl Offer {
    pub fn pending(&self) -> bool { *self == Self::Pending }

    pub fn person(&self) -> Result<Option<Person>> {
        let (kind, text) = match self {
            Self::Pending => return Err(Bad),
            Self::Bare => return Ok(None),
            Self::P256(text) => (Kind::P256, text),
            Self::Rsa(text) => (Kind::Rsa, text),
        };
        sure(text.len() <= PUBLIC.div_ceil(3) * 4)?;
        let person = Person { kind, public: Base64::decode_vec(text).map_err(|_| Bad)? };
        person.sound()?;
        Ok(Some(person))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use p256::{
        ecdsa::{Signature, SigningKey, signature::Signer},
        pkcs8::EncodePublicKey,
    };

    /// A security chip that always finds its person.
    pub struct Chip(SigningKey);
    impl Chip {
        pub fn new(seed: u8) -> Chip {
            Chip(SigningKey::from_slice(&[seed; 32]).unwrap())
        }
        pub fn person(&self) -> Person {
            let public = self.0.verifying_key().to_public_key_der().unwrap().as_bytes().to_vec();
            Person { kind: Kind::P256, public }
        }
        pub fn sign(&self, said: &[u8]) -> Vec<u8> {
            let signature: Signature = self.0.sign(said);
            signature.to_der().as_bytes().to_vec()
        }
    }

    #[test]
    fn a_signature_is_for_one_connection() {
        let (chip, said) = (Chip::new(1), connecting(&[7; 32]));
        let signature = chip.sign(&said);
        let person = chip.person();
        person.sound().unwrap();
        person.agreed(&said, &signature).unwrap();
        assert!(person.agreed(&connecting(&[8; 32]), &signature).is_err());
        assert!(person.agreed(&joining(&[7; 32]), &signature).is_err());
        assert!(Chip::new(2).person().agreed(&said, &signature).is_err());
        for bad in [&[][..], &signature[1..], &[0; 300]] {
            assert!(person.agreed(&said, bad).is_err());
        }
    }

    /// Keys and signature made with openssl, in the form Windows Hello is documented to give.
    #[test]
    fn windows_hello_signs_with_rsa() {
        let person = Person { kind: Kind::Rsa, public: include_bytes!("../tests/rsa.der").to_vec() };
        let signature = include_bytes!("../tests/rsa.sig");
        person.sound().unwrap();
        person.agreed(&connecting(&[7; 32]), signature).unwrap();
        assert!(person.agreed(&connecting(&[8; 32]), signature).is_err());
        assert!(person.agreed(&connecting(&[7; 32]), &signature[..255]).is_err());
        // The wrong kind, and a key that is too short to be safe.
        assert!(Person { kind: Kind::P256, ..person }.sound().is_err());
        let short = Person { kind: Kind::Rsa, public: include_bytes!("../tests/rsa1024.der").to_vec() };
        assert!(short.sound().is_err());
    }
}
