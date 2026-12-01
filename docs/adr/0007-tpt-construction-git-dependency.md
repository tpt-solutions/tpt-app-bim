# ADR-0007: tpt-construction is consumed as a pinned git dependency

Status: Accepted

## Context
The engine lives in `github.com/tpt-solutions/tpt-construction`. Path dependencies
on a sibling checkout would break CI, which only has this repository. The sibling
checkout also has unpushed commits and uncommitted changes, so it is not a stable
source.

## Decision
- `tpt-c-ifc` and `tpt-c-ids` are git dependencies pinned by `rev` to `ec0a478`, the published `master`. The earlier pin was `65bdf5d`. The engine owner pushed the newer commit, which adds the glTF mesh export and the IFC element meshes. `version = "0.1.0"` is set so `cargo deny` does not read them as wildcards.
- `deny.toml` allows exactly that git source (`allow-git`). Any other git source stays denied.
- To move to a newer engine, bump `rev` in one place, run the gates, and record the new commit here.

## Consequences
- The engine's transitive tree comes in: serde, serde_json, uuid, quick-xml, flate2, sha2 0.11. Its licenses pass `cargo deny`. Duplicate versions (sha2, hmac, digest) show as warnings only.
- Engine work is now published, so the pin moves forward with the owner's pushes.
