# Architecture

dïther is one binary that runs as a web process (`serve`) and as workers
(`worker`). The [README](README.md) describes what it does; CLAUDE.md the rules
that hold the design together. This document describes how the parts work.

## Libraries

Everything a person has is in a library, and every account has one. The rows that
matter are:

| Table | |
|---|---|
| `libraries`, `members` | A library, the number of its latest change, and the accounts in it. |
| `photos` | One photo or video: what its files say of it, what is shown of it, and when it went in the trash. |
| `files` | Each file of a photo as it arrived: its role (original, sidecar, edit or export), format, name, size and SHA-256. |
| `edits` | What has been set on a photo since: a caption or an effect, by whom, and by which program if by one. |
| `albums`, `album_photos` | Albums and what they list, in order. |
| `shares` | An address anyone can open, for one album or one photo. |
| `cameras`, `imports` | What a photo was taken with, and the act that brought it in. |
| `paired_cameras` | The cameras that send photos by themselves, each with the account that paired it. |
| `jobs` | What the workers have to do. |
| `deletions` | What has gone, for a client that was away. |

**Files are only ever added.** A new version of a sidecar or an edit names the file it
replaces, and an original replaces none. Two files of an upload are of one photo when
they are from the same folder and their names differ only in the extension. A file
whose SHA-256 the library has already is not kept again, and what was to join it joins
the photo it is a file of (`db::files::same`). A client that hashes first is told so
as it declares the file, and sends nothing. A version since replaced can come again,
as the newest.

A file is an edit when its sender says so, or when it has the name of a file the camera
made of that photo and other bytes. A sidecar with none of its photo's files beside it
is matched by name (`db::files::named`), and only where one photo has the name, since
cameras count from one again.

**What a file says is read once and stays** in `photos.said`. A caption or an effect
set later is a row of `edits`, and the photo's own columns hold the outcome, which is
what is shown and sorted by. A program may replace what a program set, but not what a
person did.

**Every statement names the library through its members**, so a read or a write of
something in another library finds nothing. A test sends every route ids from another
library (`web::tests::library`).

**Every write takes the library's next change number** and marks the rows it touched
with it, in one transaction (`db::Write`). A client that has everything up to N asks
for what came after, which is the rows with a higher number and the deletions since. A
long answer is cut at a change number, so asking again from it misses nothing.

## Uploads and workers

A browser sends a file in 4 MiB chunks, three files at a time. Chunks are small
enough to arrive within Traefik's default 60-second read timeout on a slow
connection, and one that fails is sent again from wherever the server says it got
to. The database counts the bytes received and the file on disk holds them; where
they disagree after a crash or a restore, the file wins and the client sends the
rest.

Finishing an upload tells the file's format from its first bytes, stores it in the
bucket as it came, under `f/<file>`, and adds its row, with the photo's if it is the
first of its files. This runs in a task the request only waits on, so a client that
disconnects does not stop it.

The database is the queue. A photo has at most one job, and a file that arrives for it
while the job is being done has it done again. Jobs are handed to libraries in turn, so
an import of thousands of photos into one does not hold up another. A worker asks the
worker API (`web::work`, on `WORKER_ADDR`) for a job and is held until there is one. It
says what it can make (`format::Task`), since a HEIC takes ffmpeg and a video a slot of
its own, and is given nothing else. It claims the job with a one-minute lease, which each progress report renews, so a worker
that dies leaves its job to the next. A refused renewal means the photo was deleted or
another worker has the job, and stops the work. A job that fails through no fault of
its files is tried three times. When no worker that makes a job's kind has been heard
from for ten minutes, the jobs waiting for one fail and the library is told why; a job
behind others in a working queue waits as long as it takes. A photo that failed keeps
its files, and can be tried again.

A worker holds no bucket keys. It reads the photo's files and writes its copies at URLs
the web process signs for that job alone, valid for an hour. Copies land under
`work/<job>/<worker>/<variant>`, and the web process moves them into place only
while the job is still that worker's. When the bucket cannot sign, or the worker
cannot reach it, the worker API carries the bytes instead.

A copy is kept under a key made of its kind, the file it was made of and the version of
how copies are made (`store::RECIPE`), so the bytes under a key never change. Its
address names the same, which is what lets browsers keep it for good; an address
without it is kept for ten minutes.

