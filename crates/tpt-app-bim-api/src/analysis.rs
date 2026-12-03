// SPDX-License-Identifier: MIT OR Apache-2.0
//! Analysis of stored models: rule-based compliance and revision diff.
//!
//! Compliance runs a declarative rule set (JSON, from tpt-c-verify) over one model. The rule set
//! must carry its own self-tests, which the engine checks before the rules run. The engine ships
//! no regulatory content, so a rule set comes from the caller. See ADR-0014.
//!
//! The diff compares two models of one project by element id. Element ids are derived from IFC
//! GlobalIds, so they match across re-uploads of the same design. See ADR-0015.
//!
//! Both run on a blocking thread, from the request handler. They parse IFC files whole.

use std::collections::{BTreeMap, HashMap};

use crate::clash::{self, Element as GeomElement};

/// Largest rule set accepted, in bytes.
pub const MAX_RULE_SET_BYTES: usize = 256 * 1024;
/// Most failures listed in a compliance report. The count is always exact.
pub const MAX_LISTED_FAILURES: usize = 1000;
/// Movement, in metres, under which an element counts as unmoved in a diff.
pub const DIFF_TOLERANCE_M: f64 = 0.001;
/// Most changes listed per kind in a diff. The counts are always exact.
pub const MAX_LISTED_CHANGES: usize = 1000;

/// Why an analysis could not run. The messages are safe to show to the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalysisError {
    /// The rule set is not valid, has no self-tests, or fails them. The message says why.
    InvalidRuleSet(String),
    /// A stored IFC file no longer parses. Server-side corruption, not the caller's fault.
    Unreadable(String),
    /// The blocking worker panicked or was cancelled.
    Worker(String),
}

impl std::fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnalysisError::InvalidRuleSet(m) => write!(f, "invalid rule set: {m}"),
            AnalysisError::Unreadable(m) => write!(f, "stored model is unreadable: {m}"),
            AnalysisError::Worker(m) => write!(f, "analysis worker failed: {m}"),
        }
    }
}

impl std::error::Error for AnalysisError {}

/// One failing result in a compliance report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub element: String,
    pub name: String,
    pub category: String,
    pub rule_id: String,
    pub reason: String,
}

/// The result of checking one model against one rule set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComplianceReport {
    pub rule_set_id: String,
    pub rule_set_version: String,
    pub source: String,
    pub passed: usize,
    pub failed: usize,
    /// Up to [`MAX_LISTED_FAILURES`] failures, in element order.
    pub failures: Vec<Failure>,
    /// True when `failures` is shorter than `failed`.
    pub failures_truncated: bool,
}

impl ComplianceReport {
    pub fn is_compliant(&self) -> bool {
        self.failed == 0
    }
}

/// What a rule set says about itself, once it has passed its self-tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSetInfo {
    pub rule_set_id: String,
    pub version: String,
    pub title: String,
    pub source: String,
}

/// Parse a rule set, run its self-tests and build its rules. This is the one definition of a valid
/// rule set: the library stores only what passes it, and a check runs only what passes it.
fn load_rule_set(
    rule_set_json: &str,
) -> Result<(tpt_c_verify::RuleSet, RuleSetInfo), AnalysisError> {
    if rule_set_json.len() > MAX_RULE_SET_BYTES {
        return Err(AnalysisError::InvalidRuleSet(format!(
            "larger than {MAX_RULE_SET_BYTES} bytes"
        )));
    }
    let declared = tpt_c_verify::declarative::DeclarativeRuleSet::from_json(rule_set_json)
        .map_err(|e| AnalysisError::InvalidRuleSet(e.to_string()))?;
    declared
        .check_samples()
        .map_err(|e| AnalysisError::InvalidRuleSet(e.to_string()))?;
    let set = declared
        .build()
        .map_err(|e| AnalysisError::InvalidRuleSet(e.to_string()))?;
    let info = RuleSetInfo {
        rule_set_id: declared.meta.id.clone(),
        version: declared.meta.version.clone(),
        title: declared.meta.title.clone(),
        source: declared.meta.source.clone(),
    };
    Ok((set, info))
}

