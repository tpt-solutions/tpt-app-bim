// SPDX-License-Identifier: MIT OR Apache-2.0
//! Clash detection between two stored models (spec §7, §8).
//!
//! The geometry comes from tpt-c-ifc (`element_meshes`) and the triangle tests from tpt-c-geometry
//! (`detect_mesh_clashes`). Only pairs with one element from each model are reported. Clashes inside
//! one model are ignored.
//!
//! The check runs on a blocking thread, so the request task keeps serving other requests. It
//! still runs inside the request. A real job queue is the next step (todo.md, Phase 3.1).

use std::collections::HashMap;
use std::fmt;

use tpt_c_geometry::{detect_mesh_clashes, Mesh};

/// One element of one model, with the geometry used for clash tests.
#[derive(Debug, Clone)]
pub struct Element {
    pub id: String,
    pub name: String,
    pub category: String,
    pub mesh: Mesh,
}

/// A clashing pair, one element from each model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub a: ElementRef,
    pub b: ElementRef,
    pub triangle_pairs: usize,
}

/// The element named in a pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementRef {
    pub id: String,
    pub name: String,
    pub category: String,
}

/// Why a clash check could not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClashError {
    /// A stored IFC file no longer parses. This is server-side corruption, not the caller's fault.
    Unreadable(String),
    /// The blocking worker panicked or was cancelled.
    Worker(String),
}

impl fmt::Display for ClashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClashError::Unreadable(m) => write!(f, "stored model is unreadable: {m}"),
            ClashError::Worker(m) => write!(f, "clash worker failed: {m}"),
        }
    }
}

impl std::error::Error for ClashError {}

/// Parse one stored IFC file into its elements with geometry.
pub fn load(ifc_text: &str) -> Result<Vec<Element>, ClashError> {
    let doc = tpt_c_ifc::parse(ifc_text).map_err(|e| ClashError::Unreadable(e.to_string()))?;
    let project = tpt_c_ifc::to_model(&doc).map_err(|e| ClashError::Unreadable(e.to_string()))?;
    let names: HashMap<_, _> = project
        .elements
        .iter()
        .map(|e| (e.id, (e.name.clone(), e.category.clone())))
        .collect();
    Ok(tpt_c_ifc::element_meshes(&doc)
        .into_iter()
        .map(|m| {
            let (name, category) = names
                .get(&m.element)
                .cloned()
                .unwrap_or_else(|| ("element".to_string(), "unknown".to_string()));
            Element {
                id: m.element.to_string(),
                name,
                category,
                mesh: m.mesh,
            }
        })
        .collect())
}

/// Find clashes between the elements of `a` and the elements of `b`. Runs on a blocking thread.
pub async fn detect(
    a: Vec<Element>,
    b: Vec<Element>,
    tolerance: f64,
) -> Result<Vec<Pair>, ClashError> {
    let split = a.len();
    let all: Vec<Element> = a.into_iter().chain(b).collect();
    let found = tokio::task::spawn_blocking(move || {
        let items: Vec<(usize, Mesh)> = all
            .iter()
            .enumerate()
            .map(|(i, e)| (i, e.mesh.clone()))
            .collect();
        let clashes = detect_mesh_clashes(&items, tolerance);
        (clashes, all)
    })
    .await
    .map_err(|e| ClashError::Worker(e.to_string()))?;

    let (clashes, all) = found;
    let mut pairs: Vec<Pair> = clashes
        .into_iter()
        // Keep only pairs with one element from each model, and put the model-A element first.
        .filter_map(|c| {
            let (lo, hi) = if c.a < c.b { (c.a, c.b) } else { (c.b, c.a) };
            (lo < split && hi >= split).then_some((lo, hi, c.triangle_pairs))
        })
        .map(|(lo, hi, triangle_pairs)| Pair {
            a: element_ref(&all[lo]),
            b: element_ref(&all[hi]),
            triangle_pairs,
        })
        .collect();
    pairs.sort_by(|x, y| (&x.a.id, &x.b.id).cmp(&(&y.a.id, &y.b.id)));
    Ok(pairs)
}

fn element_ref(e: &Element) -> ElementRef {
    ElementRef {
        id: e.id.clone(),
        name: e.name.clone(),
        category: e.category.clone(),
    }
}

