# dither

An image host: albums of images and videos with captions, uploaded behind a sign-in and
shared by unlisted links that preview anywhere a link can. Accounts are by
invite; it has no feed, no sign-up, no ads and no tracking.

It ships as a container image, `ghcr.io/radiosilence/dither`, a static Linux
binary on each release, and a Pulumi component in `deploy/pulumi`
(`@radiosilence/dither-pulumi`) at the same version.

## What a visitor gets

An album is a page of its images stacked in order, each with its caption, at
`/a/<id>`; each image has a page of its own at `/<id>` and is the file itself
at `/<id>.jpg` (or `.png`, `.gif`, `.webp`, `.mp4`). The pages are plain HTML
and CSS; a page with a video also loads the player's script, which enhances a
`<video>` that plays without it. They carry Open Graph and Twitter card tags, so a link posted
to Reddit, WhatsApp, Discord, iMessage, Slack or X previews as the picture, and
the direct file address works anywhere an image link does. The preview's
picture is a JPEG at most 1200 pixels wide and 300 KB, made at upload:
WhatsApp shows nothing for a larger one, and not every fetcher reads WebP. An
animated picture under 5 MB is its own preview, so it plays where previews do.

Captions and album descriptions are Markdown: CommonMark with GitHub's
tables, strikethrough, task lists and bare links, and a line break in the box
is one on the page, as people expect of a caption. Raw HTML shows as the text
it is, a link that could run script loses its address, and an image becomes a
link to it, since the pages load no picture from another site. Link previews,
alt text and a video's title in the media controls take the words alone.

Albums are unlisted: an address is ten characters of base62 from a CSPRNG
(about 59.5 bits), long enough that enumerating them is hopeless where
imgur's seven are not. Pages say `noindex`, so search engines leave them out,
while `robots.txt` allows every crawler, since some link-preview fetchers obey
it and a disallow would leave a link without its picture. An album can be
made private, when it is its owner's alone.

## What is stored

Each upload is cleaned before anything is shown: the container is taken apart
and rebuilt from the parts that draw the picture (image data, colour profile,
animation control), and the orientation is written back as an EXIF block
holding that one tag. Everything else goes, including GPS coordinates, camera
and lens details, XMP, IPTC, comments, embedded thumbnails and the second
image a phone appends after the first (a depth map or HDR gain map). Nothing
but a TIFF (below) is re-encoded, so the original keeps its quality and
animations survive. A parser drops whatever it does not recognise, so a new
kind of metadata is removed by default.

Beside the original are a thumbnail (WebP, short side 480 pixels) and, for a
picture longer than 2048 pixels on a side, a display copy of that size, which
pages offer through `srcset` so a phone is not sent a 48-megapixel original.
Both carry the original's colour profile when it is an RGB one, so a
wide-gamut photo looks the same in every copy.

JPEG, PNG (including APNG), GIF, WebP and TIFF are accepted, up to 64 MB and 100
megapixels by default. HEIC, AVIF, SVG (which can carry script) and BMP
are refused with the reason. An iPhone converts HEIC to JPEG when uploading
from Photos through the browser.

Safari is the only browser that draws a TIFF, so one is stored as a PNG of the
same pixels, 16-bit channels included; CMYK becomes RGB and floating-point
channels become 16-bit, since PNG has neither. A TIFF of several pages keeps
its first. Camera raw files (DNG, NEF, ARW) are TIFFs too, but their first image
is usually a small preview, so they are refused. So are TIFFs with a palette,
JPEG compression, YCbCr or Lab colour, grey with transparency, 32-bit integer
channels or reversed bit order, which the decoder cannot read or cannot be
trusted with. A TIFF in more than 524,288 strips or tiles is refused too, since
the list of them is held in memory, and so is one that unpacks to far more than
its picture, through padding or extra channels, since that takes the worker's
time.

The TIFF itself is kept too, exactly as it was uploaded, since the PNG is not
always the whole of it. It is the one file stored with its metadata, so only
its album's owner, signed in, can download it, from the viewer; no public page
or address leads to it, and it is deleted with its image.

### Videos

MP4, MOV (as phones record), M4V and WebM or Matroska are accepted when the
server has ffmpeg (the image ships a static build), up to 1 GB and 30 minutes
by default.

One copy of each video is kept, and it is what plays and what downloads. By
default it is converted to what every browser plays, at the video's own size:
H.264 within 4K and level 5.2's frame (4096×2304; beyond it hardware
decoders refuse a video), x264 at CRF 18, which is visually lossless, 8-bit
SDR tone-mapped from HDR (PQ or HLG), at most 60 frames a second, with stereo
AAC. That also makes dither a way to turn a phone's HEVC into something
anything plays. A video that is already all of that is not re-encoded,
whatever its bitrate. With *keep videos as recorded* ticked when it is uploaded, it is
kept exactly as recorded instead, and plays where the browser can. A video is
kept without converting only once every frame of it decodes cleanly; one that
does not is converted after all, and when it was sent as recorded its owner
is told so beside it in the album and in the app.