/// Check a rule set without running it on a model: it must parse, pass its self-tests and build.
pub fn validate_rule_set(rule_set_json: &str) -> Result<RuleSetInfo, AnalysisError> {
    load_rule_set(rule_set_json).map(|(_, info)| info)
}

/// Run a declarative rule set over one IFC model.
///
/// The rule set is parsed, its self-tests are run (the engine refuses a set without them, or
/// one that fails them), and then its rules are applied to every element.
pub fn check_compliance(
    ifc_text: &str,
    rule_set_json: &str,
) -> Result<ComplianceReport, AnalysisError> {
    let (set, _) = load_rule_set(rule_set_json)?;

    let doc = tpt_c_ifc::parse(ifc_text).map_err(|e| AnalysisError::Unreadable(e.to_string()))?;
    let project =
        tpt_c_ifc::to_model(&doc).map_err(|e| AnalysisError::Unreadable(e.to_string()))?;
    let report = tpt_c_verify::verify(&project, &set);

    let names: HashMap<String, (String, String)> = project
        .elements
        .iter()
        .map(|e| (e.id.to_string(), (e.name.clone(), e.category.clone())))
        .collect();
    let mut failures = Vec::new();
    let mut failures_truncated = false;
    for result in report.failures() {
        if failures.len() == MAX_LISTED_FAILURES {
            failures_truncated = true;
            break;
        }
        let element = result.element.to_string();
        let (name, category) = names.get(&element).cloned().unwrap_or_default();
        let reason = match &result.outcome {
            tpt_c_verify::Outcome::Fail { reason } => reason.clone(),
            _ => String::new(),
        };
        failures.push(Failure {
            element,
            name,
            category,
            rule_id: result.rule_id.clone(),
            reason,
        });
    }

    Ok(ComplianceReport {
        rule_set_id: report.rule_set_id,
        rule_set_version: report.rule_set_version,
        source: report.source,
        passed: report.passed,
        failed: report.failed,
        failures,
        failures_truncated,
    })
}

/// How one element differs between two models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChangeKind {
    Added,
    Removed,
    /// Same element, different bounding box.
    Moved,
    /// Same element, same place, different name or category.
    Renamed,
}

impl ChangeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeKind::Added => "added",
            ChangeKind::Removed => "removed",
            ChangeKind::Moved => "moved",
            ChangeKind::Renamed => "renamed",
        }
    }
}

/// One element that changed between the two models.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub kind: ChangeKind,
    pub element: String,
    pub name: String,
    pub category: String,
    /// What changed, in words. Empty for added and removed.
    pub detail: String,
}

/// The difference between a base model and a compared model.
#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    pub added: usize,
    pub removed: usize,
    pub moved: usize,
    pub renamed: usize,
    pub unchanged: usize,
    /// Up to [`MAX_LISTED_CHANGES`] per kind, in element-id order.
    pub changes: Vec<Change>,
    pub changes_truncated: bool,
}

/// Bounding box of a mesh as (min, max) corners, or None if it has no vertices.
fn bounds(mesh: &tpt_c_geometry::Mesh) -> Option<([f64; 3], [f64; 3])> {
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
    Some((lo, hi))
}

/// Largest change of any bounding-box corner coordinate, in metres.
fn largest_shift(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3])) -> f64 {
    let mut worst = 0.0f64;
    for i in 0..3 {
        worst = worst
            .max((a.0[i] - b.0[i]).abs())
            .max((a.1[i] - b.1[i]).abs());
    }
    worst
}

