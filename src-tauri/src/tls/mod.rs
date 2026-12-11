use std::{
    collections::HashMap,
    fmt, fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        aws_lc_rs::sign::any_supported_type, verify_tls12_signature, verify_tls13_signature,
        CryptoProvider,
    },
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig,
    SignatureScheme,
};
use serde::{Deserialize, Serialize};
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::error::{Result, WitnessError};

const CA_CERT_NAME: &str = "witness-ca.pem";
const CA_KEY_NAME: &str = "witness-ca-key.pem";

static CLIENT_CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();

static INSECURE_CLIENT_CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();

pub fn ensure_crypto_provider() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CertificateStatus {
    Present,
    Missing,
    Expired,
}

pub struct CertificateAuthority {
    directory: PathBuf,
    certificate: Certificate,
    certificate_der: CertificateDer<'static>,
    key_pair: KeyPair,
    cache: Mutex<HashMap<String, Arc<CertifiedKey>>>,
    server_configs: Mutex<HashMap<String, Arc<ServerConfig>>>,
}

impl fmt::Debug for CertificateAuthority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CertificateAuthority")
            .field("directory", &self.directory)
            .finish_non_exhaustive()
    }
}

impl CertificateAuthority {
    pub fn load_or_create_default() -> Result<Arc<Self>> {
        Self::load_or_create(Self::default_directory()?)
    }

    pub fn default_directory() -> Result<PathBuf> {
        Ok(dirs::home_dir()
            .ok_or_else(|| WitnessError::Tls("cannot locate the home directory".into()))?
            .join(".witness")
            .join("certs"))
    }

    pub fn load_or_create(directory: impl Into<PathBuf>) -> Result<Arc<Self>> {
        let directory = directory.into();
        fs::create_dir_all(directory.join("hosts"))?;
        let cert_path = directory.join(CA_CERT_NAME);
        let key_path = directory.join(CA_KEY_NAME);

        let (certificate, certificate_der, key_pair) = if cert_path.exists() && key_path.exists() {
            let cert_pem = fs::read_to_string(&cert_path)?;
            let key_pem = fs::read_to_string(&key_path)?;
            let certificate_der = rustls_pemfile::certs(&mut cert_pem.as_bytes())
                .next()
                .transpose()?
                .ok_or_else(|| WitnessError::Tls("CA certificate file is empty".into()))?;
            let params = CertificateParams::from_ca_cert_pem(&cert_pem)
                .map_err(|error| WitnessError::Tls(error.to_string()))?;
            let key_pair = KeyPair::from_pem(&key_pem)
                .map_err(|error| WitnessError::Tls(error.to_string()))?;
            let certificate = params
                .self_signed(&key_pair)
                .map_err(|error| WitnessError::Tls(error.to_string()))?;
            (certificate, certificate_der, key_pair)
        } else {
            let pair = Self::generate_ca()?;
            fs::write(&cert_path, pair.0.pem())?;
            write_private_key(&key_path, pair.1.serialize_pem())?;
            let certificate_der = pair.0.der().clone();
            (pair.0, certificate_der, pair.1)
        };

        Ok(Arc::new(Self {
            directory,
            certificate,
            certificate_der,
            key_pair,
            cache: Mutex::new(HashMap::new()),
            server_configs: Mutex::new(HashMap::new()),
        }))
    }