Either way it goes into MP4 with its first video and sound streams and
nothing else: phones write where a video was taken into the container's
metadata and into timed metadata tracks, as they do into a photo's EXIF, and
none of it is kept. Nor are the SEI messages inside an H.264 or HEVC stream,
where an encoder writes its settings and some cameras the time or where they
were, whether in the frames or in the stream's configuration. The rotation a
phone records is part of the video track and survives. A frame of it becomes the thumbnail and the link preview,
tone-mapped when the video is HDR, and a page's `og:video` names it, for the
sites that play one inline.

The worker (see *Processing*) makes a video's copies, showing its progress
on the album page, and marks it ready, or failed with the reason: unreadable,
too long or too large. Until it is ready a video is its owner's alone.

ffmpeg parses untrusted files, so it runs as a process of its own, with none
of the environment: told the container it reads rather than left to probe,
limited to the file protocol and to the decoders phones and cameras need, on
`VIDEO_THREADS` threads (filters included) at a lower priority, and with a
time limit. Those are ffmpeg's own checks, which a file exploiting a bug in
it would ignore, so the kernel confines each run as well. Landlock lets it
read only the programs' directories and the file it was given, and write
only in its own working directory: not the database, the store or `/proc`,
and no TCP. seccomp refuses it sockets, other processes (`ptrace`,
`process_vm_*`), new namespaces and the kernel interfaces exploits reach for
(io_uring, BPF, perf events, userfaultfd). It writes no file larger than the
disk's room above `MIN_FREE_BYTES` and dumps no core, and the worker that
starts it keeps its own memory and environment out of `/proc`. Landlock
applies as far as the kernel has it, which the worker logs at startup; the
rest applies on any Linux. A video whose codec MP4 cannot hold (VP8, Theora,
ProRes) is converted even when it is to be kept as recorded, and its owner
is told so, as for one that does not decode.

Every file is served with byte ranges, which seeking needs and Safari requires
before it plays a video at all; video is never compressed again on the way
out.

## View counts

An album's owner sees, in the viewer and on the album's page, how often its
public pages and files were served over the last 30 days and in all, to how
many visitors, how many bytes that took, which link previews fetched it and
which sites linked to it. The counts exist so an owner can see where
something they shared went; they are kept per image and per album, per UTC
day, and nothing in them identifies a visitor.

For each GET of an album's page, an image's page or any file of an image,
the web process counts a hit by kind (page, original, display copy,
thumbnail, preview) and the bytes sent: for a range request the range, for
a download abandoned part way what went out before it stopped, and for a
page its compressed size when it was sent compressed. A revalidation
answered `304 Not Modified` sends nothing and is not counted.

