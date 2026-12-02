// SPDX-License-Identifier: MIT OR Apache-2.0
//! JSON payloads for the HTTP API (spec §7). Encoded with nanojson.
//!
//! Serialization and parsing are written by hand. nanojson's derive macros are
//! not used, because the spec bans proc-macros for payloads (docs/adr/0003).
//! Parsing is strict: unknown fields are rejected, since both ends of these
//! payloads are this codebase.

use std::fmt;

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

/// Request body for creating an issue (`POST /api/v1/projects/:pid/issues`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueCreate {
    pub title: String,
    pub assigned_to: Option<String>,
}

impl IssueCreate {
    pub fn from_json(src: &[u8]) -> Result<Self, PayloadError> {
        let mut fields = decode_nullable_strings(src, &["title", "assigned_to"])?;
        let title = take_required(&mut fields, "title")?
            .ok_or_else(|| PayloadError("field `title` must be a string".into()))?;
        let assigned_to = take_optional(&mut fields, "assigned_to");
        Ok(Self {
            title,
            assigned_to: assigned_to.flatten(),
        })
    }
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
#[derive(Debug, Clone, PartialEq, Eq)]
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
    pub result_key: Option<String>,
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
    for (key, value) in [
        ("error", &c.error),
        ("result_key", &c.result_key),
        ("completed_at", &c.completed_at),
    ] {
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
