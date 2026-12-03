// SPDX-License-Identifier: MIT OR Apache-2.0
//! JSON payloads for the HTTP API (spec §7). Encoded with nanojson.
//!
//! Serialization and parsing are written by hand. nanojson's derive macros are
//! not used, because the spec bans proc-macros for payloads (docs/adr/0003).
//! Parsing is strict: unknown fields are rejected, since both ends of these
//! payloads are this codebase.

use std::fmt;

use crate::store::ClashApproval;

/// Response for a single model (`GET /api/v1/projects/:pid/models/:mid`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelResponse {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub created_at: String,
}

/// Response for a project (`GET /api/v1/projects/:pid`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectResponse {
    pub id: String,
    pub name: String,
    pub created_at: String,
}

/// Request body for creating a project (`POST /api/v1/projects`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCreate {
    pub name: String,
}

impl ProjectCreate {
    pub fn from_json(src: &[u8]) -> Result<Self, PayloadError> {
        let mut f = Fields::new(&["name"]);
        decode(src, &mut f)?;
        Ok(Self {
            name: f.take("name")?,
        })
    }
}

/// Error body returned with non-2xx responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorResponse {
    pub error: String,
}

/// Payload encoding or decoding failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadError(String);

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid payload: {}", self.0)
    }
}

impl std::error::Error for PayloadError {}

impl ModelResponse {
    pub fn to_json(&self) -> String {
        encode(&[
            ("id", &self.id),
            ("project_id", &self.project_id),
            ("name", &self.name),
            ("created_at", &self.created_at),
        ])
    }

    pub fn from_json(src: &[u8]) -> Result<Self, PayloadError> {
        let mut f = Fields::new(&["id", "project_id", "name", "created_at"]);
        decode(src, &mut f)?;
        Ok(Self {
            id: f.take("id")?,
            project_id: f.take("project_id")?,
            name: f.take("name")?,
            created_at: f.take("created_at")?,
        })
    }
}

impl ProjectResponse {
    pub fn to_json(&self) -> String {
        encode(&[
            ("id", &self.id),
            ("name", &self.name),
            ("created_at", &self.created_at),
        ])
    }

    pub fn from_json(src: &[u8]) -> Result<Self, PayloadError> {
        let mut f = Fields::new(&["id", "name", "created_at"]);
        decode(src, &mut f)?;
        Ok(Self {
            id: f.take("id")?,
            name: f.take("name")?,
            created_at: f.take("created_at")?,
        })
    }
}

impl ErrorResponse {
    pub fn to_json(&self) -> String {
        encode(&[("error", &self.error)])
    }
}

/// Encode an object of string fields, keys in the given order.
fn encode(fields: &[(&str, &String)]) -> String {
    nanojson::stringify_as(|s| {
        s.object_begin()?;
        for (key, value) in fields {
            s.member(key)?;
            s.string(value)?;
        }
        s.object_end()
    })
    // Only nesting depth can fail, and these objects are flat.
    .expect("flat string object always encodes")
}

/// Collects string fields from one object, rejecting unknown and missing keys.
struct Fields {
    expected: &'static [&'static str],
    values: Vec<(&'static str, Option<String>)>,
}

impl Fields {
    fn new(expected: &'static [&'static str]) -> Self {
        Self {
            expected,
            values: expected.iter().map(|k| (*k, None)).collect(),
        }
    }

    fn take(&mut self, key: &'static str) -> Result<String, PayloadError> {
        self.values
            .iter_mut()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.take())
            .ok_or_else(|| PayloadError(format!("missing field `{key}`")))
    }
}

fn decode(src: &[u8], out: &mut Fields) -> Result<(), PayloadError> {
    let expected = out.expected;
    let parsed: Result<Vec<(String, String)>, nanojson::ParseError> =
        nanojson::parse_as(src, |p| {
            let mut pairs = Vec::new();
            p.object_begin()?;
            while let Some(key) = p.member_decoded()?.map(str::to_owned) {
                let value = p.string()?.to_owned();
                pairs.push((key, value));
            }
            p.object_end()?;
            Ok(pairs)
        });
    let pairs = parsed.map_err(|e| PayloadError(e.to_string()))?;
    for (key, value) in pairs {
        let slot = expected
            .iter()
            .position(|k| *k == key)
            .ok_or_else(|| PayloadError(format!("unknown field `{key}`")))?;
        if out.values[slot].1.is_some() {
            return Err(PayloadError(format!("duplicate field `{key}`")));
        }
        out.values[slot].1 = Some(value);
    }
    Ok(())
}

