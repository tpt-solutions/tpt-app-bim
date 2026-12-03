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

use tpt_c_geometry::{detect_clashes, detect_mesh_clashes, BoundingBox, Mesh, Point3};

/// One element of one model, with the geometry used for clash tests.
#[derive(Debug, Clone)]
pub struct Element {
    pub id: String,
    pub name: String,
    pub category: String,
    pub mesh: Mesh,
}

/// A clashing pair, one element from each model.
#[derive(Debug, Clone, PartialEq)]
pub struct Pair {
    pub a: ElementRef,
    pub b: ElementRef,
    pub triangle_pairs: usize,
    /// Overlap volume of the two elements' bounding boxes, in cubic metres. Approximate.
    pub overlap_volume: f64,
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
            // An element never clashes with itself. Two uploads of one design share element ids
            // (they come from the IFC GlobalIds), so the same element can meet its own copy.
            (lo < split && hi >= split && all[lo].id != all[hi].id).then_some((
                lo,
                hi,
                c.triangle_pairs,
            ))
        })
        .map(|(lo, hi, triangle_pairs)| Pair {
            a: element_ref(&all[lo]),
            b: element_ref(&all[hi]),
            triangle_pairs,
            overlap_volume: box_overlap_volume(&all[lo].mesh, &all[hi].mesh),
        })
        .collect();
    pairs.sort_by(|x, y| (&x.a.id, &x.b.id).cmp(&(&y.a.id, &y.b.id)));
    Ok(pairs)
}

/// Bounding box of a mesh, or None if it has no vertices.
fn mesh_box(mesh: &Mesh) -> Option<BoundingBox> {
    if mesh.vertices.is_empty() {
        return None;
    }
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for v in &mesh.vertices {
        for (i, c) in [v.x, v.y, v.z].into_iter().enumerate() {
            lo[i] = lo[i].min(c);
            hi[i] = hi[i].max(c);
        }
    }
    Some(BoundingBox::from_corners(
        Point3::new(lo[0], lo[1], lo[2]),
        Point3::new(hi[0], hi[1], hi[2]),
    ))
}

/// Overlap volume of two meshes' bounding boxes, from the engine's `detect_clashes`. Zero when the boxes do not meet.
fn box_overlap_volume(a: &Mesh, b: &Mesh) -> f64 {
    let (Some(ba), Some(bb)) = (mesh_box(a), mesh_box(b)) else {
        return 0.0;
    };
    detect_clashes(&[(0usize, ba), (1usize, bb)])
        .first()
        .map_or(0.0, |c| c.overlap_volume)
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
            s.member("overlap_volume")?;
            s.float(p.overlap_volume)?;
            s.object_end()?;
        }
        s.array_end()?;
        s.object_end()
    })
    .expect("result document always encodes")
}

/// One pair as the results endpoint returns it. The approval fields are filled in when a
/// response is built, not when the check runs. So an approval applies to every check that finds
/// the same pair, including checks run before it was approved.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultPair {
    pub a_element: String,
    pub a_name: String,
    pub a_category: String,
    pub b_element: String,
    pub b_name: String,
    pub b_category: String,
    pub triangle_pairs: u64,
    pub overlap_volume: f64,
    pub approved: bool,
    pub approval_reason: Option<String>,
}

impl ResultPair {
    /// The pair as stored, with no approval.
    pub fn from_pair(p: &Pair) -> Self {
        Self {
            a_element: p.a.id.clone(),
            a_name: p.a.name.clone(),
            a_category: p.a.category.clone(),
            b_element: p.b.id.clone(),
            b_name: p.b.name.clone(),
            b_category: p.b.category.clone(),
            triangle_pairs: p.triangle_pairs as u64,
            overlap_volume: p.overlap_volume,
            approved: false,
            approval_reason: None,
        }
    }
}

/// Read a stored result document (see [`results_json`]) back into pairs.
pub fn parse_results(doc: &str) -> Result<Vec<ResultPair>, String> {
    let parsed: Result<Vec<ResultPair>, nanojson::ParseError> =
        nanojson::parse_as(doc.as_bytes(), |p| {
            let mut pairs = Vec::new();
            p.object_begin()?;
            while let Some(key) = p.member_decoded()?.map(str::to_owned) {
                if key != "pairs" {
                    return Err(p.unknown_field());
                }
                p.array_begin()?;
                while p.array_item()? {
                    pairs.push(parse_pair(p)?);
                }
                p.array_end()?;
            }
            p.object_end()?;
            Ok(pairs)
        });
    parsed.map_err(|e| e.to_string())
}

fn parse_pair(p: &mut nanojson::Parser<'_, '_>) -> Result<ResultPair, nanojson::ParseError> {
    let mut pair = ResultPair {
        a_element: String::new(),
        a_name: String::new(),
        a_category: String::new(),
        b_element: String::new(),
        b_name: String::new(),
        b_category: String::new(),
        triangle_pairs: 0,
        overlap_volume: 0.0,
        approved: false,
        approval_reason: None,
    };
    p.object_begin()?;
    while let Some(key) = p.member_decoded()?.map(str::to_owned) {
        match key.as_str() {
            "a_element" => pair.a_element = p.string()?.to_owned(),
            "a_name" => pair.a_name = p.string()?.to_owned(),
            "a_category" => pair.a_category = p.string()?.to_owned(),
            "b_element" => pair.b_element = p.string()?.to_owned(),
            "b_name" => pair.b_name = p.string()?.to_owned(),
            "b_category" => pair.b_category = p.string()?.to_owned(),
            "triangle_pairs" => pair.triangle_pairs = p.float::<u64>()?,
            "overlap_volume" => pair.overlap_volume = p.float::<f64>()?,
            _ => return Err(p.unknown_field()),
        }
    }
    p.object_end()?;
    Ok(pair)
}

