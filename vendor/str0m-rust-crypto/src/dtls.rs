// Modified for Laminar: see ../LAMINAR.md.
//! DTLS implementation using dimpl with RustCrypto backend.

use std::sync::Arc;
use std::time::Instant;

use str0m_proto::crypto::CryptoError;
use str0m_proto::crypto::DtlsVersion;
use str0m_proto::crypto::dtls::ProtocolVersion;
use str0m_proto::crypto::dtls::{DtlsCert, DtlsImplError, DtlsInstance, DtlsOutput, DtlsProvider};

// ============================================================================
// DTLS Provider Implementation
// ============================================================================

#[derive(Debug)]
pub(super) struct RustCryptoDtlsProvider;

impl DtlsProvider for RustCryptoDtlsProvider {
    fn generate_certificate(&self) -> Option<DtlsCert> {
        // Use dimpl's rcgen-based certificate generation (with RustCrypto backend)
        dimpl::certificate::generate_self_signed_certificate()
            .ok()
            .map(|cert| DtlsCert {
                certificate: cert.certificate,
                private_key: cert.private_key,
            })
    }

    fn new_dtls(
        &self,
        cert: &DtlsCert,
        now: Instant,
        dtls_version: DtlsVersion,
        mtu: Option<usize>,
    ) -> Result<Box<dyn DtlsInstance>, CryptoError> {
        let made = Made { cert: cert.clone(), now, mtu, test: self.is_test() };
        let dtls = made.build(dtls_version)?;
        Ok(Box::new(RustCryptoDtlsInstance { dtls, made }))
    }
}

// Laminar: what an instance was made from, so the side that starts the
// handshake can build it again for the version chosen when it begins.
#[derive(Clone)]
struct Made {
    cert: DtlsCert,
    now: Instant,
    mtu: Option<usize>,
    test: bool,
}

impl Made {
    fn build(&self, dtls_version: DtlsVersion) -> Result<dimpl::Dtls, CryptoError> {
        let dimpl_cert = dimpl::DtlsCertificate {
            certificate: self.cert.certificate.clone(),
            private_key: self.cert.private_key.clone(),
        };

        // Create a default dimpl Config with RustCrypto crypto provider
        // ICE verifies return routability before DTLS, making server cookies redundant.
        let mut builder = dimpl::Config::builder().use_server_cookie(false);
        if let Some(mtu) = self.mtu {
            builder = builder.mtu(mtu);
        }
        if self.test {
            // We need the DTLS impl to be deterministic for the BWE tests.
            builder = builder.dangerously_set_rng_seed(42);
        }

        // Laminar: DTLS 1.3 offers only the post-quantum hybrid, so a
        // connection that completes in 1.3 used it. Nothing to negotiate down.
        if matches!(dtls_version, DtlsVersion::Dtls13) {
            builder = builder
                .kx_groups(&[dimpl::NamedGroup::X25519MLKEM768])
                .dtls12_cipher_suites(&[]);
        }
        let config = builder
            .build()
            .map_err(|e| CryptoError::Other(format!("dimpl config creation failed: {}", e)))?;

        let config = Arc::new(config);
        let (cert, now) = (dimpl_cert, self.now);
        Ok(match dtls_version {
            DtlsVersion::Dtls12 => dimpl::Dtls::new_12(config, cert, now),
            DtlsVersion::Dtls13 => dimpl::Dtls::new_13(config, cert, now),
            DtlsVersion::Auto => dimpl::Dtls::new_auto(config, cert, now),
            _ => {
                return Err(CryptoError::Other(format!(
                    "Unsupported DTLS version: {dtls_version}"
                )));
            }
        })
    }
}

thread_local! {
    static CHOICE: std::cell::Cell<Option<DtlsVersion>> = const { std::cell::Cell::new(None) };
}

/// Laminar: run `f` (the call that starts the handshake, str0m's
/// `accept_answer`) with the DTLS version this end now knows the other speaks.
/// An instance that becomes the client during `f` is built again for that
/// version before it sends anything. The choice is cleared afterwards, even
/// when `f` fails or panics.
pub fn choose<T>(version: DtlsVersion, f: impl FnOnce() -> T) -> T {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            CHOICE.with(|c| c.set(None));
        }
    }
    CHOICE.with(|c| c.set(Some(version)));
    let _clear = Clear;
    f()
}

// ============================================================================
// DTLS Instance Wrapper
// ============================================================================

struct RustCryptoDtlsInstance {
    dtls: dimpl::Dtls,
    made: Made,
}

impl std::fmt::Debug for RustCryptoDtlsInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RustCryptoDtlsInstance").finish()
    }
}

impl DtlsInstance for RustCryptoDtlsInstance {
    fn set_active(&mut self, active: bool) {
        // Laminar: nothing has been sent yet, so the client can still become
        // the version chosen for this call (`choose`).
        if let Some(version) = active.then(|| CHOICE.with(|c| c.get())).flatten() {
            if let Ok(dtls) = self.made.build(version) {
                self.dtls = dtls;
            }
        }
        self.dtls.set_active(active);
    }

    fn handle_packet(&mut self, packet: &[u8]) -> Result<(), DtlsImplError> {
        self.dtls.handle_packet(packet)
    }

    fn poll_output<'a>(&mut self, buf: &'a mut [u8]) -> DtlsOutput<'a> {
        self.dtls.poll_output(buf)
    }

    fn handle_timeout(&mut self, now: Instant) -> Result<(), DtlsImplError> {
        self.dtls.handle_timeout(now)
    }

    fn send_application_data(&mut self, data: &[u8]) -> Result<usize, DtlsImplError> {
        self.dtls.send_application_data(data)
    }

    fn is_active(&self) -> bool {
        self.dtls.is_active()
    }

    fn protocol_version(&self) -> Option<ProtocolVersion> {
        self.dtls.protocol_version()
    }

    fn is_closing(&self) -> bool {
        self.dtls.is_closing()
    }

    fn is_closed(&self) -> bool {
        self.dtls.is_closed()
    }

    fn close(&mut self) -> Result<(), DtlsImplError> {
        self.dtls.close()
    }
}
