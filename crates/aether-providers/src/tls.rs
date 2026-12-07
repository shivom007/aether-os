//! Self-signed Ed25519 X.509 identity generation and pinned `rustls` verification
//! for Tailscale/LAN peer transport (`https://`).

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64_URL, Engine as _};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, ServerConfig, SignatureScheme};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use crate::ProviderError;

/// Persistent self-signed Ed25519 TLS identity for a Desktop or Android peer node.
#[derive(Clone, Serialize, Deserialize)]
pub struct PeerTlsIdentity {
    /// DER-encoded X.509 v3 certificate.
    pub cert_der: Vec<u8>,
    /// DER-encoded PKCS#8 Ed25519 private key (wiped on drop).
    pub pkcs8_der: Vec<u8>,
    /// Base64url-encoded SHA-256 digest of `cert_der`.
    pub cert_sha256_b64: String,
}

impl Drop for PeerTlsIdentity {
    fn drop(&mut self) {
        self.pkcs8_der.zeroize();
    }
}

impl fmt::Debug for PeerTlsIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PeerTlsIdentity")
            .field("cert_sha256_b64", &self.cert_sha256_b64)
            .field("pkcs8_der", &"<redacted>")
            .finish()
    }
}

impl PeerTlsIdentity {
    /// Generate a fresh self-signed Ed25519 TLS certificate + PKCS#8 private key.
    pub fn generate() -> Result<Self, ProviderError> {
        let rng = SystemRandom::new();
        let pkcs8_doc = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| ProviderError::Auth("failed to generate Ed25519 TLS keypair".into()))?;
        let pkcs8_der = pkcs8_doc.as_ref().to_vec();
        let key_pair = Ed25519KeyPair::from_pkcs8(&pkcs8_der)
            .map_err(|_| ProviderError::Auth("failed to parse generated Ed25519 PKCS#8".into()))?;
        let pub_bytes = key_pair.public_key().as_ref();

        let mut serial = [0u8; 16];
        rng.fill(&mut serial)
            .map_err(|_| ProviderError::Auth("TLS serial RNG failed".into()))?;
        serial[0] = (serial[0] & 0x7f) | 0x01;

        let tbs = build_tbs_certificate(&serial, pub_bytes);
        let sig = key_pair.sign(&tbs);
        let cert_der = der_seq(&[
            tbs,
            ed25519_alg_id(),
            der_bit_string(sig.as_ref()),
        ]);

        let digest = Sha256::digest(&cert_der);
        let cert_sha256_b64 = B64_URL.encode(digest);
        Ok(Self {
            cert_der,
            pkcs8_der,
            cert_sha256_b64,
        })
    }

    /// Build a `rustls::ServerConfig` using this node identity.
    #[allow(deprecated)]
    pub fn server_config(&self) -> Result<Arc<ServerConfig>, ProviderError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cert = CertificateDer::from(self.cert_der.clone());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.pkcs8_der.clone()));
        let cfg = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| ProviderError::Auth(format!("TLS protocol init failed: {e}")))?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .map_err(|e| ProviderError::Auth(format!("TLS server cert load failed: {e}")))?;
        Ok(Arc::new(cfg))
    }
}

/// Build an outbound `reqwest::Client` with HTTP redirects disabled and optional
/// SHA-256 certificate pinning when connecting to HTTPS peers.
pub fn build_peer_http_client(
    pinned_cert_sha256_b64: Option<&str>,
    timeout: Duration,
) -> Result<reqwest::Client, ProviderError> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());

    if let Some(pin_b64) = pinned_cert_sha256_b64.map(str::trim).filter(|s| !s.is_empty()) {
        let client_cfg = build_pinned_tls_client_config(pin_b64)?;
        builder = builder.use_preconfigured_tls(client_cfg);
    }

    builder
        .build()
        .map_err(|e| ProviderError::Network(format!("HTTP client build failed: {e}")))
}

