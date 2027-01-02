//! Node-local sharing TLS. A pin authorizes one key, while certificate and
//! handshake signatures, validity and server usage remain mandatory.
use crate::error::StoreError;
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    CertificateError, ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use x509_parser::prelude::{FromDer, X509Certificate};

const YEAR: i64 = 365 * 24 * 60 * 60;
const RENEW_BEFORE: i64 = 30 * 24 * 60 * 60;
const KEY_FILE: &str = "sharing-tls.key";
const CERT_FILE: &str = "sharing-tls.der";
fn unavailable() -> StoreError {
    StoreError::Identity(
        "sharing TLS unavailable; repair the node-local certificate and key".into(),
    )
}
fn malformed() -> rustls::Error {
    rustls::Error::InvalidCertificate(CertificateError::BadEncoding)
}
fn parsed(der: &[u8]) -> Result<X509Certificate<'_>, rustls::Error> {
    let (rest, cert) = X509Certificate::from_der(der).map_err(|_| malformed())?;
    if !rest.is_empty() {
        return Err(malformed());
    }
    Ok(cert)
}
/// SHA-256 over complete DER SubjectPublicKeyInfo, rather than certificate bytes.
pub fn fingerprint(der: &[u8]) -> Result<String, StoreError> {
    Ok(hex::encode(Sha256::digest(
        parsed(der).map_err(|_| unavailable())?.public_key().raw,
    )))
}

#[derive(Debug)]
struct PinVerifier {
    pin: [u8; 32],
    provider: Arc<rustls::crypto::CryptoProvider>,
}
impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // This protocol provisions a self-signed, node-local leaf. A chain is
        // not an alternative authority to the leaf's approved SPKI.
        if !intermediates.is_empty() {
            return Err(malformed());
        }
        let cert = parsed(end)?;
        let got = Sha256::digest(cert.public_key().raw);
        if !bool::from(got.as_slice().ct_eq(&self.pin)) {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        let seconds = i64::try_from(now.as_secs()).map_err(|_| malformed())?;
        if seconds < cert.validity().not_before.timestamp() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidYet,
            ));
        }
        if seconds >= cert.validity().not_after.timestamp() {
            return Err(rustls::Error::InvalidCertificate(CertificateError::Expired));
        }
        // A trust anchor's own signature is not checked by path validation.
        // This protocol requires the provisioned leaf to be self-signed too.
        cert.verify_signature(None)
            .map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadSignature))?;
        let end_cert = webpki::EndEntityCert::try_from(end).map_err(|_| malformed())?;
        let anchor = webpki::anchor_from_trusted_cert(end).map_err(|_| malformed())?;
        end_cert
            .verify_for_usage(
                self.provider.signature_verification_algorithms.all,
                &[anchor],
                &[],
                now,
                webpki::KeyUsage::server_auth(),
                None,
                None,
            )
            .map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadSignature))?;
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}
/// A dedicated client config: there is no general invalid-certificate mode.
pub fn pinned_client(pin: &str) -> Result<ClientConfig, StoreError> {
    if pin.len() != 64
        || !pin
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(unavailable());
    }
    let bytes = hex::decode(pin).map_err(|_| unavailable())?;
    let pin: [u8; 32] = bytes.try_into().map_err(|_| unavailable())?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|_| unavailable())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinVerifier { pin, provider }))
        .with_no_client_auth())
}

// Keep the verifier and TLS resumption state scoped to the exact pin.
// Bound retention across import churn, including unsuccessful dials.
fn peer_config(pin: &str) -> Result<Arc<ClientConfig>, DialFailure> {
    use std::sync::Mutex;
    static CONFIGS: Mutex<Vec<(String, Arc<ClientConfig>)>> = Mutex::new(Vec::new());
    let mut configs = CONFIGS.lock().expect("peer TLS cache");
    if let Some((_, config)) = configs.iter().find(|(key, _)| key == pin) {
        return Ok(config.clone());
    }
    let mut config = pinned_client(pin).map_err(|_| DialFailure::InvalidTarget)?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let config = Arc::new(config);
    if configs.len() == 64 {
        configs.remove(0);
    }
    configs.push((pin.to_owned(), config.clone()));
    Ok(config)
}

#[test]
fn channel_config_reuses_only_the_exact_pin() {
    let a = peer_config(&"a".repeat(64)).expect("valid pin");
    assert!(Arc::ptr_eq(
        &a,
        &peer_config(&"a".repeat(64)).expect("same pin")
    ));
    assert!(!Arc::ptr_eq(
        &a,
        &peer_config(&"b".repeat(64)).expect("second pin")
    ));
    assert!(peer_config("invalid").is_err());
    assert_eq!(a.alpn_protocols[0], b"h2");
}
pub use crate::sharing_dial::{NodeSocket, PeerStream};

/// Operator-provisioned egress for one qualified network namespace. Interface
/// binding is used on Linux hosts; native non-Linux hosts bind their discovered
/// Tailnet address. A container dials through its own Tailscale node.
#[derive(Clone, PartialEq, Eq)]
pub enum PinnedEgress {
    Interface(String),
    LocalAddress(std::net::IpAddr),
    /// The control socket of the Tailscale node this process runs itself. Only
    /// numeric Tailnet targets are ever sent through it; the node would dial
    /// any other address over the host's network, so before every connect it
    /// is asked whether the address is a device of its tailnet. When the node is down, or
    /// another process answers, the connect fails: there is no other route.
    OwnNode(NodeSocket),
}

