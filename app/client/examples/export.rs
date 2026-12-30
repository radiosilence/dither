//! Writes an album's files to a folder, as the app does, and says how it
//! went:
//! `DITHER_PASSWORD=… cargo run -p dither-client --example export -- <server> <username> <album's title> <folder>`.
//! An account with two-step sign-in needs `DITHER_CODE` too. For trying the client
//! against a server from a terminal.

use dither_client::config::Exporting;
use dither_client::export::export;
use dither_client::{Client, Stop};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let usage = "export <server> <username> <album's title> <folder>";
    let server = args.next().ok_or(usage)?;
    let username = args.next().ok_or(usage)?;
    let title = args.next().ok_or(usage)?;
    let folder = args.next().ok_or(usage)?;
    let password = std::env::var("DITHER_PASSWORD").map_err(|_| "set DITHER_PASSWORD")?;

    let mut client = Client::new(&server, None)?;
    let code = std::env::var("DITHER_CODE").ok();
    client.sign_in(&username, &password, code.as_deref())?;
    let albums = client.albums(&client.me()?)?;
    let album = albums.albums.iter().find(|a| a.title == title);
    let detail = client.album(&album.ok_or("no album of that title")?.href)?;
    let done = export(
        &client,
        &detail.photos,
        folder.as_ref(),
        Exporting::default(),
        &Stop::new(),
        |at| {
            println!(
                "{} of {}, {} of {} bytes",
                at.done, at.photos, at.bytes, at.size
            );
        },
    );
    println!("{done:?}");
    Ok(())
}
