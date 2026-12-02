# ADR-0012: glTF exports are cached by object key

Status: Accepted.

## Context
The glTF endpoint parses the stored IFC on every request. Large models take seconds to parse,
and each parse held a runtime worker for that time.

## Decision
- The export is cached in memory, keyed by the model's object key. Each service instance has its own cache, so two instances, or two tests, never share entries. Limits are 16 entries and
  256 MiB in total, with the oldest entry evicted first.
- The object key is `projects/{project}/models/{model}.ifc`. The model id is a fresh UUID and
  the blob is written once, so a key never refers to different content. The cache cannot go stale.
- Tenant access is checked on every request, before the cache is read. A cache hit does not skip
  the tenant check.
- A cache miss parses on a blocking thread.

## Consequences
- Each replica keeps its own cache. The first request for a model on each replica still parses.
- The cache is lost on restart, and memory use is bounded by the 256 MiB limit.
- A stronger design would cache on the object store or in a worker. That is deferred to Phase 4
  performance work.
