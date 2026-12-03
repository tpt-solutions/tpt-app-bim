# ADR-0021: BCF export carries the issue's camera as a viewpoint

Status: Accepted. The output follows the BCF 2.1 layout as written in its specification. It has not
been opened in a BCF viewer, so treat it as unverified until one has.

## Context
An issue raised from the 3D view keeps its camera (ADR-0017), but the BCF export did not write it.
The engine's `BcfViewpoint` holds only a guid, a description and a snapshot, so the camera has no
place in the markup the engine writes.

## Decision
- For an issue with a camera, the container export adds `{topic}/{guid}.bcfv` next to the topic's
  `markup.bcf`. The guid is the issue id. The markup refers to it with a `Viewpoint` element.
- The `.bcfv` is a `VisualizationInfo` with a `PerspectiveCamera`: `CameraViewPoint` (the eye),
  `CameraDirection`, `CameraUpVector` (Z up) and a 45 degree `FieldOfView`. The viewer orbits its
  target at `distance`, with `yaw` and `pitch`, and Z up, in the same coordinates as the IFC file.
  The eye is therefore `target + distance * (cos p cos y, cos p sin y, sin p)`.
- The single-topic export (`GET .../issues/{iid}/bcf`) is unchanged and has no viewpoint. A markup
  that refers to a file the response does not contain would be wrong.
- Selections are not written. A selection in BCF is an IFC GlobalId, and a viewpoint stores element
  ids, which are not GlobalIds.
- The engine's own reader accepts the markup and finds the viewpoint reference (tested).

## Consequences
- Other BCF tools will show the camera only if they follow the BCF 2.1 file layout. The spec's
  `VisualizationInfo` element names are used exactly. A BCF viewer check is still needed.
- The snapshot image is not written. A viewpoint without one shows no thumbnail in tools that use
  it.
- Import does not read viewpoints back. The import ignores them, as before.
- Selections would need the GlobalId stored with each viewer selection. That is an API change
  (viewpoint elements would carry `ifc_guid`), recorded in todo.md.
