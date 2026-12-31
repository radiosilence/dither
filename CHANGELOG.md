# Changelog

## 0.35.1

### Internal

- **Cargo dependencies updated.** `askamastar`, `koan-auth`, `koan-kit`, `koan-kit-web`, `mimalloc`, `thiserror`. With `koan-kit-web` 0.34 a button pressed with the keyboard keeps the focus while its request runs, where the focus went to the top of the page.

## 0.35.0

### Added

- **Two-step sign-in and passkeys.** Account sets up an authenticator app, passkeys and security keys, and recovery codes for when they are lost. A passkey also signs in without the password. Changing any of them asks for the password first. An admin can turn it off for an account on Accounts, and `POST /api/session` takes a `code`.

### Security

- **A password reset ends a sign-in under way.** One whose old password was still being checked as the account was reset was given a session afterwards.
- **zbus 6.10.0.** Fixes RUSTSEC-2026-0740 where the Linux app uses zbus 6, as 5.19.2 does where it uses zbus 5.
- **zvariant 5.15.2.** Fixes RUSTSEC-2026-0741.
- **zbus 5.19.2.** Fixes RUSTSEC-2026-0740.

### Changed

- **The app signs in through the browser.** It opens the server's sign-in page, where password managers work, and never sees the password. On iOS its own form had the username filled in as the password. The app needs a server of this version or later to sign in; one already signed in stays so. The server no longer publishes `/.well-known/apple-app-site-association`.
- **Invites are logged.** Making an invite link on Accounts writes a line with whose it is and who made it, as the other actions there do.

### Internal

- **An issue is open while `main` is failing.** `main-red.yml` opens it when CI/CD fails there and closes it when it passes.
- **Cargo dependencies updated.** `libc`, `smallvec`.
- **Cargo dependencies updated.** `askamastar`, `dirs`, `koan-auth`, `oxc`, `quick_cache`, `rusqlite`, `rustix`, `tokio-tungstenite`, `toml_edit`. `koan-auth` 0.88 adds its two-step sign-in tables on first start, after which an earlier release refuses the database.

## 0.34.4

### Security

- **zbus 6.9.0 on Linux.** Another program of the same user could cut the app off from the desktop's D-Bus with one malformed message (RUSTSEC-2026-0724). The accessibility layer still uses zbus 5, which has no fixed release, and is acknowledged in `.cargo/audit.toml`.

## 0.34.3

### Internal

- **askamastar 0.11.0, koan-kit-web 0.33.0.** From 0.10.0, 0.32.1.

## 0.34.2

### Internal

- **askamastar 0.10.0, koan-kit-web 0.32.1.** From 0.9.0, 0.31.0.

## 0.34.1

### Fixed

- **Scrolling in the Mac app no longer freezes.** Pulling a page past its end could stop the window for up to a second at a time, because the two threads that draw it waited on each other. Short and empty pages also stay where they are when scrolled, a page no longer jumps as a pull settles or is let go, and two fingers rested on the trackpad and lifted again no longer hold a page partway.

## 0.34.0

### Changed

- **The app is laid out as the web is.** *photos* and *albums* are in the toolbar, and *photos* is the whole library by the day each was taken, to add to, export from, sort into albums or delete from. A photo's page has the picture filling the window with everything about it in a column beside it, under it on a phone or in a narrow window. An album has its description and link at the top, then its photos as bare tiles, and *remove* takes a photo out of an album while leaving it in the library.

## 0.33.0

### Changed

- **Maps are shown from the start, and the picture effects are folded away.** The page of a photo that says where it was taken has its map without *show maps* being pressed first, in every library, so OpenStreetMap learns roughly where the photos opened were taken, though not by whom; *hide maps* stops that for the whole library. The effects are under *picture effect*, on the web and in the app, and their previews are drawn only once it is opened.

## 0.32.1

### Changed

- **The steps for setting a camera up go by a Fujifilm's menus.** The cameras page names each menu as the X-H2 does, says where the clock and airplane mode are, how to join the Wi-Fi network and how to send single shots, and has the right place for the certificate, `UPLOAD SETTING › ROOT CERTIFICATE`.

## 0.32.0

### Added

- **What a photo's files say, where it was taken, and new versions of it.** A photo's page, on the web and in the app, shows its camera, lens and settings, what an editor wrote in its sidecar, and every file it has. The place comes with links to larger maps and, once someone in the library turns maps on, a small one from OpenStreetMap, which the server fetches. *new version…* takes an edited `.xmp` or picture for a photo, an `.xmp` uploaded by itself finds its photo by name, and an exported folder dropped back on the app sends only the files that changed.

## 0.31.0

### Added

- **Cameras can send photos to the library by themselves.** A camera with Frame.io Camera to Cloud, such as Fujifilm's X-H2, uploads to dïther over Wi-Fi as it takes them. The *cameras* page has the certificate for its memory card, the network settings to enter and a field for its pairing code. A raw and its JPEG arrive as one photo. Set `CAMERA_IP` to turn it on (`cameras` in the Pulumi package).

### Changed

- **A list that changes order moves on the page.** Its rows are no longer sent again, so each keeps its focus, what is typed in it and what is open.

