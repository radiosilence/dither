# API

JSON over HTTP, used by the web UI's uploader and by [the app](../app/README.md).

## Signing in

```text
POST   /api/session                {username, password, code?} → {token, expires, account}
POST   /api/session/code           {code, verifier}            → {token, expires, account}
POST   /api/session/renew                                      → {token, expires, account}
DELETE /api/session                                            ends the session
```

Send the token as `Authorization: Bearer <token>`. It lasts thirty days, and ends
early on signing out, a new password, two-step sign-in being turned on or off, or the
account's deletion.

An account with two-step sign-in needs a `code` with its password, from its
authenticator app or a recovery code. Without one the answer is 401 with
`"second_factor": true`. Passkeys and security keys sign in only through the browser.

A program that can open a browser needs no password. It makes a random `verifier` and
`state` and opens this page, where `challenge` is the verifier's SHA-256 in unpadded
base64url:

```text
/authorize?challenge=…&state=…&to=http://127.0.0.1:<port>/signed-in
```

Whoever approves it there, signing in first if they have to, is sent to `to` with
`code` and the same `state`. The code is good for one try within a minute, with the
verifier. `to` is a port of the program's own on `127.0.0.1`, or `dither://signed-in`
for the app on a phone; no other address is accepted.

In a token's last week, `renew` returns a new one; before then it returns the same
one. The old token stays valid until it expires, so losing the response signs
nothing out.

Every request that writes also needs an `X-Dither` header.

## Library

Photos belong to a library, and albums list them. An account has one library, and
what is in another is not found.

```text
GET    /api/me                                → {account, version, public_url, links, limits}
GET    /api/library?since=N                   → {change, more, photos, albums, shares, gone}
GET    /api/changes?seen=N                    event: change {change, changed, progress}
PUT    /api/library/maps           {on}

GET    /api/photos?after=…                    → {photos, next?}
GET    /api/photos/{id}                       → {photo, files, albums, shares, views, map}
PATCH  /api/photos/{id}            {caption}
POST   /api/photos/known           {sha256: [hex]}              → {known: {hex: photo id}}
POST   /api/photos/trash           {ids}                        → {ids}
POST   /api/photos/restore         {ids}                        → {ids}
POST   /api/photos/purge           {ids}                        → {ids}

GET    /api/albums                            → {albums, usage}
POST   /api/albums                 {id?, title?}                → {id, href, api}
GET    /api/albums/{id}                       → {album, photos, shares, views}
PATCH  /api/albums/{id}            {title?, description?, private?, accepts_hearts?}
DELETE /api/albums/{id}
PUT    /api/albums/{id}/order      {ids}
PUT    /api/albums/{id}/cover      {photo}
POST   /api/albums/{id}/photos     {ids, from?}                 → {count}
POST   /api/albums/{id}/photos/remove  {ids}                    → {count}

POST   /api/albums/{id}/shares     {metadata?, originals?}      → share
POST   /api/photos/{id}/shares     {metadata?, originals?}      → share
PATCH  /api/shares/{id}            {metadata?, originals?}      → share
DELETE /api/shares/{id}
```

Answers name the addresses that follow from them (`href`, `thumb`, `clean`), relative
to the server's own. Addresses to give to others (a share's `url`, a photo's `links`)
are absolute. A photo's copies and files are fetched with the token like anything
else.

- **Photos** are newest first, 200 at a time; ask for `next` until there is none. A
  photo's `details` hold what its files say of it, and its `files` each file as it
  was uploaded, with its SHA-256 and the file it `replaces`.
- **Maps.** A photo's `map` says how to draw a small one with the place in the middle:
  square `pieces` of `side` points, each at `left` and `top` on a map of `width` by
  `height`, and the `credit` to show with it. It is `null` when the photo's files say no
  place, or the library's maps are hidden, which `/api/library/maps` says.
- **Trash.** `purge` deletes for good, and only what is in the trash already. The
  trash is emptied of what has been in it for thirty days.
- **Albums.** Adding photos `from` another album moves them. Deleting an album leaves
  its photos in the library. A new album is public and has a share.
- **Shares** give clean copies unless `metadata` is set, which offers pictures as they
  were uploaded, location included, or `originals`, which offers every file and implies
  `metadata`.