/// Dial one already validated numeric Tailscale address. This does no DNS,
/// inherits no HTTP proxy, and sends no application bytes. The caller must
/// verify both source UUIDs on the returned stream before sending a secret.
pub async fn dial_numeric_peer(
    address: std::net::SocketAddr,
    ts_fqdn: &str,
    pin: &str,
    egress: &PinnedEgress,
) -> Result<PinnedPeerStream, StoreError> {
    dial_numeric_peer_classified(address, ts_fqdn, pin, egress)
        .await
        .map_err(|_| unavailable())
}

/// Why one pinned dial did not produce a verified TLS stream. Operator-facing
/// diagnosis only: every variant is a refusal and none relaxes the pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DialFailure {
    /// The endpoint or pin is not a valid private Tailnet target.
    InvalidTarget,
    /// No private source address or interface could be bound for egress.
    NoPrivateSource,
    /// Nothing answered within the connect budget.
    TimedOut,
    /// The machine answered, but nothing accepted the connection on the port.
    Refused,
    /// The local network stack has no route to the address.
    Unreachable,
    /// The TCP connect failed for another reason.
    ConnectFailed,
    /// A TLS server answered, but its key is not the approved Cinema pin.
    CertificateMismatch,
    /// TCP connected but the TLS handshake did not complete.
    TlsFailed,
}

impl DialFailure {
    fn from_connect(error: &std::io::Error) -> Self {
        use std::io::ErrorKind;
        match error.kind() {
            ErrorKind::TimedOut => Self::TimedOut,
            ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset => Self::Refused,
            ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => Self::Unreachable,
            ErrorKind::AddrNotAvailable | ErrorKind::AddrInUse => Self::NoPrivateSource,
            _ => Self::ConnectFailed,
        }
    }
    fn from_handshake(error: &std::io::Error) -> Self {
        let rustls_error = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<rustls::Error>());
        match rustls_error {
            Some(rustls::Error::InvalidCertificate(_)) => Self::CertificateMismatch,
            _ => Self::TlsFailed,
        }
    }
}

/// [`dial_numeric_peer`] with the failing stage retained for diagnosis.
pub async fn dial_numeric_peer_classified(
    address: std::net::SocketAddr,
    ts_fqdn: &str,
    pin: &str,
    egress: &PinnedEgress,
) -> Result<PinnedPeerStream, DialFailure> {
    crate::sharing::validate_tailnet_name(ts_fqdn).map_err(|_| DialFailure::InvalidTarget)?;
    if !crate::sharing::is_tailnet_address(address.ip()) || address.port() == 0 {
        return Err(DialFailure::InvalidTarget);
    }
    let config = peer_config(pin)?;
    let name = ServerName::try_from(ts_fqdn.to_owned()).map_err(|_| DialFailure::InvalidTarget)?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let stream = connect_tcp(address, egress)
            .await
            .map_err(|error| DialFailure::from_connect(&error))?;
        stream
            .set_nodelay()
            .map_err(|_| DialFailure::ConnectFailed)?;
        tokio_rustls::TlsConnector::from(config)
            .connect(name, stream)
            .await
            .map_err(|error| DialFailure::from_handshake(&error))
    })
    .await
    .map_err(|_| DialFailure::TimedOut)?
}

/// Connect to one numeric Tailnet address through the qualified egress: a
/// bound socket, or the own node. The caller has already
/// validated `address` as a Tailnet address.
pub(crate) async fn connect_tcp(
    address: std::net::SocketAddr,
    egress: &PinnedEgress,
) -> std::io::Result<PeerStream> {
    match egress {
        PinnedEgress::OwnNode(node) => crate::sharing_dial::through_node(node, address).await,
        _ => bound_tcp_socket(address, egress)
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::AddrNotAvailable))?
            .connect(address)
            .await
            .map(PeerStream::Tcp),
    }
}

/// Bind before connecting. The own node has no socket to bind: use
/// [`connect_tcp`].
pub(crate) fn bound_tcp_socket(
    address: std::net::SocketAddr,
    egress: &PinnedEgress,
) -> Result<tokio::net::TcpSocket, StoreError> {
    let socket = if address.is_ipv4() {
        tokio::net::TcpSocket::new_v4()
    } else {
        tokio::net::TcpSocket::new_v6()
    }
    .map_err(|_| unavailable())?;
    match egress {
        PinnedEgress::LocalAddress(ip) => {
            if ip.is_unspecified() || ip.is_multicast() || ip.is_ipv4() != address.is_ipv4() {
                return Err(unavailable());
            }
            socket
                .bind(std::net::SocketAddr::new(*ip, 0))
                .map_err(|_| unavailable())?;
            #[cfg(target_os = "macos")]
            if crate::sharing::is_tailnet_address(*ip) {
                pin_macos_source_interface(&socket, *ip)?;
            }
        }
        PinnedEgress::Interface(interface) => {
            if interface.is_empty() || interface.len() > 15 || interface.as_bytes().contains(&0) {
                return Err(unavailable());
            }
            #[cfg(target_os = "linux")]
            socket
                .bind_device(Some(interface.as_bytes()))
                .map_err(|_| unavailable())?;
            #[cfg(not(target_os = "linux"))]
            return Err(unavailable());
        }
        PinnedEgress::OwnNode(_) => return Err(unavailable()),
    }
    Ok(socket)
}

