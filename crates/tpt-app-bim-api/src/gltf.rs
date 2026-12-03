// SPDX-License-Identifier: MIT OR Apache-2.0
//! glTF export of a stored IFC model (spec §7, Phase 2.3).
//!
//! The IFC file is the source of truth. The first request for a model parses it with
//! tpt-c-ifc and writes one glTF node per element that has geometry. The result is kept
//! in a bounded cache keyed by the object key, which is unique per upload and never
//! rewritten, so a cached entry cannot go stale. Callers must still check tenant access
//! before reading the cache.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::Mutex;

use bytes::Bytes;
use tpt_c_gltf::{export_meshes, GltfError, MeshItem};

/// Most glTF documents kept at once.
const CACHE_MAX_ENTRIES: usize = 16;
/// Total bytes kept at once. A single export larger than this is not cached.
const CACHE_MAX_BYTES: usize = 256 * 1024 * 1024;

/// Bounded first-in, first-out cache of exported glTF documents.
#[derive(Default)]
pub struct GltfCache {
    inner: Mutex<CacheState>,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<String, Bytes>,
    order: VecDeque<String>,
    bytes: usize,
}

impl GltfCache {
    /// The cached document for an object key, if present.
    pub fn get(&self, key: &str) -> Option<Bytes> {
        let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        state.entries.get(key).cloned()
    }

    /// Store a document. Evicts the oldest entries until the limits hold.
    pub fn insert(&self, key: &str, json: Bytes) {
        if json.len() > CACHE_MAX_BYTES {
            return;
        }
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if state.entries.contains_key(key) {
            return;
        }
        state.bytes += json.len();
        state.entries.insert(key.to_string(), json);
        state.order.push_back(key.to_string());
        while state.entries.len() > CACHE_MAX_ENTRIES || state.bytes > CACHE_MAX_BYTES {
            let Some(oldest) = state.order.pop_front() else {
                break;
            };
            if let Some(removed) = state.entries.remove(&oldest) {
                state.bytes -= removed.len();
            }
        }
    }
}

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

/// One exported element, in the order its glTF node appears (ADR-0018).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementEntry {
    /// Position of the element's node among the mesh nodes, from 0.
    pub index: usize,
    pub element: String,
    pub name: String,
    pub category: String,
}

/// The elements of an IFC file in glTF node order. The glTF export writes one mesh node per
/// element in this same order, so a viewer can map a picked node back to an element id. That
/// is why the engine's export needs no element ids of its own.
pub fn element_index(ifc_text: &str) -> Result<Vec<ElementEntry>, ExportError> {
    let doc = tpt_c_ifc::parse(ifc_text).map_err(|e| ExportError::Ifc(e.to_string()))?;
    let project = tpt_c_ifc::to_model(&doc).map_err(|e| ExportError::Ifc(e.to_string()))?;
    let info: HashMap<_, _> = project
        .elements
        .iter()
        .map(|e| (e.id, (e.name.clone(), e.category.clone())))
        .collect();
    Ok(tpt_c_ifc::element_meshes(&doc)
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let (name, category) = info
                .get(&m.element)
                .cloned()
                .unwrap_or_else(|| ("element".to_string(), "unknown".to_string()));
            ElementEntry {
                index,
                element: m.element.to_string(),
                name,
                category,
            }
        })
        .collect())
}

/// The element index as JSON: `[{"index", "element", "name", "category"}, ...]`.
pub fn element_index_json(entries: &[ElementEntry]) -> String {
    nanojson::stringify_as(|s| {
        s.array_begin()?;
        for e in entries {
            s.object_begin()?;
            s.member("index")?;
            s.unsigned(e.index as u64)?;
            for (key, value) in [
                ("element", &e.element),
                ("name", &e.name),
                ("category", &e.category),
            ] {
                s.member(key)?;
                s.string(value)?;
            }
            s.object_end()?;
        }
        s.array_end()
    })
    .expect("element index always encodes")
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

    #[test]
    fn cache_returns_what_was_inserted() {
        let cache = GltfCache::default();
        assert!(cache.get("a").is_none());
        cache.insert("a", Bytes::from_static(b"{}"));
        assert_eq!(cache.get("a").unwrap(), Bytes::from_static(b"{}"));
    }

    #[test]
    fn cache_evicts_oldest_past_entry_limit() {
        let cache = GltfCache::default();
        for i in 0..=CACHE_MAX_ENTRIES {
            cache.insert(&format!("k{i}"), Bytes::from_static(b"x"));
        }
        assert!(cache.get("k0").is_none(), "oldest entry should be evicted");
        assert!(cache.get(&format!("k{CACHE_MAX_ENTRIES}")).is_some());
    }

    #[test]
    fn cache_skips_documents_over_byte_limit() {
        let cache = GltfCache::default();
        let big = Bytes::from(vec![b' '; CACHE_MAX_BYTES + 1]);
        cache.insert("big", big);
        assert!(cache.get("big").is_none());
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;

    const WITH_GEOMETRY: &str = include_str!("../tests/fixtures/extruded-walls-openings.ifc");

    #[test]
    fn element_index_follows_the_gltf_node_order() {
        let entries = element_index(WITH_GEOMETRY).expect("indexes");
        assert!(!entries.is_empty());
        let gltf = export(WITH_GEOMETRY).expect("exports");
        // One mesh node per element, and the node names appear in the same order.
        // The export is pretty-printed: `"mesh": 0` and `"name": "..."`.
        assert_eq!(gltf.matches("\"mesh\": ").count(), entries.len());
        let mut at = 0;
        for e in &entries {
            let found = gltf[at..].find(&format!("\"name\": \"{}\"", e.name));
            let pos = found.unwrap_or_else(|| panic!("{} not in order", e.name));
            at += pos + 1;
        }
        for (i, e) in entries.iter().enumerate() {
            assert_eq!(e.index, i);
        }
    }

    #[test]
    fn element_index_json_lists_ids_and_names() {
        let entries = element_index(WITH_GEOMETRY).unwrap();
        let text = element_index_json(&entries[..1]);
        assert!(text.starts_with(r#"[{"index":0,"element":""#), "{text}");
        assert!(text.contains(&format!(r#""name":"{}""#, entries[0].name)));
    }
}
