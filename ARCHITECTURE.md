# Architecture

dïther is one binary that runs as a web process (`serve`) and as workers
(`worker`). The [README](README.md) describes what it does; CLAUDE.md the rules
that hold the design together. This document describes how the parts work.

## Uploads and workers

A browser sends a file in 4 MiB chunks, three files at a time. Chunks are small
enough to arrive within Traefik's default 60-second read timeout on a slow
connection, and one that fails is sent again from wherever the server says it got
to. The database counts the bytes received and the file on disk holds them; where
they disagree after a crash or a restore, the file wins and the client sends the
rest.

Finishing an upload checks its header, adds its image row as `processing` and
stores the file in the bucket under `upload/<id>`. This runs in a task the request
only waits on, so a client that disconnects does not stop it.

The database is the queue. A worker asks the worker API (`web::work`, on
`WORKER_ADDR`) for a job and is held until there is one. It claims the job with a
one-minute lease, which each progress report renews, so a worker that dies leaves
its job to the next. A refused renewal means the image was deleted or another
worker has the job, and stops the work. A job that fails through no fault of its
file is tried three times. When no worker that makes a job's kind has been heard
from for ten minutes, the jobs waiting for one fail and their owner is told why; a
job behind others in a working queue waits as long as it takes.

A worker holds no bucket keys. It reads the upload and writes its copies at URLs
the web process signs for that job alone, valid for an hour. Copies land under
`work/<id>/<worker>/<variant>`, and the web process moves them into place only
while the job is still that worker's. When the bucket cannot sign, or the worker
cannot reach it, the worker API carries the bytes instead.

Pictures run one to a core within `PROCESS_MEMORY_BYTES`. Each one's share is
worked out from its header in bytes rather than pixels, since a 16-bit PNG decodes
to twice the size of an 8-bit one. A TIFF is refused if it has more than 524,288
strips or tiles, whose list is held in memory, or unpacks to far more than its
picture.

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

The database is SQLite in `STATE_DIR`. Two seconds after a burst of changes it is
compacted, gzipped and written to the bucket as `state/dither.db.gz`; view counts
alone cause a copy at most every 15 minutes. Each copy carries a generation, so a
server whose database is older than the bucket's restores the newer one and keeps
the old one beside it.

An image's copies are recorded before they are written, and recording the image
claims them. An hourly sweep deletes copies left unclaimed for an hour by a crash,
or by a delete the store did not confirm. It never deletes a copy merely because no
image names it, so restoring an older database loses no newer images.

Recently served images are cached in memory (`CACHE_BYTES`) and optionally on disk
(`DISK_CACHE_BYTES`), which keeps serving what it holds while the bucket is
unreachable. No object takes more than a quarter of the disk cache. Concurrent
requests for an uncached image wait on one fetch. Videos are read in ranges, from
the disk cache or the bucket, and never held in memory.

Uploads are refused below `MIN_FREE_BYTES`, by default 15% of the disk, because the
kubelet starts evicting pods at 10%. The cache gives up its room to an upload that
needs it.

A 404 is never cached: a private album's files are missing to everyone but their
owner, who would otherwise be shown a 404 cached from someone else's request.

## View counts

Every GET of a public page or file adds to a count of hits and bytes by kind, per
image and album and UTC day. A `304` is not counted. Counts gather in memory and
are written every minute.

A view is a page, or an original or display copy opened on its own or embedded
elsewhere. A file fetched by one of dïther's pages belongs to that page's view,
which the `same-origin` referrer policy shows without telling other sites anything.
A video played in ranges counts once, from a range that starts the file and is more
than the few bytes Safari probes with. Link preview fetchers are counted separately
and are never views.

A visitor is the SHA-256 of a salt, the client's address and its user agent. The
salt is replaced at UTC midnight and on restart, so someone seen on both sides of
either counts twice. Album visitors are counted across the album, while its other
totals are those of its page and the images in it now, so a moved image takes its
counts with it. A day stops counting new visitors at 500,000, and names 50
referring hosts per image or album, grouping the rest.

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

