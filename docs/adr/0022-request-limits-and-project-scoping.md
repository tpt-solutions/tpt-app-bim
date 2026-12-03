# ADR-0022: Request limits, and children are reached only through their project

Status: Accepted. Closes three items from the Phase 4 security review (todo.md 4.2).

## Context
The review found that a request could hold memory and connections without limit, and that a model,
issue or clash check could be reached through any project id in the path. The second was not a
cross-tenant leak, since tenancy is still enforced by row-level security, but it made the API's
behaviour depend on which id was guessed.

## Decision
- **Upload size.** The cap is `TPT_MAX_UPLOAD_MB`, from 1 to 256, default 64. A request that
  declares a larger Content-Length is refused with `413` before its body is read. A body that is
  larger than declared is cut off at the cap.
- **Concurrent uploads.** At most 4 uploads are read and validated at once. Others wait for a slot.
  A validated upload is held in memory until it is stored, and parsing makes one extra copy, so
  the peak is about 2 x 4 x the cap.
- **Connections.** At most 256 are served at once. Each takes a slot before it is accepted. A
  WebSocket that has upgraded keeps its slot until it closes.
- **Timeouts.** A request's headers must arrive within 10 s, and its body within 60 s in total. A
  slower client is disconnected (headers) or answered with `408` (body).
- **Project scope.** A model (`GET`, glTF), an issue (`PATCH`, BCF export) and a clash check (`GET`,
  results) is found only under the project that owns it. Under another project it is `404`, the
  same as a missing id.

## Consequences
- Uploads larger than the cap, up to 256 MiB, need `TPT_MAX_UPLOAD_MB` raised. A real IFC file can
  be bigger than 64 MiB; that is a deliberate trade for a bounded memory footprint.
- The upload is still buffered whole, because the file has to be validated before it is stored, and
  validation needs the whole text. Streaming to the blob store would need validation to move to a
  temporary file. That is a larger change and is not made here.
- The timeouts add the `time` feature to tokio. Like `io-util` (ADR-0020), it is a deliberate
  exception to the spec's feature list.
- A slow upload can hold one of the 4 upload slots for up to 60 s. Other uploads wait behind it.
- Tests cover the project scoping on every route, the declared-size refusal, and the configuration
  bounds. The header timeout was checked against the running server (a partial request is closed at
  10 s, and a normal request is answered).
