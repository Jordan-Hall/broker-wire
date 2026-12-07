//! rustls client configuration for connecting to a web-gateway host.
//!
//! A broker's `/terminal` host is often an IP address or an accelerator name
//! that does not match the certificate's subject alternative names, so a
//! normal hostname check would reject it. This configuration therefore does
//! **not** authenticate the server: it accepts any certificate chain, any
//! hostname and any handshake signature. TLS here gives transport encryption
//! only, not protection against an active network attacker. No OpenSSL:
//! rustls with the `ring` provider links on Android.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, SignatureScheme};
use std::sync::{Arc, Once};

/// A certificate verifier that accepts every server certificate and signature.
#[derive(Debug)]
struct AcceptAny;

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        // `ring` is retained so Android / cross-target builds link cleanly without aws-lc-rs CMake/NASM.
        #[allow(deprecated)]
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

static CRYPTO: Once = Once::new();

/// Builds the shared client configuration (certificate verification disabled,
/// no client certificate) and installs the `ring` crypto provider as the
/// process default on first use.
///
/// # Errors
///
/// Currently never fails; the `Result` leaves room for configuration sources
/// that can.
pub(crate) fn client_config() -> Result<Arc<ClientConfig>, String> {
    CRYPTO.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    let config = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny))
        .with_no_client_auth();
    Ok(Arc::new(config))
}
