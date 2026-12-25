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
use tokio::io::AsyncReadExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_rustls::LazyConfigAcceptor;
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::{self, ServerConfig, crypto::aws_lc_rs, server::Acceptor};

use crate::{Error, Host, NAME, QUIET, Receiver, Step};

/// How long a handshake may take.
const HANDSHAKE: Duration = Duration::from_secs(15);

/// Connections open at once, in all and from one address. Anyone can open one, and a camera uses a few.
const OPEN: usize = if cfg!(test) { 40 } else { 512 };
const OPEN_EACH: usize = 32;

/// How a header of the PROXY protocol's second version begins.
const PROXIED: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";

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
        if open.get(&by).is_some_and(|n| *n >= OPEN_EACH) {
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

/// What a handshake that failed after the certificate was shown says of whoever it was with.
fn ended(e: &std::io::Error, named: bool) -> Step {
    let why = e.to_string();
    let inner = e.get_ref().and_then(|e| e.downcast_ref());
    match inner {
        // It objected, or hung up.
        None | Some(rustls::Error::AlertReceived(_)) => Step::Refused { why, named },
        Some(_) => Step::Unknown {
            what: "a handshake".into(),
            body: why,
        },
    }
}

/// Where a proxy says that a connection is from, in the PROXY protocol's second version, which it sends before
/// anything else. `None` for one of its own, such as a health check.
async fn announced(stream: &mut TcpStream) -> std::io::Result<Option<SocketAddr>> {
    let wrong = |why| std::io::Error::new(std::io::ErrorKind::InvalidData, why);
    let mut head = [0; 16];
    stream.read_exact(&mut head).await?;
    if head[..12] != PROXIED || head[12] >> 4 != 2 {
        return Err(wrong("it is not from the proxy"));
    }
    let mut rest = vec![0; usize::from(u16::from_be_bytes([head[14], head[15]]))];
    stream.read_exact(&mut rest).await?;
    if head[12] & 0xf != 1 {
        return Ok(None);
    }
    let short = || wrong("its address is cut short");
    let port = |at: usize| Some(u16::from_be_bytes(*rest[at..].first_chunk()?));
    // The client's address, the proxy's, and then a port of each.
    match head[13] >> 4 {
        1 if rest.len() >= 12 => {
            let ip = rest.first_chunk::<4>().ok_or_else(short)?;
            Ok(Some((*ip, port(8).ok_or_else(short)?).into()))
        }
        2 if rest.len() >= 36 => {
            let ip = rest.first_chunk::<16>().ok_or_else(short)?;
            Ok(Some((*ip, port(32).ok_or_else(short)?).into()))
        }
        1 | 2 => Err(short()),
        _ => Ok(None),
    }
}

/// Serve cameras on `listener`, with a certificate and its key in PEM, for as long as this is polled. If it is
/// `proxied`, each connection begins by saying where it is from, and one that does not is closed.
pub async fn serve<H: Host>(
    receiver: Arc<Receiver<H>>,
    listener: TcpListener,
    proxied: bool,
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
    let config = Arc::new(config);
    let app = crate::router(receiver.clone());
    let mut http = http1::Builder::new();
    // Waiting for a request to begin counts, so a connection nobody uses is closed.
    http.timer(TokioTimer::new()).header_read_timeout(QUIET);
    let (all, open) = (Arc::new(Semaphore::new(OPEN)), Arc::new(Open::default()));
    loop {
        let (mut stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                tracing::warn!(error = %e, "accepting a camera's connection failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Counted before it has said anything.
        let Ok(slot) = all.clone().try_acquire_owned() else {
            tracing::debug!(%peer, "too many connections are open");
            continue;
        };
        let (receiver, config, http) = (receiver.clone(), config.clone(), http.clone());
        let (app, open) = (app.clone(), open.clone());
        tokio::spawn(async move {
            let _slot = slot;
            let from = if proxied {
                match tokio::time::timeout(HANDSHAKE, announced(&mut stream)).await {
                    Ok(Ok(Some(from))) => from,
                    Ok(Ok(None)) | Err(_) => return,
                    Ok(Err(e)) => {
                        tracing::warn!(%peer, error = %e, "a connection does not say where it is from");
                        return;
                    }
                }
            } else {
                peer
            };
            let Some(_held) = open.hold(from.ip()) else {
                tracing::debug!(%from, "too many connections are open from there");
                return;
            };
            let hello = LazyConfigAcceptor::new(Acceptor::default(), stream);
            // Whatever does not begin as TLS does is no camera.
            let Ok(Ok(hello)) = tokio::time::timeout(HANDSHAKE, hello).await else {
                tracing::debug!(%from, "a connection that is not TLS");
                return;
            };
            let name = hello.client_hello().server_name().map(str::to_lowercase);
            let named = name.as_deref() == Some(NAME);
            let handshake = tokio::time::timeout(HANDSHAKE, hello.into_stream(config)).await;
            let failed = match handshake {
                Ok(Ok(stream)) => {
                    receiver.host.saw(from.ip(), Step::Trusted { named });
                    let app = app.layer(Extension(ConnectInfo(Peer(from))));
                    let app = TowerToHyperService::new(app);
                    let served = http.serve_connection(TokioIo::new(stream), app);
                    if let Err(e) = served.with_upgrades().await {
                        tracing::debug!(%from, error = %e, "a camera's connection broke off");
                    }
                    return;
                }
                Ok(Err(e)) => ended(&e, named),
                Err(_) => Step::Refused {
                    why: format!("it said nothing for {} seconds", HANDSHAKE.as_secs()),
                    named,
                },
            };
            receiver.host.saw(from.ip(), failed);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tokio::io::AsyncWriteExt as _;
    use tokio::net::TcpStream;
    use tokio_rustls::TlsConnector;
    use tokio_rustls::rustls::{ClientConfig, RootCertStore};

    use super::*;
    use crate::{Digest, File, Paired, Wanted};

    struct Nobody;

    /// Where its connections were from.
    struct Seen(tokio::sync::mpsc::UnboundedSender<IpAddr>);

    impl Host for Seen {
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
        fn saw(&self, from: IpAddr, _: Step) {
            let _ = self.0.send(from);
        }
    }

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
        serving_as(Nobody, false).await
    }

    async fn serving_as(
        host: impl Host,
        proxied: bool,
    ) -> (SocketAddr, TlsConnector, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let receiver = Arc::new(Receiver::new(host, dir.path().into()).unwrap());
        let made = crate::certificate::make().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let mut roots = RootCertStore::empty();
        let root = CertificateDer::from_pem_slice(made.root.as_bytes()).unwrap();
        roots.add(root).unwrap();
        tokio::spawn(async move {
            serve(receiver, listener, proxied, &made.certificate, &made.key).await
        });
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

    /// A header of the PROXY protocol, saying that the connection is from `from`.
    fn header(from: SocketAddr) -> Vec<u8> {
        let (family, ip) = match from.ip() {
            IpAddr::V4(ip) => (0x11, ip.octets().to_vec()),
            IpAddr::V6(ip) => (0x21, ip.octets().to_vec()),
        };
        // The proxy's own address, and something it adds that is not known here.
        let to = vec![7; ip.len()];
        let ports = [from.port().to_be_bytes(), [1, 187]].concat();
        let rest = [&ip[..], &to, &ports, &[4, 0, 1, 0]].concat();
        let len = (rest.len() as u16).to_be_bytes();
        [&PROXIED[..], &[0x21, family], &len, &rest].concat()
    }

    #[tokio::test]
    async fn a_proxy_says_where_a_connection_is_from() {
        let (saw, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let (at, connector, _dir) = serving_as(Seen(saw), true).await;
        for from in ["192.0.2.7:4000", "[2001:db8::7]:4000"] {
            let from: SocketAddr = from.parse().unwrap();
            let mut tcp = TcpStream::connect(at).await.unwrap();
            tcp.write_all(&header(from)).await.unwrap();
            let name = crate::NAME.try_into().unwrap();
            connector.connect(name, tcp).await.unwrap();
            assert_eq!(seen.recv().await, Some(from.ip()));
        }
        // One that says nothing of itself, one that is cut short, and one of the proxy's own.
        let mut short = header("192.0.2.7:4000".parse().unwrap());
        short[15] = 3;
        let own = [&PROXIED[..], &[0x20, 0, 0, 0]].concat();
        for begins in [&[0x16; 32][..], &short, &own] {
            let mut tcp = TcpStream::connect(at).await.unwrap();
            tcp.write_all(begins).await.unwrap();
            assert!(closes(&mut tcp).await);
        }
        assert!(seen.try_recv().is_err());
    }

    #[tokio::test]
    async fn connections_that_say_nothing_are_counted() {
        let (at, _connector, _dir) = serving_as(Nobody, true).await;
        let mut silent = Vec::new();
        for _ in 0..OPEN {
            silent.push(TcpStream::connect(at).await.unwrap());
        }
        let mut more = TcpStream::connect(at).await.unwrap();
        assert!(closes(&mut more).await);
        silent.clear();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut after = TcpStream::connect(at).await.unwrap();
        let closed = closes(&mut after);
        let closed = tokio::time::timeout(Duration::from_millis(300), closed).await;
        assert!(closed.is_err(), "it is let stay");
    }

    #[test]
    fn a_connection_let_go_of_makes_room() {
        let open = Arc::new(Open::default());
        let at = IpAddr::from([192, 0, 2, 7]);
        let all: Vec<Held> = (0..OPEN_EACH).map(|_| open.hold(at).unwrap()).collect();
        assert!(open.hold(at).is_none());
        assert!(open.hold([192, 0, 2, 8].into()).is_some());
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
