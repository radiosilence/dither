# dither's app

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
brew install --cask radiosilence/tap/dither        # releases
brew install --cask radiosilence/tap/dither@main   # each change to main
```

Or take `Dither.dmg` from a [release](https://github.com/radiosilence/dither/releases).
It needs macOS 26 on Apple silicon. However it was installed, the app downloads new
versions and installs them as it quits; Settings turns that off, or switches between
releases and builds from main.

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

## Building for macOS

`mise run app:bundle` makes `target/bundle/dither.app` and `Dither.dmg`, signed ad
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

CI builds for the simulator and keeps screenshots as `dither-ios-shots`. On main it
uploads to TestFlight once the three `APPLE_API_*` secrets and the `APPLE_TEAM_ID`
variable are set. `IOS_CERTIFICATE_P12` and `IOS_CERTIFICATE_PASSWORD` are
optional, and save making a certificate on each run.

### How it differs on iOS

- There is no ffmpeg, so the app converts no videos.
- Photos are chosen in Apple's picker, which runs outside the app, so it asks for
  no access to the library. Photos supplies JPEG and H.264 copies, or the originals
  when videos are kept as recorded.
- An extension can neither sign in nor open its app, so "Share → dither" only
  copies files into the `group.cc.blit.dither` app group. The app makes an album of
  each share when it is next in front, and finishes an interrupted one into the
  same album.
- Saved passwords for dither.win are offered through `webcredentials:dither.win`,
  which the server confirms at `/.well-known/apple-app-site-association`.