/// Build a `rustls::ClientConfig` enforcing exact SHA-256 end-entity certificate pinning.
#[allow(deprecated)]
pub fn build_pinned_tls_client_config(pin_sha256_b64: &str) -> Result<ClientConfig, ProviderError> {
    let raw = B64_URL
        .decode(pin_sha256_b64.trim())
        .map_err(|e| ProviderError::InvalidConfig(format!("invalid peer cert pin base64: {e}")))?;
    let expected_sha256: [u8; 32] = raw.try_into().map_err(|_| {
        ProviderError::InvalidConfig("peer TLS cert SHA-256 pin must be 32 bytes".into())
    })?;

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let supported_algs = provider.signature_verification_algorithms;
    let verifier = Arc::new(PinnedCertVerifier {
        expected_sha256,
        supported_algs,
    });

    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| ProviderError::Auth(format!("TLS client init failed: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

/// Validate a peer or storage endpoint URL against unsafe schemes and SSRF/metadata hosts.
pub fn validate_endpoint_url(raw_url: &str, require_https_always: bool) -> Result<(), ProviderError> {
    let trimmed = raw_url.trim();
    if let Some(rest) = trimmed.strip_prefix("iroh://") {
        if trimmed.contains('@') {
            return Err(ProviderError::InvalidConfig(
                "endpoint URL must not contain embedded credentials".into(),
            ));
        }
        if crate::iroh_transport::parse_iroh_url(trimmed).is_some()
            && rest.trim_end_matches('/').find('/').is_none()
        {
            return Ok(());
        }
        return Err(ProviderError::InvalidConfig(
            "invalid iroh:// peer endpoint node_id".into(),
        ));
    }

    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| ProviderError::InvalidConfig(format!("invalid endpoint URL: {e}")))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ProviderError::InvalidConfig(
            "endpoint URL must not contain embedded credentials".into(),
        ));
    }
    let scheme = parsed.scheme();
    if scheme != "https" && scheme != "http" {
        return Err(ProviderError::InvalidConfig(format!(
            "unsupported endpoint URL scheme: {scheme}"
        )));
    }
    let host_str = parsed
        .host_str()
        .ok_or_else(|| ProviderError::InvalidConfig("endpoint URL missing host".into()))?;

    let is_loopback = if host_str.eq_ignore_ascii_case("localhost") {
        true
    } else if let Ok(ip) = host_str.parse::<IpAddr>() {
        if ip.is_unspecified() || ip.is_multicast() {
            return Err(ProviderError::InvalidConfig(format!(
                "disallowed endpoint IP host: {host_str}"
            )));
        }
        if is_link_local_or_metadata_ip(&ip) {
            return Err(ProviderError::InvalidConfig(format!(
                "disallowed link-local/metadata endpoint host: {host_str}"
            )));
        }
        ip.is_loopback()
    } else {
        false
    };

    if scheme == "http" && (require_https_always || !is_loopback) {
        return Err(ProviderError::InvalidConfig(format!(
            "cleartext HTTP endpoint is forbidden for remote peer/host {host_str:?}; require https://"
        )));
    }

    Ok(())
}

/// Check if an endpoint URL targets a loopback address (`localhost`, `127.0.0.0/8`, `::1`).
pub fn is_loopback_endpoint_url(raw_url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn is_link_local_or_metadata_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_link_local() || v4.is_broadcast() || v4.octets()[0] == 169 && v4.octets()[1] == 254
        }
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

#[derive(Debug)]
struct PinnedCertVerifier {
    expected_sha256: [u8; 32],
    supported_algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let actual = Sha256::digest(end_entity.as_ref());
        let diff = actual
            .iter()
            .zip(self.expected_sha256.iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        if diff == 0 {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(
                rustls::CertificateError::BadEncoding,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.supported_algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.supported_algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported_algs.supported_schemes()
    }
}

// ---------------------------------------------------------------------------
// Minimal RFC 5280 / RFC 8410 Ed25519 self-signed X.509 v3 DER encoder
// ---------------------------------------------------------------------------

fn der_len(len: usize, out: &mut Vec<u8>) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push(len as u8);
    }
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + content.len());
    out.push(tag);
    der_len(content.len(), &mut out);
    out.extend_from_slice(content);
    out
}

fn der_seq(items: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for item in items {
        body.extend_from_slice(item);
    }
    der_tlv(0x30, &body)
}

fn der_set(items: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for item in items {
        body.extend_from_slice(item);
    }
    der_tlv(0x31, &body)
}

fn der_oid(oid_bytes: &[u8]) -> Vec<u8> {
    der_tlv(0x06, oid_bytes)
}

fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(1 + bytes.len());
    body.push(0x00);
    body.extend_from_slice(bytes);
    der_tlv(0x03, &body)
}

fn ed25519_alg_id() -> Vec<u8> {
    // OID 1.3.101.112 (Ed25519)
    der_seq(&[der_oid(&[0x2b, 0x65, 0x70])])
}