    fn generate_ca() -> Result<(Certificate, KeyPair)> {
        let mut params = CertificateParams::new(Vec::<String>::new())
            .map_err(|error| WitnessError::Tls(error.to_string()))?;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(DnType::CommonName, "Witness Local CA");
        params
            .distinguished_name
            .push(DnType::OrganizationName, "Witness Security");
        params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
        ];
        let key_pair = KeyPair::generate().map_err(|error| WitnessError::Tls(error.to_string()))?;
        let certificate = params
            .self_signed(&key_pair)
            .map_err(|error| WitnessError::Tls(error.to_string()))?;
        Ok((certificate, key_pair))
    }

    pub fn status(directory: &Path) -> CertificateStatus {
        let cert_path = directory.join(CA_CERT_NAME);
        if !cert_path.exists() || !directory.join(CA_KEY_NAME).exists() {
            return CertificateStatus::Missing;
        }
        let valid = fs::read_to_string(cert_path)
            .ok()
            .and_then(|pem| rustls_pemfile::certs(&mut pem.as_bytes()).next()?.ok())
            .is_some_and(|der| {
                X509Certificate::from_der(der.as_ref())
                    .is_ok_and(|(_, certificate)| certificate.validity().is_valid())
            });
        if valid {
            CertificateStatus::Present
        } else {
            CertificateStatus::Expired
        }
    }

    pub fn ca_certificate_path(&self) -> PathBuf {
        self.directory.join(CA_CERT_NAME)
    }

    pub fn export_certificate(&self, destination: &Path) -> Result<()> {
        fs::copy(self.ca_certificate_path(), destination)?;
        Ok(())
    }

    pub fn certified_key(&self, host: &str) -> Result<Arc<CertifiedKey>> {
        let normalized = host.trim_matches(['[', ']']).to_ascii_lowercase();
        if let Some(cached) = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&normalized)
        {
            return Ok(cached.clone());
        }

        let mut params = CertificateParams::new(vec![normalized.clone()])
            .map_err(|error| WitnessError::Tls(error.to_string()))?;
        params
            .distinguished_name
            .push(DnType::CommonName, normalized.clone());
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let leaf_key = KeyPair::generate().map_err(|error| WitnessError::Tls(error.to_string()))?;
        let leaf = params
            .signed_by(&leaf_key, &self.certificate, &self.key_pair)
            .map_err(|error| WitnessError::Tls(error.to_string()))?;

        let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
        let signing_key = any_supported_type(&private_key)
            .map_err(|error| WitnessError::Tls(error.to_string()))?;
        let certified = Arc::new(CertifiedKey::new(
            vec![leaf.der().clone(), self.certificate_der.clone()],
            signing_key,
        ));

        let stem = host_file_stem(&normalized);
        let host_dir = self.directory.join("hosts");
        let written = fs::write(host_dir.join(format!("{stem}.pem")), leaf.pem()).and_then(|()| {
            write_private_key(
                &host_dir.join(format!("{stem}-key.pem")),
                leaf_key.serialize_pem(),
            )
        });
        if let Err(error) = written {
            tracing::warn!(
                target: "witness_lib::network",
                phase = "leaf_certificate_not_saved",
                host = %normalized,
                error = %error,
                "could not save the leaf certificate to disk; continuing with the in-memory copy"
            );
        }

        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(normalized, certified.clone());
        Ok(certified)
    }

    pub fn server_config(self: &Arc<Self>) -> Arc<ServerConfig> {
        let resolver = Arc::new(DynamicCertResolver {
            authority: self.clone(),
        });
        Self::server_config_with_resolver(resolver)
    }

    pub fn server_config_for_host(self: &Arc<Self>, host: &str) -> Result<Arc<ServerConfig>> {
        let normalized = host.trim_matches(['[', ']']).to_ascii_lowercase();
        if let Some(cached) = self
            .server_configs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&normalized)
        {
            return Ok(cached.clone());
        }
        let resolver = Arc::new(FixedCertResolver {
            certified_key: self.certified_key(&normalized)?,
        });
        let config = Self::server_config_with_resolver(resolver);
        self.server_configs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(normalized, config.clone());
        Ok(config)
    }

    fn server_config_with_resolver(resolver: Arc<dyn ResolvesServerCert>) -> Arc<ServerConfig> {
        ensure_crypto_provider();
        let mut config = ServerConfig::builder()
            .with_no_client_auth()
            .with_cert_resolver(resolver);
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Arc::new(config)
    }

    pub fn client_config() -> Arc<ClientConfig> {
        CLIENT_CONFIG
            .get_or_init(|| {
                ensure_crypto_provider();
                let builder = ClientConfig::builder();
                let mut config = match rustls_platform_verifier::Verifier::new(
                    builder.crypto_provider().clone(),
                ) {
                    Ok(verifier) => builder
                        .dangerous()
                        .with_custom_certificate_verifier(Arc::new(verifier))
                        .with_no_client_auth(),
                    Err(error) => {
                        tracing::warn!(
                            target: "witness_lib::network",
                            phase = "platform_verifier_unavailable",
                            error = %error,
                            "system certificate verifier unavailable; using bundled roots"
                        );
                        let roots = RootCertStore::from_iter(
                            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
                        );
                        builder.with_root_certificates(roots).with_no_client_auth()
                    }
                };
                config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
                Arc::new(config)
            })
            .clone()
    }

    pub fn upstream_client_config(ignore_certificate_errors: bool) -> Arc<ClientConfig> {
        if !ignore_certificate_errors {
            return Self::client_config();
        }
        INSECURE_CLIENT_CONFIG
            .get_or_init(|| {
                ensure_crypto_provider();
                let builder = ClientConfig::builder();
                let verifier = AcceptAnyServerCertificate {
                    provider: builder.crypto_provider().clone(),
                };
                let mut config = builder
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(verifier))
                    .with_no_client_auth();
                config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
                Arc::new(config)
            })
            .clone()
    }

    pub fn ca_der(&self) -> CertificateDer<'static> {
        self.certificate_der.clone()
    }
}

