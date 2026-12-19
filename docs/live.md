# Broadcast from OBS

An administrator can create one unlisted broadcast per server. The relay repackages the incoming H.264 and AAC stream as HLS at the source bitrate. Choose a bitrate viewers can sustain. At 6 Mb/s, allow about 2.7 GB per viewer per hour plus protocol overhead. Live video goes directly to viewers, including anything visible or audible in the source.

## Try it on one machine

1. Run a single dïther web process on 127.0.0.1:8080 with the usual storage settings, `LIVE_INGEST_URL=rtmp://127.0.0.1:1935` and `LIVE_PLAYER_URL=http://127.0.0.1:8888`.
2. Run `mediamtx deploy/live/mediamtx.yml` with MediaMTX 1.22.1. Both media listeners and the control API bind to loopback. Reserve port 9997 for the relay on the same host. Keep the control API private.
3. Sign in as an administrator. Open **live broadcast** on the web, desktop or iOS albums page and create a broadcast. In OBS, select Custom in Settings → Stream. Copy the server and stream key into their respective fields, including the query string in the key. Use H.264, AAC and a two-second keyframe interval.
4. Start streaming and open the player. Allow several seconds for the first segments. Share only the viewer link. Stop in OBS and end the broadcast in dïther.

## Remote viewers

Terminate RTMPS on a TLS proxy to the RTMP listener and HTTPS on a separate media origin to the HLS listener. Set the two URLs to those external origins without paths. Keep the relay callback on the private network pointing to the app host. Exclude `/relay/authorize` from the external reverse proxy. Keep request bodies, stream keys and viewer URLs out of logs. Disable proxy caching for playlists and segments. Set connection and bandwidth limits at the proxy.

Anyone with the viewing link can watch. Each broadcast gets a fresh link and publishing key. The relay checks access through dïther. Ending the broadcast, restarting dïther or reaching the two-hour limit denies new authorisations. Already buffered video can still play. The server polls the local control API to disconnect ended publishers. If this API is unavailable, an established stream can continue until OBS disconnects. The relay records nothing. A single server process owns the active broadcast, so multiple replicas are unsupported.