- **Ids** of albums may be chosen by the client: ten characters of `A-Z a-z 0-9`.
  One already taken is refused with a 409. Shares' are the server's.

### Keeping a copy

`GET /api/library` returns everything that has changed since `since`, each thing as it
is now, with the ids of what has `gone`. Start from 0, ask again with the `change`
returned until `more` is false, and keep that number. Applying what is returned leaves
the client with what reading everything afresh would.

`/api/changes` is an event stream that says when the library has moved past `seen`, and
how far each photo being processed has got, in thousandths. Use it instead of polling.

## Uploading

```text
POST   /api/uploads                {album?, import?, source?, as_recorded?, files: [{name, folder?, photo?, size, type?, edited?, sha256?}]}
                                                                → {import, uploads: [{id, photo, url, finish, known}], chunk}
PUT    /api/uploads/{id}           Content-Range: bytes a-b/size, the bytes → {received}
GET    /api/uploads/{id}                                        → {received, size, photo?, error?}
POST   /api/uploads/{id}/finish                                 → {photo: {id, page?, file?, thumb?, processing, failure?, …}} | {error}
DELETE /api/uploads/{id}
```

1. Create an upload for each file, all of those that belong together in one request:
   files in the same folder whose names differ only in their extensions are one photo.
   A client that sends them one request at a time gives each the same `photo`, an id
   of its own making, and the `import` of the first answer.
   `type` is a MIME type, which decides whether the picture or video size limit
   applies; what the file is, its content decides. `as_recorded` keeps videos
   unconverted where possible. `source` names the client.

   A file declared with its `sha256` that the library has already is `known`: it is not
   to be sent, the album lists its photo, and the files declared with it are of that
   photo. The `photo` answered is the one to give for others sent later.

   `edited` marks a new version of the `photo` named, which is shown from then on. So
   does a file by the name of one of the photo's own that holds something else. An
   `.xmp` replaces the photo's last; with no `photo`, and none of its photo's files in
   the request, it goes to the one photo with its name.
2. `PUT` the bytes in order, in chunks of `chunk` bytes.
3. `finish`. A file of a kind the server does not take is refused at once, with a 422.
   For a picture, the request then waits up to 30 seconds for a worker. A video, or a
   picture that takes longer, is returned with `processing` true. A file no picture can
   be made of is kept, and returned with why in `failure`. Allow the request more than
   30 seconds.

After a network failure, a 408, a 429 or a 5xx other than 507, `GET` the upload and
continue from its `received`. A 409 carries `received` itself. Other errors are
final. `finish` runs to its end if the client disconnects, and asking again
returns how it ended.

## Hearts and effects

Album responses include `hearts` and `accepts_hearts`. Only the latter can be edited.

Photo responses include the saved `effect`, `dot_size` and `tweaks`, and a `set_effect` link for ready stills. POST `{"effect":"pocket"}` to that link to change it. File URLs stay unchanged. An effect is one of:

- `original`, which restores the unfiltered view
- `pocket`, `virtualboy`, `nes`, `megadrive`, `snes`, `playstation`
- `appleii`, `spectrum`, `c64`, `cpc`, `cga`, `ega`, `hercules`, `mac`, `st`, `workbench`, `amiga`, `ham`
- `teletext`, `web`
- `paper`, `comic`, `riso`

The optional integer `dot_size` ranges from 2 (fine) to 16 (coarse). New pictures start at 4. The optional `tweaks` object holds the other adjustments, and a field it leaves out returns to its default:

| Field | Values | Default |
| --- | --- | --- |
| `pattern` | `own`, `ordered`, `diffusion`, `atkinson`, `lines`, `noise` | `own`, the effect's choice |
| `strength` | 0 to 100 | 100 |
| `brightness`, `contrast`, `colour` | -100 to 100 | 0 |
| `screen` | `plain`, `tv`, `lcd` | `plain` |

Omitting `dot_size` or `tweaks` preserves the saved value. A client should draw an effect it does not know as `original`, since a newer server may add one.

## Live broadcasts

Only administrators on servers with a relay receive `links.broadcast`. GET returns the OBS server, a busy flag and the current administrator’s stream, if any. Never cache the response because it includes the publishing key. POST `{}` to create a stream or `{"end":"<id>"}` to end it. Read the resource again after a successful write.