## 0.30.1

### Internal

- **Frame.io's Camera to Cloud, received.** `crates/c2c` stands in for it, for cameras that upload by themselves. Nothing uses it yet.
- **A release no longer waits for the Mac app.** The server's image and package are published as soon as its own checks pass, and the app is added to the release once Apple has notarised it.

## 0.30.0

### Added

- **Photos belong to a library.** They are uploaded to it with or without an album, shown by date on their own page, and can be in several albums while being stored once. The files of one photo (a raw, the JPEG taken with it and the `.xmp` beside them) stay together.
- **Several links to an album, and links to single photos.** Each can be ended by itself, and can include the photos' metadata or offer the original files. Neither is on unless asked for.
- **Raws and HEIC.** A raw is shown by the picture its camera put in it. The viewer says when, where and with what each photo was taken, and downloads every file as it was uploaded.
- **A trash.** Deleted photos can be put back for 30 days, and deleting an album leaves its photos in the library.
- **Export photos for an editor.** The app writes an album, or the photos you pick, to a folder as they arrived: each raw with its JPEG and its latest `.xmp`. Exporting again adds what is missing and leaves an `.xmp` that has been changed there, or overwrites it if Settings says so.

### Changed

- **A new database and API.** Upgrading deletes every album and picture on the server and keeps the accounts. The app and the server need updating together. The change feed says what changed since any earlier point, so a client need not read everything again.
- **Uploads are kept as they came.** Metadata is no longer taken out of what is stored, only out of the copies that links serve. The app sends originals too, and converts videos first only when set to.

## 0.29.1

### Changed

- **The app's bar is clear at the top of a page.** Its blur comes in as the page scrolls, where it was always at full strength and drew what was just below the bar into it.

### Internal

- **The README begins with the logo.** It is the application's own icon, so the repository can be told by it on GitHub.
- **`mise run dev` shows each change in the open page.** It runs the web process under `sdo dev`, with its images in a directory for the run, which a debug build takes as `STORAGE=file:///path`, so that they outlast a restart.
- **Templates are formatted with askama-analyzer 0.9.0, and CI requires it.** The check was advisory until they were.
- **Tests no longer depend on where a template's lines break.** Formatting split two tags the tests matched whole, and a check that a tile is absent could not fail.
- **The app passes Rust 1.101's lints.**
- **The web app's files are named for their addresses.** What answers at a typed address is in the file of `src/web/routes/` named for it, the folder says who may ask, and `sdo` writes the router from them.

## 0.29.0

### Changed

- **Albums has all of them again.** Of more than 60, the others came only as the end of the list came near, so the browser's own search could not find them and there was no going straight to the oldest. The first 60 are there at once, as before, and the others follow by themselves, a piece at a time, so that a phone still hears a tap meanwhile. An album's images keep coming as they are scrolled. Takes askamastar 0.5.0 and koan-kit-web 0.31.0.

## 0.28.2

### Fixed

- **Going back shows the page at once.** Going back from an album showed the album until the server had answered, and then the list with its covers still to be drawn. The list is there straight away now, where it was left and with its covers, and what has changed on it follows.
- **Only a real wait is shown.** Every pressed link had the ensō over it at once, also where its page came straight away, which drew a quick page twice and made it look slower. The links in the top bar, and the way back to the albums, have it now where a page takes longer than a quarter of a second, and so does an image that is opened. Everything else shows just the press. Takes askamastar 0.3.5 and koan-kit-web 0.30.0.

## 0.28.1

### Fixed

- **Albums and an album's page answer at once on a phone, however long the list.** Both drew everything there was, and a phone heard no tap for a second or more while it laid out thousands. They open on the first 60 albums or 120 images and grow as they are scrolled, and going back is to the same place.
- **A pressed link shows that its page is on its way.** It fades under the finger, and the ensō turns over it until the page has come, on an album's cover as on a tab. So does *new album*, and an album's image opens on the ensō where the screen was blank until it came. On a slow connection nothing showed that a press had been taken. An album without a cover now has the ensō standing in its place, where it had an empty square, as the tiles of an album have it. Takes askamastar 0.3.2 and koan-kit-web 0.29.0.
- **A press that nothing answers says so, and is sent once.** Where the connection failed as an account was made or a password changed, the form stopped turning and the page said nothing. Any other button was sent again and again, and a change could be made twice. The first failure is said at once now, inside the question if that is where it was pressed. Takes askamastar 0.3.3 and koan-kit-web 0.29.1.

### Internal

- **askamastar 0.3.1.** It keeps what somebody is typing in a form as another window's change of the same thing arrives. An album's title and description and an image's caption are saved as they are typed, and an open page never wrote over them, so nothing looks different.
- **Git hooks shared from repo-tools.** `hk.pkl` replaces `lefthook.yml` and amends the hooks every Rust repository uses, so a fix to them reaches this one without a pull request. Commits now set unstaged changes aside while formatting, and check staged workflows and scripts with actionlint and shellcheck. Run `mise run setup:hooks` to install them.

## 0.28.0

### Changed