fn build_tbs_certificate(serial: &[u8; 16], ed25519_pub: &[u8]) -> Vec<u8> {
    // [0] EXPLICIT INTEGER 2 (v3)
    let version = der_tlv(0xa0, &der_tlv(0x02, &[2]));
    let serial_num = der_tlv(0x02, serial);
    let sig_alg = ed25519_alg_id();

    // CN=aether-os-peer (OID 2.5.4.3)
    let cn_attr = der_seq(&[der_oid(&[0x55, 0x04, 0x03]), der_tlv(0x0c, b"aether-os-peer")]);
    let name = der_seq(&[der_set(&[cn_attr])]);

    // Validity: 2025-01-01 to 2049-12-31 (UTCTime per RFC 5280 <= 2049)
    let validity = der_seq(&[
        der_tlv(0x17, b"250101000000Z"),
        der_tlv(0x17, b"491231235959Z"),
    ]);

    let spki = der_seq(&[ed25519_alg_id(), der_bit_string(ed25519_pub)]);

    // Extensions:
    // BasicConstraints (2.5.29.19): critical = true, CA = false (empty SEQUENCE)
    let basic_constraints = der_seq(&[
        der_oid(&[0x55, 0x1d, 0x13]),
        der_tlv(0x01, &[0xff]),
        der_tlv(0x04, &der_seq(&[])),
    ]);
    // KeyUsage (2.5.29.15): critical = true, digitalSignature (0x80, 7 unused)
    let key_usage = der_seq(&[
        der_oid(&[0x55, 0x1d, 0x0f]),
        der_tlv(0x01, &[0xff]),
        der_tlv(0x04, &der_tlv(0x03, &[0x07, 0x80])),
    ]);
    // ExtKeyUsage (2.5.29.37): serverAuth (1.3.6.1.5.5.7.3.1)
    let ext_key_usage = der_seq(&[
        der_oid(&[0x55, 0x1d, 0x25]),
        der_tlv(
            0x04,
            &der_seq(&[der_oid(&[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01])]),
        ),
    ]);
    // SubjectAltName (2.5.29.17): DNS:localhost, IP:127.0.0.1
    let san = der_seq(&[
        der_oid(&[0x55, 0x1d, 0x11]),
        der_tlv(
            0x04,
            &der_seq(&[der_tlv(0x82, b"localhost"), der_tlv(0x87, &[127, 0, 0, 1])]),
        ),
    ]);
    let extensions = der_tlv(
        0xa3,
        &der_seq(&[basic_constraints, key_usage, ext_key_usage, san]),
    );

    der_seq(&[
        version,
        serial_num,
        sig_alg,
        name.clone(),
        validity,
        name,
        spki,
        extensions,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    #[tokio::test]
    async fn generated_ed25519_cert_completes_pinned_tls_handshake() {
        let id = PeerTlsIdentity::generate().unwrap();
        let server_cfg = id.server_config().unwrap();
        let client_cfg = Arc::new(build_pinned_tls_client_config(&id.cert_sha256_b64).unwrap());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let acceptor = TlsAcceptor::from(server_cfg);
        let srv = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(sock).await.unwrap();
            tls.write_all(b"ok").await.unwrap();
            tls.shutdown().await.unwrap();
        });

        let connector = TlsConnector::from(client_cfg);
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let sname = ServerName::try_from("localhost").unwrap();
        let mut tls = connector.connect(sname, stream).await.unwrap();
        let mut buf = [0u8; 2];
        tls.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ok");
        srv.await.unwrap();

        // Wrong pin must fail TLS handshake
        let wrong_id = PeerTlsIdentity::generate().unwrap();
        let wrong_cfg =
            Arc::new(build_pinned_tls_client_config(&wrong_id.cert_sha256_b64).unwrap());
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let acc2 = TlsAcceptor::from(id.server_config().unwrap());
        tokio::spawn(async move {
            if let Ok((sock, _)) = listener2.accept().await {
                let _ = acc2.accept(sock).await;
            }
        });
        let s2 = tokio::net::TcpStream::connect(addr2).await.unwrap();
        let res = TlsConnector::from(wrong_cfg)
            .connect(ServerName::try_from("localhost").unwrap(), s2)
            .await;
        assert!(res.is_err());
    }

    #[test]
    fn endpoint_validation_enforces_https_remote_and_blocks_metadata() {
        assert!(validate_endpoint_url("https://100.64.0.5:17443", true).is_ok());
        assert!(validate_endpoint_url("http://127.0.0.1:17443", false).is_ok());
        assert!(validate_endpoint_url("http://127.0.0.1:17443", true).is_err());
        assert!(validate_endpoint_url("http://192.168.1.20:17443", false).is_err());
        assert!(validate_endpoint_url("https://169.254.169.254/latest", false).is_err());
        assert!(validate_endpoint_url("https://user:pass@100.64.0.5:17443", true).is_err());
        assert!(validate_endpoint_url("file:///C:/Windows", false).is_err());
    }
}