/// Encode a list of models as a JSON array.
pub fn models_to_json(items: &[ModelResponse]) -> String {
    nanojson::stringify_as(|s| {
        s.array_begin()?;
        for item in items {
            s.object_begin()?;
            for (key, value) in [
                ("id", &item.id),
                ("project_id", &item.project_id),
                ("name", &item.name),
                ("created_at", &item.created_at),
            ] {
                s.member(key)?;
                s.string(value)?;
            }
            s.object_end()?;
        }
        s.array_end()
    })
    // Only nesting depth can fail, and this structure is two levels deep.
    .expect("model list always encodes")
}
/// Encode a list of projects as a JSON array.
pub fn projects_to_json(items: &[ProjectResponse]) -> String {
    nanojson::stringify_as(|s| {
        s.array_begin()?;
        for item in items {
            s.object_begin()?;
            for (key, value) in [
                ("id", &item.id),
                ("name", &item.name),
                ("created_at", &item.created_at),
            ] {
                s.member(key)?;
                s.string(value)?;
            }
            s.object_end()?;
        }
        s.array_end()
    })
    // Only nesting depth can fail, and this structure is two levels deep.
    .expect("project list always encodes")
}

/// The largest number of selected elements in one viewpoint.
pub const MAX_VIEWPOINT_SELECTION: usize = 20;

/// A camera, as the viewer keeps it: an orbit around `target`.
#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    pub target: [f64; 3],
    pub yaw: f64,
    pub pitch: f64,
    pub distance: f64,
}

/// An element the reviewer had selected, by name and category, and by element id when the viewer
/// knew it (from the model's element index, ADR-0018).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedElement {
    pub name: String,
    pub category: String,
    pub element: Option<String>,
}