A view is a page, or an original or display copy opened on its own: navigated
to (`Sec-Fetch-Dest: document`), embedded in another site, or fetched by a
client that sends no `Sec-Fetch-Dest` and is not a media framework. A file
fetched for one of dither's pages is part of that page's view: public pages
send `Referrer-Policy: same-origin`, so their requests name dither's host and
no other site learns anything, and a media framework playing a page's video
(iOS's AppleCoreMedia, which sends no referrer) is not counted as a view
either. Only a range from the start of a file can be a view, so a video
played in pieces counts once, and not the first few bytes, which Safari asks
for before it plays.

An album's totals are its own page's counts and those of the images in it
now, so a moved image takes its counts with it. Its visitors are counted
across the album as they arrive: someone who opens the album and three of
its images is one visitor of the album.

A visitor is the SHA-256 of a salt, the client's address and its user
agent. The salt is random, held only in memory and replaced at UTC midnight;
the day's hashes stay in memory only to tell a new visitor from one already
counted, and the database is given the number of distinct ones. A visitor on
two days counts once on each. A restart draws a new salt, so someone seen
before and after a restart counts twice that day. The client's address is the
last `X-Forwarded-For` entry outside `TRUSTED_PROXIES`, or else the
connection's. The proxy in front (Traefik, as deployed) appends the address it
saw, which behind a CDN is the CDN edge's, so list the CDN's ranges in
`TRUSTED_PROXIES`. If the proxy keeps the `X-Forwarded-For` the CDN sends, the
client's address is the entry the CDN appended, and anything a client sends
sits to the left of it and is never chosen. If it does not (keeping it for
every site on the CDN would let any of them claim any address), set
`ADDRESS_HEADER` to the header the CDN puts the client's address in
(`CF-Connecting-IP`); it is read only when the last entry is in
`TRUSTED_PROXIES`, so a request that skipped the CDN cannot choose its
address. With `ADDRESS_HEADER` set, list only the proxies that set it: any
other trusted proxy would let a request through it name its own address. The
address is used only inside the hash. A day remembers at most 500,000 visitors; past
that, new ones are not counted until midnight.

A CDN in front serves what it has cached without asking dither, so those
requests are not counted: during a burst on one image, its counts show a few
hits for each file every ten minutes, and, where the CDN caches pages, a few
for its page every minute.

A referring site is the host of the `Referer` header, without its path or
query, and dither's own hosts are ignored; past the first 50 hosts in a day
for an image or album, the rest are counted together as other sites. A
link-preview fetcher (WhatsApp, Facebook, X, Slack, Discord, Telegram,
LinkedIn, Reddit, Iframely, Embedly) asking for a page counts once for that
fetcher, as a place the link was shared; the files it fetches next count
only their bytes, and a fetcher is never a view or a visitor. Requests carrying the owner's own session are not
counted at all; with the public pages on [a domain of their
own](#a-domain-of-its-own), which never receives the session cookie, the
owner's visits there are counted like anyone's. A private album is only ever
its owner's and is never counted.

No address, user agent, hash or cookie is written anywhere. The counts gather
in memory and are added to the database every minute, so the newest minute
may not show yet. The database's copy in the store is brought up to date for
them at most every 15 minutes, since a copy is of the whole database; any
other change copies it at once, counts included, and so does stopping, after
the last counts are written. Deleting an image or album deletes its counts. Prometheus's `/metrics` keeps its totals by kind
regardless.

## Storage

Images, uploads waiting for a worker, and copies of the database go to one
S3-compatible bucket, `STORAGE` (`s3://bucket`): Garage or MinIO in the
cluster, reached over plain HTTP with `AWS_ALLOW_HTTP=true`, or Cloudflare R2
or Hetzner Object Storage outside it. `memory:///` keeps them in memory
instead, for development, and forgets them when the process stops. The
database is SQLite in `STATE_DIR`. Two seconds after each burst of changes it
is compacted (`VACUUM INTO`), gzipped and written to the store as
`state/dither.db.gz`, with one copy an hour kept for three days. A node that
starts with no database restores the latest copy, and so does one whose
database is behind it: each copy carries a generation, so a disk an older run
left behind is told apart from the live one, and is kept beside the restored
database rather than deleted. The bucket is the only thing to back up: the
web process's disk holds uploads in progress, the database and a cache. One
replica is assumed, as with any SQLite service.

The database records an image's copies before they are written, and recording
the image claims them. An hourly sweep deletes copies whose record is an hour
old and unclaimed: a crash between storing and recording, or a delete the
store did not confirm. It never deletes a copy because no image names it, so
a database restored from an older copy leaves newer images in the store.

Uploads in progress are refused while the state directory's disk has less
than `MIN_FREE_BYTES` free, or by default 15% of its size, so they never fill
a disk the rest of the machine depends on: the kubelet starts evicting pods
at 10% free. A finished upload goes to the bucket, under `upload/<id>`, until
its job ends; a TIFF goes to `tiff/`, where it stays.

The bucket can have a cache on this machine's disk (`DISK_CACHE_BYTES`, in
`STATE_DIR/cache`): what was read or written recently,
kept whole, each object at most a quarter of the budget, the least recently
used going first. A read from it costs no round trip, and it keeps serving
what it holds while the bucket is unreachable, which matters when the bucket
is at home and the server is not. A miss is served from the bucket and
fetched to disk behind it; an upload is written to disk as it is stored,
since its owner looks at it next. It fills only while the state disk keeps
`MIN_FREE_BYTES` free, so that setting leaves room for it, and an upload short
of room takes its room back from the cache.

Requests for an image in neither cache wait for the first to fetch it,
rather than each fetching it, so a link shared widely costs the bucket one
read. A video is read in ranges and not held in memory: it is served from
the disk cache, which takes a new one as it is made, or else from the bucket.

### Moving to another bucket

```sh
# Copy everything, the database's copies included. It resumes if interrupted.
# Both buckets are read from the AWS_* variables, so they share an endpoint
# and keys; copy through a machine that reaches both.
dither copy-store s3://<from> s3://<to>
```

Then point `STORAGE` at the new bucket (in Kubernetes, the component's
`bucket`). Uploads made between the copy and the switch are not in it, so run
the copy again just after switching; it skips what is already there.

## Uploading

The web UI takes images from the file picker, dropped anywhere on the page,
or pasted. Each file goes in chunks of 4 MiB, three files at a time; a chunk
that fails on the network is sent again from wherever the server says it got
to, so a phone that loses signal halfway through a large photo loses seconds,
not the file. Chunks are small enough to arrive within Traefik's default
60-second read timeout on a slow connection. A batch keeps the order its
files were picked in, whatever order they finish in.

Finishing an upload checks what its first few megabytes can tell (what it
is, how large, and for a picture its pixels and the memory it needs), so a
file that will be refused is refused while its sender waits. Then it is
queued: its image's row is added as processing, at once visible in the
album, and its file stored in the bucket for a worker. Finishing runs in a task the
request only waits on, so a client that disconnects does not stop it, and
asking again reads how it ended.

### Processing

A worker, `dither worker`, makes uploads' copies: the web process decodes
nothing. Workers form a pool. Any number may run, on any machine that
reaches the web process's worker API, and all pull from one queue, so the
work goes to whichever has room. A worker holds neither the database nor
the store, nor any secret but the API's token: it asks for a job, fetches
the upload, makes it, sends back what it made and says how the job ended,
and the web process records it. In Kubernetes each worker is a Deployment of
its own (`createDitherWorker` in the Pulumi component), placed on whichever
node should do the work; without one, uploads queue and wait. `mise run dev` runs
one beside the server.

A worker fetches an upload from the bucket, and puts what it makes into it,
directly, at URLs the web process signs for that job alone and for an hour:
it holds none of the bucket's keys, and a worker beside the bucket moves
nothing across the network to the web process. What it puts goes aside first
(`work/<id>/<worker>/<variant>`); the web process checks its length and moves
it into place only while the job is still that worker's, and records the
original's length and SHA-256, which the worker computes. Without a bucket
that signs (memory), or when a worker cannot reach the bucket or it refuses
the URL, the worker API carries the bytes both ways instead.

### Moving off a directory store

Versions before 0.10 could keep images in a directory. `dither copy-store
file:///data/objects s3://<bucket>` copies them into a bucket, with the
bucket's `AWS_*` variables set; then set `STORAGE` to the bucket. Uploads an
earlier version left waiting for a worker are moved into the bucket when the
web process starts.

The worker API (`web::work`) is served on a port of its own
(`WORKER_ADDR`), never through the ingress. Anywhere but loopback it
requires `WORKER_TOKEN`, which workers present. A worker asking for a job is held until one is waiting, so a
queued job starts at once without polling.

The queue is the database. A worker claims a job with a lease it renews while
it works, so a worker that stops leaves its jobs for the next once their
leases lapse (a minute), and one stopped by a signal gives them back at
once. A worker reports a job's progress every second as it moves, which the
album page shows as it happens, and each report renews the lease; a renewal
refused (the image was deleted, or the lease lapsed and another worker took
the job) stops it. A job that fails on this side is tried again later, three times; one
whose file is at fault fails at once. Pictures are made one to a core
(`PICTURE_WORKERS`) under a budget of memory (`PROCESS_MEMORY_BYTES`), each
one's share worked out from its header in bytes rather than pixels: a 16-bit
PNG decodes to twice an 8-bit one's size, and a photo turning upright needs a
second copy. Videos are made one at a time (`VIDEO_WORKERS`), each
on a thread per core (`VIDEO_THREADS`) at a lower priority than the pictures.

The database counts the bytes that arrived and the file on disk holds them.
Where the two disagree (a disk restored without an upload's file, or a crash
before its last bytes reached the disk), the file wins: the count drops to
what it holds and the client sends the rest.

The same JSON API serves anything else that wants to upload:

```text
POST   /api/albums                 {title?}                 → {id, href, api, uploads}
POST   /api/albums/{id}/uploads    {files: [{name, size, type?}], as_recorded?} → {uploads: [{id}], chunk}
PUT    /api/uploads/{id}           Content-Range: bytes a-b/size, the bytes → {received}
GET    /api/uploads/{id}                                    → {received, size, image?, error?}
POST   /api/uploads/{id}/finish                             → {image: {id, page, file, thumb, processing, …}} | {error}
DELETE /api/uploads/{id}
```

A file's `type`, the browser's MIME type, holds a video to the video limit
rather than the image one; the bytes decide what a file is when it finishes.
A video finishes `processing`, and what is kept of it follows.

Every request needs a session and, if it writes, an `X-Dither` or
`Datastar-Request` header. A chunk answered 408, 429 or a 5xx other than 507
is worth sending again, from the `received` that `GET` reports; a 409 carries
it. Other answers are final.

### The app's API

The app (below) reads and changes the library through the same API, signed in
with a token rather than a cookie:

```text
POST   /api/session                {username, password}     → {token, expires, account}
POST   /api/session/renew                                   → {token, expires, account}
DELETE /api/session                                         ends the session
GET    /api/me                                              → {account, version, public_url, links, limits}
GET    /api/albums                                          → {albums: [{id, title, thumb, href, uploads, share, …}], usage}
GET    /api/albums/{id}                                     → {album, images: [{id, status, progress?, share, …}], views}
PATCH  /api/albums/{id}            {title?, description?, private?}
DELETE /api/albums/{id}
PUT    /api/albums/{id}/order      {ids}
PUT    /api/albums/{id}/cover      {image}
GET    /api/images/{id}                                     → {image, views}
PATCH  /api/images/{id}            {caption}
POST   /api/images/move            {ids, to?, title?}        → {moved, album, href}
POST   /api/images/delete          {ids}                     → {deleted}
GET    /api/changes                                         event: change {seen, mine, progress}
```

The token is a session like a browser's: thirty days, ended by signing out,
a new password or the account's deletion, and sent as `Authorization: Bearer`.
In its last week `/api/session/renew` gives a new one of thirty days (before
then it answers with the token it was sent); the old one is left to run out,
so an answer lost on the way signs nothing out. The app asks as it opens and
twice a day while it runs, so one opened or left running stays signed in.
Renewed as it opens, it ends the old session once the new token is kept;
renewed while running, it leaves the old one to run out within the week, so
an upload or the change feed already using it is not cut off. Only a token is
renewed, never a browser's cookie.
A request with a token is never a page load, so it needs the `X-Dither` header
to write as any other. `/api/changes` is a stream that says when something of
the account's changed and how far each video being made has got, so an app
reads again when told rather than on a timer.

## The app

`app/` is dither's app, a Cargo workspace of its own: `dither-client`, the
API, the uploader and the conversions, with no UI; and `dither-gui`, the
window, drawn with kōan's
[koan-kit](https://github.com/radiosilence/koan/tree/main/crates/koan-kit) on
GPUI. It does what the web UI does (albums, uploads, captions, share links,
privacy, moving and deleting; tiles reordered by dragging, pictures turned
with ← and →), and does some of the server's work before sending:

- **Videos are converted here** into exactly what the worker would make of
  them: H.264 High at the worker's quality, no larger than it allows, HDR
  tone-mapped, AAC stereo, in an MP4 with nothing but the streams. The worker
  then finds the file one it can keep and only remuxes it and makes its
  poster. A video it could already keep, or one sent as recorded, goes as it
  is. Without ffmpeg on this machine, or with *convert videos on this
  computer before sending* off in Settings (`[encoding] convert_videos =
  false`; on by default), videos go as they are and the server converts them.
- **HEIC and AVIF become JPEG**, which the server would refuse, whatever the
  settings say.

Uploads go as the browser's do, three at once in the order picked, resumed
from what the server holds after a dropped connection. The token is kept in
`config.local.toml`, readable by this account alone; the password is not
kept. Settings are layered as kōan's are: `config.toml`, then
`config.local.toml`, then `DITHER_APP_<SECTION>__<KEY>` variables.

```sh
cd app
cargo run -p dither-gui                         # the app
DITHER_APP_DEMO=1 cargo run -p dither-gui       # on made-up albums, no server
cargo run -p dither-gui --example shot -- out.png   # a page drawn offscreen (DITHER_APP_ROUTE picks it)
DITHER_PASSWORD=… cargo run -p dither-client --example send -- <server> <user> <title> <files…>
```

On Linux it needs the display servers' and font libraries to build
(`libxkbcommon-dev`, `libwayland-dev`, `libfontconfig-dev` and the XCB
headers). On a Mac, `mise run app:bundle` makes `app/target/bundle/dither.app`
and `dither.dmg` (it needs Xcode's Metal toolchain; `cargo run -p dither-gui
--features runtime-shaders` needs only the Command Line Tools). CI builds the
DMG on every change to the app, as the run's `dither-macos` artifact: signed
with the Developer ID once `MACOS_CERTIFICATE_P12` and
`MACOS_CERTIFICATE_PASSWORD` are secrets, and on main notarised once
`APPLE_API_KEY_P8`, `APPLE_API_KEY_ID` and `APPLE_API_ISSUER_ID` are; ad hoc
until then. The app finds Homebrew's ffmpeg when opened from Finder.

The same app runs on iOS 26 and iPadOS 26 (`app/ios`): a Swift `main` that
hands over to the Rust library, linked as a static library. On a Mac with
Xcode and XcodeGen, `mise run app:ios-lib iphonesimulator`, then `mise run
app:ios-project`, makes `app/ios/Dither.xcodeproj` to build and run; `mise run
app:testflight <build>` archives and uploads with an App Store Connect key. CI
builds it for the simulator on every change to the app and keeps screenshots
of the demo albums (`dither-ios-shots`); on main it sends a build to
TestFlight once the App Store Connect key's three secrets and the
`APPLE_TEAM_ID` variable are set, signing as kōan's CI does
(`IOS_CERTIFICATE_P12` and `IOS_CERTIFICATE_PASSWORD`, when set, keep it from
making a certificate each run). On a phone, upload chooses from Photos
through Apple's picker, which runs outside the app and so asks for no access
to the library. It hands over Photos' compatible copies, a HEIC photo as a
JPEG and an HEVC video as H.264, which the server only checks; with videos
kept as recorded it hands over the originals instead, and the app makes a
HEIC a JPEG with ImageIO. The copies are the app's, deleted once each is sent
or put away, and what Photos could not hand over (an iCloud original while
offline) is said. "from files" beside upload opens the Files app. The app
runs no ffmpeg there, so the setting for converting videos here is not
offered. "Share → dither" from Photos or another app (`app/ios/Share`)
copies what it is handed into the `group.cc.blit.dither` app group, shows
"opening dither…" and opens the app at the share
(`dither://shared/<share>`); where iOS will not open the app it says to open
it, and an app already open is told anyway. Once signed in to an account
that writes, the app makes the share an untitled album and starts sending
it at once, and opens its compose screen ("new post"): each picture or
video as it arrives, with its upload's progress, each one able to be taken
out; a new album, the default, with a title and a caption for one picture
or video or a description (Markdown) for several; or one of the account's
albums, newest first, with a caption for one thing. Post lands on the new
album at once, and on the picture or video once it is up when it is the
only one; into one of the account's albums, what was sent moves there once
it is all up, and the album is shown. Discard, after asking, stops the
uploads and deletes the album with whatever was sent. A share stays in the
app group until it is posted, marked with its album and, once posted, with
what it was posted as, so one iOS stopped halfway goes on at the next
launch: into its album as asked, or back on the compose screen if it was
not posted yet, as is one that arrived while signed out. An unposted album
says "finish posting". While anything is being sent the app holds a
background task, so leaving it does not stop an upload at once; iOS ends
that after a while, and the rest goes when the app is next in front. On a
picture or video's page "share" hands its page's address and its file (the
display copy, a video's MP4, fetched when asked, with its progress and a
stop) to the share sheet, so an app that posts links gets the address and
one that posts media the file; a fetch that fails, runs past five minutes
or is stopped hands over the address alone, and "share link" always does.
While the server is still making it the page says so with its progress, is
read again every five seconds while it shows, and offers the file once it
is made. A public album's page has "share" for its address. A share is sent as it came: a
HEIC is made a JPEG with ImageIO, and a video goes to the server as any
video from a phone does. The sign-in offers dither.win's saved passwords from
the system's AutoFill or a password manager: the app claims
`webcredentials:dither.win`, and the server answers
`/.well-known/apple-app-site-association` naming the app.

## The web UI

Pages are drawn on the server and patched in place by
[Datastar](https://data-star.dev): a live stream redraws an album's grid as
uploads land or another device reorders it, sending a part only when it
changed. Titles, descriptions and captions save as they are typed. Images are
reordered by dragging (on a touch screen, hold a tile to lift it), ticked
for moving, deleting or making the cover in the kit's selection, whose bar
sits at the foot of the window, and opened in a viewer with their caption and the
links to share them by (page, file, Markdown, BBCode, HTML). The look is
kōan's: [koan-kit-web](https://github.com/radiosilence/koan/tree/main/koan-kit-web)'s
components write the controls' markup (buttons, fields, the page's one
question before a delete, the selection and its bar, notices, meters, copy fields, the video player's
buttons and the ensō it shows while it waits) and its stylesheet draws them, so dither draws them as kōan's other servers do,
in the kit's mint accent; `styles/app.css` holds only dither's layout and its own components.

Moving between the signed-in pages loads them in place, Back and Forward
included, and the address changes only once the new page has arrived, so a
page that fails to load leaves the address and the page as they were. A
request that fails says so over the page; one refused because the session has
ended goes to the sign-in page.

## Signing in

Accounts are dither's own, through
[koan-auth](https://github.com/radiosilence/koan/tree/main/crates/koan-auth),
kōan's accounts and sign-in as a crate. Nobody signs up: an admin makes an
account, with a username and a role, and sends its owner an invite link, with
which they choose their password. Each account has albums of its own and sees
nobody else's. An admin also manages the accounts on `/accounts`; a read-only
account signs in and sees its albums, and changes nothing but its own password.

Everyone changes their own password on `/account`, giving the current one, five
tries a minute. The browser it is changed from stays signed in, and every
other session ends; a reset or a change made elsewhere meanwhile wins.

A server with no account asks for its first admin on `/setup`, with a code it
writes to its log at start. Whoever reached an empty server first would
otherwise become its admin, and its database can be empty for a worse reason
than a new install: a bucket with no copy to restore starts a fresh one.

An invite is signed with `SIGNING_KEY` and names the account and a mark of its
password, so choosing a password spends it, and it lapses after a week.
Inviting an account again changes nothing; resetting its password signs it out
everywhere and withdraws every link sent before, which is how a link that went
to the wrong place is taken back. The key is kept out of the database, whose
copies sit in the bucket: with both, anyone who could read the bucket could
forge an invite for any account. The link carries the invite in its fragment,
which browsers never send, so no log holds it.

Passwords are stored as argon2id hashes. Every sign-in goes through one
verifier, which runs a few argon2 checks at once, refuses an address's
eleventh try in a minute, and refuses an account's sixty-first failure in a
minute from anywhere but the networks it signed in from in the last week. The
address is what the proxy in front reports (see `TRUSTED_PROXIES`), believed
only from a private, loopback or trusted peer, else the peer's own. Sessions are
opaque ids in `__Host-` cookies, stored hashed, and last thirty days; a new
password, a deleted account or signing out ends them, and the account's role is
read with every request. A live page whose account changes stops and picks up
the change when it next asks.

## A domain of its own

`PUBLIC_URL` is what share links name. Set it to a different host from
`APP_URL` and requests for that host reach the public pages and images only:
no sign-in, no session, no app routes, and a front page that says nothing.
The session cookie is scoped to the app's host, so the public domain never
receives it.

The domain is still linkable to whoever runs it by its address (it resolves
to the same server as everything else there) and by any public configuration
naming it. Serving it through a CDN that hides the origin, and keeping its
name out of public repositories, closes both.

## Security notes

- Every route behind sign-in sits under one session layer; every write needs
  a header a cross-site form cannot set, beside `SameSite=Lax` cookies.
- Each query that changes something takes the owner and checks it in the same
  statement: a request naming someone else's album changes nothing and reads
  as not found.
- Image files are served with their sniffed type, `nosniff` and
  `Content-Security-Policy: default-src 'none'; sandbox`, so no browser treats
  one as a document. Pages forbid inline script and style; public pages allow
  only the player's own script, and load it only where there is a video. The
  app's policy and the other headers are askama_datastar's
  `SecurityHeaders`; the public pages and the files set stricter policies of
  their own.
- A test draws every page and live stream with markup-shaped titles,
  descriptions and captions, and askama_datastar's escaping guard checks each
  is escaped exactly once and that none of the templates' own markup is.
- ffmpeg, which parses uploaded videos, runs as a separate process told the
  container it reads, limited to the file protocol and a list of decoders,
  at a lower priority, with a time limit, and confined by Landlock, seccomp
  and resource limits to the files it was given (see *Videos*).
- The web process decodes nothing: every picture is made by the worker.
- A video is kept without converting (already H.264 that plays everywhere,
  converted by the app, or sent as recorded) only once ffmpeg has decoded
  every frame and its sound without a single error; otherwise it is
  converted, so what is served is always either pictures that decode or
  ffmpeg's own encoding of them, and the owner of one sent as recorded is
  told. Nothing but the streams survives a remux.
- Sign-in forms prove they came from this origin the way a browser does
  (`Sec-Fetch-Site`, or an `Origin` naming the host), and every password check
  is limited per address and per account (see *Signing in*).
- A deleted account's albums go with it, through the same deletion as an
  album's, so its images' copies are recorded and swept from the store.
- A file's type is decided by its signature, never by its name or the type
  the browser claims. Decoding is limited in pixels and allocation.
- A 404 is never cached, since a private album's files are missing to
  everyone but their owner, who would otherwise be shown a 404 a shared cache
  kept from someone else's request.
- Files in an album that is not private are cached by browsers for a year and
  by shared caches (a CDN in front) for ten minutes, so making an album
  private or deleting an image stops it being served within ten minutes. A
  private album's files are never cached.
- Signing out is a link, which another site cannot follow on someone's
  behalf: a navigation the browser says came from elsewhere is ignored.

## Configuration

Read from the environment at start; a missing or malformed value fails
startup.

| Variable | Default | |
|---|---|---|
| `APP_URL` | `http://<BIND_ADDR>` | Where the app is used and signed in to. |
| `PUBLIC_URL` | `APP_URL` | What share links name. |
| `SIGNING_KEY` | — | The Ed25519 key invites are signed with: 32 random bytes in base64 (`openssl rand -base64 32`), or PKCS#8 PEM. Required unless `BIND_ADDR` is loopback, when each run makes its own and its invites end with it. A new key withdraws every invite already sent, and nothing else. |
| `STORAGE` | required | The bucket (`s3://bucket[/prefix]`, with the `AWS_*` variables), or `memory:///` for development. A worker does not use it. |
| `AWS_ENDPOINT`, `AWS_REGION`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` | — | For an `s3://` store. R2's region is `auto`. |
| `STATE_DIR` | `data/state` | The database and uploads in progress, on a local disk. |
| `MIN_FREE_BYTES` | 15% of the disk | Uploads in progress are refused below this much free space on the state directory's disk, and no file ffmpeg writes may take a worker's disk below it. |
| `MAX_UPLOAD_BYTES`, `MAX_PIXELS` | 64 000 000, 100 000 000 | Per image. |
| `PROCESS_MEMORY_BYTES` | 1 GiB | Memory a worker's pictures take at once. A picture that needs more alone is refused when its upload finishes. |
| `CACHE_BYTES` | 256 MiB | Recently served images kept in memory. |
| `DISK_CACHE_BYTES` | 0 | With a bucket, images kept on this machine's disk as well; 0 for none. |
| `TRUSTED_PROXIES` | unset | Comma-separated addresses or CIDR ranges of a CDN in front, passed over in `X-Forwarded-For` when counting visitors. |
| `ADDRESS_HEADER` | unset | The header a trusted proxy puts the client's address in (`CF-Connecting-IP`), read only on requests from `TRUSTED_PROXIES`. |
| `VIDEO` | `auto` | `auto` takes videos when ffmpeg and ffprobe run; `on` fails startup without them; `off` takes none. |
| `FFMPEG`, `FFPROBE` | `ffmpeg`, `ffprobe` | The tools, by path or on `PATH`. The image sets both. |
| `MAX_VIDEO_BYTES`, `MAX_VIDEO_SECONDS` | 1 000 000 000, 1800 | Per video. |
| `VIDEO_THREADS` | one per core | Threads an ffmpeg run uses, filters included. Cores are those the process may use, so a container's CPU limit counts. A conversion's memory grows with them, beside `PROCESS_MEMORY_BYTES`: from a 4K source about 1.5 GB on 2 threads and 3 GB on 16, from an 8K one 2 GB on 2 and 3.5 GB on 8. Raise a worker's memory limit with its cores, or set this lower. |
| `PICTURE_WORKERS`, `VIDEO_WORKERS` | one per core, 1 | Jobs a worker makes at once. `VIDEO_WORKERS=0` leaves videos to other workers. |
| `WORKER_ADDR` | `127.0.0.1:8081` | Where the web process serves the worker API. Anything but loopback requires `WORKER_TOKEN`. |
| `WORKER_TOKEN` | none | What workers present to the worker API. |
| `QUEUE_URL` | `http://127.0.0.1:8081` | Where a worker reaches the worker API. |
| `BIND_ADDR`, `METRICS_ADDR` | `127.0.0.1:8080`, none | `/metrics` (Prometheus) is on a port of its own when set. |

## Development

```sh
mise run dev     # http://127.0.0.1:8080, empty each run: /setup with the code it logs
mise run check   # fmt, clippy, tests, the Pulumi package, the stylesheet, the script's types, changelog, versions
mise run web:css     # after changing styles/, a template's classes or class strings in src/
mise run i18n    # after changing a template's words
```

The stylesheet is compiled by Tailwind and committed, because the binary
embeds it; building dither needs no Node. `mise run web:css` compiles it with the
kit's stylesheet from the koan-kit-web source `Cargo.lock` names, which
`mise run kit` links as `styles/kit`, so the markup the components write and the
rules that draw it come from one release; a kit bump is `cargo update -p
koan-kit-web` and `mise run web:css`, committed together. The typeface is served
from the crate. `mise run web:css` runs the kit's kit-check first, which fails on
classes outside the look: Tailwind's palette, radii, shadows and type sizes
are removed by the kit, so a leftover would compile to nothing and lose its
style without an error.

The browser's script is TypeScript (`browser/app.ts`). Building strips its
types with oxc (`build.rs`) and embeds the result, so a build needs no Node
either; `mise run js` typechecks it with typescript-go, as CI does.

### Words

Every word a page shows is a gettext message in a template: `{{ __("…") }}`,
`{{ __p("context", "…") }}` where the same English means different things, and
`{{ __n("%{count} image", "%{count} images", n) }}` for plurals, through
[askama_gettext](https://github.com/radiosilence/blit/tree/main/crates/askama_gettext).
The English is the message id, so en-GB, the only locale for now, needs no
catalogue at run time. The script's words come from the layout's
`<template id="copy">`, keyed by name and rendered the same way, so they are
in the catalogue too. A line with a count comes once for each plural form of
the language, rendered at a count in that form, and the browser files each
under the category `Intl.PluralRules` gives its count.

Two things are not translated yet: the API's error text, which the uploader
shows as the server words it (an API's answers serve any client, so wording
them per language means answering with a code a client words), and the
formatting of numbers, sizes and times, which the server and the script do
the same way for every language.

`locales/en-GB/messages.po` collects every message with where it is used; a
test fails while it is out of date, and `mise run i18n` rewrites it. Adding a
language is a catalogue beside it, its code in that test's list, and loading
and choosing it per request.