fn write_private_key(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        file.write_all(contents.as_ref())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, contents)
    }
}

fn fnv1a64_hex(input: &str) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:016x}")
}

fn host_file_stem(normalized: &str) -> String {
    let safe: String = normalized
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect();
    let prefix: String = safe.chars().take(32).collect();
    format!("{prefix}-{}", fnv1a64_hex(normalized))
}

#[derive(Debug)]
struct AcceptAnyServerCertificate {
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for AcceptAnyServerCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub fn handshake_error(host: &str, port: u16, error: &std::io::Error) -> WitnessError {
    let rustls_error = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>());
    let reason = match rustls_error {
        Some(rustls::Error::InvalidCertificate(certificate_error)) => {
            let reason = match certificate_error {
                CertificateError::UnknownIssuer => {
                    "its certificate was issued by an authority this system does not trust"
                        .to_string()
                }
                CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
                    "its certificate has expired".to_string()
                }
                CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
                    "its certificate is not valid yet".to_string()
                }
                CertificateError::NotValidForName
                | CertificateError::NotValidForNameContext { .. } => {
                    format!("its certificate is not valid for the name {host}")
                }
                CertificateError::Revoked => "its certificate has been revoked".to_string(),
                CertificateError::BadSignature => {
                    "its certificate has an invalid signature".to_string()
                }
                other => format!("its certificate was rejected ({other:?})"),
            };
            format!(
                "{reason}. Turn on \"Ignore upstream certificate errors\" in Settings > Proxy to connect anyway"
            )
        }
        Some(other) => other.to_string(),
        None => error.to_string(),
    };
    WitnessError::Tls(format!("handshake with {host}:{port} failed: {reason}"))
}

pub fn bad_gateway_body(error: &WitnessError) -> Vec<u8> {
    match error {
        WitnessError::Tls(_) => format!("Bad Gateway\n\n{error}\n").into_bytes(),
        _ => b"Bad Gateway".to_vec(),
    }
}