Pictures run one to a core within `PROCESS_MEMORY_BYTES`. Each one's share is
worked out from its header in bytes rather than pixels, since a 16-bit PNG decodes
to twice the size of an 8-bit one. A TIFF is not shown if it has more than 524,288
strips or tiles, whose list is held in memory, or unpacks to far more than its
picture.

### What is shown of a photo

A worker makes the copies from the picture among a photo's files when there is one, and
otherwise from what its raw holds; a video beside either is kept as a file of the photo
(`db::files::shown`). dïther develops no raws: cameras put a JPEG in
theirs, usually at full size, which is found by how a JPEG begins and a header that
makes sense (`raw::pictures`), since every maker keeps it somewhere else. Phones' DNGs
can hold only a picture already demosaiced, which is given a plain development
(`media::developed_tiff`).

HEIC and AVIF are decoded by ffmpeg, as videos are and as confined, into a JPEG.
Phones store them as a grid of tiles, which ffmpeg puts together.

What a photo's files say of it is read by `details`, which finds the TIFF directory
every format carries somewhere and seeks out the few values it wants. A sidecar's word
comes before the original's. Nothing in it can fail: it is written for files from
strangers, so what makes no sense is left out.

### Maps

`maps` lays a small map out from OpenStreetMap's pieces: whole-number offsets, so none
of them show a line between them, in an SVG on a page and by position in the app. The
server fetches the pieces, two at a time, and serves them from its state directory at
`/maps/{x}/{y}.png` to the libraries that have not hidden maps, so no browser or app asks
OpenStreetMap for anything. A piece's address says roughly where a photo was taken, so
it is left out of the log.

### Link previews

A preview picture is a JPEG at most 1200 pixels wide and 300 KB: WhatsApp shows
nothing for a larger one, and not every fetcher reads WebP. An animated picture
under 5 MB is its own preview. `robots.txt` allows every crawler, since some
preview fetchers obey it; `noindex` is what keeps pages out of search engines.

### Video

The target is 8-bit SDR H.264 (x264 at CRF 18) within level 5.2's 4096×2304 frame,
beyond which hardware decoders refuse a video. A video is kept without converting
only once ffmpeg has decoded all of it without an error. A remux keeps the first
video and sound streams and strips SEI messages, where some cameras write the time
or their location.

ffmpeg parses untrusted files, so it is confined twice. Its own options name the
container, allow only the file protocol and the decoders phones and cameras need,
and set a time limit. A file exploiting a bug in ffmpeg would ignore those, so the
kernel confines it too. Landlock lets it read only the programs' directories and
its input, write only in its working directory, and use no TCP. seccomp refuses
sockets, `ptrace`, new namespaces and interfaces such as io_uring and BPF. Resource
limits cap the size of its files. It gets none of the worker's environment, and the
worker keeps its own memory out of `/proc`.

## Storage

The bucket holds every file as it arrived (`f/`), the copies made of it (`c/`, `t/`,
`d/`, `p/`: clean, thumbnail, display and preview) and copies of the database.

The database is SQLite in `STATE_DIR`. After a burst of changes it is compacted,
gzipped and written to the bucket as `state/dither.db.gz`: two seconds after while that
is quick, and up to a minute after once the database is large, so that copying takes no
more than a tenth of a long import. View counts alone cause a copy at most every 15
minutes. Each copy carries a generation, so a
server whose database is older than the bucket's restores the newer one and keeps
the old one beside it.

An object is recorded in `strays` before it is written, and recording the file or the
photo it belongs to claims it. An hourly sweep deletes what is left unclaimed for an
hour by a crash, or by a delete the store did not confirm. It never deletes an object
merely because no row names it, so restoring an older database loses no newer photos.
The sweep also empties the trash of what has been in it for thirty days.

Recently served pictures are cached in memory (`CACHE_BYTES`) and optionally on disk
(`DISK_CACHE_BYTES`), which keeps serving what it holds while the bucket is
unreachable. No object takes more than a quarter of the disk cache. Concurrent
requests for an uncached picture wait on one fetch. Videos are read in ranges, from
the disk cache or the bucket, and never held in memory.

