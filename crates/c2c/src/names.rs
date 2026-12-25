//! A name server for one name.
//!
//! It answers for [`NAME`] and refuses every other, so it is no use to anyone but a camera that has been told to ask
//! it, and an answer is never more than sixteen bytes longer than its question.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

use crate::{Host, NAME, Receiver, Step};

const A: u16 = 1;
const REFUSED: u8 = 5;

/// Answer that [`NAME`] is at `at`, until the sockets fail.
pub async fn serve<H: Host>(
    receiver: Arc<Receiver<H>>,
    udp: UdpSocket,
    tcp: TcpListener,
    at: Ipv4Addr,
) -> std::io::Result<()> {
    tokio::try_join!(datagrams(&receiver, udp, at), streams(&receiver, tcp, at)).map(drop)
}

async fn datagrams<H: Host>(
    receiver: &Receiver<H>,
    socket: UdpSocket,
    at: Ipv4Addr,
) -> std::io::Result<()> {
    let mut query = [0; 512];
    loop {
        let (len, from) = match socket.recv_from(&mut query).await {
            Ok(got) => got,
            // The last answer's recipient has gone, which says nothing of the next.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
            Err(e) => return Err(e),
        };
        if let Some(reply) = reply(receiver, from.ip(), &query[..len], at) {
            let _ = socket.send_to(&reply, from).await;
        }
    }
}

async fn streams<H: Host>(
    receiver: &Arc<Receiver<H>>,
    listener: TcpListener,
    at: Ipv4Addr,
) -> std::io::Result<()> {
    let room = Arc::new(tokio::sync::Semaphore::new(64));
    loop {
        let Ok((stream, from)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(permit) = room.clone().try_acquire_owned() else {
            continue;
        };
        let receiver = receiver.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = tokio::time::timeout(Duration::from_secs(5), one(&receiver, stream, from, at))
                .await;
        });
    }
}

async fn one<H: Host>(
    receiver: &Receiver<H>,
    mut stream: TcpStream,
    from: SocketAddr,
    at: Ipv4Addr,
) -> std::io::Result<()> {
    let mut query = vec![0; usize::from(stream.read_u16().await?)];
    stream.read_exact(&mut query).await?;
    if let Some(reply) = reply(receiver, from.ip(), &query, at) {
        stream.write_u16(reply.len() as u16).await?;
        stream.write_all(&reply).await?;
    }
    Ok(())
}

fn reply<H: Host>(
    receiver: &Receiver<H>,
    from: IpAddr,
    query: &[u8],
    at: Ipv4Addr,
) -> Option<Vec<u8>> {
    let (reply, name, answered) = answer(query, at)?;
    receiver.host.saw(from, Step::Asked { name, answered });
    Some(reply)
}

/// The answer to a question, the name it asked for, and whether that is ours. Nothing for what is not a question.
fn answer(query: &[u8], at: Ipv4Addr) -> Option<(Vec<u8>, String, bool)> {
    let header = query.get(..12)?;
    // A question (not an answer), of the ordinary kind, and just one.
    if header[2] & 0xf8 != 0 || header[4..6] != [0, 1] {
        return None;
    }
    let mut labels = Vec::new();
    let mut i = 12;
    loop {
        let len = usize::from(*query.get(i)?);
        i += 1;
        match len {
            0 => break,
            1..64 => labels.push(String::from_utf8_lossy(query.get(i..i + len)?)),
            _ => return None,
        }
        i += len;
    }
    let kind = u16::from_be_bytes(query.get(i..i + 2)?.try_into().ok()?);
    let question = query.get(12..i + 4)?;
    let name = labels.join(".").to_ascii_lowercase();
    let ours = name == NAME;
    // Other kinds of record are answered as there being none, so a camera that also asks for an IPv6 address goes on.
    let records = u8::from(ours && kind == A);

    let mut reply = Vec::with_capacity(12 + question.len() + 16);
    reply.extend(&header[..2]);
    // An answer, with authority, that repeats whether recursion was asked for and says that it is to be had: some
    // resolvers pass over a server that says otherwise.
    reply.push(0x84 | header[2] & 1);
    reply.push(0x80 | if ours { 0 } else { REFUSED });
    reply.extend([0, 1, 0, records, 0, 0, 0, 0]);
    reply.extend(question);
    if records == 1 {
        // The name in the question, an address, for the internet, for a minute, of four bytes.
        reply.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        reply.extend(at.octets());
    }
    Some((reply, name, ours))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 7);

    fn question(name: &str, kind: u16) -> Vec<u8> {
        let mut q = vec![0xab, 0xcd, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            q.push(label.len() as u8);
            q.extend(label.as_bytes());
        }
        q.push(0);
        q.extend(kind.to_be_bytes());
        q.extend([0, 1]);
        q
    }

    #[test]
    fn the_name_is_answered_for_however_it_is_written() {
        for name in ["api.frame.io", "API.Frame.io"] {
            let q = question(name, A);
            let (reply, asked, ours) = answer(&q, AT).unwrap();
            assert_eq!((asked.as_str(), ours), (NAME, true));
            assert_eq!(reply[..2], [0xab, 0xcd]);
            assert_eq!(reply[2..8], [0x85, 0x80, 0, 1, 0, 1]);
            assert_eq!(reply[12..q.len()], q[12..]);
            assert_eq!(reply[reply.len() - 4..], AT.octets());
            assert_eq!(reply.len(), q.len() + 16);
        }
    }

    #[test]
    fn another_kind_of_record_is_answered_as_there_being_none() {
        let (reply, _, ours) = answer(&question(NAME, 28), AT).unwrap();
        assert!(ours);
        assert_eq!(reply[2..8], [0x85, 0x80, 0, 1, 0, 0]);
    }

    #[test]
    fn every_other_name_is_refused() {
        for name in ["frame.io", "app.frame.io", "api.frame.io.example.com"] {
            let (reply, _, ours) = answer(&question(name, A), AT).unwrap();
            assert!(!ours);
            assert_eq!(reply[3] & 0xf, REFUSED);
            assert_eq!(reply[6..8], [0, 0]);
        }
    }

    #[test]
    fn what_is_not_a_question_gets_no_answer() {
        let mut said = question(NAME, A);
        said[2] |= 0x80;
        assert_eq!(answer(&said, AT), None);
        let whole = question(NAME, A);
        for len in 0..whole.len() {
            assert_eq!(answer(&whole[..len], AT), None, "{len} bytes");
        }
        let mut pointer = question(NAME, A);
        pointer[12] = 0xc0;
        assert_eq!(answer(&pointer, AT), None);
    }
}
