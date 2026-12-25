//! The connections cameras make, each told to the host as trusted or refused.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::{ServerConfig, crypto::aws_lc_rs};
use tokio_rustls::server::TlsStream;

use crate::{Error, Host, Receiver, Step};

/// A listener for `axum::serve` of connections that have finished their handshake.
pub struct Tls {
    ready: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    address: SocketAddr,
}

/// Where a request came from.
#[derive(Debug, Clone, Copy)]
pub struct Peer(pub SocketAddr);

impl Connected<IncomingStream<'_, Tls>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Tls>) -> Self {
        Self(*stream.remote_addr())
    }
}

impl Tls {
    /// Accept on `listener` with a certificate and its key, in PEM.
    pub fn new<H: Host>(
        receiver: Arc<Receiver<H>>,
        listener: TcpListener,
        certificate: &str,
        key: &str,
    ) -> Result<Self, Error> {
        let chain = CertificateDer::pem_slice_iter(certificate.as_bytes())
            .collect::<Result<Vec<_>, _>>()?;
        let mut config = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, PrivateKeyDer::from_pem_slice(key.as_bytes())?)?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let address = listener.local_addr()?;
        let (send, ready) = mpsc::channel(16);
        tokio::spawn(accept(receiver, listener, acceptor, send));
        Ok(Self { ready, address })
    }
}

async fn accept<H: Host>(
    receiver: Arc<Receiver<H>>,
    listener: TcpListener,
    acceptor: TlsAcceptor,
    send: mpsc::Sender<(TlsStream<TcpStream>, SocketAddr)>,
) {
    // Handshakes under way at once: anyone can begin one.
    let room = Arc::new(Semaphore::new(64));
    while let Ok(permit) = room.clone().acquire_owned().await {
        let (stream, from) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(e) => {
                    tracing::warn!(error = %e, "accepting a camera's connection failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = send.closed() => return,
        };
        let (receiver, acceptor, send) = (receiver.clone(), acceptor.clone(), send.clone());
        tokio::spawn(async move {
            let handshake =
                tokio::time::timeout(Duration::from_secs(20), acceptor.accept(stream)).await;
            drop(permit);
            let why = match handshake {
                Ok(Ok(stream)) => {
                    receiver.host.saw(from.ip(), Step::Trusted);
                    let _ = send.send((stream, from)).await;
                    return;
                }
                Ok(Err(e)) => e.to_string(),
                Err(_) => "it said nothing for twenty seconds".into(),
            };
            receiver.host.saw(from.ip(), Step::Refused { why });
        });
    }
}

impl Listener for Tls {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(ready) => ready,
            // The task that accepts lasts as long as this does.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.address)
    }
}