Uploads are refused below `MIN_FREE_BYTES`, by default 15% of the disk, because the
kubelet starts evicting pods at 10%. The cache gives up its room to an upload that
needs it.

A 404 is never cached, since an album made public again answers at the same addresses.

## Shares

Everything given to someone without an account is served through a share, at an address
that names it (`/a/<share>/…`, `/<share>`), so ending a share or making its album
private ends all of them. A photo's own id is no public address.

A share gives a photo's clean copy. The library's own addresses (`/photos/<id>/…` for
copies, `/files/<id>` for files as they came) need a session. A share set to include
metadata or offer the originals also serves files as they came, at `/o/<share>/<file>`,
each request of which is checked against what the share gives at that moment. Turning
the setting off therefore ends those addresses, without changing what any other address
serves. Raws and other files that are not pictures are given only by a share that offers
the originals.

The clean copy is made along with the thumbnail when a photo arrives, rather than when it
is first shared, so a link works as soon as it is made.

## View counts

Every GET of a public page or file adds to a count of hits and bytes by kind, per
share, photo and UTC day. A `304` is not counted. Counts gather in memory and
are written every minute.

A view is a page, or an original or display copy opened on its own or embedded
elsewhere. A file fetched by one of dïther's pages belongs to that page's view,
which the `same-origin` referrer policy shows without telling other sites anything.
A video played in ranges counts once, from a range that starts the file and is more
than the few bytes Safari probes with. Link preview fetchers are counted separately
and are never views.

A visitor is the SHA-256 of a salt, the client's address and its user agent. The
salt is replaced at UTC midnight and on restart, so someone seen on both sides of
either counts twice. An album's totals are those of its shares, and a photo's those of
its own and of every album's share it was seen through. Counts go with their share. A
day stops counting new visitors at 500,000, and names 50 referring hosts per share and
photo, grouping the rest.

The client's address is the last `X-Forwarded-For` entry outside
`TRUSTED_PROXIES`. `ADDRESS_HEADER` is read only when the last entry is a trusted
proxy, so a request that skipped the CDN cannot choose its address. Sign-in limits
use the same address, but believe it only from a private, loopback or trusted peer
and otherwise use the peer's own.

## Signing in