- **A changed account ends its open pages at once.** A new role or password, or the account's deletion, reaches a page that is open as it happens.
- **An open page reads only what changed.** A video that is being made moves its bar without the database being read, and a change to one album or image no longer has every open page of its owner's read and drawn again.

### Fixed

- **An upload no worker comes for fails, and says so.** It stayed in "processing" for good when no worker was running. After ten minutes with none there to make it, its album now says so, and that it can be uploaded again later.
- **The first image of an empty album keeps the size of a tile.** It took the shape of the words it replaced, across the whole grid, until the page was loaded again.

## 0.27.0

### Changed

- **Only what changed is sent to an open page.** An image that lands, or a video that is ready, is sent as its own tile; the whole grid used to be sent again each time.

### Internal

- **The web app is built on askamastar.** Every page and action has a typed address, and one drawing of a page answers a load, a link followed in place and a live update. The stream modules are gone.

## 0.26.0

### Added

- **Nineteen more picture effects.** Virtual Boy, NES, Mega Drive, SNES, PlayStation, Apple II, Spectrum, C64, CPC, EGA, Hercules, Macintosh, Workbench, Amiga, Amiga HAM, teletext, web 216, comic and risograph, each held to the colours its hardware or process had, and each previewed on the picture itself. Dither pattern, strength, brightness, contrast, colour and a TV or LCD screen can be adjusted and are saved with the effect.

### Fixed

- **Picture effects no longer band or shimmer.** Each is drawn for the exact pixels it covers, on the web and in the app. Newsprint is redrawn as round, smooth-edged dots at 45°, so pictures already shared with it look different.
- **Effect previews line up in the app.** Each is as wide as its button, however long the effect's name.

### Internal

- **Dependencies are updated.** Every crate moves to its newest compatible release that is at least three days old.
- **Pull requests skip the security audit.** Pull requests run formatting, lint and tests; the security audit runs on `main`.

## 0.25.0

### Added

- **Picture effects on desktop and iOS.** Preview and save the web presets. All three viewers offer a dot size slider with a finer default. Existing shared pictures retain their grid. Administrators can manage OBS broadcasts in the app on servers with a relay.

## 0.24.0

### Added

- **Picture effects and album hearts.** Owners can preview and save a reversible palette for each still picture and enable anonymous hearts on shared albums from the web, desktop or iOS app.
- **Live broadcasts.** Administrators can use an optional MediaMTX relay to stream from OBS to an unlisted browser player.

### Internal

- **CI takes no iOS screenshots.** Nothing read them, and a simulator that hung could hold a release until the job timed out.

## 0.23.1

### Fixed

- **Video uploads.** The browser restores the saved conversion preference even when the album page loads before the upload script.

## 0.23.0

### Changed

- **The name is written dïther.** Pages, the apps and their menus use the new spelling. Addresses, commands, the Homebrew cask and downloads are still plain `dither`, so nothing needs changing.

### Internal

- **The iOS simulator build keeps no cache.** Saving it hung until the job timed out, which held back a release.

## 0.22.0

### Added

- **A picture's colours are behind its pages.** Albums, pictures and videos stand on a slowly drifting blur of themselves, on the web, shared links included, and in the app. As an album scrolls, the colours follow the picture in view. They stand still with reduced motion, and are gone with reduced transparency.

### Changed

- **The app's toolbar is frosted.** Pages scroll under it and blur as they pass, where they used to stop at a line.
- **The app's main buttons are filled and no longer oversized.** Upload, post, share and sign in were outlines taller than the buttons beside them; they are now filled with the accent, as on the web, and the same height as their neighbours.
- **One app for releases and builds from main.** "Get builds from main" in the app's settings switches between them, and turned off it offers to go back to the latest release. This replaces the `dither@main` cask.
- **The web pages take kōan's newer look.** Fields stand on a shaded ground with no outline, the top bar frosts what scrolls under it, page titles are smaller, and everything is drawn with more contrast where the system asks for it. A thumbnail still loading, or one that failed to, shows the ensō, and the player's scrubber and volume are the kit's sliders.

### Fixed

- **The app draws a change once, when it is done.** Deleting, moving, a new album and other changes wait for the server and read back what they touched before the page moves on, so a deleted album no longer shows in the list for a moment.

## 0.21.0

### Added

- **Share → dither opens a compose screen in the app, sending while you write.** On iOS a share opens dither at once, makes it an album and starts uploading, while you title and caption it, take things out, or choose one of your albums; post lands on the album, or on the picture or video once it is up, which says while the server is still making it. A picture or video's page shares its link and its file to other apps (a video's MP4 fetched when asked), an album's page its link, and uploads keep going for a while when you leave the app.
- **The Mac app is released and updates itself.** Each release carries `Dither.dmg`, also installed with `brew install --cask radiosilence/tap/dither`, and `dither@main` follows builds from main. New versions are installed as the app quits, which Settings can turn off. The app now shares the server's version.

### Security

- **TIFF limits.** A crafted TIFF can no longer take far more memory than was set aside for it, and TIFFs with 32-bit integer channels or reversed bit order are refused rather than stored as the wrong picture.
- **TIFF directories.** A crafted BigTIFF can no longer get past the limits on a TIFF's tags, a small TIFF that unpacks to far more than its picture is refused, and TIFFs in up to 524,288 strips or tiles are accepted.