/// Darwin's source-address bind alone does not pin the outgoing interface.
/// Bind the socket to the interface currently owning that address as well,
/// so losing the private route cannot fall back to an ordinary interface.
#[cfg(target_os = "macos")]
fn pin_macos_source_interface(
    socket: &tokio::net::TcpSocket,
    source: std::net::IpAddr,
) -> Result<(), StoreError> {
    use std::os::fd::AsRawFd;
    struct Addresses(*mut libc::ifaddrs);
    impl Drop for Addresses {
        fn drop(&mut self) {
            // SAFETY: the list came from successful getifaddrs and is freed once.
            unsafe {
                libc::freeifaddrs(self.0);
            }
        }
    }
    let mut head = std::ptr::null_mut();
    // SAFETY: head is an initialized writable output pointer.
    if unsafe { libc::getifaddrs(&mut head) } != 0 || head.is_null() {
        return Err(unavailable());
    }
    let addresses = Addresses(head);
    let mut current = addresses.0;
    while !current.is_null() {
        // SAFETY: current belongs to the live OS-provided linked list.
        let entry = unsafe { &*current };
        if !entry.ifa_addr.is_null() && !entry.ifa_name.is_null() {
            // SAFETY: the OS supplies an address with a readable family tag.
            let family = unsafe { (*entry.ifa_addr).sa_family } as libc::c_int;
            let matches = match (source, family) {
                (std::net::IpAddr::V4(ip), libc::AF_INET) => {
                    // SAFETY: AF_INET identifies a complete sockaddr_in.
                    let address = unsafe { &*entry.ifa_addr.cast::<libc::sockaddr_in>() };
                    ip.octets() == address.sin_addr.s_addr.to_ne_bytes()
                }
                (std::net::IpAddr::V6(ip), libc::AF_INET6) => {
                    // SAFETY: AF_INET6 identifies a complete sockaddr_in6.
                    let address = unsafe { &*entry.ifa_addr.cast::<libc::sockaddr_in6>() };
                    ip.octets() == address.sin6_addr.s6_addr
                }
                _ => false,
            };
            if matches {
                // SAFETY: ifa_name is an OS-provided NUL-terminated interface name.
                let index = unsafe { libc::if_nametoindex(entry.ifa_name) };
                if index == 0 {
                    return Err(unavailable());
                }
                let (level, option) = if source.is_ipv4() {
                    (libc::IPPROTO_IP, libc::IP_BOUND_IF)
                } else {
                    (libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF)
                };
                // SAFETY: a live socket and initialized interface index are passed
                // with the exact Darwin option size; no pointer is retained.
                let result = unsafe {
                    libc::setsockopt(
                        socket.as_raw_fd(),
                        level,
                        option,
                        (&index as *const libc::c_uint).cast(),
                        std::mem::size_of_val(&index) as libc::socklen_t,
                    )
                };
                return if result == 0 {
                    Ok(())
                } else {
                    Err(unavailable())
                };
            }
        }
        current = entry.ifa_next;
    }
    Err(unavailable())
}

