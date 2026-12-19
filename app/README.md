# dïther's app

A native client for macOS, Linux, iOS and iPadOS. It does what the web UI does,
and converts files before sending them:

- HEIC and AVIF become JPEG, since the server refuses them.
- Videos are converted to the form the server would make, so it does not encode
  them again. This needs ffmpeg on the computer and can be turned off in Settings;
  without it, the server converts them.

`client` is the API, uploads and conversions, with no UI. `gui` is the window,
built with [koan-kit](https://github.com/radiosilence/koan/tree/main/crates/koan-kit)
on GPUI. `ios` holds the Xcode project and the share extension.

## Installing on a Mac

```sh
brew install --cask radiosilence/tap/dither
```

Or take `Dither.dmg` from a [release](https://github.com/radiosilence/dither/releases).
It needs macOS 26 on Apple silicon. However it was installed, the app downloads new
versions and installs them as it quits; Settings turns that off. "Get builds from
main" there follows each change to main ahead of the releases; turned off, it offers
to go back to the latest release.

On Linux, build it from source. On iOS, it is on TestFlight.

## Running from source

From this directory:

```sh
cargo run -p dither-gui
DITHER_APP_DEMO=1 cargo run -p dither-gui           # made-up albums, no server
cargo run -p dither-gui --example shot -- out.png   # draw a page offscreen (DITHER_APP_ROUTE picks it)
DITHER_PASSWORD=… cargo run -p dither-client --example send -- <server> <user> <title> <files…>
```

Linux needs `libxkbcommon-dev`, `libwayland-dev`, `libfontconfig-dev` and the XCB
headers. macOS needs Xcode's Metal toolchain, or only the Command Line Tools with
`--features runtime-shaders`.

## Settings

Read from `config.toml`, then `config.local.toml`, then
`DITHER_APP_<SECTION>__<KEY>` environment variables. The session token is kept in
`config.local.toml`, readable only by its user; the password is not stored.

## What it keeps

The app opens on what it last showed and reads it again behind that: the
account, the albums and each album as last read, and every picture fetched,
under the platform's cache directory, one directory per account on each server.
Pictures take up to 256 MB, the least recently drawn let go first. Signing out,
or a session the server ended, deletes the account's directory. A launch with
the server out of reach shows what was kept and says so; refreshing asks again.

A change made in the app (deleting, moving, renaming, a new album) is drawn once,
when it is done: the app waits for the server to make it and reads back the
albums it touched, then shows the result and moves on, so nothing drawn changes
twice. A rename or a new order shows at once and is checked behind that.

The colours behind a page are those of the picture in front: the one open, or an
album's leading one as it scrolls, its cover at the top. They are drawn on the GPU by
koan-kit's `Wash`, and hold still while another window is in front.

## Building for macOS

`mise run app:bundle` makes `target/bundle/dïther.app` and `Dither.dmg`, signed ad
hoc unless `DITHER_SIGN_IDENTITY` names a Developer ID. CI builds the DMG on every
change to the app, as the `dither-macos` artifact. On main it is also notarised, and
published as the rolling `main-build` prerelease or with the version's release.

The app shares the server's version. A build from main is the next patch's
prerelease, such as `0.20.1-main.412`.

| Secrets | |
|---|---|
| `MACOS_CERTIFICATE_P12`, `MACOS_CERTIFICATE_PASSWORD` | Sign with the Developer ID. |
| `APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` | Notarise. Publishing needs these and the certificate. |
| `RELEASE_TOKEN` | Publish builds from main and write the casks. It needs write access to this repository and `radiosilence/homebrew-tap`. |

## Building for iOS

Needs Xcode and XcodeGen, and runs on iOS or iPadOS 26:

```sh
mise run app:ios-lib iphonesimulator
mise run app:ios-project             # makes ios/Dither.xcodeproj
mise run app:testflight <build>      # archive and upload
```

CI builds for the simulator. On main it
uploads to TestFlight once the three `APPLE_API_*` secrets and the `APPLE_TEAM_ID`
variable are set. `IOS_CERTIFICATE_P12` and `IOS_CERTIFICATE_PASSWORD` are
optional, and save making a certificate on each run.

### How it differs on iOS

- There is no ffmpeg, so the app converts no videos.
- Photos are chosen in Apple's picker, which runs outside the app, so it asks for
  no access to the library. Photos supplies JPEG and H.264 copies, or the originals
  when videos are kept as recorded.
- "Share → dïther" copies what it is handed into the `group.cc.blit.dither` app
  group and opens the app at it (`dither://shared/<share>`), or says to open it
  where iOS will not. The app makes the share an untitled album and starts
  sending at once, and opens "new post": each picture or video with its upload's
  progress, each removable; a new album with a title and a caption for one thing
  or a description for several, or one of your albums, newest first, with a
  caption for one thing. Post lands on the new album, and on the picture or video
  once it is up when it is the only one; into one of your albums, what was sent
  moves there once it is all up. Discard, after asking, stops the uploads and
  deletes the album. A share stays in the app group, marked with its album and
  what it was posted as, until it is posted, so one iOS stopped halfway goes on at
  the next launch, or opens "new post" again if it was not posted; so does one
  that arrived while signed out. An album not posted yet says "finish posting".
- While anything is being sent the app holds a background task, so leaving it does
  not stop an upload at once; iOS ends it after a while, and the rest goes when the
  app is next in front.
- A picture or video's page has "share", which hands its page's address and its
  file (a picture as it was sent, a JPEG or PNG, which apps post as a photo; a video's MP4, fetched when asked, with its progress and
  a stop) to the share sheet, so an app that posts links gets the address and one
  that posts media the file; a fetch that fails, takes over five minutes or is
  stopped hands over the address alone, as "share link" does. While the server
  is still making it the page says so, with its progress, is read again every five
  seconds while it shows, and the file is offered once it is made. A public
  album's page has "share" for its address.
- Saved passwords for dither.win are offered through `webcredentials:dither.win`,
  which the server confirms at `/.well-known/apple-app-site-association`.

On iOS and desktop, open a public album to see its heart count and toggle *allow hearts*. The control appears when the server supports reactions. Visitors send hearts on the shared page.

Open a still picture and choose original, pocket, newsprint, CGA or ST to preview it. **Save effect** updates the shared pages. Choose original and save to remove a preset. File sharing always uses the original. Older servers without an effect editing link omit the controls.

Drag the dot size slider from fine to coarse before saving. New effects start with dots half the previous size. Existing shared pictures keep their saved appearance.

Administrators can manage [live broadcasts](../docs/live.md) from the albums page on web, desktop and iOS when a relay is configured. OBS sends the stream.