/// The results response: `{"pairs": [...]}`, each pair with its approval. Unlike the stored
/// document, this carries `approved` and `approval_reason`.
pub fn render_results(pairs: &[ResultPair]) -> String {
    nanojson::stringify_as(|s| {
        s.object_begin()?;
        s.member("pairs")?;
        s.array_begin()?;
        for p in pairs {
            s.object_begin()?;
            for (key, value) in [
                ("a_element", &p.a_element),
                ("a_name", &p.a_name),
                ("a_category", &p.a_category),
                ("b_element", &p.b_element),
                ("b_name", &p.b_name),
                ("b_category", &p.b_category),
            ] {
                s.member(key)?;
                s.string(value)?;
            }
            s.member("triangle_pairs")?;
            s.unsigned(p.triangle_pairs)?;
            s.member("overlap_volume")?;
            s.float(p.overlap_volume)?;
            s.member("approved")?;
            s.boolean(p.approved)?;
            s.member("approval_reason")?;
            match &p.approval_reason {
                Some(r) => s.string(r)?,
                None => s.null()?,
            }
            s.object_end()?;
        }
        s.array_end()?;
        s.object_end()
    })
    .expect("results always encode")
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
        assert!(pairs[0].overlap_volume > 0.0, "{pairs:?}");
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
            overlap_volume: 0.25,
        }];
        let json = results_json(&pairs);
        assert!(json.contains(r#""a_name":"Wall \"A\"""#), "{json}");
        assert!(json.contains(r#""triangle_pairs":7"#), "{json}");
        assert!(json.contains(r#""overlap_volume":0.25"#), "{json}");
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

#[cfg(test)]
mod results_tests {
    use super::*;

    fn pair(a: &str, b: &str) -> Pair {
        let side = |id: &str| ElementRef {
            id: id.into(),
            name: format!("name {id}"),
            category: "Wall".into(),
        };
        Pair {
            a: side(a),
            b: side(b),
            triangle_pairs: 3,
            overlap_volume: 0.125,
        }
    }

    #[test]
    fn stored_document_reads_back_into_the_same_pairs() {
        let stored = results_json(&[pair("aa", "bb"), pair("cc", "dd")]);
        let parsed = parse_results(&stored).expect("parses");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].a_element, "aa");
        assert_eq!(parsed[0].b_element, "bb");
        assert_eq!(parsed[0].triangle_pairs, 3);
        assert_eq!(parsed[0].overlap_volume, 0.125);
        assert!(!parsed[0].approved);
    }

    #[test]
    fn rendered_results_carry_approval_fields() {
        let mut pairs: Vec<ResultPair> = parse_results(&results_json(&[pair("aa", "bb")])).unwrap();
        pairs[0].approved = true;
        pairs[0].approval_reason = Some("door swing, by design".into());
        let text = render_results(&pairs);
        assert!(text.contains(r#""approved":true"#), "{text}");
        assert!(
            text.contains(r#""approval_reason":"door swing, by design""#),
            "{text}"
        );
        assert!(text.contains(r#""a_element":"aa""#), "{text}");
    }

    #[test]
    fn empty_and_malformed_documents() {
        assert_eq!(parse_results(r#"{"pairs":[]}"#).unwrap(), Vec::new());
        assert!(parse_results(r#"{"other":[]}"#).is_err());
        assert!(parse_results("not json").is_err());
    }
}

#[cfg(test)]
mod same_element_tests {
    use super::*;
    use tpt_c_geometry::Point3;

    fn box_mesh() -> Mesh {
        let v = |x: f64, y: f64, z: f64| Point3 { x, y, z };
        Mesh::new(
            vec![
                v(0.0, 0.0, 0.0),
                v(1.0, 0.0, 0.0),
                v(1.0, 1.0, 0.0),
                v(0.0, 1.0, 0.0),
                v(0.0, 0.0, 1.0),
                v(1.0, 0.0, 1.0),
                v(1.0, 1.0, 1.0),
                v(0.0, 1.0, 1.0),
            ],
            vec![
                [0, 1, 2],
                [0, 2, 3],
                [4, 5, 6],
                [4, 6, 7],
                [0, 1, 5],
                [0, 5, 4],
                [2, 3, 7],
                [2, 7, 6],
                [1, 2, 6],
                [1, 6, 5],
                [0, 3, 7],
                [0, 7, 4],
            ],
        )
    }

    fn element(id: &str) -> Element {
        Element {
            id: id.into(),
            name: "wall".into(),
            category: "Wall".into(),
            mesh: box_mesh(),
        }
    }

    #[tokio::test]
    async fn the_same_element_in_two_models_is_not_a_clash() {
        let pairs = detect(vec![element("same")], vec![element("same")], 0.0)
            .await
            .unwrap();
        assert!(pairs.is_empty(), "{pairs:?}");
    }

    #[tokio::test]
    async fn different_elements_that_overlap_still_clash() {
        let pairs = detect(vec![element("a")], vec![element("b")], 0.0)
            .await
            .unwrap();
        assert_eq!(pairs.len(), 1);
    }
}
