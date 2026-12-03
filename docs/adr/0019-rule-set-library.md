# ADR-0019: A project keeps a library of rule set versions

Status: Accepted. Builds on ADR-0014, which runs rule sets sent with each request.

## Context
ADR-0014 runs a rule set sent in each request, and its self-tests are the caller's to write.
Every check repeats the same rule set and its samples, and nothing records which rules produced a
result. A coordinator needs a set of rules the project keeps, and a result that can be traced to
the exact version used.

## Decision
- `POST /api/v1/projects/{pid}/rule-sets` stores a rule set after the same validation a compliance
  run applies: it parses, its self-tests pass, and its rules build (`analysis::validate_rule_set`).
  Its `meta.id` and `meta.version` are kept with it, and it is stored under a generated id.
- A version is never replaced. Storing the same `meta.id` and `meta.version` again is `409`.
- `GET /api/v1/projects/{pid}/rule-sets` lists the versions, newest first, without their bodies.
- `POST /api/v1/projects/{pid}/models/{mid}/compliance/{rid}` runs a stored version. Its report
  carries the id and version, as an inline run does.
- The generated id is in the path, because `meta.id` can contain a slash (for example
  `acme/checks`).
- Migration 0012 adds the table, with row-level security that follows the project. Bodies are
  limited to 256 KiB.

## Consequences
- Each stored version can be traced: a report names its id and version, and the stored body is
  the exact rule set that ran.
- A version that is wrong cannot be fixed in place. The fix is a new version. That is the point of
  keeping versions, and it means the library grows.
- Versions are not deleted. Removing one would need a rule for results that cite it, which is not
  built.
- The web app's review panel saves a pasted rule set and runs a stored one. A library listing with
  bodies, editing, and sharing between projects are not built.
- The library is per project. Rule sets shared across projects would need a tenant-level table and
  a rule for who may change it.
