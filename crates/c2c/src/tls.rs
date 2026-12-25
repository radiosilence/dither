//! The connections cameras make, each told to the host as trusted or refused.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::extract::ConnectInfo;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::{ServerConfig, crypto::aws_lc_rs};

use crate::{Error, Host, QUIET, Receiver, Step};

/// How long a handshake may take.
const HANDSHAKE: Duration = Duration::from_secs(15);

/// Connections open at once, in all and from one address. Anyone can open one, and a camera uses a few.
const OPEN: usize = 512;
const OPEN_EACH: usize = 32;

/// Where a request came from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Peer(pub SocketAddr);

/// The connections open, by address.
#[derive(Default)]
struct Open(parking_lot::Mutex<HashMap<IpAddr, usize>>);

/// One of them, until this drops.
struct Held {
    open: Arc<Open>,
    by: IpAddr,
}

impl Open {
    fn hold(self: &Arc<Self>, from: IpAddr) -> Option<Held> {
        // Whoever has one IPv6 address has the 2^64 beside it.
        let by = match from.to_canonical() {
            IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64).into(),
            v4 => v4,
        };
        let mut open = self.0.lock();
        if open.values().sum::<usize>() >= OPEN || open.get(&by).is_some_and(|n| *n >= OPEN_EACH) {
            return None;
        }
        *open.entry(by).or_default() += 1;
        drop(open);
        Some(Held {
            open: self.clone(),
            by,
        })
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut open = self.open.0.lock();
        if let Some(n) = open.get_mut(&self.by) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.by);
            }
        }
    }
}

/// Serve cameras on `listener`, with a certificate and its key in PEM, for as long as this is polled.
pub async fn serve<H: Host>(
    receiver: Arc<Receiver<H>>,
    listener: TcpListener,
    certificate: &str,
    key: &str,
) -> Result<(), Error> {
    let chain =
        CertificateDer::pem_slice_iter(certificate.as_bytes()).collect::<Result<Vec<_>, _>>()?;
    let mut config = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, PrivateKeyDer::from_pem_slice(key.as_bytes())?)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let app = crate::router(receiver.clone());
    let mut http = http1::Builder::new();
    // Waiting for a request to begin counts, so a connection nobody uses is closed.
    http.timer(TokioTimer::new()).header_read_timeout(QUIET);
    let open = Arc::new(Open::default());
    loop {
        let (stream, from) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                tracing::warn!(error = %e, "accepting a camera's connection failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some(held) = open.hold(from.ip()) else {
            tracing::debug!(%from, "too many connections are open");
            continue;
        };
        let (receiver, acceptor, http) = (receiver.clone(), acceptor.clone(), http.clone());
        let app = app.clone();
        tokio::spawn(async move {
            let _held = held;
            let handshake = tokio::time::timeout(HANDSHAKE, acceptor.accept(stream)).await;
            let why = match handshake {
                Ok(Ok(stream)) => {
                    receiver.host.saw(from.ip(), Step::Trusted);
                    let app = app.layer(Extension(ConnectInfo(Peer(from))));
                    let app = TowerToHyperService::new(app);
                    let served = http.serve_connection(TokioIo::new(stream), app);
                    if let Err(e) = served.with_upgrades().await {
                        tracing::debug!(%from, error = %e, "a camera's connection broke off");
                    }
                    return;
                }
                Ok(Err(e)) => e.to_string(),
                Err(_) => format!("it said nothing for {} seconds", HANDSHAKE.as_secs()),
            };
            receiver.host.saw(from.ip(), Step::Refused { why });
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpStream;
    use tokio_rustls::TlsConnector;
    use tokio_rustls::rustls::{ClientConfig, RootCertStore};

    use super::*;
    use crate::{Digest, File, Paired, Wanted};

    struct Nobody;

    impl Host for Nobody {
        async fn paired(&self, _: Digest) -> Result<Option<Paired>, Error> {
            Ok(None)
        }
        async fn unpair(&self, _: Digest) -> Result<(), Error> {
            Ok(())
        }
        async fn wants(&self, _: &Paired, _: &File) -> Wanted {
            Wanted::Yes
        }
        async fn take(&self, _: &Paired, _: &File, _: &Path) -> Result<(), Error> {
            Ok(())
        }
        fn saw(&self, _: IpAddr, _: Step) {}
    }

    async fn serving() -> (SocketAddr, TlsConnector, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let receiver = Arc::new(Receiver::new(Nobody, dir.path().into()).unwrap());
        let made = crate::certificate::make().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let mut roots = RootCertStore::empty();
        let root = CertificateDer::from_pem_slice(made.root.as_bytes()).unwrap();
        roots.add(root).unwrap();
        tokio::spawn(async move { serve(receiver, listener, &made.certificate, &made.key).await });
        let config = ClientConfig::builder_with_provider(aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        (at, TlsConnector::from(Arc::new(config)), dir)
    }

    /// Whether the other end closes the connection rather than say more.
    async fn closes(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> bool {
        let read = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut [0; 64])).await;
        !matches!(read.expect("it is closed in time"), Ok(n) if n > 0)
    }

    #[tokio::test]
    async fn a_connection_that_says_nothing_is_closed() {
        let (at, connector, _dir) = serving().await;
        for asks_first in [false, true] {
            let tcp = TcpStream::connect(at).await.unwrap();
            let name = crate::NAME.try_into().unwrap();
            let mut stream = connector.connect(name, tcp).await.unwrap();
            if asks_first {
                let ask = b"GET /health HTTP/1.1\r\nhost: api.frame.io\r\n\r\n";
                stream.write_all(ask).await.unwrap();
                let mut answer = [0; 512];
                let n = stream.read(&mut answer).await.unwrap();
                assert!(answer[..n].starts_with(b"HTTP/1.1 200"));
            }
            assert!(closes(&mut stream).await);
        }
    }

    #[tokio::test]
    async fn one_address_holds_only_so_many_connections() {
        let (at, connector, _dir) = serving().await;
        let mut idle = Vec::new();
        for _ in 0..OPEN_EACH {
            idle.push(TcpStream::connect(at).await.unwrap());
        }
        assert!(closes(&mut TcpStream::connect(at).await.unwrap()).await);
        drop(idle);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let tcp = TcpStream::connect(at).await.unwrap();
        let name = crate::NAME.try_into().unwrap();
        assert!(connector.connect(name, tcp).await.is_ok());
    }

    #[test]
    fn a_connection_let_go_of_makes_room() {
        let open = Arc::new(Open::default());
        let at = |n: u32| IpAddr::from(n.to_be_bytes());
        let all: Vec<Held> = (0..OPEN as u32)
            .map(|n| open.hold(at(n)).unwrap())
            .collect();
        assert!(open.hold(at(9999)).is_none());
        drop(all);
        assert!(open.0.lock().is_empty());
        // One household's IPv6 addresses count as one.
        let six = |n: u128| IpAddr::from(Ipv6Addr::from_bits((0x2001_0db8 << 96) + n));
        let held: Vec<Held> = (0..OPEN_EACH as u128)
            .map(|n| open.hold(six(n)).unwrap())
            .collect();
        assert!(open.hold(six(500)).is_none() && open.hold(six(1 << 64)).is_some());
        drop(held);
    }
}
