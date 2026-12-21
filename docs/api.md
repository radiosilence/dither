# API

JSON over HTTP, used by the web UI's uploader and by [the app](../app/README.md).

## Signing in

```text
POST   /api/session                {username, password}     → {token, expires, account}
POST   /api/session/renew                                   → {token, expires, account}
DELETE /api/session                                         ends the session
```

Send the token as `Authorization: Bearer <token>`. It lasts thirty days, and ends
early on signing out, a new password or the account's deletion.

In a token's last week, `renew` returns a new one; before then it returns the same
one. The old token stays valid until it expires, so losing the response signs
nothing out.

Every request that writes also needs an `X-Dither` header.

## Library

```text
GET    /api/me                                              → {account, version, public_url, links, limits}
GET    /api/albums                                          → {albums: [{id, title, thumb, href, uploads, share, …}], usage}
POST   /api/albums                 {title?}                 → {id, href, api, uploads}
GET    /api/albums/{id}                                     → {album, images: [{id, status, progress?, share, …}], views}
PATCH  /api/albums/{id}            {title?, description?, private?, accepts_hearts?}
DELETE /api/albums/{id}
PUT    /api/albums/{id}/order      {ids}
PUT    /api/albums/{id}/cover      {image}
GET    /api/images/{id}                                     → {image, views}
PATCH  /api/images/{id}            {caption}
POST   /api/images/move            {ids, to?, title?}       → {moved, album, href}
POST   /api/images/delete          {ids}                    → {deleted}
GET    /api/changes                                         event: change {seen, mine, progress}
```

`/api/changes` is an event stream that says when something of the account's has
changed and how far each video has been processed. Use it instead of polling.

## Uploading

```text
POST   /api/albums/{id}/uploads    {files: [{name, size, type?}], as_recorded?} → {uploads: [{id}], chunk}
PUT    /api/uploads/{id}           Content-Range: bytes a-b/size, the bytes → {received}
GET    /api/uploads/{id}                                    → {received, size, image?, error?}
POST   /api/uploads/{id}/finish                             → {image: {id, page, file, thumb, processing, …}} | {error}
DELETE /api/uploads/{id}
```

1. Create an upload for each file. `type` is its MIME type, which decides whether
   the image or video size limit applies; what the file is, its content decides.
   `as_recorded` keeps videos unconverted where possible.
2. `PUT` the bytes in order, in chunks of `chunk` bytes.
3. `finish`. A file that its first few megabytes show to be unacceptable is
   refused at once, with a 422. For a picture, the request then waits up to 30
   seconds for a worker, and returns the finished image, or a 422 if the picture
   could not be read. A video, or a picture that takes longer, is returned with
   `processing` true. Allow the request more than 30 seconds.

After a network failure, a 408, a 429 or a 5xx other than 507, `GET` the upload and
continue from its `received`. A 409 carries `received` itself. Other errors are
final. `finish` runs to its end if the client disconnects, and asking again
returns how it ended.

Album responses include `hearts` and `accepts_hearts`. Only the latter can be edited.

Image responses include the saved `effect`, `dot_size` and `tweaks`, and a `set_effect` link for ready stills. POST `{"effect":"pocket"}` to that link to change it. File URLs stay unchanged. An effect is one of:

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