/// A node-local leaf and server config. Only status fields may be serialized.
pub struct NodeTls {
    pub certificate: Vec<u8>,
    pub spki_sha256: String,
    pub expires_at_seconds: i64,
    pub config: Arc<ServerConfig>,
}
fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>, StoreError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| unavailable())?;
    if !metadata.is_file() || metadata.len() > max {
        return Err(unavailable());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(unavailable());
        }
    }
    std::fs::read(path).map_err(|_| unavailable())
}
fn publish_certificate(dir: &Path, der: &[u8]) -> Result<(), StoreError> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| unavailable())?;
    file.write_all(der).map_err(|_| unavailable())?;
    file.as_file().sync_all().map_err(|_| unavailable())?;
    file.persist(dir.join(CERT_FILE))
        .map_err(|_| unavailable())?;
    // Make the rename durable before announcing the replacement.
    #[cfg(unix)]
    std::fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| unavailable())?;
    Ok(())
}
fn certificate(key: &rcgen::KeyPair, now: i64) -> Result<Vec<u8>, StoreError> {
    let mut params = rcgen::CertificateParams::new(vec!["cinema-sharing.invalid".into()])
        .map_err(|_| unavailable())?;
    params.not_before =
        time::OffsetDateTime::from_unix_timestamp(now.checked_sub(3600).ok_or_else(unavailable)?)
            .map_err(|_| unavailable())?;
    params.not_after =
        time::OffsetDateTime::from_unix_timestamp(now.checked_add(YEAR).ok_or_else(unavailable)?)
            .map_err(|_| unavailable())?;
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    Ok(params
        .self_signed(key)
        .map_err(|_| unavailable())?
        .der()
        .to_vec())
}
impl NodeTls {
    /// Operator provisioning refuses an existing identity, including a damaged one.
    pub fn initialize(dir: &Path, now: i64) -> Result<Self, StoreError> {
        if dir.join(KEY_FILE).symlink_metadata().is_ok()
            || dir.join(CERT_FILE).symlink_metadata().is_ok()
        {
            return Err(unavailable());
        }
        Self::open(dir, now)
    }
    /// Called by the sharing subsystem only. Its failures never stop local HTTP.
    /// Calling again before expiry renews atomically with the same private key;
    /// a runtime swaps `config` only after this returns successfully.
    pub fn open(dir: &Path, now: i64) -> Result<Self, StoreError> {
        if now < 0 {
            return Err(unavailable());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|_| unavailable())?;
            let metadata = std::fs::symlink_metadata(dir).map_err(|_| unavailable())?;
            if !metadata.is_dir() || metadata.permissions().mode() & 0o022 != 0 {
                return Err(unavailable());
            }
        }
        #[cfg(windows)]
        {
            std::fs::create_dir_all(dir).map_err(|_| unavailable())?;
            crate::fs_secure::harden_private_path_blocking(dir, true).map_err(|_| unavailable())?;
        }
        let key_path = dir.join(KEY_FILE);
        let cert_path = dir.join(CERT_FILE);
        if !key_path.exists() {
            // A missing key beside a certificate is a lost identity, not first use.
            if cert_path.exists() {
                return Err(unavailable());
            }
            let key = rcgen::KeyPair::generate().map_err(|_| unavailable())?;
            let pem = zeroize::Zeroizing::new(key.serialize_pem());
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&key_path) {
                Ok(mut file) => {
                    file.write_all(pem.as_bytes())
                        .and_then(|()| file.sync_all())
                        .map_err(|_| unavailable())?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(unavailable()),
            }
        }
        #[cfg(windows)]
        crate::fs_secure::harden_private_path_blocking(&key_path, false)
            .map_err(|_| unavailable())?;
        let pem = zeroize::Zeroizing::new(read_bounded(&key_path, 8192)?);
        let key = rcgen::KeyPair::from_pem(std::str::from_utf8(&pem).map_err(|_| unavailable())?)
            .map_err(|_| unavailable())?;
        let mut der = if cert_path.exists() {
            read_bounded(&cert_path, 32768)?
        } else {
            Vec::new()
        };
        if !der.is_empty() {
            let expected = certificate(&key, now)?;
            if fingerprint(&der)? != fingerprint(&expected)? {
                return Err(unavailable());
            }
        }
        let renew = der.is_empty()
            || parsed(&der)
                .map_err(|_| unavailable())?
                .validity()
                .not_after
                .timestamp()
                .checked_sub(now)
                .ok_or_else(unavailable)?
                <= RENEW_BEFORE;
        if renew {
            der = certificate(&key, now)?;
            publish_certificate(dir, &der)?;
        }
        let expires = parsed(&der)
            .map_err(|_| unavailable())?
            .validity()
            .not_after
            .timestamp();
        // Check validity and signatures using the same verifier B uses.
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let pin: [u8; 32] =
            Sha256::digest(parsed(&der).map_err(|_| unavailable())?.public_key().raw).into();
        PinVerifier {
            pin,
            provider: provider.clone(),
        }
        .verify_server_cert(
            &CertificateDer::from(der.clone()),
            &[],
            &ServerName::try_from("cinema-sharing.invalid").map_err(|_| unavailable())?,
            &[],
            UnixTime::since_unix_epoch(Duration::from_secs(now as u64)),
        )
        .map_err(|_| unavailable())?;
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| unavailable())?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(der.clone())],
                PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            )
            .map_err(|_| unavailable())?;
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Self {
            spki_sha256: fingerprint(&der)?,
            certificate: der,
            expires_at_seconds: expires,
            config: Arc::new(config),
        })
    }
}

/// A live node identity. A failed renewal leaves the last verified server
/// configuration in place; peers still reject it once its validity expires.
pub struct LiveNodeTls {
    directory: std::path::PathBuf,
    current: std::sync::RwLock<NodeTls>,
}
impl LiveNodeTls {
    pub fn open(directory: &Path, now: i64) -> Result<Self, StoreError> {
        Ok(Self {
            directory: directory.to_path_buf(),
            current: std::sync::RwLock::new(NodeTls::open(directory, now)?),
        })
    }
    pub fn config(&self) -> Result<Arc<ServerConfig>, StoreError> {
        Ok(self
            .current
            .read()
            .map_err(|_| unavailable())?
            .config
            .clone())
    }
    pub fn status(&self) -> Result<(String, i64), StoreError> {
        let node = self.current.read().map_err(|_| unavailable())?;
        Ok((node.spki_sha256.clone(), node.expires_at_seconds))
    }
    /// Blocking filesystem work; the daemon calls this on its blocking pool.
    pub fn renew(&self, now: i64) -> Result<(), StoreError> {
        let mut current = self.current.write().map_err(|_| unavailable())?;
        let replacement = NodeTls::open(&self.directory, now)?;
        if replacement.spki_sha256 != current.spki_sha256 {
            return Err(unavailable());
        }
        if replacement.certificate != current.certificate {
            *current = replacement;
        }
        Ok(())
    }
}

pub type SharingTlsStream = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
pub type PinnedPeerStream = tokio_rustls::client::TlsStream<PeerStream>;
type AcceptedTls = (SharingTlsStream, std::net::SocketAddr);
type PendingTls = std::pin::Pin<Box<dyn std::future::Future<Output = Option<AcceptedTls>> + Send>>;