Sessions are opaque ids, stored hashed, in `__Host-` cookies for thirty days; the
account's role is read on every request. Sign-in allows an address ten tries a
minute and an account sixty failures a minute, the latter not applied to networks
the account signed in from in the last week.

## Picture effects

The owner stores an effect, a dot size and a JSON object of adjustments per still image. The filters are one crate, `app/effects`, which the app links, the server's build compiles to WebAssembly for the browser, and the server itself uses only for the names and limits it checks. The server and its workers never run a filter, and direct files and link previews retain their original colours.

A dither pattern does not survive being scaled: resampled by a fraction, its dots beat against the pixels in bands. So nothing scales one. `Look::plan` takes the device pixels the picture covers and gives the raster to reduce the picture to, with a whole number of device pixels to each dot, and `Look::render` returns pixels to draw one for one. The raster is therefore the machine's resolution to the nearest whole multiple, and never finer than the display. The browser draws again when a canvas changes size, and holds only the canvases near the window, since an album's are as large as its pictures. The app asks for its exact size too, and shows the last drawing until the next is ready.

`machine` holds what each machine could show. Pocket uses the [Game Boy Camera](https://eldred.fr/pandocs/Gameboy_Camera.html) 128×112 image area and a 4×4 matrix with evenly spaced Bayer thresholds; its green tint is illustrative. The machines that chose their palette from a larger range get one by [median cut](https://www.cse.iitd.ac.in/~pkalra/col783-2017/p297-heckbert.pdf). Those that held few colours to a tile or character are fitted in two steps: the palettes are made (or, where the hardware fixed them, listed), and each cell takes the one that serves it best, judged on pixels pushed up and down by an ordered pattern, so that a flat shade asks for the colours either side of it. HAM is encoded as the hardware decodes it, each pixel a palette colour or its left neighbour with one channel changed. The small fixed palettes are given a more saturated picture, since the nearest match to a pale colour is otherwise a grey.

`halftone` grows round dots on an angled screen. A dot's edge fades over the pixels it crosses, and its size is corrected for that fade, so a fine screen keeps the picture's tone. It uses no trigonometry from the platform, so the browser and the app agree. A dot is at least three device pixels across.

These are software conversions within display limits. They omit camera sensor processing, and the television and LCD screens are drawn for their look rather than measured.

## The wash

Behind each page are the colours of its picture: the album's cover, the picture or
video in view as an album scrolls, or the one open. A worker reduces each thumbnail
to 16 by 16 colours, which the image's row keeps in 768 bytes. The web process draws
a page's from those, inside the page for the picture it opens on, so they are there
at first paint without a request, and at `/w/<id>.png` for the rest. koan-kit-web
draws and moves them (`Wash`, `wash.js`), on the compositor alone.

An image made before there were washes gets one from its stored thumbnail. Each
worker asks `/work/unwashed` as it starts and hourly after, and works through what
it is told. Two workers may make the same one and agree, so there is no claim to
lose, and an image without one only leaves the ground plain.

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
src/web/public/             the public pages, the files, and a video as the player draws it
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
Router's, by askamastar's convention.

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
and the public album and image pages, the files and `robots.txt`.

The address of a page or an action is a type in its page's file
(`#[get("/albums/{id}")] struct Album`), which links, forms, buttons and the
handler are all written with, and from which the router reads the path. The
others (files, public pages, sign-in, JSON) are constants in `paths`, each
beside the function that fills it, and a test checks the two agree. Nothing
else formats an address: the script reads the ones it posts to from the page
(`data-albums-api`, an album's `data-uploads`, the move button's `data-base`),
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
`albums::id::Editor` sends anyone but an album's owner to the page it shares.

What can change on an open page is a `Topic` (`src/topics.rs`). Each write to
the database adds the topics it changed as it makes the change, and `Db::exec`
tells them once the write is done, so no handler has to; `jobs::Hub` tells of a
job's progress, which is held in memory. What shows something follows its topic
and is alone in being read, drawn and sent when that changes, at most every
250 ms:

| Page   | Part       | Element         | Follows                                                | Reads           |
| ------ | ---------- | --------------- | ------------------------------------------------------ | --------------- |
| Albums | the page   |                 | `Albums`: which albums there are                       | the first cards |
|        | `CardView` | `album-<album>` | `Album`, `Holds`                                       | its album       |
|        | `All`      | `all-albums`    | `Cards`: `Albums`, or any album's `Album` or `Holds`   | the usage       |
|        | `Usage`    | `usage`         | `Albums`, `Usage`                                      | the usage       |
| Album  | the page   |                 | `Album`: the title, settings and cover                 | the album       |
|        | `Summary`  | `summary`       | `Holds`: how many images, what they take, hearts       | the album       |
|        | `Foot`     | `foot`          | `Holds`                                                | the album       |
|        | `Grid`     | `grid`          | `Images`: which images, their order, which is the cover | the images shown |
|        | `Tile`     | `tile-<image>`  | `Image`: its caption, what came of making it           | its image       |
|        | `Progress` | `vp-<image>`    | `Progress`                                             | the hub, in memory |

A part is reached without the page around it, so it checks for itself what the
page checked: that the session still stands (`Session::stands`) and that the
album is the person's. An open page also follows its account
(`Session::changed`). When the role or password changes or the account is
deleted, the page is refused, which ends its stream, and the browser asks for it
again, authenticated as things stand. Streams end as the server begins to stop
(`open_until` in `web::router`). A page never starts work: everything it draws
is read from the database and the job hub.

The app's feed (`api::changes`) says that something of the owner's changed and
not what, so it waits on `Db::changes`, which names the owner of each write, and
on `jobs::Hub::ticks`.

An album deleted elsewhere while its page is open is drawn as deleted; asking
for its address is not found.

A phone given thousands of cards or tiles at once hears no tap until it has laid
them out, so both lists open on their first.

Albums then has all of them. The link to the whole list (askamastar's `rest`)
brings the others by itself, in pieces of 60, and the browser passes over those
that are out of sight (`.albums` in the stylesheet). The cards it brings follow
nothing. The link follows every album of the person and carries `Db::seen` as its
version, so a change to any has the browser ask again, and it is sent the pieces
that differ. `Db::exec` counts a change before it tells of it, or the link would
be drawn with the version from before.

An album says in its address how many images are shown (`shown`), and a link at
the end leads to the same page with more (askamastar's `more`), which is followed
as it comes near. Going back is to the same length and place. It does not have
the rest come by itself because an image is dragged to its place among all the
others: that takes one grid and tiles that are live, and the rest is neither. An
order dragged names the images shown, and the rest keep theirs after them. The
viewer goes on past the last tile. An image without one is further on or was
deleted, so the script asks the API, and follows the link for one that is further
on. The move sheet lists every album.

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
  (moving images), or tells the script that the choice is over (setting the
  cover from the selection, deleting it) or which image was deleted (in the
  viewer). Either closes the page's question.
- When the page is not live, or the change is in what is kept (the accounts
  page, a password change, the viewer), the action answers with the region it
  changed.
- When the action makes a page (a new album) or removes the one it is on
  (deleting the album), it redirects. So does
  deleting an account, which leaves nothing to say that the list does not.
- When it fails, it answers with a status and why, in words, which the page's
  question says if it was asked there, and a flash if not.
- Fields saved as they are typed (a title, a caption) answer with nothing.

A button posts no form, so the image it acts on is in its address, as the
viewer's are (`Cover`, `DeleteImage`). The album page's selection is a form
(`kit::Selection`, `#chosen`) holding a box per tile, and its bar's cover and
delete send the boxes ticked as `ids` fields (`CoverChosen`, `DeleteChosen`). The move sheet loads from an
address, which the script writes from the boxes ticked.

### Templates and markup

A page's view is a struct under `#[askamastar::view]`, and any other a struct
deriving `Template`, each with a file under `templates/`. A view embeds another view or part as it is, and one of the others as
`askama_datastar::Html` (rendered with `Draw::draw`); askama writes these as
markup, and escapes every other value. Nothing builds
markup with `format!`, the one `Html::trusted` is `markdown::html`, a
sanitiser with its tests, and no template uses `|safe`. A share snippet is a
template too (`images/$id/-share.html`, `.md`, `.bbcode`), so a caption in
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
Accounts, and `accounts`.

Dialogs carry ids the buttons that open and close them name (`viewer`,
`mover`). The move sheet is a `kit::Sheet::loads`. As a button opens it, the
script sets its `data-url` from that button's (the images chosen, or the
viewer's one); the kit closes it with a flash if the read fails. Its handler
answers `kit::Sheet::fill`; a move made
answers `kit::Sheet::dismiss` and `dither-done` (`album::actions::done`), which the
script hears to end the viewer and the choice, so a cancel or a failed read
ends neither. A cover set from the selection answers `dither-done` too, and so
does deleting it. Deleting in the viewer answers `dither-deleted`, at which a
viewer that still shows the image moves on.

Two ids are the morph's identity rather than targets: a caption's
`caption-<id>`, so text typed into one image's caption is not carried into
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

### The guard

`web::escaping` builds the real router against the test fixture
(`web::fixture`), fills every field a person controls with markup-shaped
text (a title, a description, a caption, an upload's name, a username), and
requests every page whole, in place and sent again, every region a page reads, the answers to the actions that draw what a person wrote (making an
account, setting the cover, moving images), the public pages, joining, and a
refused sign-in. The set-up page, which a server with accounts never shows,
is checked drawn from its template (`sign::tests`). `askama_datastar::escaping::Guard`,
told the hostile texts and the templates directory, finds markup of the
templates' own escaped (a fragment spliced in as text), text escaped twice,
or text left as markup, and the test checks each page shows the text as
`escaping::escaped` writes it. A new page, region or field a person controls
belongs in it.

## Words

Every word a page shows is a gettext message in a template: `{{ __("…") }}`,
`{{ __p("context", "…") }}` where the same English means different things, and
`{{ __n("%{count} image", "%{count} images", n) }}` for plurals. The English is the
message id, so en-GB, the only locale, needs no catalogue at run time. The script's
words are rendered into the layout's `<template id="copy">`, with one line per
plural form.

`locales/en-GB/messages.po` collects every message; a test fails while it is out of
date, and `mise run i18n` rewrites it. Adding a language takes a catalogue beside
it, its code in that test's list, and choosing it per request. The API's error text
and the formatting of numbers, sizes and times are not translated.

## Album hearts

An album accepts anonymous hearts only when the owner opts in and the album is public. The database checks both conditions in the increment. This route works on the public domain without cookies and requires the marked request header and an origin check. It has a separate limit of 20 requests per network per minute. The database stores a count. Only pages accepting hearts allow same-origin connections in their public content policy.

## Live video

A single in-memory broadcast slot belongs to the creating admin. MediaMTX asks the app about each publishing or viewing request. The stream path identifies the unlisted audience, and publishing also requires a separate random key. The relay holds the rolling HLS window in memory. Neither the worker queue nor object storage handles live media.

HLS readers retain their authorisation across requests. The server disconnects publishers whose paths have expired through the local relay control API. A per-process credential authorises those API calls through the same callback.

The app applies the saved effect after decoding the display copy on a background thread. The disk cache holds only the source bytes. The module is embedded in the content-hashed effects script, and only shared pages with filtered pictures permit Wasm compilation. `tests/palettes.json` pins what the first effects drew, for pictures already shared with them. Image decoding and downsampling can differ across platforms.