Accounts come from
[koan-auth](https://github.com/radiosilence/koan/tree/main/crates/koan-auth).

The first admin needs a code from the server's log, since whoever reached an empty
server first would otherwise own it, and a server can be empty because there was no
copy to restore.

An invite is signed with `SIGNING_KEY` and names a mark of the account's current
password, so choosing one spends it. The key stays out of the database, whose
copies sit in the bucket: anyone reading the bucket could otherwise forge invites.
The link carries the invite in its fragment, which browsers do not send, so it
reaches no log.

The app signs in through the browser (`web::authorize`): OAuth's authorization code
grant with PKCE, for one client that needs no registering. The page always asks before
it answers, since any program on the device can open it, and it answers only to that
device: the app's URL scheme, or a loopback port. A code is kept in memory for a minute
beside the browser's session it was approved from, and the app's is opened only while
that one lasts, in the same transaction. The app handles no password, so a password
manager works as it does on the web, and what the sign-in page asks for can change
without the app.

What an account has beside its password is koan-auth's `second_factor`, and every
sign-in goes through `db::factors`, where the transaction that opens a session is the
one that found the password unchanged since it was checked, no second step asked for, or
the answer to it right. An invite sets a password and does not go round the second step
either. Between the password and the second step the sign-in is a ticket in memory
(`web::Waiting`), good for five minutes, five answers and as long as the password stays
the same; wrong codes are also counted per account, by the minute and in a row, and
after a hundred in a row only a passkey or an admin helps. A passkey by itself has to
say that it checked who is using it.

Account changes none of this for a session alone, which somebody may have come by from
an unlocked screen: a passkey of theirs would outlast the session, and a new password
too. The password is typed first, `auth::confirmed` remembers that of the browser for ten
minutes, and the transaction that makes the change compares the account's password with
the one that was typed. The secret of an app being set up is in the answers to those
actions and never on the page as it loads.

Adding the first second step ends every session of the account, since a password alone
opened them, and removing the last ends them too. The browser that did it is given a new
one in the same transaction. The secrets of authenticator apps are sealed under a key made
from `SIGNING_KEY`, so a copy of the database does not hold them; recovery codes are kept
as digests.

Sessions are opaque ids, stored hashed, in `__Host-` cookies for thirty days; the
account's role is read on every request. Sign-in allows an address ten tries a
minute and an account sixty failures a minute, the latter not applied to networks
the account signed in from in the last week.

## Cameras over Wi-Fi

`crates/c2c` stands in for Frame.io's Camera to Cloud, which some cameras upload to by themselves. It has four parts: a name server that answers for `api.frame.io` and refuses every other name, a root certificate for the camera and the one certificate it signs, the TLS listener, and Frame.io's published API for devices. It knows nothing of dïther: who a camera belongs to and what becomes of a file are its `Host`'s to say.

**The root's key is never written down.** It signs the server's certificate and is forgotten, so a camera that trusts the root trusts nothing but this one server. The root is limited to names under `frame.io`; another copy of it, without the limit, is for a camera that does not understand one.

**A camera has one key**, kept here as its SHA-256. Frame.io replaces a camera's tokens at every renewal, and a camera that misses the answer has to be paired again, which over a phone's connection would be often. The key only lets files in, and stops working when the camera is unpaired.

**A file is acknowledged once the host has it.** Parts arrive in any order and are kept on disk, so a restart loses none. The last part's answer waits for the file to be taken, and a failure there has the camera send that part again. Taking a file is a task of its own, so a camera that hangs up does not stop it half way, and the note that it was taken means that a part sent again is not a second file.

**What a camera sends is an upload like any other**, sent as whoever paired it and only while that account may write to the library (`src/cameras.rs`, `db::cameras`). It has no browser to group its files, so a file joins the last photo of the same import and folder whose name differs only in the extension. It does not if that photo has a file of that very name, since cameras use their names again, or has been thrown away. An import ends when a camera has sent nothing for twelve hours. A file dïther does not take is refused as it is offered; one that turns out not to be a photo is acknowledged and dropped, since the camera would send it for ever, and the Cameras page says so until that file is kept. A video is kept even while no worker is there to convert it, because a camera that is refused one does not offer it again. A server that is stopping takes no more files, so everything a camera was told had arrived is in the last copy of the database.

**The certificates are in the state directory**, made at first start, and not in the database, whose copies in the bucket must not be enough to speak as the server.

**It can stand behind a proxy** that passes TLS on by the name asked for. The PROXY protocol's header then says where the camera is, which the limits below go by, and a connection without one is closed.

**Its port is open to anyone**, since a camera away from home comes from any address. Connections are counted in all from the moment they open, and by address, one that says nothing for a minute is closed, and an address has five codes in use at most. A code pairs one camera once. What the host is told of a request it does not know has any key taken out.

## Picture effects

An effect is an edit of a still photo: its name, a dot size and a JSON object of adjustments. The filters are one crate, `app/effects`, which the app links, the server's build compiles to WebAssembly for the browser, and the server itself uses only for the names and limits it checks. The server and its workers never run a filter, and direct files and link previews retain their original colours.

A dither pattern does not survive being scaled: resampled by a fraction, its dots beat against the pixels in bands. So nothing scales one. `Look::plan` takes the device pixels the picture covers and gives the raster to reduce the picture to, with a whole number of device pixels to each dot, and `Look::render` returns pixels to draw one for one. The raster is therefore the machine's resolution to the nearest whole multiple, and never finer than the display. The browser draws again when a canvas changes size, and holds only the canvases near the window, since an album's are as large as its pictures. The app asks for its exact size too, and shows the last drawing until the next is ready.

`machine` holds what each machine could show. Pocket uses the [Game Boy Camera](https://eldred.fr/pandocs/Gameboy_Camera.html) 128×112 image area and a 4×4 matrix with evenly spaced Bayer thresholds; its green tint is illustrative. The machines that chose their palette from a larger range get one by [median cut](https://www.cse.iitd.ac.in/~pkalra/col783-2017/p297-heckbert.pdf). Those that held few colours to a tile or character are fitted in two steps: the palettes are made (or, where the hardware fixed them, listed), and each cell takes the one that serves it best, judged on pixels pushed up and down by an ordered pattern, so that a flat shade asks for the colours either side of it. HAM is encoded as the hardware decodes it, each pixel a palette colour or its left neighbour with one channel changed. The small fixed palettes are given a more saturated picture, since the nearest match to a pale colour is otherwise a grey.

`halftone` grows round dots on an angled screen. A dot's edge fades over the pixels it crosses, and its size is corrected for that fade, so a fine screen keeps the picture's tone. It uses no trigonometry from the platform, so the browser and the app agree. A dot is at least three device pixels across.

These are software conversions within display limits. They omit camera sensor processing, and the television and LCD screens are drawn for their look rather than measured.

## The wash

Behind each page are the colours of its picture: the album's cover, the picture or
video in view as an album scrolls, or the one open. A worker reduces each thumbnail
to 16 by 16 colours, which the photo's row keeps in 768 bytes. The web process draws
a page's from those, inside the page for the picture it opens on, so they are there
at first paint without a request, and at an address of its own for the rest. koan-kit-web
draws and moves them (`Wash`, `wash.js`), on the compositor alone.

A photo without a wash gets one from its stored thumbnail. Each worker asks
`/work/unwashed` as it starts and hourly after, and works through what it is told. Two
workers may make the same one and agree, so there is no claim to lose, and a photo
without one only leaves the ground plain.

## The web layer

This follows séanced's (radiosilence/seanced, `ARCHITECTURE.md`), the model for
radiosilence's server-rendered apps. Pages and their addresses are
[askamastar](https://github.com/radiosilence/askamastar)'s, which has
[Datastar](https://data-star.dev) load them in place and keep them current.
Markup comes from askama templates and the components of
[koan-kit-web](https://github.com/radiosilence/koan/tree/main/koan-kit-web);
what an action patches by itself goes through
[askama_datastar](https://github.com/radiosilence/askama-datastar).

```
src/web/mod.rs              the routes that are not types, and what is around them all
src/web/routes/             what answers at each typed address, in the file named for it
src/web/routes.rs           the router of those, which `sdo` writes from the files
src/web/paths.rs            the addresses that are not types, as functions of ids
src/web/state.rs            the state every handler shares
src/web/layers.rs           counting, preview logging, marked writes, hardening, app-host only
src/web/client.rs           the host asked for, the client's address, link preview fetchers
src/web/layout.rs           what every page's layout needs, and the templates' helpers
src/web/sign.rs             signing in, setting up and joining
src/web/sign/second.rs      the second step of signing in, and passkeys
src/web/authorize.rs        signing the app in from the browser
src/web/files.rs            every photo's copies and files, for its library and for a share
src/web/public/             the public pages, and a video as the player draws it
src/web/api.rs              the uploader's JSON
src/web/api/                the app's: session, library, the change feed
src/web/work.rs             the worker API, on a port of its own
templates/layout.html               the document every page extends
templates/<page>/page.html          each page
templates/<page>/<part>.html        its parts, and what its actions answer with
```

A page's file is named for its address, and its templates are in a folder of the
same name: Albums is `routes/index.rs` and `templates/index/`, and an album is
`routes/albums/$id.rs` and `templates/albums/$id/`. A file whose name begins
with `-` is part of the page whose folder it is in. The names are TanStack
Router's, by askamastar's convention. What several pages show is with the photos
or shares it is of: a tile is `photos/-tile.rs`, and the viewer `photos/$id.rs`.

### The router

`sdo` writes `routes.rs` from the files (`mise run dev` as they change,
`sdo routes` once, listing every address with its file), and CI refuses one that
is not what they say. A folder whose name begins with `_` is in no address: its
own file has the `layer` that goes around every route in it, so where a file is
says who may ask for it.

| Folder | Who may ask |
|---|---|
| `routes/` | Albums (`/`) and an album read the session themselves, since `/` is the public domain's front page too and an album's address is what its owner copies |
| `_signed-in/` | An account, on the app's host, whose writes are marked as the app's own |
| `_signed-in/_writer/` | The same, but not a read-only account |
| `_signed-in/_writer/_admin/` | An admin |

`web::router` adds the routes that are not types: what the script posts and the
JSON under `/api`, behind the same layers, by the same functions; signing in;
photos' copies and files, for their library and for a share; and the shared pages
and `robots.txt`.

The address of a page or an action is a type in its page's file
(`#[get("/albums/{id}")] struct Album`), which links, forms, buttons and the
handler are all written with, and from which the router reads the path. The
others (files, public pages, sign-in, JSON) are constants in `paths`, each
beside the function that fills it, and a test checks the two agree. Nothing
else formats an address: the script reads the ones it posts to from the page
(`data-uploads-api`, the album a page is of, the button that opens the sheet of albums),
and the uploader's JSON names each upload's own (`url`, `finish`).

### Pages

Every signed-in page implements `askamastar::Page`:

```rust
impl Page for Albums {
    type Cx = Home;          // what it needs of the request, or the answer when it has not that
    type View = AlbumsPage;  // its template, which extends layout.html
    async fn load(&self, cx: &Home) -> Result<AlbumsPage> { … }
    fn changes(&self, cx: &Home) -> Changes { … } // for a live page
}
```

One drawing of it answers a browser loading the address, a link followed in
place, and an open page that has missed something. Links load in place by themselves;
one that leads to anything but a page (sign out, the broadcast studio) says
`rel="external"`. What a page needs of its request is an extractor, and its
refusal is the answer: `index::Home` sends someone not signed in to do so, and
`albums::id::Editor` sends anyone not in an album's library to the page it shares.

What can change on an open page is a `Topic` (`src/topics.rs`). Each write to
the database adds the topics it changed as it makes the change, and `Db::exec`
tells them once the write is done, so no handler has to; `jobs::Hub` tells of a
job's progress, which is held in memory. What shows something follows its topic
and is alone in being read, drawn and sent when that changes, at most every
250 ms:

| Page    | Part       | Element          | Follows                                                | Reads            |
| ------- | ---------- | ---------------- | ------------------------------------------------------ | ---------------- |
| Albums  | the page   |                  | `Albums`: which albums there are                       | the first cards  |
|         | `CardView` | `album-<album>`  | `Album`, `Holds`                                       | its album        |
|         | `All`      | `all-albums`     | `Cards`: `Albums`, or any album's `Album` or `Holds`   | the usage        |
|         | `Usage`    | `usage`          | `Albums`, `Usage`                                      | the usage        |
| Library | `Days`     | `days`           | `Library`: which photos there are, or their order      | the photos shown |
| Trash   | `Grid`     | `grid`           | `Library`                                              | what is in it    |
| Cameras | `List`     | `cameras`        | `Cameras`: which are paired, and what each last sent   | the cameras      |
|         | `Steps`    | `steps`          | `CameraSteps`; an admin's page only                    | the last steps, in memory |
| Album   | the page   |                  | `Album`: the title, settings, cover and shares         | the album        |
|         | `Summary`  | `summary`        | `Holds`: how many photos, what they take, hearts       | the album        |
|         | `Foot`     | `foot`           | `Holds`                                                | the album        |
|         | `Grid`     | `grid`           | `Photos`: which photos, their order, which is the cover | the photos shown |
| any     | `Tile`     | `tile-<photo>`   | `Photo`: its caption, its files, what came of making it | its photo       |
|         | `Progress` | `vp-<photo>`     | `Progress`                                             | the hub, in memory |

A part is reached without the page around it, so it checks for itself what the
page checked: that the session still stands (`Session::stands`) and that what it
shows is in the person's library. An open page also follows its account
(`Session::changed`). When the role or password changes or the account is
deleted, the page is refused, which ends its stream, and the browser asks for it
again, authenticated as things stand. Streams end as the server begins to stop
(`open_until` in `web::router`). A page never starts work: everything it draws
is read from the database and the job hub.

The app's feed (`api::changes`) says that a library has changed and up to which number,
and not what, so it waits on `Db::changes`, which names the library of each write, and
on `jobs::Hub::ticks`.

An album deleted elsewhere while its page is open is drawn as deleted; asking
for its address is not found.

A phone given thousands of cards or tiles at once hears no tap until it has laid
them out, so both lists open on their first.

Albums then has all of them. The link to the whole list (askamastar's `rest`)
brings the others by itself, in pieces of 60, and the browser passes over those
that are out of sight (`.albums` in the stylesheet). The cards it brings follow
nothing. The link follows every album of the library and carries its change number as
its version, so a change to any has the browser ask again, and it is sent the pieces
that differ.

An album and the library say in their address how many photos are shown (`shown`), and
a link at the end leads to the same page with more (askamastar's `more`), which is followed
as it comes near. Going back is to the same length and place. It does not have
the rest come by itself because a photo is dragged to its place among all the
others: that takes one grid and tiles that are live, and the rest is neither. An
order dragged names the photos shown, and the rest keep theirs after them. The
viewer goes on past the last tile. A photo without one is further on or was
deleted, so the script asks the API, and follows the link for one that is further
on. The sheet of albums lists every one.

A page that reconnects having missed a change is sent whole, so what the
browser alone knows is marked. `askamastar::keep` leaves an element as it is
while its page is open: an album's title, description and boxes, which are
saved as they change, the viewer and the dialogs, the question being asked and
the flash. The upload tray goes on from page to page and is `data-ignore-morph`.
What the script sets on an element the server draws is named in its
`data-preserve-attr`: `selecting` on the body, and a tile's place while it is
dragged.

### Actions

An action changes something and answers with as little as it can:

- When the page is live and draws what changed, the action answers with a flash
  (adding photos to an album), or tells the script that the choice is over (setting
  the cover from the selection, deleting it) or which photo has gone (in the
  viewer). Either closes the page's question.
- When the page is not live, or the change is in what is kept (the accounts
  page, a password change, the viewer and the links in it), the action answers with
  the region it changed.
- When the action makes a page (a new album) or removes the one it is on
  (deleting the album), it redirects. So does
  deleting an account, which leaves nothing to say that the list does not.
- When it fails, it answers with a status and why, in words, which the page's
  question says if it was asked there, and a flash if not.
- Fields saved as they are typed (a title, a caption) answer with nothing.

A button posts no form, so the photo it acts on is in its address, as the
viewer's are (`Cover`, `Trash`). The selection on an album, the library and the trash
is a form (`kit::Selection`, `#chosen`) holding a box per tile, and its bar's buttons
send the boxes ticked as `ids` fields (`CoverChosen`, `TrashChosen`). The sheet of
albums loads from an address, which the script writes from the boxes ticked.

### Templates and markup

A page's view is a struct under `#[askamastar::view]`, and any other a struct
deriving `Template`, each with a file under `templates/`. A view embeds another view or part as it is, and one of the others as
`askama_datastar::Html` (rendered with `Draw::draw`); askama writes these as
markup, and escapes every other value. Nothing builds
markup with `format!`, the one `Html::trusted` is `markdown::html`, a
sanitiser with its tests, and no template uses `|safe`. A share snippet is a
template too (`photos/$id/-share.html`, `.md`, `.bbcode`), so a caption in
an `alt` is escaped as an attribute and in Markdown as link text.

Datastar expressions are constants. A value that differs per element goes in
a `data-*` attribute, escaped, and the expression reads `el.dataset`. Signals
are the page's own, which the server never reads and whose names start with `_`
(`_newuser`,
`_current`, `_password`, `_confirm`), named once as constants beside the
handler that empties them.

Vocabularies are typed: a page's name (`layout::Name`), an account's role
(`koan_auth::Role`), why a video failed (`jobs::Failure`), what an admin does
to an account (`paths::AccountAction`), and why an account or a password was
not changed. Templates word them in `match`es and macros.

### Patch targets

A page's own changes find their elements by themselves. What an action or a
sheet answers with is morphed by the id of its top-level element, declared once
in its template: `viewer-body` for the viewer, `outcome` for Account and
Accounts, `two-step` for Account's second step, and `accounts`.

Dialogs carry ids the buttons that open and close them name (`viewer`,
`mover`). The sheet of albums is a `kit::Sheet::loads`. As a button opens it, the
script sets its `data-url` from that button's (the photos chosen, or the
viewer's one); the kit closes it with a flash if the read fails. Its handler
answers `kit::Sheet::fill`; photos added answer `kit::Sheet::dismiss` and `dither-done`
(`photo::done`), which the script hears to end the viewer and the choice, so a cancel or
a failed read ends neither. A cover set from the selection answers `dither-done` too,
and so does deleting it. A photo deleted or taken out of the album in the viewer
answers `dither-gone`, at which a viewer that still shows it moves on.

Two ids are the morph's identity rather than targets: a caption's
`caption-<id>`, so text typed into one photo's caption is not carried into
the next, and a player's `player-<id>`, so a redrawn viewer keeps playing the
same video. A tile is found by its `data-id`.

### The kit

Every control, status, meter, notice, flash, empty state, question, card and
list, the top bar, and the rendered Markdown's `prose`, is
koan-kit-web's; templates add layout utilities only. The upload tray's parts
are the layout's `<template>`s drawn with the kit, which the script clones and
fills; its total is a kit `Transfer` the script feeds a reading a quarter of a
second, which the kit's mover glides between, holding rather than stepping back
when a reading lands behind it. The layout's flash region says over the page when a request's answer is
an error or the server cannot be reached, and sends a 401 to sign in; it is
kept as a page loads in place. What the kit cannot express yet (a
full-screen media viewer, among others) is tracked on radiosilence/koan#2365.

### The script

`browser/app.ts` holds what lives in the browser: files on their way, what
is selected, a drag in progress, the viewer's keys and swipes. Pages load in
place, so it holds no element of a page: it listens on the document, observes
`main`, and reads the addresses it posts to from the page and the API's
answers as it acts. Every
word it shows is the layout's `<template id="copy">`.

`browser/passkey.ts` has the browser make a passkey or security key, or sign with one,
on Account and the sign-in pages. A password manager's extension may answer in the
browser's place with an object that lacks its methods, so it reads the fields itself.
Its words are `passkey-words.html`.

### The guard

`web::escaping` builds the real router against the test fixture
(`web::fixture`), fills every field a person controls with markup-shaped
text (a title, a description, a caption, an upload's name, the camera and lens its file
names, a username), and requests every page whole, in place and sent again, every region
a page reads, the answers to the actions that draw what a person wrote (making an
account, setting the cover, sharing or moving a photo), the public pages, joining, a
refused sign-in, and the second step of one. The set-up page, which a server with accounts never shows,
is checked drawn from its template (`sign::tests`). `askama_datastar::escaping::Guard`,
told the hostile texts and the templates directory, finds markup of the
templates' own escaped (a fragment spliced in as text), text escaped twice,
or text left as markup, and the test checks each page shows the text as
`escaping::escaped` writes it. A new page, region or field a person controls
belongs in it.

## Words

Every word a page shows is a gettext message in a template: `{{ __("…") }}`,
`{{ __p("context", "…") }}` where the same English means different things, and
`{{ __n("%{count} photo", "%{count} photos", n) }}` for plurals. The English is the
message id, so en-GB, the only locale, needs no catalogue at run time. The script's
words are rendered into the layout's `<template id="copy">`, with one line per
plural form.

`locales/en-GB/messages.po` collects every message; a test fails while it is out of
date, and `mise run i18n` rewrites it. Adding a language takes a catalogue beside
it, its code in that test's list, and choosing it per request. The API's error text
and the formatting of numbers, sizes and times are not translated.

## Album hearts

An album accepts anonymous hearts only when it is set to and is public, and counts them together whichever of its links they came by. The database checks both conditions in the increment. This route works on the public domain without cookies and requires the marked request header and an origin check. It has a separate limit of 20 requests per network per minute. The database stores a count. Only pages accepting hearts allow same-origin connections in their public content policy.

## Live video

A single in-memory broadcast slot belongs to the creating admin. MediaMTX asks the app about each publishing or viewing request. The stream path identifies the unlisted audience, and publishing also requires a separate random key. The relay holds the rolling HLS window in memory. Neither the worker queue nor object storage handles live media.

HLS readers retain their authorisation across requests. The server disconnects publishers whose paths have expired through the local relay control API. A per-process credential authorises those API calls through the same callback.

The app applies the saved effect after decoding the display copy on a background thread. The disk cache holds only the source bytes. The module is embedded in the content-hashed effects script, and only shared pages with filtered pictures permit Wasm compilation. `tests/palettes.json` pins what the first effects drew, for pictures already shared with them. Image decoding and downsampling can differ across platforms.
