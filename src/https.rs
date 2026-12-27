//! HTTPS with a self-signed certificate that stays the same between runs.

use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::serve;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::server::TlsStream;

type Error = Box<dyn std::error::Error + Send + Sync>;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Accepts connections and completes their TLS handshakes.
pub struct Listener {
    address: SocketAddr,
    ready: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
}

impl Listener {
    /// Returns the listener and its certificate's SHA-256 fingerprint.
    pub async fn bind(address: SocketAddr) -> Result<(Self, String), Error> {
        let pem = certificate(address.ip())?;
        let cert = CertificateDer::from_pem_slice(&pem)?;
        let key = PrivateKeyDer::from_pem_slice(&pem)?;
        let fingerprint = ring::digest::digest(&ring::digest::SHA256, &cert)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        // Deprecated only for its lack of post-quantum key exchange. The alternative, aws-lc, is
        // a large C library.
        #[expect(deprecated)]
        let crypto = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let mut config = ServerConfig::builder_with_provider(crypto)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];

        let tcp = TcpListener::bind(address)
            .await
            .map_err(|e| format!("cannot use port {}: {e}", address.port()))?;
        let address = tcp.local_addr()?;
        let (tx, ready) = mpsc::channel(16);
        tokio::spawn(accept(tcp, TlsAcceptor::from(Arc::new(config)), tx));
        Ok((Self { address, ready }, fingerprint))
    }
}

/// Handshakes run in their own tasks, so a stalled client does not block the others.
async fn accept(
    tcp: TcpListener,
    tls: TlsAcceptor,
    ready: mpsc::Sender<(TlsStream<TcpStream>, SocketAddr)>,
) {
    while !ready.is_closed() {
        let Ok((stream, peer)) = tcp.accept().await else {
            // For example too many open files. Wait for some to close.
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let (tls, ready) = (tls.clone(), ready.clone());
        tokio::spawn(async move {
            let handshake = tokio::time::timeout(Duration::from_secs(10), tls.accept(stream));
            if let Ok(Ok(stream)) = handshake.await {
                let _ = ready.send((stream, peer)).await;
            }
        });
    }
}

impl serve::Listener for Listener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(connection) => connection,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.address)
    }
}

/// Loads the key and certificate for this address. Creates them when missing or close to expiry.
/// Keeping them lets a browser remember its exception, and warn again if someone else answers.
fn certificate(ip: IpAddr) -> Result<Vec<u8>, Error> {
    let data = match std::env::var_os("XDG_DATA_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?).join(".local/share"),
    };
    let dir = data.join("heliograph");
    let path = dir.join(format!("{ip}.pem"));
    match std::fs::metadata(&path) {
        Ok(file) if file.modified()?.elapsed().is_ok_and(|age| age < 300 * DAY) => {
            return Ok(std::fs::read(&path)?);
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }

    let mut params = rcgen::CertificateParams::new([ip.to_string()])?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "heliograph");
    params.not_before = (SystemTime::now() - DAY).into();
    // Apple devices reject certificates valid for more than 398 days.
    params.not_after = (SystemTime::now() + 396 * DAY).into();
    let key = rcgen::KeyPair::generate()?;
    let pem = key.serialize_pem() + &params.self_signed(&key)?.pem();

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    // Written under another name first, so an interrupted write leaves no broken file.
    let partial = path.with_extension("new");
    let _ = std::fs::remove_file(&partial);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)?;
    file.write_all(pem.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&partial, &path)?;
    Ok(pem.into_bytes())
}