pub fn bad_gateway_response(error: &WitnessError) -> Vec<u8> {
    let body = bad_gateway_body(error);
    let content_type = if matches!(error, WitnessError::Tls(_)) {
        "Content-Type: text/plain; charset=utf-8\r\n"
    } else {
        ""
    };
    let mut response = format!(
        "HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n{content_type}Content-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    response.extend_from_slice(&body);
    response
}

#[derive(Debug)]
pub struct DynamicCertResolver {
    authority: Arc<CertificateAuthority>,
}

impl ResolvesServerCert for DynamicCertResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let host = client_hello.server_name()?;
        self.authority.certified_key(host).ok()
    }
}

#[derive(Debug)]
struct FixedCertResolver {
    certified_key: Arc<CertifiedKey>,
}

impl ResolvesServerCert for FixedCertResolver {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.certified_key.clone())
    }
}

#[cfg(test)]
mod tests {
    use rustls::pki_types::ServerName;
    use tempfile::TempDir;
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    use super::*;

    fn new_authority() -> (TempDir, Arc<CertificateAuthority>) {
        let directory = tempfile::tempdir().expect("create certificate directory");
        let authority =
            CertificateAuthority::load_or_create(directory.path()).expect("create authority");
        (directory, authority)
    }

    fn client_trusting(authority: &CertificateAuthority) -> Arc<ClientConfig> {
        ensure_crypto_provider();
        let mut roots = RootCertStore::empty();
        roots.add(authority.ca_der()).expect("trust test authority");
        Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }

    /// Runs a TLS handshake between the two configurations over an in-memory pipe and
    /// returns the client's result.
    async fn handshake(
        server: Arc<ServerConfig>,
        client: Arc<ClientConfig>,
        server_name: &str,
    ) -> std::io::Result<()> {
        let server_name = ServerName::try_from(server_name.to_owned()).expect("valid server name");
        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let (client_result, _) = tokio::join!(
            TlsConnector::from(client).connect(server_name, client_io),
            TlsAcceptor::from(server).accept(server_io),
        );
        client_result.map(drop)
    }

    fn is_certificate_rejection(result: &std::io::Result<()>) -> bool {
        matches!(
            result
                .as_ref()
                .err()
                .and_then(|error| error.get_ref())
                .and_then(|inner| inner.downcast_ref::<rustls::Error>()),
            Some(rustls::Error::InvalidCertificate(_))
        )
    }