/// Compare two IFC models of one project. Only elements with geometry are compared, because
/// that is what the stored glTF and clash checks see.
pub fn diff_models(base_ifc: &str, compare_ifc: &str) -> Result<Diff, AnalysisError> {
    let base = clash::load(base_ifc).map_err(|e| AnalysisError::Unreadable(e.to_string()))?;
    let compared =
        clash::load(compare_ifc).map_err(|e| AnalysisError::Unreadable(e.to_string()))?;
    Ok(diff_elements(&base, &compared))
}

fn diff_elements(base: &[GeomElement], compared: &[GeomElement]) -> Diff {
    let base_by_id: BTreeMap<&str, &GeomElement> =
        base.iter().map(|e| (e.id.as_str(), e)).collect();
    let compare_by_id: BTreeMap<&str, &GeomElement> =
        compared.iter().map(|e| (e.id.as_str(), e)).collect();

    let mut all: Vec<Change> = Vec::new();
    let (mut added, mut removed, mut moved, mut renamed, mut unchanged) = (0, 0, 0, 0, 0);

    for (id, after) in &compare_by_id {
        match base_by_id.get(id) {
            None => {
                added += 1;
                all.push(change(ChangeKind::Added, after, String::new()));
            }
            Some(before) => {
                let mut notes = Vec::new();
                if before.name != after.name {
                    notes.push(format!("name '{}' -> '{}'", before.name, after.name));
                }
                if before.category != after.category {
                    notes.push(format!(
                        "category '{}' -> '{}'",
                        before.category, after.category
                    ));
                }
                let shift = match (bounds(&before.mesh), bounds(&after.mesh)) {
                    (Some(b0), Some(b1)) => largest_shift(b0, b1),
                    _ => 0.0,
                };
                let is_moved = shift > DIFF_TOLERANCE_M;
                if is_moved {
                    moved += 1;
                    notes.insert(0, format!("moved {shift:.3} m"));
                    all.push(change(ChangeKind::Moved, after, notes.join("; ")));
                } else if !notes.is_empty() {
                    renamed += 1;
                    all.push(change(ChangeKind::Renamed, after, notes.join("; ")));
                } else {
                    unchanged += 1;
                }
            }
        }
    }
    for (id, before) in &base_by_id {
        if !compare_by_id.contains_key(id) {
            removed += 1;
            all.push(change(ChangeKind::Removed, before, String::new()));
        }
    }

    all.sort_by(|x, y| (x.kind, &x.element).cmp(&(y.kind, &y.element)));
    let mut kept_per_kind: HashMap<ChangeKind, usize> = HashMap::new();
    let mut changes = Vec::new();
    let mut changes_truncated = false;
    for c in all {
        let kept = kept_per_kind.entry(c.kind).or_insert(0);
        if *kept == MAX_LISTED_CHANGES {
            changes_truncated = true;
            continue;
        }
        *kept += 1;
        changes.push(c);
    }

    Diff {
        added,
        removed,
        moved,
        renamed,
        unchanged,
        changes,
        changes_truncated,
    }
}

fn change(kind: ChangeKind, e: &GeomElement, detail: String) -> Change {
    Change {
        kind,
        element: e.id.clone(),
        name: e.name.clone(),
        category: e.category.clone(),
        detail,
    }
}

/// The compliance report as JSON.
pub fn compliance_json(r: &ComplianceReport) -> String {
    nanojson::stringify_as(|s| {
        s.object_begin()?;
        s.member("rule_set")?;
        s.object_begin()?;
        for (k, v) in [
            ("id", &r.rule_set_id),
            ("version", &r.rule_set_version),
            ("source", &r.source),
        ] {
            s.member(k)?;
            s.string(v)?;
        }
        s.object_end()?;
        s.member("compliant")?;
        s.boolean(r.is_compliant())?;
        s.member("passed")?;
        s.unsigned(r.passed as u64)?;
        s.member("failed")?;
        s.unsigned(r.failed as u64)?;
        s.member("failures_truncated")?;
        s.boolean(r.failures_truncated)?;
        s.member("failures")?;
        s.array_begin()?;
        for f in &r.failures {
            s.object_begin()?;
            for (k, v) in [
                ("element", &f.element),
                ("name", &f.name),
                ("category", &f.category),
                ("rule", &f.rule_id),
                ("reason", &f.reason),
            ] {
                s.member(k)?;
                s.string(v)?;
            }
            s.object_end()?;
        }
        s.array_end()?;
        s.object_end()
    })
    .expect("compliance report always encodes")
}

