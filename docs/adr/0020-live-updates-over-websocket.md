# ADR-0020: Live updates over a WebSocket per project

Status: Accepted. Implements todo.md Phase 3.3 for the first version: changes only, no presence.

## Context
Two people working on one project see each other's changes only after a reload. Phase 3.3 asks for
a WebSocket with auth, channels for issue updates and model changes, and reconnects. Presence and
per-user channels are out of scope for this version.

## Decision
- `GET /api/v1/projects/{pid}/sync` upgrades to a WebSocket (RFC 6455). It is in `tpt-app-bim-api`,
  so it is served by the same hyper stack as the rest of the API (ADR-0004).
- Browsers cannot set an `Authorization` header on a WebSocket. The token goes in the offered
  subprotocols, as `bearer.<token>`, with `tpt.sync`. The server checks the token and that the
  project belongs to the token's tenant before it switches protocols, and it answers with
  `tpt.sync`. A token in the URL would be logged; a subprotocol is not.
- The server sends `{"type": "hello", "project_id"}`, then one text message per change in that
  project: `{"type", "project_id", "id"}`. Types: `issue.created`, `issue.updated`, `model.ready`,
  `clash.completed`, `clash.failed`. A client that falls behind receives `{"type": "resync"}` and
  should reload what it shows.
- Changes are published on an in-process broadcast channel per project (`sync::shared()`). Nothing
  is stored. A client that was disconnected reloads from the API, as before.
- A client may send ping (answered with pong) and close. Other client frames are ignored. Client
  frames must be masked, unfragmented, and at most 64 KiB.

## Consequences
- Each server process has its own channels. With several replicas, a change made on one replica is
  pushed only to clients connected to that replica. Clients still see it on their next reload. A
  shared broker (Postgres LISTEN/NOTIFY, or a message bus) is the fix for multiple replicas, and it
  would replace `sync::shared()` without changing the wire format.
- The hub's channels are not removed when their last client leaves. The number is bounded by the
  number of projects, and each channel holds at most 256 messages.
- `tokio` gains the `io-util` feature. The spec (section 4) limits tokio to `rt`, `net`, `sync` and
  `macros`. `io-util` adds the framed reads and writes the socket needs and no dependency. This is
  a deliberate exception, recorded here.
- `sha1` is added for the accept key. It is MIT OR Apache-2.0 and already in the lockfile.
- The clients are in the web app (`src/sync.js`). They reconnect with a delay that doubles to 30 s.
  The shell owns one socket for the open project, and the issue and review panels reload on the
  changes they show.
- Tested: frame encoding and masking, the RFC 6455 accept key, subscription delivery, pings, close,
  and the handshake (upgrade headers, token, tenant). Also end to end against a running server from
  Node's WebSocket client, and in the browser check.
