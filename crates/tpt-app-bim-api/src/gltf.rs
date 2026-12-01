// SPDX-License-Identifier: MIT OR Apache-2.0
//! glTF export of a stored IFC model (spec §7, Phase 2.3).
//!
//! The IFC file is the source of truth. Each request parses it again with tpt-c-ifc
//! and writes one glTF node per element that has geometry. Nothing is cached yet.

use std::collections::HashMap;
use std::fmt;

use tpt_c_gltf::{export_meshes, GltfError, MeshItem};

/// Why a model could not be exported.
#[derive(Debug)]
pub enum ExportError {
    /// The stored file no longer parses or maps. It was accepted on upload, so this means corruption.
    Ifc(String),
    /// A triangle index or coordinate does not fit glTF.
    Geometry(String),
    /// The glTF writer refused the document.
    Gltf(GltfError),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportError::Ifc(m) => write!(f, "stored IFC is unreadable: {m}"),
            ExportError::Geometry(m) => write!(f, "geometry cannot be exported: {m}"),
            ExportError::Gltf(e) => write!(f, "glTF export failed: {e}"),
        }
    }
}

impl std::error::Error for ExportError {}

impl From<GltfError> for ExportError {
    fn from(e: GltfError) -> Self {
        ExportError::Gltf(e)
    }
}

/// One element, with its positions and triangles copied out of the parsed document.
type OwnedMesh = (String, String, Vec<[f64; 3]>, Vec<[u32; 3]>);

/// Export the elements of an IFC file as one glTF JSON document.
pub fn export(ifc_text: &str) -> Result<String, ExportError> {
    let doc = tpt_c_ifc::parse(ifc_text).map_err(|e| ExportError::Ifc(e.to_string()))?;
    let project = tpt_c_ifc::to_model(&doc).map_err(|e| ExportError::Ifc(e.to_string()))?;
    let meshes = tpt_c_ifc::element_meshes(&doc);

    // Element names and categories, looked up by the same ids the meshes carry.
    let info: HashMap<_, _> = project
        .elements
        .iter()
        .map(|e| (e.id, (e.name.clone(), e.category.clone())))
        .collect();

    // Build owned buffers first, so the borrowed MeshItems below can point at them.
    let mut owned: Vec<OwnedMesh> = Vec::with_capacity(meshes.len());
    for m in &meshes {
        let (name, category) = info
            .get(&m.element)
            .cloned()
            .unwrap_or_else(|| ("element".to_string(), "unknown".to_string()));
        let positions: Vec<[f64; 3]> = m.mesh.vertices.iter().map(|p| [p.x, p.y, p.z]).collect();
        let mut triangles = Vec::with_capacity(m.mesh.triangles.len());
        for t in &m.mesh.triangles {
            let mut tri = [0u32; 3];
            for (slot, index) in tri.iter_mut().zip(t.iter()) {
                *slot = u32::try_from(*index)
                    .map_err(|_| ExportError::Geometry("vertex index exceeds u32".into()))?;
            }
            triangles.push(tri);
        }
        owned.push((name, category, positions, triangles));
    }

    let items: Vec<MeshItem<'_>> = owned
        .iter()
        .map(|(name, category, positions, triangles)| MeshItem {
            name,
            category,
            positions,
            triangles,
        })
        .collect();
    let gltf = export_meshes(&items)?;
    gltf.to_json().map_err(ExportError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WITH_GEOMETRY: &str = include_str!("../tests/fixtures/extruded-walls-openings.ifc");

    #[test]
    fn exports_geometry_as_gltf_json() {
        let json = export(WITH_GEOMETRY).unwrap();
        assert!(json.contains("\"asset\""), "{json}");
        assert!(json.contains("\"meshes\""), "{json}");
        assert!(json.contains("\"nodes\""), "{json}");
    }

    #[test]
    fn rejects_text_that_is_not_ifc() {
        assert!(matches!(export("hello"), Err(ExportError::Ifc(_))));
    }
}