/// Bounded concurrent TLS acceptance for the dedicated peer router. TLS does
/// not authenticate a recipient; every peer request still needs Cinema authority.
pub struct SharingTlsListener {
    listener: tokio::net::TcpListener,
    identity: Arc<LiveNodeTls>,
    pending: tokio::sync::Mutex<futures_util::stream::FuturesUnordered<PendingTls>>,
}
impl SharingTlsListener {
    pub fn new(listener: tokio::net::TcpListener, identity: Arc<LiveNodeTls>) -> Self {
        Self {
            listener,
            identity,
            pending: Default::default(),
        }
    }
    pub async fn accept(&self) -> std::io::Result<AcceptedTls> {
        use futures_util::StreamExt;
        let mut pending = self.pending.lock().await;
        loop {
            tokio::select! {
                accepted = self.listener.accept(), if pending.len() < 64 => {
                    let (stream, remote) = accepted?;
                    stream.set_nodelay(true)?;
                    let config = self.identity.config().map_err(std::io::Error::other)?;
                    pending.push(Box::pin(async move {
                        let acceptor = tokio_rustls::TlsAcceptor::from(config);
                        match tokio::time::timeout(Duration::from_secs(4), acceptor.accept(stream)).await {
                            Ok(Ok(tls)) => Some((tls, remote)),
                            _ => None,
                        }
                    }));
                }
                completed = pending.next(), if !pending.is_empty() => {
                    if let Some(Some(accepted)) = completed {
                        return Ok(accepted);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dial_failures_name_the_stage_that_refused() {
        use std::io::{Error, ErrorKind};
        for (kind, expected) in [
            (ErrorKind::TimedOut, DialFailure::TimedOut),
            (ErrorKind::ConnectionRefused, DialFailure::Refused),
            (ErrorKind::HostUnreachable, DialFailure::Unreachable),
            (ErrorKind::NetworkUnreachable, DialFailure::Unreachable),
            (ErrorKind::AddrNotAvailable, DialFailure::NoPrivateSource),
            (ErrorKind::Other, DialFailure::ConnectFailed),
        ] {
            assert_eq!(DialFailure::from_connect(&Error::from(kind)), expected);
        }
        // tokio-rustls reports a refused certificate as InvalidData wrapping
        // the verifier's error; a pin mismatch must not read as a dead link.
        let mismatch = Error::new(
            ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure),
        );
        assert_eq!(
            DialFailure::from_handshake(&mismatch),
            DialFailure::CertificateMismatch
        );
        assert_eq!(
            DialFailure::from_handshake(&Error::from(ErrorKind::UnexpectedEof)),
            DialFailure::TlsFailed
        );
    }
    /// One dial on a node's control socket: accept, check the request for
    /// `target`, send `reply`, then echo one byte.
    #[cfg(unix)]
    fn node_fixture(
        directory: &std::path::Path,
        name: &str,
        target: std::net::SocketAddr,
        reply: &'static str,
    ) -> NodeSocket {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = directory.join(name);
        let listener = tokio::net::UnixListener::bind(&path).expect("fixture listener");
        tokio::spawn(async move {
            let (mut asked, _) = listener.accept().await.expect("fixture accept");
            let mut question = Vec::new();
            while !question.ends_with(b"\r\n\r\n") {
                match asked.read_u8().await {
                    Ok(byte) => question.push(byte),
                    // The caller refused this process before asking anything.
                    Err(_) => return,
                }
            }
            let question = String::from_utf8(question).expect("text");
            assert!(question.starts_with(&format!(
                "GET /localapi/v0/whois?addr={} HTTP/1.0\r\n",
                target.ip()
            )));
            let known = !reply.is_empty();
            let answer: &[u8] = if known {
                b"HTTP/1.0 200 OK\r\n\r\n{}"
            } else {
                b"HTTP/1.0 404 Not Found\r\n\r\nno match"
            };
            asked.write_all(answer).await.expect("answer");
            drop(asked);
            if !known {
                // Nothing may be dialled: the node would use the host's network.
                assert!(
                    tokio::time::timeout(Duration::from_millis(200), listener.accept())
                        .await
                        .is_err()
                );
                return;
            }
            let (mut stream, _) = listener.accept().await.expect("fixture accept");
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                match stream.read_u8().await {
                    Ok(byte) => request.push(byte),
                    Err(_) => return,
                }
            }
            let request = String::from_utf8(request).expect("text");
            assert!(request.starts_with("POST /localapi/v0/dial HTTP/1.1\r\n"));
            assert!(request.contains(&format!(
                "\r\nDial-Host: {}\r\nDial-Port: {}\r\n",
                target.ip(),
                target.port()
            )));
            stream.write_all(reply.as_bytes()).await.expect("reply");
            if !reply.contains("\r\n\r\n") {
                return;
            }
            if let Ok(byte) = stream.read_u8().await {
                stream.write_u8(byte).await.expect("echo");
            }
        });
        NodeSocket {
            path,
            pid: std::process::id(),
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn own_node_names_come_from_its_device_list() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("s");
        let listener = tokio::net::UnixListener::bind(&path).expect("listener");
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.expect("request"));
                }
                assert!(request.starts_with(b"GET /localapi/v0/status HTTP/1.0\r\n"));
                stream
                    .write_all(b"HTTP/1.0 200 OK\r\n\r\n")
                    .await
                    .expect("head");
                stream
                    .write_all(br#"{"Self":{"DNSName":"me.tail1.ts.net."},"Peer":{"k":{"DNSName":"Source.tail1.ts.net.","TailscaleIPs":["100.80.1.2","fd7a:115c:a1e0::2"]}}}"#)
                    .await
                    .expect("body");
            }
        });
        let egress = PinnedEgress::OwnNode(NodeSocket {
            path,
            pid: std::process::id(),
        });
        let found = crate::sharing_dns::resolve_tailnet("source.tail1.ts.net", &egress)
            .await
            .expect("known device");
        assert_eq!(
            found,
            ["100.80.1.2", "fd7a:115c:a1e0::2"]
                .map(|ip| ip.parse::<std::net::IpAddr>().expect("ip"))
        );
        assert!(
            crate::sharing_dns::resolve_tailnet("other.tail1.ts.net", &egress)
                .await
                .is_err()
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn own_node_egress_connects_only_through_its_own_control_socket() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const JOINED: &str =
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: ts-dial\r\nConnection: upgrade\r\n\r\nearly";
        let root = tempfile::tempdir().expect("root");
        for target in ["100.101.102.103:32443", "[fd7a:115c:a1e0::1]:32443"] {
            let target: std::net::SocketAddr = target.parse().expect("target");
            let name = if target.is_ipv4() { "v4" } else { "v6" };
            let node = node_fixture(root.path(), name, target, JOINED);
            let mut stream = connect_tcp(target, &PinnedEgress::OwnNode(node))
                .await
                .expect("connected");
            // What the peer sent with the switch is not lost.
            let mut early = [0u8; 5];
            stream.read_exact(&mut early).await.expect("early bytes");
            assert_eq!(&early, b"early");
            stream.write_all(b"x").await.expect("write");
            assert_eq!(stream.read_u8().await.expect("echo"), b'x');
        }
        let target: std::net::SocketAddr = "100.101.102.103:32443".parse().expect("target");
        for (name, reply, failure) in [
            ("a", "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 49\r\n\r\ndial failure: connect tcp: connection was refused", DialFailure::Refused),
            ("b", "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 25\r\n\r\ndial failure: i/o timeout\n", DialFailure::TimedOut),
            ("c", "HTTP/1.1 502 Bad Gateway\r\n\r\n", DialFailure::ConnectFailed),
            // An address that is no device of the node's tailnet.
            ("e", "", DialFailure::Unreachable),
            // The node stopped while it was asked: not the peer's refusal.
            ("f", "HTTP/1.1 ", DialFailure::NoPrivateSource),
            // A daemon that will not dial for this process is no route.
            ("d", "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n", DialFailure::NoPrivateSource),
        ] {
            let node = node_fixture(root.path(), name, target, reply);
            let error = connect_tcp(target, &PinnedEgress::OwnNode(node))
                .await
                .expect_err("refused");
            assert_eq!(DialFailure::from_connect(&error), failure, "{reply}");
        }
        // A stopped node and another process on the socket both read as no
        // private source: never as a peer that is down.
        let stopped = NodeSocket {
            path: root.path().join("absent"),
            pid: std::process::id(),
        };
        let mut other = node_fixture(root.path(), "other", target, JOINED);
        other.pid += 1;
        for node in [stopped, other] {
            let egress = PinnedEgress::OwnNode(node);
            let error = connect_tcp(target, &egress).await.expect_err("closed");
            assert_eq!(
                DialFailure::from_connect(&error),
                DialFailure::NoPrivateSource
            );
            assert!(bound_tcp_socket(target, &egress).is_err());
        }
    }
    #[tokio::test]
    async fn classified_dial_refuses_targets_outside_the_tailnet_before_any_socket() {
        let egress = PinnedEgress::LocalAddress("100.64.0.9".parse().expect("fixture"));
        for (address, name, pin) in [
            (
                "192.168.1.10:32443",
                "cinema.tail123.ts.net",
                "a".repeat(64),
            ),
            ("100.64.0.10:32443", "cinema.example.com", "a".repeat(64)),
            (
                "100.64.0.10:32443",
                "cinema.tail123.ts.net",
                "nodekey".into(),
            ),
        ] {
            assert_eq!(
                dial_numeric_peer_classified(
                    address.parse().expect("fixture"),
                    name,
                    &pin,
                    &egress
                )
                .await
                .err(),
                Some(DialFailure::InvalidTarget)
            );
        }
        let unbound = PinnedEgress::LocalAddress(std::net::Ipv4Addr::UNSPECIFIED.into());
        assert_eq!(
            dial_numeric_peer_classified(
                "100.64.0.10:32443".parse().expect("fixture"),
                "cinema.tail123.ts.net",
                &"a".repeat(64),
                &unbound
            )
            .await
            .err(),
            Some(DialFailure::NoPrivateSource)
        );
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sharing_tls_macos_source_interface_is_pinned_and_missing_sources_refuse() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("synthetic source-interface fixture");
        let socket = tokio::net::TcpSocket::new_v4().expect("synthetic source-interface fixture");
        socket
            .bind(
                "127.0.0.1:0"
                    .parse()
                    .expect("synthetic source-interface fixture"),
            )
            .expect("synthetic source-interface fixture");
        pin_macos_source_interface(
            &socket,
            "127.0.0.1"
                .parse()
                .expect("synthetic source-interface fixture"),
        )
        .expect("synthetic source-interface fixture");
        socket
            .connect(
                listener
                    .local_addr()
                    .expect("synthetic source-interface fixture"),
            )
            .await
            .expect("synthetic source-interface fixture");
        let socket = tokio::net::TcpSocket::new_v4().expect("synthetic source-interface fixture");
        assert!(pin_macos_source_interface(
            &socket,
            "192.0.2.254"
                .parse()
                .expect("synthetic source-interface fixture")
        )
        .is_err());
    }
    const NOW: i64 = 1_800_000_000;
    /// `NodeTls` refuses a group- or world-writable key directory by design,
    /// and a temporary directory inherits the runner umask (002 on some
    /// hosts), so every fixture key directory is made private first.
    fn private_tls_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("synthetic TLS directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
                .expect("private synthetic TLS directory");
        }
        dir
    }
    #[tokio::test]
    async fn sharing_tls_numeric_dial_rejects_non_tailnet_addresses_and_names() {
        let egress = PinnedEgress::LocalAddress("127.0.0.1".parse().expect("synthetic bind"));
        for ip in [
            "127.0.0.1",
            "192.168.1.1",
            "8.8.8.8",
            "100.63.255.255",
            "100.128.0.1",
            "::1",
            "2001:db8::1",
            "::ffff:100.64.0.1",
        ] {
            let address = std::net::SocketAddr::new(ip.parse().expect("fixture IP"), 32443);
            assert!(
                dial_numeric_peer(address, "source.example.ts.net", &"0".repeat(64), &egress)
                    .await
                    .is_err()
            );
        }
        for name in [
            "source.ts.net",
            "source.example.com",
            "Source.example.ts.net",
            "source.example.ts.net.",
            "https://source.example.ts.net",
            "source..example.ts.net",
        ] {
            assert!(dial_numeric_peer(
                "100.64.0.1:32443".parse().expect("tailnet address"),
                name,
                &"0".repeat(64),
                &egress
            )
            .await
            .is_err());
        }
    }
    #[test]
    fn sharing_tls_hot_reload_retains_configuration_on_failure() {
        let dir = private_tls_dir();
        let node = LiveNodeTls::open(dir.path(), NOW).expect("live identity");
        let first = node.config().expect("verified configuration");
        node.renew(NOW + 1).expect("not yet due");
        assert!(Arc::ptr_eq(
            &first,
            &node.config().expect("unchanged configuration")
        ));
        node.renew(NOW + YEAR - RENEW_BEFORE + 1).expect("renew");
        let renewed = node.config().expect("new verified configuration");
        assert!(!Arc::ptr_eq(&first, &renewed));
        std::fs::remove_file(dir.path().join(KEY_FILE)).expect("simulate lost test key");
        assert!(node.renew(NOW + YEAR).is_err());
        assert!(Arc::ptr_eq(
            &renewed,
            &node.config().expect("retained configuration")
        ));
    }
    #[tokio::test]
    async fn sharing_tls_silent_handshake_does_not_block_another_peer() {
        let dir = private_tls_dir();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let identity = Arc::new(LiveNodeTls::open(dir.path(), now).expect("live node"));
        let pin = identity.status().expect("node status").0;
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("disposable listener");
        let address = tcp.local_addr().expect("synthetic address");
        let listener = SharingTlsListener::new(tcp, identity);
        let server = tokio::spawn(async move { listener.accept().await.expect("verified peer") });
        let silent = tokio::net::TcpStream::connect(address)
            .await
            .expect("silent synthetic peer");
        let tcp = tokio::net::TcpStream::connect(address)
            .await
            .expect("active synthetic peer");
        let connector = tokio_rustls::TlsConnector::from(peer_config(&pin).expect("pin"));
        let peer = connector.connect(
            ServerName::try_from("source.example.ts.net").expect("name"),
            tcp,
        );
        let verified = tokio::time::timeout(Duration::from_secs(2), peer)
            .await
            .expect("silent peer cannot occupy the accept loop")
            .expect("pinned handshake");
        let accepted = server.await.expect("listener task");
        assert_eq!(verified.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
        assert_eq!(accepted.0.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
        drop(silent);
    }
    #[test]
    fn sharing_tls_renewal_preserves_pin_and_refuses_lost_key() {
        let dir = private_tls_dir();
        let first = NodeTls::open(dir.path(), NOW).expect("provision node identity");
        let renewed =
            NodeTls::open(dir.path(), NOW + YEAR - RENEW_BEFORE + 1).expect("renew with same key");
        assert_ne!(first.certificate, renewed.certificate);
        assert_eq!(first.spki_sha256, renewed.spki_sha256);
        assert!(renewed.expires_at_seconds > first.expires_at_seconds);
        std::fs::remove_file(dir.path().join(KEY_FILE)).expect("lose test key");
        assert!(NodeTls::open(dir.path(), NOW + YEAR).is_err());
        assert!(!dir.path().join(KEY_FILE).exists());
    }
    #[test]
    fn sharing_tls_failed_renewal_preserves_identity_and_recovers() {
        let dir = private_tls_dir();
        let first = NodeTls::initialize(dir.path(), NOW).expect("provision identity");
        assert!(NodeTls::initialize(dir.path(), NOW).is_err());
        let key_path = dir.path().join(KEY_FILE);
        let original = zeroize::Zeroizing::new(std::fs::read(&key_path).expect("synthetic key"));
        std::fs::write(&key_path, b"damaged synthetic key").expect("simulate key read failure");
        let renewal_time = NOW + YEAR - RENEW_BEFORE + 1;
        assert!(NodeTls::open(dir.path(), renewal_time).is_err());
        assert_eq!(
            std::fs::read(dir.path().join(CERT_FILE)).expect("retained certificate"),
            first.certificate,
        );
        std::fs::write(&key_path, &*original).expect("repair original test key");
        let recovered = NodeTls::open(dir.path(), renewal_time).expect("renew after repair");
        assert_eq!(first.spki_sha256, recovered.spki_sha256);
        assert!(recovered.expires_at_seconds > first.expires_at_seconds);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&key_path)
                    .expect("key mode")
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
            assert_eq!(
                std::fs::metadata(dir.path().join(CERT_FILE))
                    .expect("cert mode")
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
    }
    #[tokio::test]
    async fn sharing_tls_real_handshake_sends_no_application_bytes_for_wrong_pin() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = private_tls_dir();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let node = NodeTls::open(dir.path(), now).expect("synthetic node");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("disposable loopback listener");
        let address = listener.local_addr().expect("loopback address");
        let acceptor = tokio_rustls::TlsAcceptor::from(node.config.clone());
        let server = tokio::spawn(async move {
            let mut delivered = 0;
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.expect("synthetic connection");
                if let Ok(mut tls) = acceptor.accept(stream).await {
                    let mut bytes = [0u8; 32];
                    let count = tls
                        .read(&mut bytes)
                        .await
                        .expect("synthetic application body");
                    if count > 0 {
                        delivered += 1;
                        assert_eq!(&bytes[..count], b"synthetic-claim");
                    }
                }
            }
            delivered
        });
        let name = ServerName::try_from("source.example.ts.net").expect("synthetic name");
        let wrong = tokio_rustls::TlsConnector::from(Arc::new(
            pinned_client(&"0".repeat(64)).expect("synthetic wrong pin"),
        ));
        let tcp = tokio::net::TcpStream::connect(address)
            .await
            .expect("wrong-pin TCP connect");
        assert!(wrong.connect(name.clone(), tcp).await.is_err());
        let right = tokio_rustls::TlsConnector::from(Arc::new(
            pinned_client(&node.spki_sha256).expect("synthetic pin"),
        ));
        let tcp = tokio::net::TcpStream::connect(address)
            .await
            .expect("pinned TCP connect");
        let mut tls = right
            .connect(name, tcp)
            .await
            .expect("verified pinned handshake");
        tls.write_all(b"synthetic-claim")
            .await
            .expect("post-verification application bytes");
        tls.shutdown().await.expect("close synthetic stream");
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .expect("bounded handshake test")
                .expect("synthetic server"),
            1
        );
    }

    #[test]
    fn sharing_tls_pin_validity_and_server_usage_remain_mandatory() {
        let key = rcgen::KeyPair::generate().expect("synthetic key");
        let der = certificate(&key, NOW).expect("synthetic leaf");
        let pin: [u8; 32] =
            Sha256::digest(parsed(&der).expect("synthetic leaf").public_key().raw).into();
        let verifier = PinVerifier {
            pin,
            provider: Arc::new(rustls::crypto::ring::default_provider()),
        };
        let leaf = CertificateDer::from(der);
        let name = ServerName::try_from("different.source.ts.net").expect("synthetic hostname");
        let check = |v: &PinVerifier, n: i64| {
            v.verify_server_cert(
                &leaf,
                &[],
                &name,
                &[],
                UnixTime::since_unix_epoch(Duration::from_secs(n as u64)),
            )
        };
        assert!(check(&verifier, NOW).is_ok());
        assert!(check(&verifier, NOW - 3601).is_err());
        assert!(check(&verifier, NOW - 3599).is_ok());
        assert!(check(&verifier, NOW + YEAR).is_err());
        let wrong = PinVerifier {
            pin: [0; 32],
            provider: verifier.provider.clone(),
        };
        assert!(check(&wrong, NOW).is_err());
        let mut corrupt = leaf.as_ref().to_vec();
        *corrupt.last_mut().expect("signature byte") ^= 1;
        assert!(verifier
            .verify_server_cert(
                &CertificateDer::from(corrupt),
                &[],
                &name,
                &[],
                UnixTime::since_unix_epoch(Duration::from_secs(NOW as u64)),
            )
            .is_err());
        let mut params = rcgen::CertificateParams::new(vec!["different.source.ts.net".into()])
            .expect("synthetic params");
        params.not_before =
            time::OffsetDateTime::from_unix_timestamp(NOW - 60).expect("synthetic time");
        params.not_after =
            time::OffsetDateTime::from_unix_timestamp(NOW + YEAR).expect("synthetic time");
        params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
        let client_leaf = params
            .self_signed(&key)
            .expect("synthetic client certificate");
        assert!(verifier
            .verify_server_cert(
                client_leaf.der(),
                &[],
                &name,
                &[],
                UnixTime::since_unix_epoch(Duration::from_secs(NOW as u64))
            )
            .is_err());
    }
}
