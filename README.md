<img alt="" src="assets/icon.svg" width="96">

# dïther

A self-hosted photo library and image host. Photos and videos go into a library
behind a sign-in, each file kept exactly as it was uploaded, and are shared by
unlisted links that preview in chat apps and on social sites. Accounts are by
invite; there is no feed, no public sign-up, no ads and no tracking.

- Camera raws, JPEG, HEIC, AVIF, PNG, GIF, WebP and TIFF, and video from phones and cameras
- A raw, its JPEG and the sidecar an editor wrote kept together as one photo
- When, where and with what each photo was taken, read from its files, with a small
  map for a library that turns them on
- Edited sidecars and pictures taken as new versions of a photo, with the earlier ones kept
- Location, camera details and all other metadata left out of what a link gives,
  unless whoever shares it says otherwise
- Albums that list photos rather than hold them, so one photo can be in several
- Uploads that resume after a dropped connection
- Photos straight from a [camera that uploads by itself](#cameras-that-upload-by-themselves)
- View counts that store nothing about visitors
- A [desktop and iOS app](app/README.md) and a [JSON API](docs/api.md)

## Try it

With [mise](https://mise.jdx.dev):

```sh
mise run dev
```

Open <http://127.0.0.1:8080> and create the first admin with the code printed in
the log. Everything is discarded on exit. Videos, HEIC and AVIF need `ffmpeg` and
`ffprobe` on `PATH`.

## Deploying

dïther is one binary that runs as two processes:

- `dither serve` is the web UI, public pages and API. It keeps a SQLite database
  on local disk, so run exactly one.
- `dither worker` reads what files say, makes thumbnails and converts videos. Run at least one, on any
  machine that can reach the web process. Without one, uploads wait in the queue.

Files go in an S3-compatible bucket, such as Garage, MinIO, Cloudflare R2 or
Hetzner Object Storage.

```sh
# dither serve
APP_URL=https://dither.example
BIND_ADDR=0.0.0.0:8080
SIGNING_KEY=…                 # openssl rand -base64 32
STORAGE=s3://dither           # with the AWS_* variables below
WORKER_ADDR=0.0.0.0:8081      # keep this port private
WORKER_TOKEN=…

# dither worker
QUEUE_URL=http://<serve>:8081
WORKER_TOKEN=…                # the same one
```

Each release publishes static Linux binaries and the container image
`ghcr.io/radiosilence/dither`, which includes ffmpeg. The image runs as UID 65532
and needs a volume at `/data` that it can write to: persistent for `serve`, scratch
space for `worker`.

For Kubernetes, the Pulumi package `@radiosilence/dither-pulumi` provides `createDither` and
`createDitherWorker`; their options are documented in
[the source](deploy/pulumi/src/dither.ts).

### Backups

Back up the bucket and, separately, `SIGNING_KEY`. The database is copied to the
bucket within seconds of a change, or within a minute once it is large, with hourly
copies kept for three days. A server that starts without a database restores the
latest one.

### Moving to another bucket

```sh
dither copy-store s3://<from> s3://<to>
```

Both buckets are reached with the same `AWS_*` settings. The copy skips what is
already there, so point `STORAGE` at the new bucket and then run it once more to
pick up uploads made in between.

### A separate domain for shared links

Set `PUBLIC_URL` to a different host from `APP_URL` and share links use it. That
host serves only public pages and files, and never receives the session cookie.

Both hosts resolve to the same server, so anyone can connect the two unless a CDN
hides the origin and the name stays out of public configuration.

### Behind a CDN

dïther uses the client's address to limit sign-in attempts and to count visitors.
List the CDN's address ranges in `TRUSTED_PROXIES`; otherwise everyone behind one
edge shares its allowance of sign-in attempts and counts as one address. A reverse
proxy that reaches dïther from a public address must be listed too, since
`X-Forwarded-For` is believed for sign-in limits only from private, loopback and
trusted addresses.

If your reverse proxy discards the CDN's `X-Forwarded-For`, also set
`ADDRESS_HEADER` to the header carrying the client's address (Cloudflare's is
`CF-Connecting-IP`). In that case, trust only proxies that set the header: any
other would let a client choose its own address.

Shared caches keep public files for ten minutes, so a photo can still be served for
that long after it is deleted, its album made private or its link ended. Requests the CDN answers itself are
missing from the view counts.

### Cameras that upload by themselves

A camera with Frame.io Camera to Cloud, such as Fujifilm's X-H2, can send its photos
to dïther over Wi-Fi instead of to Frame.io. Set `CAMERA_IP` to the server's public
IPv4 address, and the *cameras* page gives each person the certificate for their
camera's memory card, the network settings to enter, and a field for the code that
the camera shows. Its steps go by the names in a Fujifilm's menus.

The camera asks the server for names, and is told that `api.frame.io` is there too.
The server therefore needs two ports that a camera anywhere can reach: 53, over UDP
and TCP, and 443. The name server answers for `api.frame.io` alone.

Port 443 is usually a reverse proxy's already. Have it pass on TLS for the server name
`api.frame.io` without ending it, since only dïther has the certificate, to
`CAMERA_ADDR` with a PROXY protocol header (version 2), and set
`CAMERA_PROXY_PROTOCOL=on`. On a machine with a resolver of its own on port 53, as
systemd-resolved is, set `CAMERA_DNS_ADDR` to the public address and port 53. Cameras
always ask on that port.

The certificates are made at first start and kept in `STATE_DIR/cameras`, not in the
bucket. If that directory is lost, every camera needs the new certificate and has to be
paired again.

## What happens to an upload

Every file is kept as it arrived, byte for byte, metadata included, and is what the
library's *files* links download. What pages show is made from it and can be made
again. Files uploaded together whose names differ only in their extensions, such as
`DSC_1.NEF`, `DSC_1.JPG` and `DSC_1.xmp`, are one photo. A picture and a video of one
name are too, shown by the picture. A file the library has already is not stored twice.

### New versions

Files are only ever added, so an edited sidecar or picture is kept beside what it
replaces, and the page of a photo lists them all.

- *new version…* on a photo's page takes an edited `.xmp` or a finished picture for that
  photo. A finished picture is what is shown from then on, links included.
- An `.xmp` uploaded by itself goes to the photo with its name: one in the album it is
  uploaded to, or else in the library. Where several have the name, or none, it is
  refused, and *new version…* says which photo is meant.
- A photo's files uploaded together again are recognised by the raw, and those that
  changed become new versions. The [app](app/README.md#editing-photos) sends only those.

What an editor wrote in the latest sidecar (a rating, a label, keywords, a title, a
place) is shown with what the camera wrote.

### Maps

The page of a photo that says where it was taken has a small map, its coordinates and
links to larger maps. The map's pieces are OpenStreetMap's, fetched by the server when
someone opens the photo and kept for a week under `STATE_DIR`: OpenStreetMap learns
roughly where the photo was taken, though not by whom. *hide maps* stops that for
everyone in the library and every photo in it, until *show maps*. Links show no map. `MAPS_URL` names another server of the same tiles.

Deleting a photo puts it in the trash, which is emptied of what has been there for
thirty days. Deleting an album deletes no photo.

### Pictures

A worker reads the time, place, camera, lens and exposure from a photo's files, and
its rating and keywords where an editor recorded them. It then makes a clean copy: the
picture at full size, rebuilt from only the parts that draw it (image data, colour
profile, animation and orientation), without re-encoding. EXIF, GPS, XMP, comments,
embedded thumbnails and depth maps are left out, as is anything unrecognised. A
thumbnail and, for large pictures, a 2048-pixel copy are made beside it.

| File | Shown as |
|---|---|
| JPEG, PNG, GIF, WebP | Itself, cleaned |
| HEIC, HEIF and AVIF | A JPEG, converted by ffmpeg |
| TIFF | A PNG of its first page |
| Camera raw | The JPEG the camera put in it, or the JPEG uploaded with it |
| DNG without a JPEG | A plain development of its picture, where it is stored already demosaiced |

Raws from Canon (CR2, CR3), Nikon, Sony, Fujifilm, Panasonic, Olympus, Pentax, Ricoh,
Leica, Hasselblad, Phase One, Samsung, Minolta and Epson, and DNGs from phones and
drones, are known to work. A raw with no picture in it that dïther can show, such as
GoPro's GPR, is kept with its details and says so. Serial numbers and lenses that a
maker writes only in its own notes are not read.

The default limits are 256 MB and 120 megapixels. SVG and BMP are refused.
Some less common TIFF encodings, such as palette, JPEG-compressed, YCbCr and Lab, are
kept but cannot be shown.

### Videos

MP4, MOV, M4V, WebM and Matroska are accepted, up to 1 GB and 30 minutes by
default. Each is converted to H.264 and stereo AAC in an MP4, at up to 4K and
60 fps, with HDR tone-mapped to SDR. A video already in that form is not
re-encoded.

Tick *keep videos as recorded* to skip the conversion. The browser remembers
this choice across albums. The video then plays only
in browsers that support its codec. One that does not decode cleanly, or whose
codec MP4 cannot hold, is converted anyway and its owner is told.

Metadata is left out of what plays either way, including location tracks and data
embedded in the video stream. The file as uploaded is kept beside it, so a converted
video takes room for both.

## Sharing

A photo has no public address until it is in a public album or has a link of its own.

| Address | |
|---|---|
| `/a/<link>` | An album |
| `/a/<link>/<photo>` | One photo or video of it |
| `/<link>` | A photo or video shared by itself |
| `….jpg` on either of those | The file itself (or `.png`, `.gif`, `.webp`, `.mp4`) |

Links are ten random characters, too many to enumerate, and pages are marked
`noindex`. Anyone with a link can open it. An album or a photo can have several, each
ended separately, and an ended link never answers again.

A new album has a link and is public. Everything in it can be seen by anyone with the
link, photos added later included. While an album is private none of its links answer;
made public again, they answer at the same addresses.

A link gives clean copies, with no metadata. For each link, whoever shares it can:

- *include metadata*, which offers each picture as it was uploaded, location included;
- *offer the originals*, which offers every file, raws among them, and implies the
  first.

Captions and descriptions are Markdown, without raw HTML or embedded images.

### View counts

Views, visitors, bandwidth, referring sites and link previews are shown for each
album and photo, across all of its links. Visitors are told apart by a hash of address and user agent,
salted with a random value replaced daily. The hashes and salt exist only in
memory; the database holds daily totals. An owner's own visits are not counted,
except on a separate public domain, where they cannot be recognised.

## Accounts

An admin creates an account and sends its invite link, which works once and
expires after a week. Each account has a library of its own, which nobody else can
see. A read-only account can change nothing but how it signs in.

Resetting a password signs the account out everywhere and cancels earlier invite
links. It leaves two-step sign-in alone, so the account's passkeys still sign in: for an
account someone else got into, turn that off too. Deleting an account deletes its library.

### Two-step sign-in

Account sets up what signing in asks for beside the password: a code from an
authenticator app, a passkey or a security key. A passkey that checks who is using it,
by face, fingerprint or PIN, also signs in by itself, without the password. Passkeys
and security keys need `APP_URL` to be an `https://` address with a name, or
`localhost`, and stop working if that name changes. Changing any of this asks for the
password first.

Adding the first one signs the account out everywhere else, and shows ten recovery
codes, each of which signs in once in place of a code or a key. Someone who has lost
all of them asks an admin, who turns two-step sign-in off on Accounts. An only admin has
nobody to ask, so should keep the codes somewhere safe, or make a second admin. Cameras
stay paired: a camera's key only lets files in.

## Security

- The web process never decodes an upload. Workers do, and hold neither the
  database nor the bucket's keys.
- ffmpeg runs under Landlock and seccomp, with no network and access only to its
  own programs, its working directory and the file it is given. Landlock depends
  on the kernel; the worker logs what is in force when it starts.
- An uploaded file is served as it came only to its library, or through a link that
  says so. Everything else a link serves is rebuilt or converted.
- File types are decided by content, not name. Pictures are served with a sandboxing
  Content-Security-Policy, and pages allow no inline script.
- Every read and write of a library checks in the same database statement that the
  account belongs to it, and every write needs a header that a cross-site form cannot
  send.
- Passwords are hashed with argon2id, and sign-in attempts are limited by address
  and by account. An account can ask for a second step as well.

[ARCHITECTURE.md](ARCHITECTURE.md) covers how these work.

## Configuration

Set through environment variables. A missing or malformed value stops startup.

| Variable | Default | |
|---|---|---|
| `APP_URL` | `http://<BIND_ADDR>` | Where the app is used and signed in to. |
| `PUBLIC_URL` | `APP_URL` | What share links name. |
| `BIND_ADDR` | `127.0.0.1:8080` | The image sets `0.0.0.0:8080`. |
| `METRICS_ADDR` | none | Serves Prometheus's `/metrics` on a port of its own. |
| `SIGNING_KEY` | — | Signs invites: 32 random bytes in base64, or an Ed25519 key as PKCS#8 PEM. Required unless `BIND_ADDR` is loopback. It also seals the secrets of authenticator apps. Changing it withdraws every invite already sent, and stops the codes of every app set up: their owners sign in with a passkey or a recovery code and set the app up again. |
| `STORAGE` | required | `s3://bucket[/prefix]`, or `memory:///` for development. Workers do not use it. |
| `AWS_ENDPOINT`, `AWS_REGION`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` | — | For an `s3://` store. R2's region is `auto`. |
| `AWS_ALLOW_HTTP` | `false` | `true` for a bucket reached over plain HTTP, such as one in the same cluster. |
| `STATE_DIR` | `data/state` | The database, uploads in progress and the disk cache. Must be a local disk. The image sets `/data/state`. |
| `MIN_FREE_BYTES` | 15% of the disk | Uploads are refused below this much free space. It also limits what ffmpeg may write on a worker's disk. |
| `CACHE_BYTES` | 256 MiB | Recently served pictures kept in memory. |
| `DISK_CACHE_BYTES` | 0 | Recently used files kept on disk, for a bucket that is far away. |
| `TRUSTED_PROXIES` | none | Comma-separated addresses or CIDR ranges. See [Behind a CDN](#behind-a-cdn). |
| `ADDRESS_HEADER` | none | Read only on requests from `TRUSTED_PROXIES`. |
| `MAX_UPLOAD_BYTES`, `MAX_PIXELS` | 256 000 000, 120 000 000 | Per picture or raw. An uncompressed 40-megapixel raw is about 87 MB. |
| `MAX_VIDEO_BYTES`, `MAX_VIDEO_SECONDS` | 1 000 000 000, 1800 | Per video. |
| `VIDEO` | `auto` | `auto` takes videos when ffmpeg and ffprobe run, `on` fails startup without them, `off` takes none. HEIC and AVIF are kept whatever it says, and shown when a worker has ffmpeg. |
| `FFMPEG`, `FFPROBE` | `ffmpeg`, `ffprobe` | By path or on `PATH`. The image sets both. |
| `MAPS_URL` | `https://tile.openstreetmap.org` | Where [maps](#maps) are fetched from, as `<url>/<zoom>/<x>/<y>.png`. |
| `CAMERA_IP` | none | The public IPv4 address of this server. Answers [cameras that upload by themselves](#cameras-that-upload-by-themselves). |
| `CAMERA_ADDR`, `CAMERA_DNS_ADDR` | `0.0.0.0:443`, `0.0.0.0:53` | Where cameras are answered over TLS, and where they ask for names. |
| `CAMERA_PROXY_PROTOCOL` | `off` | `on` when `CAMERA_ADDR` is behind a proxy that sends the PROXY protocol, version 2. A connection without its header is then refused. |
| `WORKER_ADDR` | `127.0.0.1:8081` | Where the web process serves the worker API. Anything but loopback requires `WORKER_TOKEN`. |
| `WORKER_TOKEN` | none | Shared by the web process and its workers. |
| `QUEUE_URL` | `http://127.0.0.1:8081` | Where a worker reaches the worker API. |
| `PICTURE_WORKERS`, `VIDEO_WORKERS` | one per core, 1 | Jobs a worker runs at once. `VIDEO_WORKERS=0` leaves videos to other workers. |
| `PROCESS_MEMORY_BYTES` | 1 GiB | Memory a worker's pictures take at once. A picture that needs more alone is refused, so give the web process the same value. |
| `VIDEO_THREADS` | one per core | Threads an ffmpeg run uses. |

A worker's memory limit has to cover `PROCESS_MEMORY_BYTES` plus ffmpeg, whose use
grows with `VIDEO_THREADS`. Approximately:

| Source | Threads | ffmpeg's memory |
|---|---|---|
| 4K | 2 | 1.5 GB |
| 4K | 16 | 3 GB |
| 8K | 2 | 2 GB |
| 8K | 8 | 3.5 GB |

## Development

```sh
mise run dev       # run it, empty each time
mise run check     # formatting, lints, tests and generated files
mise run web:css   # after changing styles or class names
mise run i18n      # after changing a template's words
```

`assets/app.css` and `locales/` are generated and committed, so a build needs no
Node. Each change adds a [changelog fragment](changelog.d/README.md).

## Licence

[MIT](LICENSE)

## Picture effects

Source builds require `rustup target add wasm32-unknown-unknown` for the shared Rust filters.

Open a still picture on the web, desktop or iOS and choose an effect to preview it. Each keeps to what its machine or process could show:

| Effect | Drawn with |
| --- | --- |
| pocket | four greens |
| virtual boy | four reds |
| NES | four palettes of three colours and black, one palette to each 16×16 block |
| mega drive, SNES | four or eight palettes of fifteen colours, one to each 8×8 tile, from 512 or 32,768 |
| playstation | 32 levels a channel, dithered |
| apple II | black, white and two of four artefact colours in every seven dots |
| spectrum | two colours to each 8×8 character |
| C64 | sixteen colours, four to each character, in double-width pixels |
| CPC | sixteen colours of 27, in double-width pixels |
| CGA, EGA | the bright cyan and magenta palette, or all sixteen colours |
| hercules, macintosh | amber on black, or black and white |
| ST, amiga | sixteen colours of 512, or 32 of 4,096 |
| workbench | the four colours of Kickstart 1.3 |
| amiga HAM | sixteen colours, each pixel free to change one channel of the last, which fringes hard edges |
| teletext | eight colours in blocks, two colours to each character |
| web 216 | the 216 colours that were safe in a browser |
| newsprint, comic | round dots in one ink, or in four at the angles a press uses |
| risograph | fluorescent pink and blue, slightly out of register |

The adjustments below the effects change it further. *Dot size* sets the resolution; at the default, 4, every effect but pocket, CGA and ST has its machine's own, and those three have theirs at 8. *Pattern* and *strength* choose how shades between colours are dithered. *Brightness*, *contrast* and *colour* are applied to the picture before the effect, which helps a pale photo meet a small palette. *Screen* shows the pixels on a television's scanlines or a handheld's LCD. The printed effects have no screen, and newsprint and comic no pattern.

Save the effect to show it on the shared album and picture pages. Save original to remove it. Direct file links, downloads and social previews keep the original colours. Videos and animations play as uploaded.

## Album hearts

Turn on *allow hearts* to let visitors send a heart from any of a public album's links. The album shows the total. Private albums never accept hearts. Switching hearts off hides the public count and preserves it for the owner. The browser remembers a tap locally. The count measures reactions, not unique visitors.

On iOS and desktop, open a public album to see its heart count and toggle *allow hearts*. The control appears when the server supports reactions. Visitors send hearts on the shared page.

## Live video

[Broadcast from OBS](docs/live.md) through a separate MediaMTX relay. This is disabled until both `LIVE_INGEST_URL` and `LIVE_PLAYER_URL` are configured.

Administrators can manage [live broadcasts](docs/live.md) from the albums page on web, desktop and iOS when a relay is configured. OBS sends the stream.