    fn certificate_error(error: CertificateError) -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(error),
        )
    }

    mod load_or_create {
        use super::*;

        #[test]
        fn reloads_the_same_authority_from_disk() {
            let (directory, created) = new_authority();
            let created_der = created.ca_der();
            drop(created);

            let reloaded =
                CertificateAuthority::load_or_create(directory.path()).expect("reload authority");

            assert_eq!(reloaded.ca_der(), created_der);
        }

        #[cfg(unix)]
        #[test]
        fn makes_the_private_key_readable_by_the_owner_only() {
            use std::os::unix::fs::PermissionsExt;

            let (directory, _authority) = new_authority();

            let mode = fs::metadata(directory.path().join(CA_KEY_NAME))
                .expect("read key metadata")
                .permissions()
                .mode();

            assert_eq!(mode & 0o777, 0o600);
        }

        #[test]
        fn rejects_a_certificate_file_without_a_certificate() {
            let directory = tempfile::tempdir().expect("create certificate directory");
            fs::write(directory.path().join(CA_CERT_NAME), "not a certificate")
                .expect("write certificate");
            fs::write(directory.path().join(CA_KEY_NAME), "not a key").expect("write key");

            let result = CertificateAuthority::load_or_create(directory.path());

            assert!(result.is_err());
        }
    }

    mod status {
        use super::*;

        #[test]
        fn reports_a_newly_created_authority_as_present() {
            let (directory, _authority) = new_authority();

            assert_eq!(
                CertificateAuthority::status(directory.path()),
                CertificateStatus::Present
            );
        }

        #[test]
        fn reports_missing_when_either_file_is_absent() {
            for absent in [CA_CERT_NAME, CA_KEY_NAME] {
                let (directory, _authority) = new_authority();
                fs::remove_file(directory.path().join(absent)).expect("remove file");

                let status = CertificateAuthority::status(directory.path());

                assert_eq!(status, CertificateStatus::Missing, "without {absent}");
            }
        }

        #[test]
        fn reports_expired_for_a_certificate_past_its_validity() {
            let directory = tempfile::tempdir().expect("create certificate directory");
            let mut params = CertificateParams::new(Vec::<String>::new()).expect("CA params");
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            params.not_before = rcgen::date_time_ymd(2020, 1, 1);
            params.not_after = rcgen::date_time_ymd(2021, 1, 1);
            let key = KeyPair::generate().expect("generate key");
            let expired = params.self_signed(&key).expect("sign certificate");
            fs::write(directory.path().join(CA_CERT_NAME), expired.pem()).expect("write cert");
            fs::write(directory.path().join(CA_KEY_NAME), key.serialize_pem()).expect("write key");

            let status = CertificateAuthority::status(directory.path());

            assert_eq!(status, CertificateStatus::Expired);
        }
    }

    mod certified_key {
        use super::*;

        #[test]
        fn reuses_the_certificate_for_the_same_host_in_any_case() {
            let (_directory, authority) = new_authority();

            let first = authority.certified_key("API.example.com").expect("issue");
            let second = authority.certified_key("api.example.com").expect("issue");

            assert!(Arc::ptr_eq(&first, &second));
        }

        #[test]
        fn still_issues_a_certificate_when_it_cannot_be_saved() {
            let (directory, authority) = new_authority();
            let hosts = directory.path().join("hosts");
            fs::remove_dir_all(&hosts).expect("remove hosts directory");
            fs::write(&hosts, b"").expect("block hosts directory with a file");

            let result = authority.certified_key("api.example.com");

            assert!(result.is_ok());
        }

        #[test]
        fn keeps_files_for_a_hostile_host_name_inside_the_hosts_directory() {
            let (directory, authority) = new_authority();
            let traversal = "../escaped.example.com";

            authority.certified_key(traversal).expect("issue");

            let leaf_files = fs::read_dir(directory.path().join("hosts"))
                .expect("list hosts directory")
                .count();
            assert_eq!(leaf_files, 2);
        }
    }

    mod server_config {
        use super::*;

        #[tokio::test]
        async fn presents_a_certificate_for_the_requested_server_name() {
            let (_directory, authority) = new_authority();

            let result = handshake(
                authority.server_config(),
                client_trusting(&authority),
                "api.example.com",
            )
            .await;

            assert!(result.is_ok(), "{result:?}");
        }

        #[tokio::test]
        async fn is_not_trusted_by_a_client_that_lacks_the_authority() {
            let (_directory, authority) = new_authority();
            let (_other_directory, other_authority) = new_authority();

            let result = handshake(
                authority.server_config(),
                client_trusting(&other_authority),
                "api.example.com",
            )
            .await;

            assert!(is_certificate_rejection(&result), "{result:?}");
        }
    }

    mod server_config_for_host {
        use super::*;

        #[tokio::test]
        async fn serves_an_ip_address_destination_that_sends_no_server_name() {
            let (_directory, authority) = new_authority();
            let server = authority
                .server_config_for_host("192.0.2.1")
                .expect("server config");

            let result = handshake(server, client_trusting(&authority), "192.0.2.1").await;

            assert!(result.is_ok(), "{result:?}");
        }

        #[tokio::test]
        async fn accepts_a_bracketed_ipv6_destination() {
            let (_directory, authority) = new_authority();
            let server = authority
                .server_config_for_host("[2001:db8::1]")
                .expect("server config");

            let result = handshake(server, client_trusting(&authority), "2001:db8::1").await;

            assert!(result.is_ok(), "{result:?}");
        }

        #[test]
        fn reuses_the_configuration_for_the_same_host_in_any_case() {
            let (_directory, authority) = new_authority();

            let first = authority
                .server_config_for_host("API.example.com")
                .expect("server config");
            let second = authority
                .server_config_for_host("api.example.com")
                .expect("server config");

            assert!(Arc::ptr_eq(&first, &second));
        }
    }

    mod upstream_client_config {
        use super::*;

        #[tokio::test]
        async fn rejects_an_untrusted_certificate_by_default() {
            let (_directory, untrusted_authority) = new_authority();

            let result = handshake(
                untrusted_authority.server_config(),
                CertificateAuthority::upstream_client_config(false),
                "api.example.com",
            )
            .await;

            assert!(is_certificate_rejection(&result), "{result:?}");
        }

        #[tokio::test]
        async fn accepts_an_untrusted_certificate_when_ignoring_errors() {
            let (_directory, untrusted_authority) = new_authority();

            let result = handshake(
                untrusted_authority.server_config(),
                CertificateAuthority::upstream_client_config(true),
                "api.example.com",
            )
            .await;

            assert!(result.is_ok(), "{result:?}");
        }
    }

    mod handshake_error {
        use super::*;

        #[test]
        fn names_the_destination_and_the_certificate_problem() {
            let cases = [
                (CertificateError::UnknownIssuer, "does not trust"),
                (CertificateError::Expired, "expired"),
                (CertificateError::NotValidYet, "not valid yet"),
                (
                    CertificateError::NotValidForName,
                    "not valid for the name api.example.com",
                ),
                (CertificateError::Revoked, "revoked"),
                (CertificateError::BadSignature, "invalid signature"),
            ];

            for (error, reason) in cases {
                let message =
                    handshake_error("api.example.com", 8443, &certificate_error(error)).to_string();

                assert!(message.contains("api.example.com:8443"), "{message}");
                assert!(message.contains(reason), "{message}");
            }
        }

        #[test]
        fn suggests_ignoring_certificate_errors_only_for_certificate_problems() {
            let certificate_failure = handshake_error(
                "api.example.com",
                443,
                &certificate_error(CertificateError::UnknownIssuer),
            );
            let transport_failure = handshake_error(
                "api.example.com",
                443,
                &std::io::Error::new(std::io::ErrorKind::ConnectionReset, "connection reset"),
            );

            assert!(certificate_failure
                .to_string()
                .contains("Ignore upstream certificate errors"));
            assert!(!transport_failure
                .to_string()
                .contains("Ignore upstream certificate errors"));
        }

        #[test]
        fn returns_a_tls_error() {
            let error = handshake_error(
                "api.example.com",
                443,
                &certificate_error(CertificateError::Expired),
            );

            assert!(matches!(error, WitnessError::Tls(_)));
        }
    }

    mod bad_gateway_response {
        use super::*;

        fn split(response: &[u8]) -> (String, String) {
            let text = String::from_utf8(response.to_vec()).expect("UTF-8 response");
            let (head, body) = text.split_once("\r\n\r\n").expect("response head");
            (head.to_owned(), body.to_owned())
        }

        #[test]
        fn explains_a_tls_failure_in_the_body() {
            let error = WitnessError::Tls("handshake with api.example.com:443 failed".into());

            let (head, body) = split(&bad_gateway_response(&error));

            assert!(head.starts_with("HTTP/1.1 502 Bad Gateway\r\n"));
            assert!(body.contains("handshake with api.example.com:443 failed"));
        }

        #[test]
        fn declares_the_length_of_the_body() {
            let error = WitnessError::Tls("handshake with api.example.com:443 failed".into());

            let (head, body) = split(&bad_gateway_response(&error));

            assert!(head.contains(&format!("\r\nContent-Length: {}", body.len())));
        }

        #[test]
        fn hides_the_details_of_other_errors() {
            let error = WitnessError::Proxy("connect to 192.0.2.1:3128 refused".into());

            let (_, body) = split(&bad_gateway_response(&error));

            assert_eq!(body, "Bad Gateway");
        }
    }
}