### Changed

- **The accent is kōan's mint again.** Controls, links, the video player and the icons (the favicon, the home-screen icon and the apps' icons) use the web kit's mint instead of magenta, in both colour schemes.
- **Sheets stretch at their ends.** In the app, a sheet taller than the screen pulled past its first or last line stretches and springs back, as the pages do.
- **The app opens on what it last showed.** Albums, each album and the account are kept between launches and pictures are kept on disk once fetched, so a launch draws the library at once, with no sign-in page in between, and reads it again behind it; albums the list says moved are read ahead, so opening one draws it at once, and one not read yet is drawn from the list with a waiting tile per picture. Pictures fade in where they arrive rather than popping in, a picture's page shows its thumbnail while the large copy comes, and every wait left is kōan's ensō. Signing out deletes what was kept.

### Fixed

- **A page going back takes its text with it.** In the app on a phone, the text of a page being left stayed where it was, over the page under it, while its pictures and icons slid away.

### Internal

- **TestFlight from main only, and the whole Xcode log kept when a build fails.** The app's pull request uploaded too while it was open; a failed simulator build, archive or export now keeps xcodebuild's full log as an artifact.
- **A shorter README.** It covers running and using dither; the internals are in `ARCHITECTURE.md`, the API in `docs/api.md` and the app in `app/README.md`.
- **Pull requests run the checks on Linux and build nothing.** The Mac and iOS apps, the static binaries and the image are built on main alone, so a pull request no longer holds a macOS runner that main's builds wait for.

## 0.20.0

### Added

- **Saved passwords at the app's sign-in.** dither answers `/.well-known/apple-app-site-association` naming the iOS app, which claims `webcredentials:dither.win`, so iOS's AutoFill and a password manager offer dither.win's login there.
- **Pages give at their ends, and pull to refresh.** A page pulled past its top or bottom stretches and springs back as iOS's do (koan-kit's `Elastic`), and the albums or an album pulled down from the top are read again, held open with a spinner while they are.

### Changed

- **The app signs in to dither.win unless asked otherwise.** The server's address is behind "another server", and a long file name no longer widens its tile and pushes the grid off a phone.

### Fixed

- **The album's menu sits with its other verbs.** On a phone it no longer sits alone under the description.
- **Signing in to a server without the app API says so.** The app said "it isn't there any more" when the server was not dither, or a dither older than 0.19; it now says that.
- **An upload is done once its copy is gone.** The copy made of a photo for sending is deleted before the upload says it is done, so nothing is left behind to find in between.
- **A picture's caption is several lines of Markdown.** Return makes a new line and leaving the field saves it; each share link sits under its name.
- **Swipe back on a phone.** A page follows the finger from the screen's left edge and goes back when let go far or fast enough, as iOS does, through koan-kit's page stack; back slides the page away rather than swapping it.
- **A video shares as its poster.** Its Markdown and BBCode are its poster linked to its page, where it plays, rather than an image tag pointing at a video, which nothing shows.

### Internal

- **The app's Apple builds run on `xcode-27`.** The larger macOS runner kōan uses, since GitHub's standard `macos-26` runners kept leaving them unstarted.
- **The Mac DMG is retried.** `hdiutil` fails now and then on a busy runner, so the bundle task tries three times and says why each failed.

## 0.19.0

### Added

- **A JSON API for apps.** Signing in for a token (`POST /api/session`, sent as `Authorization: Bearer`), the account and the server's limits (`/api/me`), albums and images to read and change, and `/api/changes`, a stream saying when to read again and how far the server's videos have got; every write still takes the owner in the same statement.
- **dither's app.** A window for the albums on macOS and Linux (`app/`), drawn with kōan's koan-kit: albums, uploads by picking or dropping files, share links, captions, privacy, reordering by dragging, moving and deleting. It converts a video here into what the server's worker would make of it, so the worker only checks and remuxes it, and HEIC and AVIF into JPEG, which the server refuses. On a Mac it comes as `dither.dmg`, built by CI.
- **The app runs on iPhone and iPad.** The same window, built as a library an Xcode project links, with CI building it for the simulator on every change and sending it to TestFlight from main.
- **TIFF uploads.** A TIFF is stored as a PNG of the same pixels, which every browser draws; its owner can also download the TIFF as it came, which nobody else can reach. One of several pages keeps its first, and camera raw files are refused.
- **Told when a video couldn't be kept as recorded.** A video sent to be kept as recorded that is converted after all, because MP4 cannot hold its codec or its frames don't all decode, now says so beside it in the album's viewer and in the app; the app's JSON carries it as `converted_from_recorded`.
- **The iOS app uploads from Photos.** Upload opens Apple's Photos picker, which asks for no access to the library and hands over a HEIC photo as a JPEG and a video as H.264; with videos kept as recorded it sends the originals, and a HEIC is made a JPEG with ImageIO. A row shows while Photos hands them over, what it couldn't is said, and the copies are deleted once sent. "from files" beside upload opens the Files app. The setting for converting videos on the device is no longer shown on a phone, which runs no ffmpeg.
- **Share → dither on iOS.** Pictures and videos shared from Photos or another app become an album the next time the app is open and signed in.
- **The app stays signed in.** It renews its session when it opens in the session's last week, so an app opened at least weekly never asks for the password again; a new password still signs it out.

