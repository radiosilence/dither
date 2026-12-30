//! Sends files, or those in folders, to a new album through the uploader the app uses, and says
//! where each ended:
//! `DITHER_PASSWORD=… cargo run -p dither-client --example send -- <server> <username> <title> <files…>`.
//! An account with two-step sign-in needs `DITHER_CODE` too. For trying the client
//! against a server from a terminal.

use std::sync::mpsc;
use std::time::Duration;

use dither_client::Client;
use dither_client::config::{Encoding, scratch};
use dither_client::upload::{Uploads, within};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let usage = "send <server> <username> <title> <files…>";
    let server = args.next().ok_or(usage)?;
    let username = args.next().ok_or(usage)?;
    let title = args.next().ok_or(usage)?;
    let files: Vec<_> = args.map(Into::into).collect();
    let password = std::env::var("DITHER_PASSWORD").map_err(|_| "set DITHER_PASSWORD")?;

    let mut client = Client::new(&server, None)?;
    let code = std::env::var("DITHER_CODE").ok();
    client.sign_in(&username, &password, code.as_deref())?;
    let me = client.me()?;
    let made = client.create_album(&me, &title)?;
    let (tx, rx) = mpsc::channel();
    let uploads = Uploads::new(
        client.clone(),
        me,
        Encoding::default(),
        scratch(),
        move || {
            let _ = tx.send(());
        },
    );
    uploads.add(Some(&made.id), within(files));
    while rx.recv_timeout(Duration::from_secs(600)).is_ok() {
        let items = uploads.items();
        if items.iter().all(|i| i.phase.ended()) {
            for item in items {
                println!(
                    "{}: {:?} {}",
                    item.name,
                    item.phase,
                    item.note.unwrap_or_default()
                );
            }
            break;
        }
    }
    // The server's own copies, once its worker has made them.
    for _ in 0..120 {
        let detail = client.album(&made.href)?;
        if detail
            .photos
            .iter()
            .all(|i| i.status != dither_client::api::Status::Processing)
        {
            for photo in detail.photos {
                println!(
                    "kept {} {} {}x{} {} bytes {:?}",
                    photo.name, photo.kind, photo.width, photo.height, photo.bytes, photo.status
                );
            }
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let _ = client.sign_out();
    Ok(())
}
