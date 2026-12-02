# ADR-0015: Model revision diff by element id

Status: Accepted.

## Context
A coordinator wants to know what changed between two uploads of one design. Element ids in the
engine come from IFC GlobalIds (`IdFactory::deterministic_element`), so the same element has the
same id in every upload that keeps its GlobalId.

## Decision
- `GET /api/v1/projects/{pid}/models/{base}/diff/{compare}` compares two models of one project.
  Both must belong to the project, or the response is `404`.
- Each element with geometry is matched by id. The result counts added, removed, moved,
  renamed and unchanged elements, and lists up to 1000 changes per kind.
- Moved means a bounding-box corner shifted by more than 1 mm (`DIFF_TOLERANCE_M`). Renamed
  means the name or category changed. A moved element that also changed name is reported as
  moved, with both facts in the detail.
- The work runs on a blocking thread. It parses both IFC files.

## Consequences
- Only elements with geometry are compared, because that is what the stored glTF and clash
  checks see. Elements without geometry are not in the diff.
- A changed GlobalId shows as a removed element and an added one. That is correct for IFC,
  but it will look noisy after a tool re-exports every GUID.
- The bounding box is coarse: a rotated element with the same box is unchanged. A finer
  comparison would compare the meshes, which is more work and not yet needed.
- The endpoint has no cache. Two large models parse on every request. Caching the parsed
  elements is a later optimisation.
- No UI yet. The endpoint is for API clients and for the web app to build on.
