# ADR-0018: The viewer maps glTF nodes to element ids through an element index

Status: Accepted. Resolves the todo.md item "element ids in glTF nodes", without an engine change.

## Context
The 3D view could not say which element was picked. The engine's `export_meshes` writes each
node's name and category, not the element id. So clash results, which name elements by id, could
not be shown in the 3D view, and viewpoints could only name a selection (ADR-0017).

## Decision
- `GET /api/v1/projects/{pid}/models/{mid}/elements` returns the model's elements in glTF node
  order: `[{"index", "element", "name", "category"}, ...]`. Index `i` is the i-th mesh node.
- The export and the index are built from the same `element_meshes` list, in the same order. A
  test checks that the exported nodes carry the same names in the same order.
- The viewer loads the index with the model and uses it only if its length equals the number of
  loaded parts. If the lengths differ, no ids are used, and a pick is recorded by name only.
- A picked element carries its id into an issue's viewpoint (`selected[].element`, validated as
  an id).
- The review panel's "Show in 3D" highlights a clash pair's two elements. The viewer highlights the
  ones that are in the model on screen. A highlight is a `mark` on the viewer, cleared by "Clear
  highlight" or by loading another model.

## Consequences
- The mapping depends on the engine keeping node order and on the export skipping no meshes. The
  length check catches a mismatch, and the test catches a change in order. If the engine changes
  either, the mismatch shows up here rather than as wrong highlights.
- The index is computed on each request by parsing the IFC, like the diff and compliance. A cache
  would follow the glTF cache (ADR-0012).
- The engine's own export would be simpler with the id in each node's `extras`. That is an engine
  change, and the mapping works without it. It is recorded in todo.md as an option.
- Two elements with the same id in one model would share a highlight. IFC GlobalIds are unique in
  a file, so this does not occur for valid files.