### Security

- **A video kept without converting is kept only once every frame decodes.** A remux copies the upload's coded pictures untouched, which a probe of its headers cannot vouch for, so the worker now decodes the whole of what it kept and converts the video instead at the first error.

### Changed

- **The accounts are the kit's rows,** a list spaced and wrapped as kōan's other lists are, in place of a grid of the page's own.
- **Choosing images is the kit's selection.** Each tile holds a box, ticked by choosing, a held tile or a modified click, and the bar of actions is the kit's, at the foot of the window on every screen rather than under the top bar on a wide one; the cover shows only while one image is ticked.
- **A video's start button is the kit's button over a picture,** as the viewer's arrows are: 48px on a veil of the ground, without the border it had, and with a smaller glyph.
- **A worker sizes itself to its cores.** `PICTURE_WORKERS` and `VIDEO_THREADS` default to one per core the process may use, a container's CPU limit included, rather than to 4 and 2; set either to override it.
- **The app's video conversion switch says what it does, and HEIC and AVIF always convert.** *Convert videos on this computer before sending* (`[encoding] convert_videos`, on by default) says that, off, videos go as they are and the server converts them. The switch for HEIC and AVIF is gone, since the server refuses both; a `convert_heif` an earlier version wrote to `config.toml` is read and ignored.
- **Sizes are written to one decimal place everywhere,** in the kit's words counted in 1000s: "250.0 MB" where it said "250 MB", so the album, the viewer and the upload tray agree.
- **The upload tray's progress is the kit's transfer:** its meter glides between readings, and holds rather than steps back when one lands behind it, and its line says what is done, the rate and the time left in one place, the totals in the same units as the album's.
- **The app says "albums" and "caption" once.** The albums grid is headed by its order, and an image's caption is one labelled row.
- **The app's server field opens the address keyboard.** On iOS, signing in offers `.com` and `/` instead of spaces and capitals.

### Fixed

- **The top bar's wordmark sits flush again.** The badges on an album's tiles were styled as `.mark`, the class the kit gives the wordmark and the version beneath it, so since 0.18.7 the wordmark took the badges' translucent ground, padding and tight leading. The badges are `.tile-mark` now.
- **The app stays signed in while it runs.** It renews its session twice a day, not only as it opens, so one left running for a month is not signed out.
- **The app's Settings shows every toggle's box on a narrow window.** Each toggle is a row of its own, its words its only label.

### Internal

- **koan-kit-web 0.13.0.** It adds `Card`, which dither does not use yet; nothing dither draws changes.
- **Setting a cover names one image.** The cover route refuses a request naming none, which reset the cover to the first image although no page asked for that.
- **koan-kit-web 0.14.1.** The album's title, description and an image's caption are the kit's fields edited in place, the viewer's arrows and a video's start its buttons over a picture, and the copy fields that share a row or a narrow column grow with it, so `styles/app.css` no longer restyles them; the selection's form is off for autocomplete and refuses Enter in its boxes by itself.
- **koan-kit-web 0.16.0.** The upload tray draws its total with `Transfer` in decimal units, fed by the script and moved by the kit's mover (`server_clock` on the body), in place of its own meter, easing and rate line.
- **The API's answers are types.** Every JSON answer under `/api` is a struct the handlers write and the tests read back, so a field cannot change on one side alone.
- **The app and the server agree on every answer.** A sample of each API answer is checked against the server's types and read by the app's, so a field renamed on either side fails a test instead of reading as empty.
- **The uploader checks the server's answers.** A malformed answer fails the upload as a refused one would, rather than leaving a file with no address to send to.
- **The data layer is a module per table.** `src/db/` replaces `src/db.rs`, each module with its tests.
- **An image's failure and status are types.** A failed image carries why as `jobs::Failure`, read from its row, rather than a key each page reads again.

## 0.18.7

### Changed

- **The version is under the name in the top bar,** in place of the footer.

### Internal

- **Shared release tasks.** `changelog`, `release` and a new `unreleased` (what is waiting to be released; exit 1 when nothing is) come from radiosilence/repo-tools at a pinned commit, in place of copies that had drifted.
- **Shared tasks from repo-tools' main.** `changelog`, `unreleased`, `release`, `fmt`, `audit` and `setup:hooks` come from radiosilence/repo-tools as a whole directory, so new shared tasks arrive without a change here; a task of the same name here still wins.

## 0.18.6

### Internal

- **Cargo dependencies updated.** `cargo update` moves 10 crate(s) to their newest releases: `block-buffer`, `ctutils`, `getrandom`, `hyper`, `memchr`, `r-efi`, `serde_json`, `signal-hook-registry`, `simd_cesu8`, `sync_wrapper`.

## 0.18.5

### Security

