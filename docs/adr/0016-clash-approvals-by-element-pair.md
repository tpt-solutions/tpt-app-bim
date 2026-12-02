# ADR-0016: Clash approvals are keyed by the element pair

Status: Accepted.

## Context
A coordinator reviews a clash and decides it is acceptable (a door swing, a designed penetration).
Without a record, every rerun of the check shows it again. A check's result document is written
once and never changes.

## Decision
- An approval belongs to the project and to an ordered pair of element ids, the model-A element
  first. It is not attached to a check. So it applies to every check of the project that finds
  the pair, including checks run before the approval.
- `PUT /api/v1/projects/{pid}/clash-approvals/{a}/{b}` records an approval, with an optional
  reason of up to 500 characters. It returns `201` when the approval is new and `200` when it
  replaces the reason. The token subject is stored as `approved_by`.
- `GET .../clash-approvals` lists them. `DELETE .../clash-approvals/{a}/{b}` withdraws one.
- `GET .../clash-checks/{cid}/results` marks each pair with `approved` and `approval_reason`.
  The marks are added when the response is built, from the stored result document. The stored
  document does not change.
- Migration 0010 adds the table, with row-level security that follows the project.

## Consequences
- An approval hides nothing. It labels the pair. A client that wants to hide approved pairs
  filters on `approved`.
- Element ids are stable across re-uploads that keep the GlobalId (ADR-0015). An approval
  survives a re-upload of the same design. An approval of a pair whose element was removed
  stays in the table and matches nothing.
- Pairs are ordered (model A, model B). The clash check always puts model A first, so an
  approval matches the pairs it was recorded for.
- No UI yet. The web app has no clash panel, so approvals are API-only for now.