/// The diff as JSON.
pub fn diff_json(d: &Diff) -> String {
    nanojson::stringify_as(|s| {
        s.object_begin()?;
        for (k, v) in [
            ("added", d.added),
            ("removed", d.removed),
            ("moved", d.moved),
            ("renamed", d.renamed),
            ("unchanged", d.unchanged),
        ] {
            s.member(k)?;
            s.unsigned(v as u64)?;
        }
        s.member("changes_truncated")?;
        s.boolean(d.changes_truncated)?;
        s.member("changes")?;
        s.array_begin()?;
        for c in &d.changes {
            s.object_begin()?;
            for (k, v) in [
                ("kind", c.kind.as_str()),
                ("element", c.element.as_str()),
                ("name", c.name.as_str()),
                ("category", c.category.as_str()),
                ("detail", c.detail.as_str()),
            ] {
                s.member(k)?;
                s.string(v)?;
            }
            s.object_end()?;
        }
        s.array_end()?;
        s.object_end()
    })
    .expect("diff always encodes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tpt_c_geometry::{Mesh, Point3};

    /// Has geometry, unlike sample.ifc, so diffs and compliance have elements to see.
    const SAMPLE_IFC: &str = include_str!("../tests/fixtures/extruded-walls-openings.ifc");
    const EXAMPLE_RULES: &str = include_str!("../../../docs/rules/example-volume.json");

    /// A unit cube at `x`, as an element with geometry.
    fn cube(id: &str, name: &str, category: &str, x: f64) -> GeomElement {
        let v = |dx: f64, dy: f64, dz: f64| Point3::new(x + dx, dy, dz);
        let vertices = vec![
            v(0.0, 0.0, 0.0),
            v(1.0, 0.0, 0.0),
            v(1.0, 1.0, 0.0),
            v(0.0, 1.0, 0.0),
            v(0.0, 0.0, 1.0),
            v(1.0, 0.0, 1.0),
            v(1.0, 1.0, 1.0),
            v(0.0, 1.0, 1.0),
        ];
        GeomElement {
            id: id.into(),
            name: name.into(),
            category: category.into(),
            mesh: Mesh::new(vertices, vec![[0, 1, 2]]),
        }
    }

    #[test]
    fn compliance_runs_a_rule_set_with_its_self_tests() {
        let report = check_compliance(SAMPLE_IFC, EXAMPLE_RULES).expect("runs");
        assert_eq!(report.rule_set_id, "test/volume");
        assert_eq!(report.rule_set_version, "1.0.0");
        assert!(
            report.passed + report.failed > 0,
            "some elements were checked"
        );
        assert_eq!(report.failures.len(), report.failed);
        assert!(report.failures.iter().all(|f| f.rule_id == "V-01"));
    }

    #[test]
    fn compliance_refuses_a_rule_set_without_self_tests() {
        // Cut the samples array out and leave an empty one.
        let cut = EXAMPLE_RULES
            .find("\"samples\"")
            .expect("example has samples");
        let head = EXAMPLE_RULES[..cut].trim_end().trim_end_matches(',');
        let without = format!("{head}, \"samples\": []}}");
        match check_compliance(SAMPLE_IFC, &without) {
            Err(AnalysisError::InvalidRuleSet(m)) => assert!(m.contains("self-test"), "{m}"),
            other => panic!("expected refusal, got {other:?}"),
        }
    }

    #[test]
    fn compliance_refuses_a_rule_set_whose_self_test_fails() {
        // The sample expects one failure. Declaring two makes the self-test disagree.
        let wrong = EXAMPLE_RULES.replace("\"expect_failed\": 1", "\"expect_failed\": 2");
        match check_compliance(SAMPLE_IFC, &wrong) {
            Err(AnalysisError::InvalidRuleSet(m)) => assert!(m.contains("expected 2"), "{m}"),
            other => panic!("expected a failed self-test, got {other:?}"),
        }
    }

    #[test]
    fn compliance_refuses_malformed_json_and_oversized_input() {
        assert!(matches!(
            check_compliance(SAMPLE_IFC, "{not json"),
            Err(AnalysisError::InvalidRuleSet(_))
        ));
        let huge = " ".repeat(MAX_RULE_SET_BYTES + 1);
        assert!(matches!(
            check_compliance(SAMPLE_IFC, &huge),
            Err(AnalysisError::InvalidRuleSet(_))
        ));
    }

    #[test]
    fn diff_reports_added_removed_moved_and_renamed() {
        let base = vec![
            cube("a", "stays", "Wall", 0.0),
            cube("b", "moves", "Wall", 0.0),
            cube("c", "gone", "Wall", 0.0),
            cube("d", "old name", "Slab", 0.0),
        ];
        let compared = vec![
            cube("a", "stays", "Wall", 0.0),
            cube("b", "moves", "Wall", 0.5),
            cube("d", "new name", "Slab", 0.0),
            cube("e", "fresh", "Column", 0.0),
        ];
        let d = diff_elements(&base, &compared);
        assert_eq!(
            (d.added, d.removed, d.moved, d.renamed, d.unchanged),
            (1, 1, 1, 1, 1)
        );
        let kinds: Vec<(ChangeKind, &str)> = d
            .changes
            .iter()
            .map(|c| (c.kind, c.element.as_str()))
            .collect();
        assert!(kinds.contains(&(ChangeKind::Added, "e")));
        assert!(kinds.contains(&(ChangeKind::Removed, "c")));
        assert!(kinds.contains(&(ChangeKind::Moved, "b")));
        assert!(kinds.contains(&(ChangeKind::Renamed, "d")));
        let moved = d
            .changes
            .iter()
            .find(|c| c.kind == ChangeKind::Moved)
            .unwrap();
        assert!(
            moved.detail.starts_with("moved 0.500 m"),
            "{}",
            moved.detail
        );
    }

    #[test]
    fn diff_ignores_movement_within_tolerance() {
        let base = vec![cube("a", "wall", "Wall", 0.0)];
        let compared = vec![cube("a", "wall", "Wall", DIFF_TOLERANCE_M / 2.0)];
        let d = diff_elements(&base, &compared);
        assert_eq!((d.moved, d.unchanged), (0, 1));
    }

    #[test]
    fn identical_models_have_an_empty_diff() {
        let base = vec![
            cube("a", "wall", "Wall", 0.0),
            cube("b", "slab", "Slab", 2.0),
        ];
        let d = diff_elements(&base, &base.clone());
        assert_eq!(d.changes.len(), 0);
        assert_eq!(d.unchanged, 2);
    }

    #[test]
    fn diff_of_a_model_with_itself_is_unchanged() {
        let d = diff_models(SAMPLE_IFC, SAMPLE_IFC).expect("diff runs");
        assert_eq!(d.added + d.removed + d.moved + d.renamed, 0);
        assert!(d.unchanged > 0);
    }

    #[test]
    fn reports_encode_as_json() {
        let report = check_compliance(SAMPLE_IFC, EXAMPLE_RULES).unwrap();
        let text = compliance_json(&report);
        assert!(
            text.starts_with(r#"{"rule_set":{"id":"test/volume""#),
            "{text}"
        );
        let d = diff_elements(&[cube("a", "w", "Wall", 0.0)], &[]);
        assert!(diff_json(&d).contains(r#""kind":"removed""#));
    }
}
