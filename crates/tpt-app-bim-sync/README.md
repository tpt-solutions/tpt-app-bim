# tpt-app-bim-sync

Placeholder crate for the WebSocket sync server of tpt-app-bim.

## Status: scaffold, no code yet

This crate currently contains only a module doc comment. It has no dependencies and no public items.
It exists so the workspace layout matches [spec.txt](../../spec.txt) §3, and so the sync work has a
home when it is split out.

Live change notifications are already implemented, in
[`tpt-app-bim-api`](../tpt-app-bim-api/src/sync.rs) (`sync` module). The client connects to
`GET /api/v1/projects/{pid}/sync`, receives a `hello` message, and then one message per change in
that project. That design is recorded in [ADR-0020](../../docs/adr/0020-live-updates-over-websocket.md),
and the work is tracked as Phase 3.3 in [todo.md](../../todo.md).

Do not add code here without first deciding whether it moves the `sync` module out of `tpt-app-bim-api`.
Two copies of the WebSocket framing would drift apart.

## Intended scope

- Fan-out of change events from the database or the in-process hub to connected clients.
- Per-project subscriptions and authentication of the connection before the upgrade completes.
- Backpressure: a client that falls behind receives `resync` and must reload.

Messages carry the kind, project and id of a change. They do not carry the changed data. Changes are not
stored, so a client that was disconnected must reload what it shows.

## Dependencies

None.

## Licence

Dual-licensed under [MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), at your option.
