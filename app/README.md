# dïther's app

A native client for macOS, Linux, iOS and iPadOS, laid out as the web is: *photos*
is the whole library by the day each was taken, and *albums* is for making, filling,
arranging and sharing them. The trash and a link's terms are on the web.

Files are sent as they are. A raw, its JPEG and their `.xmp` in one folder are one
photo. Settings can have a video converted on the computer first, with ffmpeg, to
the copy the server would make to play: a slow server then has less to do, but it
never has the original, so it is off unless turned on.

A photo's page has the picture as large as the window leaves it, with everything about
it in a column beside it, or under it where the window is too narrow for both. The
column shows what the photo's files say of it, and where it was taken: on a small map,
until *hide maps* is pressed, and by links to larger ones. The server fetches the map,
so its maker hears nothing from the app
([Maps](../README.md#maps)).

`client` is the API and uploads, with no UI. `gui` is the window,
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

## Signing in

The app opens the server's `/authorize` page in the browser and is sent back a code,
so it never sees a password, and whatever the browser signs in with works for the app:
a password manager, or a session it already has. On a desktop the browser comes back to
a port the app opens on `127.0.0.1` for as long as it waits. The [API](../docs/api.md#signing-in)
has the exchange.

## Settings

Read from `config.toml`, then `config.local.toml`, then
`DITHER_APP_<SECTION>__<KEY>` environment variables. The session token is kept in
`config.local.toml`, readable only by its user.

## Editing photos

*Export files…* writes photos to a folder as they arrived, for an editor to open: a
whole album from its menu, those picked with *select*, or one from its own page. Each
photo's raw, JPEG and latest `.xmp` come together, checked against what the server
holds. Export into a folder that Lightroom, Capture One or another editor works from,
and the adjustments in the `.xmp` are there when it opens the raw.

Nothing that an editor has changed in the folder is replaced, unless *overwrite .xmp
files changed in the folder* is on in Settings: an `.xmp` there then always becomes the
library's. Exporting an album again adds what is missing, and brings a later `.xmp`
where the one there is still as it was exported. If another file has a photo's name, the photo's files are all given a
number, so they still belong together; a JPEG on its own that an editor has written to
counts as another file, and comes again with a number.

To bring edits back, drop the folder on its album again, or on *photos*. Each file is hashed first, and
only those the library does not have are sent: a changed `.xmp` or JPEG becomes the
latest version of the photo its raw is of. An `.xmp` dropped by itself goes to the photo
of the raw beside it in the folder, or else to the one with its name. A changed picture
with no raw beside it is a photo of its own, unless it is sent with *new version…* on the
page of the photo it is of. Earlier versions are kept, and listed on that page.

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
published as the rolling `main-build` prerelease or added to the version's release,
which is out before it.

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

- Photos are chosen in Apple's picker, which runs outside the app, so it asks for
  no access to the library. It hands over originals, or the JPEG and H.264 copies
  Photos makes where Settings asks for smaller copies, since there is no ffmpeg.
- "Share → dïther" copies what it is handed into the `group.cc.blit.dither` app
  group and opens the app at it (`dither://shared/<share>`), or says to open it
  where iOS will not. The app makes the share an untitled album and starts
  sending at once, and opens "new post": each picture or video with its upload's
  progress, each removable; a new album with a title and a caption for one thing
  or a description for several, or one of your albums, newest first, with a
  caption for one thing. Post lands on the new album, and on the picture or video
  once it is up when it is the only one; into one of your albums, what was sent
  moves there once it is all up. Discard, after asking, stops the uploads, deletes
  the album and puts what was sent in the trash, except what the library already
  had. A share stays in the app group, marked with its album and
  what it was posted as, until it is posted, so one iOS stopped halfway goes on at
  the next launch, or opens "new post" again if it was not posted; so does one
  that arrived while signed out. An album not posted yet says "finish posting".
- While anything is being sent the app holds a background task, so leaving it does
  not stop an upload at once; iOS ends it after a while, and the rest goes when the
  app is next in front.
- A picture or video's page has "share", which hands its page's address, if it has
  a link, and its file to the share sheet, so an app that posts links gets the
  address and one that posts media the file. The file is the whole picture, or a
  video's MP4, without what the original says of where and with what it was made,
  fetched when asked with its progress and a stop; a fetch that fails, takes over five minutes or is
  stopped hands over the address alone, as "share link" does. While the server
  is still making it the page says so, with its progress, is read again every five
  seconds while it shows, and the file is offered once it is made. A public
  album's page has "share" for its address.
- The server's sign-in page opens in the system's sheet over the app
  (`ASWebAuthenticationSession`), which has Safari's cookies and passwords, and comes
  back at `dither://signed-in`.

A photo in a public album is reached through the album's link. One that no link reaches, as in a private album, has "make a link" on its page, for it alone. Deleting puts photos in the trash, which the web empties or gives back from; deleting an album leaves its photos in the library.

On iOS and desktop, open a public album to see its heart count and toggle *allow hearts*. Visitors send hearts on the shared page.

Open a still picture and choose an effect to preview it, with the same [effects and adjustments](../README.md#picture-effects) as the web. **Save effect** updates the shared pages. Choose original and save to remove a preset. File sharing leaves the effect out.

Administrators can manage [live broadcasts](../docs/live.md) from the albums page on web, desktop and iOS when a relay is configured. OBS sends the stream.