/// True for the 8-4-4-4-12 hex form of an id.
fn is_element_id(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

/// What the reviewer saw when the issue was raised (ADR-0017).
#[derive(Debug, Clone, PartialEq)]
pub struct Viewpoint {
    pub camera: Option<Camera>,
    /// Height of the section plane, in metres, when one was active.
    pub section_height: Option<f64>,
    pub selected: Vec<SelectedElement>,
}

impl Viewpoint {
    /// Refuse values the viewer could not have produced.
    pub fn validate(&self) -> Result<(), PayloadError> {
        if let Some(c) = &self.camera {
            let finite = c.target.iter().all(|v| v.is_finite())
                && c.yaw.is_finite()
                && c.pitch.is_finite()
                && c.distance.is_finite();
            if !finite || c.distance <= 0.0 {
                return Err(PayloadError(
                    "viewpoint.camera needs finite values and a positive distance".into(),
                ));
            }
        }
        if let Some(h) = self.section_height {
            if !h.is_finite() {
                return Err(PayloadError(
                    "viewpoint.section_height must be finite".into(),
                ));
            }
        }
        if self.selected.len() > MAX_VIEWPOINT_SELECTION {
            return Err(PayloadError(format!(
                "viewpoint.selected holds at most {MAX_VIEWPOINT_SELECTION} elements"
            )));
        }
        for e in &self.selected {
            if e.name.chars().count() > 200 || e.category.chars().count() > 200 {
                return Err(PayloadError(
                    "viewpoint.selected names are at most 200 characters".into(),
                ));
            }
            if let Some(id) = &e.element {
                if !is_element_id(id) {
                    return Err(PayloadError(
                        "viewpoint.selected element must be an id".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// The stored form: one JSON object.
    pub fn to_json(&self) -> String {
        nanojson::stringify_as(|s| write_viewpoint(s, self)).expect("viewpoint always encodes")
    }

    /// Read the stored form back.
    pub fn from_json_text(text: &str) -> Result<Self, String> {
        let parsed: Result<Viewpoint, nanojson::ParseError> =
            nanojson::parse_as(text.as_bytes(), parse_viewpoint);
        parsed.map_err(|e| e.to_string())
    }
}

/// Request body for creating an issue (`POST /api/v1/projects/:pid/issues`).
#[derive(Debug, Clone, PartialEq)]
pub struct IssueCreate {
    pub title: String,
    pub assigned_to: Option<String>,
    pub viewpoint: Option<Viewpoint>,
}

impl IssueCreate {
    pub fn from_json(src: &[u8]) -> Result<Self, PayloadError> {
        type Parsed = (
            Option<Option<String>>,
            Option<Option<String>>,
            Option<Viewpoint>,
        );
        let parsed: Result<Parsed, nanojson::ParseError> = nanojson::parse_as(src, |p| {
            let (mut title, mut assigned, mut viewpoint) = (None, None, None);
            let mut seen: Vec<String> = Vec::new();
            p.object_begin()?;
            while let Some(key) = p.member_decoded()?.map(str::to_owned) {
                if seen.contains(&key) {
                    return Err(p.unknown_field());
                }
                match key.as_str() {
                    "title" => title = Some(nullable_string(p)?),
                    "assigned_to" => assigned = Some(nullable_string(p)?),
                    "viewpoint" => {
                        viewpoint = if p.is_null_ahead() {
                            p.null()?;
                            None
                        } else {
                            Some(parse_viewpoint(p)?)
                        }
                    }
                    _ => return Err(p.unknown_field()),
                }
                seen.push(key);
            }
            p.object_end()?;
            Ok((title, assigned, viewpoint))
        });
        let (title, assigned, viewpoint) = parsed.map_err(|e| PayloadError(e.to_string()))?;
        let title = title
            .flatten()
            .ok_or_else(|| PayloadError("field `title` must be a string".into()))?;
        if let Some(v) = &viewpoint {
            v.validate()?;
        }
        Ok(Self {
            title,
            assigned_to: assigned.flatten(),
            viewpoint,
        })
    }
}

fn nullable_string(
    p: &mut nanojson::Parser<'_, '_>,
) -> Result<Option<String>, nanojson::ParseError> {
    if p.is_null_ahead() {
        p.null()?;
        Ok(None)
    } else {
        Ok(Some(p.string()?.to_owned()))
    }
}

fn parse_number_array3(p: &mut nanojson::Parser<'_, '_>) -> Result<[f64; 3], nanojson::ParseError> {
    let mut out = Vec::with_capacity(3);
    p.array_begin()?;
    while p.array_item()? {
        out.push(p.float::<f64>()?);
    }
    p.array_end()?;
    out.try_into().map_err(|_| p.unknown_field())
}

fn parse_camera(p: &mut nanojson::Parser<'_, '_>) -> Result<Camera, nanojson::ParseError> {
    let (mut target, mut yaw, mut pitch, mut distance) = (None, None, None, None);
    p.object_begin()?;
    while let Some(key) = p.member_decoded()?.map(str::to_owned) {
        match key.as_str() {
            "target" => target = Some(parse_number_array3(p)?),
            "yaw" => yaw = Some(p.float::<f64>()?),
            "pitch" => pitch = Some(p.float::<f64>()?),
            "distance" => distance = Some(p.float::<f64>()?),
            _ => return Err(p.unknown_field()),
        }
    }
    p.object_end()?;
    match (target, yaw, pitch, distance) {
        (Some(target), Some(yaw), Some(pitch), Some(distance)) => Ok(Camera {
            target,
            yaw,
            pitch,
            distance,
        }),
        _ => Err(p.unknown_field()),
    }
}

fn parse_selected(
    p: &mut nanojson::Parser<'_, '_>,
) -> Result<SelectedElement, nanojson::ParseError> {
    let (mut name, mut category, mut element) = (None, None, None);
    p.object_begin()?;
    while let Some(key) = p.member_decoded()?.map(str::to_owned) {
        match key.as_str() {
            "name" => name = Some(p.string()?.to_owned()),
            "category" => category = Some(p.string()?.to_owned()),
            "element" => element = nullable_string(p)?,
            _ => return Err(p.unknown_field()),
        }
    }
    p.object_end()?;
    match (name, category) {
        (Some(name), Some(category)) => Ok(SelectedElement {
            name,
            category,
            element,
        }),
        _ => Err(p.unknown_field()),
    }
}

/// Parse a viewpoint object. Every field is optional. `null` means absent.
fn parse_viewpoint(p: &mut nanojson::Parser<'_, '_>) -> Result<Viewpoint, nanojson::ParseError> {
    let mut camera = None;
    let mut section_height = None;
    let mut selected = Vec::new();
    p.object_begin()?;
    while let Some(key) = p.member_decoded()?.map(str::to_owned) {
        match key.as_str() {
            "camera" => {
                camera = if p.is_null_ahead() {
                    p.null()?;
                    None
                } else {
                    Some(parse_camera(p)?)
                }
            }
            "section_height" => {
                section_height = if p.is_null_ahead() {
                    p.null()?;
                    None
                } else {
                    Some(p.float::<f64>()?)
                }
            }
            "selected" => {
                p.array_begin()?;
                while p.array_item()? {
                    selected.push(parse_selected(p)?);
                }
                p.array_end()?;
            }
            _ => return Err(p.unknown_field()),
        }
    }
    p.object_end()?;
    Ok(Viewpoint {
        camera,
        section_height,
        selected,
    })
}

fn write_viewpoint<W: nanojson::Write>(
    s: &mut nanojson::Serializer<W>,
    v: &Viewpoint,
) -> Result<(), nanojson::SerializeError<W::Error>> {
    s.object_begin()?;
    s.member("camera")?;
    match &v.camera {
        None => s.null()?,
        Some(c) => {
            s.object_begin()?;
            s.member("target")?;
            s.array_begin()?;
            for x in c.target {
                s.float(x)?;
            }
            s.array_end()?;
            for (key, value) in [("yaw", c.yaw), ("pitch", c.pitch), ("distance", c.distance)] {
                s.member(key)?;
                s.float(value)?;
            }
            s.object_end()?;
        }
    }
    s.member("section_height")?;
    match v.section_height {
        None => s.null()?,
        Some(h) => s.float(h)?,
    }
    s.member("selected")?;
    s.array_begin()?;
    for e in &v.selected {
        s.object_begin()?;
        s.member("name")?;
        s.string(&e.name)?;
        s.member("category")?;
        s.string(&e.category)?;
        s.member("element")?;
        match &e.element {
            Some(id) => s.string(id)?,
            None => s.null()?,
        }
        s.object_end()?;
    }
    s.array_end()?;
    s.object_end()
}

/// Request body for updating an issue. Absent fields are left unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueUpdate {
    pub title: Option<String>,
    pub status: Option<String>,
    /// `Some(None)` unassigns, `Some(Some(id))` assigns, `None` leaves it alone.
    pub assigned_to: Option<Option<String>>,
}

impl IssueUpdate {
    pub fn from_json(src: &[u8]) -> Result<Self, PayloadError> {
        let mut fields = decode_nullable_strings(src, &["title", "status", "assigned_to"])?;
        let title = take_required(&mut fields, "title")?;
        let status = take_required(&mut fields, "status")?;
        let assigned_to = take_optional(&mut fields, "assigned_to");
        Ok(Self {
            title,
            status,
            assigned_to,
        })
    }
}

/// Response for an issue.
#[derive(Debug, Clone, PartialEq)]
pub struct IssueResponse {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub status: String,
    pub assigned_to: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub description: Option<String>,
    pub bcf_guid: Option<String>,
    pub viewpoint: Option<Viewpoint>,
}

impl IssueResponse {
    pub fn to_json(&self) -> String {
        issue_object(self)
    }
}

/// Encode a list of issues as a JSON array.
pub fn issues_to_json(items: &[IssueResponse]) -> String {
    nanojson::stringify_as(|s| {
        s.array_begin()?;
        for item in items {
            write_issue(s, item)?;
        }
        s.array_end()
    })
    .expect("issue list always encodes")
}

fn issue_object(item: &IssueResponse) -> String {
    nanojson::stringify_as(|s| write_issue(s, item)).expect("flat object always encodes")
}

fn write_issue<W: nanojson::Write>(
    s: &mut nanojson::Serializer<W>,
    item: &IssueResponse,
) -> Result<(), nanojson::SerializeError<W::Error>> {
    s.object_begin()?;
    s.member("id")?;
    s.string(&item.id)?;
    s.member("project_id")?;
    s.string(&item.project_id)?;
    s.member("title")?;
    s.string(&item.title)?;
    s.member("status")?;
    s.string(&item.status)?;
    s.member("assigned_to")?;
    match &item.assigned_to {
        Some(v) => s.string(v)?,
        None => s.null()?,
    }
    s.member("created_by")?;
    s.string(&item.created_by)?;
    s.member("created_at")?;
    s.string(&item.created_at)?;
    s.member("updated_at")?;
    s.string(&item.updated_at)?;
    s.member("description")?;
    match &item.description {
        Some(v) => s.string(v)?,
        None => s.null()?,
    }
    s.member("bcf_guid")?;
    match &item.bcf_guid {
        Some(v) => s.string(v)?,
        None => s.null()?,
    }
    s.member("viewpoint")?;
    match &item.viewpoint {
        Some(v) => write_viewpoint(s, v)?,
        None => s.null()?,
    }
    s.object_end()
}

/// One field of a nullable-string object: its name, and the value once seen (`Some(None)` for null).
type Field = (&'static str, Option<Option<String>>);

/// Parse an object whose allowed fields hold a string or null. Unknown and duplicate keys are rejected.
/// Returns each field with `None` for null and `Some(value)` for a string.
fn decode_nullable_strings(
    src: &[u8],
    allowed: &'static [&'static str],
) -> Result<Vec<Field>, PayloadError> {
    let pairs: Vec<(String, Option<String>)> = nanojson::parse_as(src, |p| {
        let mut out = Vec::new();
        p.object_begin()?;
        while let Some(key) = p.member_decoded()?.map(str::to_owned) {
            let value = if p.is_null_ahead() {
                p.null()?;
                None
            } else {
                Some(p.string()?.to_owned())
            };
            out.push((key, value));
        }
        p.object_end()?;
        Ok(out)
    })
    .map_err(|e| PayloadError(e.to_string()))?;

    let mut result: Vec<Field> = allowed.iter().map(|k| (*k, None)).collect();
    for (key, value) in pairs {
        let slot = allowed
            .iter()
            .position(|k| *k == key)
            .ok_or_else(|| PayloadError(format!("unknown field `{key}`")))?;
        if result[slot].1.is_some() {
            return Err(PayloadError(format!("duplicate field `{key}`")));
        }
        result[slot].1 = Some(value);
    }
    Ok(result)
}

/// A field that must be a string when present. `Ok(None)` if absent or null.
fn take_required(fields: &mut [Field], key: &str) -> Result<Option<String>, PayloadError> {
    match take_optional(fields, key) {
        None => Ok(None),
        Some(None) => Err(PayloadError(format!("field `{key}` must be a string"))),
        Some(Some(v)) => Ok(Some(v)),
    }
}

/// A nullable field: `None` if absent, `Some(None)` if null, `Some(Some(v))` if a string.
fn take_optional(fields: &mut [Field], key: &str) -> Option<Option<String>> {
    fields
        .iter_mut()
        .find(|(k, _)| *k == key)
        .and_then(|(_, v)| v.take())
}

/// The model ids and tolerance read from a clash-check body.
type ClashFields = (Option<String>, Option<String>, Option<f64>);

/// Request body for starting a clash check (`POST /api/v1/projects/:pid/clash-checks`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClashCreate {
    pub model_a: String,
    pub model_b: String,
    /// Metres. Absent or null means 0.
    pub tolerance: Option<f64>,
}

impl ClashCreate {
    pub fn from_json(src: &[u8]) -> Result<Self, PayloadError> {
        let parsed: Result<ClashFields, nanojson::ParseError> = nanojson::parse_as(src, |p| {
            let mut a = None;
            let mut b = None;
            let mut tol = None;
            let mut seen = Vec::new();
            p.object_begin()?;
            while let Some(key) = p.member_decoded()?.map(str::to_owned) {
                if seen.contains(&key) {
                    return Err(p.unknown_field());
                }
                if p.is_null_ahead() {
                    p.null()?;
                } else {
                    match key.as_str() {
                        "model_a" => a = Some(p.string()?.to_owned()),
                        "model_b" => b = Some(p.string()?.to_owned()),
                        "tolerance" => tol = Some(p.float::<f64>()?),
                        _ => return Err(p.unknown_field()),
                    }
                }
                seen.push(key);
            }
            p.object_end()?;
            Ok((a, b, tol))
        });
        let (a, b, tolerance) = parsed.map_err(|e| PayloadError(e.to_string()))?;
        Ok(Self {
            model_a: a.ok_or_else(|| PayloadError("field `model_a` must be a string".into()))?,
            model_b: b.ok_or_else(|| PayloadError("field `model_b` must be a string".into()))?,
            tolerance,
        })
    }
}

/// A clash check as the API returns it.
#[derive(Debug, Clone, PartialEq)]
pub struct ClashResponse {
    pub id: String,
    pub project_id: String,
    pub status: String,
    pub model_a: String,
    pub model_b: String,
    pub tolerance: f64,
    pub error: Option<String>,
    pub created_at: String,
    pub completed_at: Option<String>,
}

impl ClashResponse {
    pub fn to_json(&self) -> String {
        nanojson::stringify_as(|s| write_clash(s, self)).expect("flat object always encodes")
    }
}

/// Encode a list of clash checks as a JSON array.
pub fn clashes_to_json(items: &[ClashResponse]) -> String {
    nanojson::stringify_as(|s| {
        s.array_begin()?;
        for item in items {
            write_clash(s, item)?;
        }
        s.array_end()
    })
    .expect("clash list always encodes")
}

fn write_clash<W: nanojson::Write>(
    s: &mut nanojson::Serializer<W>,
    c: &ClashResponse,
) -> Result<(), nanojson::SerializeError<W::Error>> {
    s.object_begin()?;
    for (key, value) in [
        ("id", &c.id),
        ("project_id", &c.project_id),
        ("status", &c.status),
        ("model_a", &c.model_a),
        ("model_b", &c.model_b),
        ("created_at", &c.created_at),
    ] {
        s.member(key)?;
        s.string(value)?;
    }
    s.member("tolerance")?;
    s.float(c.tolerance)?;
    for (key, value) in [("error", &c.error), ("completed_at", &c.completed_at)] {
        s.member(key)?;
        match value {
            Some(v) => s.string(v)?,
            None => s.null()?,
        }
    }
    s.object_end()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> ModelResponse {
        ModelResponse {
            id: "8f1c0c2e-0000-4000-8000-000000000001".into(),
            project_id: "8f1c0c2e-0000-4000-8000-000000000002".into(),
            name: "Level 2 \"structural\" \\ model\nv2".into(),
            created_at: "2026-12-02T09:00:00Z".into(),
        }
    }

    #[test]
    fn model_round_trips_with_escapes() {
        let m = model();
        let json = m.to_json();
        assert!(json.starts_with(r#"{"id":"#));
        assert_eq!(ModelResponse::from_json(json.as_bytes()).unwrap(), m);
    }

    #[test]
    fn model_field_order_matches_spec() {
        let json = model().to_json();
        let pos = |k: &str| json.find(&format!("\"{k}\"")).unwrap();
        assert!(pos("id") < pos("project_id"));
        assert!(pos("project_id") < pos("name"));
        assert!(pos("name") < pos("created_at"));
    }

    #[test]
    fn project_round_trips() {
        let p = ProjectResponse {
            id: "p1".into(),
            name: "Hospital wing".into(),
            created_at: "2026-12-02T09:00:00Z".into(),
        };
        assert_eq!(
            ProjectResponse::from_json(p.to_json().as_bytes()).unwrap(),
            p
        );
    }

    #[test]
    fn error_body_encodes() {
        let e = ErrorResponse {
            error: "not_found".into(),
        };
        assert_eq!(e.to_json(), r#"{"error":"not_found"}"#);
    }

    #[test]
    fn rejects_missing_unknown_and_duplicate_fields() {
        let missing = br#"{"id":"a","project_id":"b","name":"c"}"#;
        assert!(ModelResponse::from_json(missing).is_err());

        let unknown = br#"{"id":"a","project_id":"b","name":"c","created_at":"d","x":"e"}"#;
        let err = ModelResponse::from_json(unknown).unwrap_err();
        assert!(err.to_string().contains("unknown field `x`"));

        let dup = br#"{"id":"a","id":"a","project_id":"b","name":"c","created_at":"d"}"#;
        assert!(ModelResponse::from_json(dup).is_err());
    }

    #[test]
    fn rejects_non_string_values_and_bad_json() {
        assert!(ModelResponse::from_json(
            br#"{"id":1,"project_id":"b","name":"c","created_at":"d"}"#
        )
        .is_err());
        assert!(ModelResponse::from_json(b"not json").is_err());
        assert!(ModelResponse::from_json(b"[]").is_err());
    }
}

/// The optional body of `PUT .../clash-approvals/{a}/{b}`: `{"reason": "..."}`. An empty body
/// means no reason. Unknown fields are refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalInput {
    pub reason: Option<String>,
}

impl ApprovalInput {
    pub fn from_json(src: &[u8]) -> Result<Self, PayloadError> {
        if src.iter().all(|b| b.is_ascii_whitespace()) {
            return Ok(Self { reason: None });
        }
        let parsed: Result<Option<String>, nanojson::ParseError> = nanojson::parse_as(src, |p| {
            let mut reason = None;
            p.object_begin()?;
            while let Some(key) = p.member_decoded()?.map(str::to_owned) {
                match key.as_str() {
                    "reason" => {
                        reason = if p.is_null_ahead() {
                            p.null()?;
                            None
                        } else {
                            Some(p.string()?.to_owned())
                        }
                    }
                    _ => return Err(p.unknown_field()),
                }
            }
            p.object_end()?;
            Ok(reason)
        });
        Ok(Self {
            reason: parsed.map_err(|e| PayloadError(e.to_string()))?,
        })
    }
}

/// One stored rule set version as the API returns it. Bodies are not returned.
pub fn rule_set_to_json(r: &crate::store::RuleSetRecord) -> String {
    nanojson::stringify_as(|s| write_rule_set(s, r)).expect("rule set always encodes")
}

/// A list of stored rule set versions as a JSON array.
pub fn rule_sets_to_json(items: &[crate::store::RuleSetRecord]) -> String {
    nanojson::stringify_as(|s| {
        s.array_begin()?;
        for item in items {
            write_rule_set(s, item)?;
        }
        s.array_end()
    })
    .expect("rule set list always encodes")
}

fn write_rule_set<W: nanojson::Write>(
    s: &mut nanojson::Serializer<W>,
    r: &crate::store::RuleSetRecord,
) -> Result<(), nanojson::SerializeError<W::Error>> {
    s.object_begin()?;
    for (key, value) in [
        ("id", &r.id),
        ("project_id", &r.project_id),
        ("rule_set_id", &r.rule_set_id),
        ("version", &r.version),
        ("title", &r.title),
        ("source", &r.source),
        ("created_by", &r.created_by),
        ("created_at", &r.created_at),
    ] {
        s.member(key)?;
        s.string(value)?;
    }
    s.object_end()
}

/// One clash approval as the API returns it.
pub fn approval_to_json(a: &ClashApproval) -> String {
    nanojson::stringify_as(|s| write_approval(s, a)).expect("approval always encodes")
}

/// A list of clash approvals as a JSON array.
pub fn approvals_to_json(items: &[ClashApproval]) -> String {
    nanojson::stringify_as(|s| {
        s.array_begin()?;
        for item in items {
            write_approval(s, item)?;
        }
        s.array_end()
    })
    .expect("approval list always encodes")
}

fn write_approval<W: nanojson::Write>(
    s: &mut nanojson::Serializer<W>,
    a: &ClashApproval,
) -> Result<(), nanojson::SerializeError<W::Error>> {
    s.object_begin()?;
    for (key, value) in [
        ("project_id", &a.project_id),
        ("a_element", &a.a_element),
        ("b_element", &a.b_element),
        ("approved_by", &a.approved_by),
        ("created_at", &a.created_at),
    ] {
        s.member(key)?;
        s.string(value)?;
    }
    s.member("reason")?;
    match &a.reason {
        Some(r) => s.string(r)?,
        None => s.null()?,
    }
    s.object_end()
}

#[cfg(test)]
mod viewpoint_tests {
    use super::*;

    const FULL: &str = r#"{"title":"Door clashes with beam",
        "assigned_to":null,
        "viewpoint":{"camera":{"target":[1.5,2.0,0.25],"yaw":0.8,"pitch":-0.4,"distance":12.5},
                     "section_height":3.2,
                     "selected":[{"name":"Door D1","category":"Door"}]}}"#;

    #[test]
    fn issue_with_a_viewpoint_parses_and_round_trips() {
        let created = IssueCreate::from_json(FULL.as_bytes()).expect("parses");
        assert_eq!(created.title, "Door clashes with beam");
        let vp = created.viewpoint.clone().expect("viewpoint present");
        let camera = vp.camera.clone().expect("camera present");
        assert_eq!(camera.target, [1.5, 2.0, 0.25]);
        assert_eq!(camera.distance, 12.5);
        assert_eq!(vp.section_height, Some(3.2));
        assert_eq!(
            vp.selected,
            vec![SelectedElement {
                name: "Door D1".into(),
                category: "Door".into(),
                element: None,
            }]
        );
        let stored = vp.to_json();
        assert_eq!(Viewpoint::from_json_text(&stored).expect("reads back"), vp);
    }

    #[test]
    fn issue_without_a_viewpoint_has_none() {
        let created = IssueCreate::from_json(br#"{"title":"No view"}"#).unwrap();
        assert!(created.viewpoint.is_none());
        let null = IssueCreate::from_json(br#"{"title":"No view","viewpoint":null}"#).unwrap();
        assert!(null.viewpoint.is_none());
    }

    #[test]
    fn an_empty_viewpoint_is_valid() {
        let created = IssueCreate::from_json(br#"{"title":"t","viewpoint":{}}"#).unwrap();
        let vp = created.viewpoint.unwrap();
        assert!(vp.camera.is_none() && vp.section_height.is_none() && vp.selected.is_empty());
    }

    #[test]
    fn unsafe_or_malformed_viewpoints_are_refused() {
        let refused = [
            // Zero distance: the viewer never produces one.
            r#"{"title":"t","viewpoint":{"camera":{"target":[0,0,0],"yaw":0,"pitch":0,"distance":0}}}"#,
            // Camera missing a field.
            r#"{"title":"t","viewpoint":{"camera":{"target":[0,0,0],"yaw":0,"pitch":0}}}"#,
            // Target must be three numbers.
            r#"{"title":"t","viewpoint":{"camera":{"target":[0,0],"yaw":0,"pitch":0,"distance":1}}}"#,
            // Unknown field inside the viewpoint.
            r#"{"title":"t","viewpoint":{"mood":"happy"}}"#,
            // Selection holds at most MAX_VIEWPOINT_SELECTION elements.
            &format!(
                r#"{{"title":"t","viewpoint":{{"selected":[{}]}}}}"#,
                vec![r#"{"name":"x","category":"y"}"#; MAX_VIEWPOINT_SELECTION + 1].join(",")
            ),
            // Not an object.
            r#"{"title":"t","viewpoint":"north"}"#,
        ];
        for body in refused {
            assert!(
                IssueCreate::from_json(body.as_bytes()).is_err(),
                "should refuse: {body}"
            );
        }
    }

    #[test]
    fn responses_carry_the_viewpoint_object_or_null() {
        let vp = Viewpoint {
            camera: None,
            section_height: None,
            selected: vec![],
        };
        let item = IssueResponse {
            id: "00000000-0000-4000-8000-000000000001".into(),
            project_id: "00000000-0000-0000-0000-000000000010".into(),
            title: "t".into(),
            status: "open".into(),
            assigned_to: None,
            created_by: "00000000-0000-0000-0000-0000000000e1".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            description: None,
            bcf_guid: None,
            viewpoint: Some(vp),
        };
        assert!(item
            .to_json()
            .contains(r#""viewpoint":{"camera":null,"section_height":null,"selected":[]}"#));
        let none = IssueResponse {
            viewpoint: None,
            ..item
        };
        assert!(none.to_json().contains(r#""viewpoint":null"#));
    }
}
