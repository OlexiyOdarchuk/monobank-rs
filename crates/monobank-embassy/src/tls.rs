//! TLS 1.3 for the bank's Amazon chains. No client certificate support.
//! With [`NoClock`] the verifier checks the host and chain but skips dates.
//! Supply a [`TlsClock`] once your firmware has a wall clock.
use super::Connect;
use alloc::boxed::Box;
use core::marker::PhantomData;
use embedded_io_async::{ErrorKind, Read, Write};
use embedded_tls::{
    Aes128GcmSha256 as Suite, Certificate, CertificateEntryRef, CertificateRef,
    CertificateVerifyRef, CryptoProvider, Sha256, TlsConfig, TlsConnection, TlsContext, TlsError,
    TlsVerifier, pki::CertVerifier,
};
pub use embedded_tls::{NoClock, TlsClock};
use rand_chacha::{ChaCha20Rng, rand_core::SeedableRng};

/// A TCP stack which opens port 443. TLS runs above this socket.
pub trait Tcp {
    /// The raw TCP connection.
    type Socket<'a>: Read + Write
    where
        Self: 'a;
    /// Resolve the host and connect on port 443.
    fn open(&mut self, host: &str) -> impl Future<Output = Result<Self::Socket<'_>, ErrorKind>>;
}

/// A TLS connector with reusable record buffers.
pub struct Tls<N, Clock = NoClock> {
    network: N,
    rng: ChaCha20Rng,
    read: Box<[u8; 16640]>,
    write: Box<[u8; 4096]>,
    clock: PhantomData<Clock>,
}
impl<N> Tls<N> {
    /// Seed once with 32 fresh bytes from the hardware RNG with Wi-Fi running.
    pub fn new(network: N, seed: [u8; 32]) -> Self {
        Self {
            network,
            rng: ChaCha20Rng::from_seed(seed),
            read: Box::new([0; 16640]),
            write: Box::new([0; 4096]),
            clock: PhantomData,
        }
    }
}
impl<N, C> Tls<N, C> {
    /// Use the firmware clock for certificate validity checks.
    pub fn with_clock<T: TlsClock>(self) -> Tls<N, T> {
        Tls {
            network: self.network,
            rng: self.rng,
            read: self.read,
            write: self.write,
            clock: PhantomData,
        }
    }
}

type Verifier<C> = CertVerifier<'static, Suite, C, 8192>;
struct Provider<'a, C: TlsClock> {
    rng: &'a mut ChaCha20Rng,
    verifier: Verifier<C>,
    host: &'a str,
}
impl<C: TlsClock> CryptoProvider for Provider<'_, C> {
    type CipherSuite = Suite;
    type Signature = [u8; 0];
    fn rng(&mut self) -> impl embedded_tls::CryptoRngCore {
        &mut *self.rng
    }
    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Suite>, TlsError> {
        Ok(self)
    }
}

impl<C: TlsClock> TlsVerifier<Suite> for Provider<'_, C> {
    fn set_hostname_verification(&mut self, name: &str) -> Result<(), TlsError> {
        if self.host != name {
            return Err(TlsError::InvalidCertificate);
        }
        self.verifier.set_hostname_verification(name)
    }
    fn verify_certificate(
        &mut self,
        hash: &Sha256,
        cert: CertificateRef<'_>,
    ) -> Result<(), TlsError> {
        // embedded-tls consumes the chain. Probe with borrowed entries first,
        // then keep the original wire bytes for CertificateVerify.
        let mut probe = CertificateRef::with_context(&[]);
        for entry in &cert.entries {
            let CertificateEntryRef::X509(der) = entry else {
                return Err(TlsError::InvalidCertificate);
            };
            probe.add(CertificateEntryRef::X509(der))?;
        }
        if self.verifier.verify_certificate(hash, probe).is_err() {
            self.verifier = CertVerifier::new(Certificate::X509(include_bytes!("amazon.der")));
            self.verifier.set_hostname_verification(self.host)?;
        }
        self.verifier.verify_certificate(hash, cert)
    }
    fn verify_signature(&mut self, signature: CertificateVerifyRef<'_>) -> Result<(), TlsError> {
        self.verifier.verify_signature(signature)
    }
}
impl<N: Tcp, C: TlsClock> Connect for Tls<N, C> {
    type Socket<'a>
        = TlsConnection<'a, N::Socket<'a>, Suite>
    where
        Self: 'a;
    async fn connect(&mut self, host: &str) -> Result<Self::Socket<'_>, ErrorKind> {
        let socket = self.network.open(host).await?;
        let mut tls = TlsConnection::new(socket, self.read.as_mut(), self.write.as_mut());
        let config = TlsConfig::new().with_server_name(host);
        let mut verifier = Verifier::<C>::new(Certificate::X509(include_bytes!("starfield.der")));
        verifier
            .set_hostname_verification(host)
            .map_err(|_| ErrorKind::InvalidInput)?;
        let provider = Provider {
            rng: &mut self.rng,
            verifier,
            host,
        };
        tls.open(TlsContext::new(&config, provider))
            .await
            .map_err(|_| ErrorKind::Other)?;
        Ok(tls)
    }
}