- **TLS prefers post-quantum key exchange.** rustls moves to 0.23.48, which always offers the hybrid X25519MLKEM768 group first, so a TLS session with a server that supports it cannot be decrypted later by a quantum computer.

### Internal

- **Cargo dependencies updated.** `cargo update` moves 27 crate(s) to their newest releases: `android_system_properties`, `anyhow`, `async-compression`, `brotli`, `brotli-decompressor`, `cc`, `compression-codecs`, `comrak`, `crc32fast`, `datastar`, `fearless_simd`, `find-msvc-tools`, `h2`, `http`, `hyper`, `image-webp`, `ipnet`, `litrs`, `pin-project-lite`, `rustc-hash`, `rustls`, `sha2`, `zlib-rs`, `zstd`, `zstd-safe`, `zstd-sys`, `zune-core`.

## 0.18.4

### Changed

- **mimalloc is the global allocator.** It is faster than musl's allocator under concurrent load and returns freed memory to the system.

## 0.18.3

### Fixed

- **The top bar lines up with the navigation beneath it.** koan-kit-web 0.11.4 pads it 16px at every width.

### Internal

- **séanced's name.** The documentation names séanced, slsk-mcp's new name, and links its repository at radiosilence/seanced.

## 0.18.2

### Changed

- **Controls in a row share one height.** koan-kit-web 0.11.2 gives fields, selects and buttons one height at each size, so the accounts form's field, select and button, and an album's toolbar, line up rather than each taking its height from its own type and padding.

## 0.18.1

### Changed

- **koan-kit-web 0.10.** The sign-in pages draw the kit's wordmark rather than their own, the top bar's link to the albums loads in place like the app's other links, and the move sheet closes with the unreachable flash after about a second when the server cannot be reached, rather than staying busy for minutes.

## 0.18.0

### Changed

- **koan-kit-web 0.8.1.** The signed-in pages load in place through the kit's `Navigation`, so Back and Forward no longer reload a page, and a load that fails leaves the address as it was; the albums' cards load their album in place. A request that fails says so over the page, and one refused for want of a session goes to the sign-in page.
- **koan-kit-web 0.9.** The top bar, footer, rendered Markdown and move sheet are the kit's: the move sheet reads its albums as it opens and closes itself once a move is made or when the albums cannot be read, the sites linking to an image are listed one to a line, and the invite link's words describe its field. A flash no longer stops later failed requests from being reported.
- **koan-kit-web 0.9.1.** The move sheet hides its buttons while it reads the albums and closes with a flash if it cannot, and a live page reconnecting its stream no longer reports a failed request.

### Fixed

- **Uploading from the albums page.** Images dropped or chosen there made an empty album and then failed, since the answer making the album no longer said where its uploads go.

## 0.17.0

### Changed

- **The web layer is a routed application: one module and template directory per page, a stream per page.** Pages load in place and keep their address, each live page's stream is opened afresh as the address changes and draws only what changed since the page was drawn, every address is formatted in one place, and a guard test requests every page, region and stream with markup in every field a person controls. The accounts page moves to `/accounts` (`/users` redirects there), and the viewer's share snippets escape a caption properly, where they used to delete brackets, quotes and angle brackets from it.

### Fixed

- **A page whose live update failed is drawn again at once.** A stream that could not read what it draws now ends, and the page reopens one, rather than staying stale until the next change or a minute passed.

### Internal

- **askama-analyzer formats the templates.** `just fmt` runs its formatter, and CI runs `askama-analyzer fmt --check` as an advisory step until a later change formats the templates and makes it blocking. mise installs the latest release with its release-age wait off for this tool alone, since it is maintained alongside these projects and CI should run the release the editor runs.

## 0.16.0

### Changed

- **askama_datastar 0.3 with koan-kit-web 0.7.** The kit's slots take askama_datastar 0.3's `Html`, so the two move together. The live stream keeps each part it has sent in the crate's `Last` rather than a map keyed by name, and a test draws every page and live stream with markup-shaped titles, descriptions and captions and checks with the crate's escaping guard that each is escaped exactly once.

## 0.15.2

### Changed

- **The web kit is `@radiosilence/koan-kit-web`.** The same kit as `@radiosilence/theme`, renamed and now published from the koan repository; `primary` buttons are filled with the accent.
- **The pages are drawn with koan-kit-web's components.** Buttons, forms and fields, notices, empty states, meters, copy fields, the head and the footer are the kōan kit's Rust components, as on kōan's other servers, and the stylesheet and typeface come from the same release of the kit. Deleting images, an album or an account, and resetting a password, ask in the kit's one question sheet in place of the browser's `confirm()`, and a failure shows inside it. The security headers are askama_datastar 0.2's, so the app's pages send `Referrer-Policy: same-origin` rather than `no-referrer`.
- **koan-kit-web 0.6.** The video player's buttons, glyphs and loader, the move dialog's choices, the view counts and the copy fields are the kit's components, and every wait shows the kit's ensō. Rows of controls take the kit's compact size rather than restyled controls, deleting an album sends the browser to the albums through the kit's question, and the script's messages go through the kit's flash region. The player's toggles keep their names and say whether they are pressed, rather than renaming themselves. askama_datastar is 0.2.1, and the live stream no longer needs async-stream.