/// The stored result document: one object with a `pairs` array. This is what the results endpoint returns.
pub fn results_json(pairs: &[Pair]) -> String {
    nanojson::stringify_as(|s| {
        s.object_begin()?;
        s.member("pairs")?;
        s.array_begin()?;
        for p in pairs {
            s.object_begin()?;
            for (key, value) in [
                ("a_element", &p.a.id),
                ("a_name", &p.a.name),
                ("a_category", &p.a.category),
                ("b_element", &p.b.id),
                ("b_name", &p.b.name),
                ("b_category", &p.b.category),
            ] {
                s.member(key)?;
                s.string(value)?;
            }
            s.member("triangle_pairs")?;
            s.unsigned(p.triangle_pairs as u64)?;
            s.object_end()?;
        }
        s.array_end()?;
        s.object_end()
    })
    .expect("result document always encodes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tpt_c_geometry::Point3;

    /// An axis-aligned box as a triangle mesh, with its lower corner at `origin`.
    fn cube(origin: [f64; 3], size: f64) -> Mesh {
        let [x, y, z] = origin;
        let p = |dx: f64, dy: f64, dz: f64| Point3 {
            x: x + dx * size,
            y: y + dy * size,
            z: z + dz * size,
        };
        let vertices = vec![
            p(0.0, 0.0, 0.0),
            p(1.0, 0.0, 0.0),
            p(1.0, 1.0, 0.0),
            p(0.0, 1.0, 0.0),
            p(0.0, 0.0, 1.0),
            p(1.0, 0.0, 1.0),
            p(1.0, 1.0, 1.0),
            p(0.0, 1.0, 1.0),
        ];
        let triangles = vec![
            [0, 1, 2],
            [0, 2, 3],
            [4, 6, 5],
            [4, 7, 6],
            [0, 4, 5],
            [0, 5, 1],
            [1, 5, 6],
            [1, 6, 2],
            [2, 6, 7],
            [2, 7, 3],
            [3, 7, 4],
            [3, 4, 0],
        ];
        Mesh::new(vertices, triangles)
    }

    fn element(id: &str, mesh: Mesh) -> Element {
        Element {
            id: id.into(),
            name: format!("{id}-name"),
            category: "Wall".into(),
            mesh,
        }
    }

    #[tokio::test]
    async fn overlapping_elements_across_models_clash() {
        let a = vec![element("a1", cube([0.0, 0.0, 0.0], 2.0))];
        let b = vec![element("b1", cube([1.0, 1.0, 1.0], 2.0))];
        let pairs = detect(a, b, 0.0).await.unwrap();
        assert_eq!(pairs.len(), 1, "{pairs:?}");
        assert_eq!(pairs[0].a.id, "a1");
        assert_eq!(pairs[0].b.id, "b1");
        assert!(pairs[0].triangle_pairs > 0);
    }

    #[tokio::test]
    async fn distant_elements_do_not_clash() {
        let a = vec![element("a1", cube([0.0, 0.0, 0.0], 1.0))];
        let b = vec![element("b1", cube([10.0, 10.0, 10.0], 1.0))];
        assert!(detect(a, b, 0.0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn clashes_inside_one_model_are_ignored() {
        let a = vec![
            element("a1", cube([0.0, 0.0, 0.0], 2.0)),
            element("a2", cube([1.0, 1.0, 1.0], 2.0)),
        ];
        assert!(detect(a, Vec::new(), 0.0).await.unwrap().is_empty());
    }

    #[test]
    fn results_document_names_the_pairs() {
        let pairs = vec![Pair {
            a: ElementRef {
                id: "a1".into(),
                name: "Wall \"A\"".into(),
                category: "Wall".into(),
            },
            b: ElementRef {
                id: "b1".into(),
                name: "Slab".into(),
                category: "Slab".into(),
            },
            triangle_pairs: 7,
        }];
        let json = results_json(&pairs);
        assert!(json.contains(r#""a_name":"Wall \"A\"""#), "{json}");
        assert!(json.contains(r#""triangle_pairs":7"#), "{json}");
    }

    #[test]
    fn load_rejects_text_that_is_not_ifc() {
        assert!(matches!(load("hello"), Err(ClashError::Unreadable(_))));
    }

    #[test]
    fn load_reads_the_engine_geometry_sample() {
        let elements = load(include_str!(
            "../tests/fixtures/extruded-walls-openings.ifc"
        ))
        .unwrap();
        assert!(!elements.is_empty());
        assert!(elements.iter().all(|e| !e.mesh.triangles.is_empty()));
    }
}
