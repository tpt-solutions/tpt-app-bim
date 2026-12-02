# ADR-0017: An issue keeps the view it was raised from

Status: Accepted.

## Context
BCF issues in this project carry no viewpoint. A reviewer who sees a problem in the 3D view has
to describe where it is. The viewer already has the camera, the section cut and a picked
element, so the view can be recorded.

## Decision
- `POST /api/v1/projects/{pid}/issues` accepts an optional `viewpoint`:
  `camera` (`target` as three numbers, `yaw`, `pitch`, `distance`, with distance above zero),
  `section_height` (a number or null), and `selected` (at most 20 objects, each with `name`
  and `category`). Every field is optional. Unknown fields are refused.
- The viewpoint is stored as one JSON text (migration 0011), and read back with the same
  parser. Responses carry it as an object, or `null` when there is none.
- The web app's 3D panel has a "Raise issue from this view" button. It sends the current camera
  and section, and the element picked, if any. The issue list reloads when it succeeds.

## Consequences
- The glTF export does not carry element ids. The engine's `export_meshes` writes only name and
  category, so a selection is stored by name and category. Two elements with the same name and
  category are indistinguishable. Element ids need an engine change, which is in todo.md.
- No snapshot image. A BCF viewpoint normally holds one. That needs a blob write and a larger
  request, and is a later step.
- The BCF export does not write viewpoints. The engine's `BcfViewpoint` has only a guid,
  description and snapshot, so the camera has nowhere to go in the markup. The viewpoint stays
  in the API. A richer BCF writer is in todo.md.
- A viewpoint is set only when the issue is created. It cannot be changed afterwards.