### Internal

- **The kit from crates.io.** koan-kit-web 0.5 is taken from its published release rather than a deleted branch of koan.

## 0.15.1

### Security

- **Accounts take kōan-auth 0.75.2 from crates.io.** It carries the fixes from a security review of the crate: removing an admin and resetting a password each happen in one transaction, so two admins cannot remove each other at once and a failed reset leaves no old credential alive.

## 0.15.0

### Added

- **Accounts of its own, by invite.** dither no longer signs in through an OpenID Connect provider: an admin makes accounts and sends invite links, the first admin is made on `/setup` with a code the server logs, and accounts are admins, users or read-only. `SIGNING_KEY` replaces `OIDC_*` and `INSECURE_NO_AUTH`, and the Pulumi component's `signingKey` replaces `oidc`. Albums made before are not kept.
- **Change your own password.** `/account`, from the username in the top bar, takes the current password and a new one; the browser it is changed from stays signed in and every other session ends. Read-only accounts change theirs too.

## 0.14.0

### Changed

- **Filled primary actions.** Add images, choose images and move are filled with the accent.

## 0.13.0

### Added

- **Visitors counted behind a CDN.** `TRUSTED_PROXIES` (the Pulumi component's `trustedProxies`) lists a CDN's edge ranges, which are passed over in `X-Forwarded-For`, so visitors are counted by their own address rather than the edge's.
- **Client address from a trusted proxy's header.** `ADDRESS_HEADER` (`addressHeader`) names the header a trusted proxy puts the client's address in, such as `CF-Connecting-IP`, for an ingress that does not keep the CDN's `X-Forwarded-For`; it is read only on requests from `TRUSTED_PROXIES`.

### Fixed

- **404s are never cached.** A private album's files are missing to everyone but their owner, so a shared cache keeping a stranger's 404 would show the owner the same.

## 0.12.0

### Changed

- **Lighter panels.** Panels are the kit's lighter ground rather than hairline boxes.

## 0.11.0

### Added

- **Markdown in captions and album descriptions.** CommonMark with GitHub's tables, strikethrough, task lists and bare links; raw HTML is shown as text, and link previews and alt text take the words without the markup.

### Changed

- **The icon has a transparent background.** The favicon and touch icon no longer sit on a dark square, so they match the browser tab or home screen behind them.
- **The controls come from the kōan web kit.** @radiosilence/theme 0.2.5 now draws the element defaults, button weights, meter, notice and sheet that dither's stylesheet used to carry, so they stay in step with the other apps. A confirmation or the move picker now rises from the bottom of a phone's screen.

## 0.10.5

### Changed

- **askama_datastar 0.1.2.** Fragment answers sent as `Html` vary on `Datastar-Request`, so a browser's cache keeps them apart from the page at the same address.

## 0.10.4

### Changed

- **The accent is magenta.** Controls, links and the icon use magenta instead of the shared theme's green, in both colour schemes.

## 0.10.3

### Changed

- **Datastar from askama_datastar.** The script (Datastar 1.0.2 to 1.0.5), patches and the live stream come from the shared crate; the stream is no longer stored by any cache.

### Fixed

- **Live pages after a deploy.** The library and album pages reopen their live stream every minute and when the tab is shown again, rather than going still until reloaded.

## 0.10.2

### Fixed

- **A widely shared image costs the bucket one read.** Requests for an image in neither cache wait for the first to fetch it and share what it found, where each fetched it before: 200 at once for a new thumbnail made 199 reads of the bucket. The disk cache's floor above `MIN_FREE_BYTES` is one largest upload rather than two, which on a small disk left it next to nothing. Range requests that miss now count in `dither_cache_misses_total`, other than a worker's reads of uploads.

## 0.10.1

### Added

- **The app shows its version.** The signed-in pages end with the running version, linking to its release notes; the public pages do not say what they run.

## 0.10.0

### Changed

- **Workers read and write the bucket directly, and the bucket is the only store.** A finished upload goes to the bucket; a worker fetches it, and puts what it makes, at URLs the web process signs for that job alone, so a worker beside the bucket sends nothing through the web process and still holds none of its keys. The local-directory store is gone: `STORAGE` is an `s3://` bucket, or `memory:///` for development (`just dev` runs on one, with a fresh state directory each time). The Pulumi component requires `bucket`, and `createDitherWorker` takes the bucket's pods as `store` for its egress policy.

## 0.9.0

### Added

- **Anonymous view and bandwidth counts.** An owner sees, in the viewer and on an album's page, the views, visitors and bytes its public pages and files were served over the last 30 days and in all, the link previews that fetched it and the sites that linked to it. Visitors are counted by a hash with a salt held only in memory and replaced daily; no address, user agent or hash is stored.

## 0.8.0

### Added

- **A disk cache for a bucket elsewhere.** With `DISK_CACHE_BYTES`, images read or written recently are also kept whole on the serving machine's disk, so they cost no round trip and are served while the bucket is unreachable, as when it is at home and the server is not. The Pulumi component takes `diskCacheBytes`, and a `bucket` in the cluster (`peer`), which its egress policy allows and reaches over plain HTTP. A worker says when the queue is reachable again after losing it.

## 0.7.0

### Security

- **ffmpeg runs confined by the kernel.** Each ffmpeg and ffprobe run reads only the programs' directories and the file it was given and writes only in its own working directory (Landlock: not the database, the store or `/proc`, and no TCP); seccomp refuses it sockets, other processes, new namespaces, io_uring, BPF, perf events, userfaultfd and keyrings; no file it writes may take the disk below `MIN_FREE_BYTES`, and the worker keeps its own memory and environment out of `/proc`.
- **The Pulumi package pins the image by digest.** CI writes the released image's digest into the package it publishes, so a tag moved later changes nothing that is deployed; the worker is given `MIN_FREE_BYTES` too.
- **SEI messages are stripped from videos kept as they are.** H.264 and HEVC streams lose the SEI where encoders write their settings and some cameras the time or where they were, both in the frames and in an HEVC stream's configuration.
- **Sign-ins are checked with the provider daily.** A session lasts two days instead of thirty, and a page load a day after signing in goes back through the identity provider, which asks the person nothing but decides again whether they may sign in.

### Removed

- **The web process no longer makes link previews.** An image from before 0.3.0 without one gets none: every picture is made by the worker, and the web process decodes nothing.

### Fixed

- **A video's file name no longer reaches its public pages.** A video with no caption was titled for the media controls with the name it was uploaded under, which is its owner's alone; it is now "a video".

## 0.6.0

### Added

- **Workers form a pool.** Any number of workers, on any machine that reaches the web process's worker API, pull from one queue, so processing runs wherever there is room: a worker asks for a job and is held until one waits, fetches the upload, reports progress, sends back what it made and says how the job ended. Only the web process opens the database and the store, so a worker holds no store keys, only the API's token (`WORKER_TOKEN`, required when `WORKER_ADDR` is not loopback). In the Pulumi component, workers are Deployments of their own: `createDither` requires `workerToken` and returns `queue`, and `createDitherWorker` runs a worker on whichever node it names. Without one, uploads queue and nothing is made of them.

## 0.5.0

### Added

- **An album's app address works as a link.** Anyone but its owner who opens `/albums/<id>`, link previews included, is sent to its public page, unless it is private. Link previews' fetchers are logged with what they asked for and were answered.

### Changed

- **One copy of each video.** A video is converted to H.264 at its own size (up to 4K, CRF 18, SDR, AAC), which plays everywhere and is what downloads, or with *keep videos as recorded* ticked, kept exactly as recorded; nothing else is stored. Videos already H.264 are not re-encoded, and a frame of an HDR video is tone-mapped for its thumbnail.
- **The worker's default memory limit is 4 GiB.** Converting at full size takes about 1.5 GB at 4K and 2 GB from an 8K source, beside the pictures' `PROCESS_MEMORY_BYTES`. A deployment that sets `workerLimits` should allow as much.

### Fixed

- **A caption stays with its image.** After a caption was typed, moving to the next image in the viewer showed the same text in its caption field; each image's field is now its own, and leaving one saves it at once.
- **A video file opens in the browser's own player.** Opened on its own, a video file showed iOS Safari's player tiny and never loading: it was sandboxed, and a sandboxed document's origin does not match `media-src 'self'`. Video files are no longer sandboxed; images still are.

## 0.4.0

### Added

- **Videos, and a worker that processes uploads.** MP4, MOV and WebM uploads are kept as MP4 originals without their metadata, with an H.264 playback copy when browsers would not play the original, a poster frame for thumbnails and link previews, byte-range serving, `og:video` tags and a player. Every upload, picture or video, is now made by `dither worker`, a second container beside the web process: finishing an upload checks its header and queues it in the database, and the worker claims jobs with a lease, reports progress to the album page over a socket, and runs ffmpeg (shipped in the image) without the service's secrets.

### Internal

- **The security audit runs cargo-audit directly.** The action it replaces failed now and then updating its own check run after a clean audit, failing releases.

## 0.3.0

### Fixed

- **Link previews show their picture on WhatsApp.** A page's `og:image` is now a JPEG of at most 1200 pixels and 300 KB at `/p/<id>.jpg`, made at upload, or the first time a preview asks for an image uploaded earlier. It was the original, or the WebP display copy above 5 MB, and WhatsApp shows nothing for an image that large. An animated picture under 5 MB keeps its original, so it still plays where a preview can.

## 0.2.0

### Internal

- **Words through gettext, and a typed script.** Every word the pages and the uploader show is a gettext message in a template, collected in `locales/en-GB/messages.po`, so a translation is a catalogue rather than a code change. The uploader's script is TypeScript, typechecked in CI and stripped of its types as the binary builds.

## 0.1.0

### Added

- **An image host.** Albums of images with captions, uploaded behind the estate's sign-in in resumable chunks and shared by unlisted links whose pages preview on Reddit, Discord and the rest. Uploads are stripped of location and camera metadata before anything is stored; images and copies of the database go to a directory or an S3 bucket.
