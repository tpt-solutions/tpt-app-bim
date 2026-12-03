// SPDX-License-Identifier: MIT OR Apache-2.0
//! BCF markup interchange for issues (spec §7 `issues/import` and `issues/export`), via tpt-c-bcf.
//!
//! One issue corresponds to one BCF topic in one markup document. A `.bcfzip`
//! container with many topics is not handled yet. It needs a zip dependency,
//! which is a separate decision.

use std::fmt;

use tpt_c_bcf::{BcfComment, BcfMarkup, BcfTopic, BcfViewpoint, TopicStatus};

use crate::store::IssueRecord;

/// The fields we take from an imported markup document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub guid: String,
    pub title: String,
    pub status: String,
    pub description: Option<String>,
}

/// Why a markup document was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// Not well-formed BCF markup, or missing the topic guid.
    Malformed(String),
    /// The topic status is not one we store.
    UnknownStatus(String),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::Malformed(m) => write!(f, "{m}"),
            ImportError::UnknownStatus(s) => write!(f, "topic status `{s}` is not supported"),
        }
    }
}

impl std::error::Error for ImportError {}

/// Parse a BCF markup document and pick out the topic.
pub fn import(xml: &str) -> Result<Imported, ImportError> {
    let markup = BcfMarkup::from_xml(xml).map_err(|e| ImportError::Malformed(e.to_string()))?;
    let guid = markup.topic.guid.trim().to_string();
    if guid.is_empty() {
        return Err(ImportError::Malformed("topic guid is empty".into()));
    }
    let status = match &markup.topic.status {
        TopicStatus::Open => "open",
        TopicStatus::InProgress => "in_progress",
        TopicStatus::Resolved => "resolved",
        TopicStatus::Closed => "closed",
        TopicStatus::Other(other) => return Err(ImportError::UnknownStatus(other.clone())),
    };
    Ok(Imported {
        guid,
        title: markup.topic.title,
        status: status.to_string(),
        description: markup.topic.description,
    })
}

/// Render an issue as a BCF markup document. The topic guid is the imported guid if there is one,
/// otherwise the issue id. Comments and viewpoints are empty, because they are not stored yet.
pub fn export(issue: &IssueRecord) -> String {
    markup_for(issue, None)
}

/// The topic markup, with one `Viewpoint` reference when a viewpoint file accompanies it.
fn markup_for(issue: &IssueRecord, viewpoint_guid: Option<&str>) -> String {
    let status = match issue.status.as_str() {
        "in_progress" => TopicStatus::InProgress,
        "resolved" => TopicStatus::Resolved,
        "closed" => TopicStatus::Closed,
        "open" => TopicStatus::Open,
        other => TopicStatus::Other(other.to_string()),
    };
    let markup = BcfMarkup {
        topic: BcfTopic {
            guid: issue.bcf_guid.clone().unwrap_or_else(|| issue.id.clone()),
            title: issue.title.clone(),
            topic_type: None,
            status,
            priority: None,
            created_by: Some(issue.created_by.clone()),
            creation_date: Some(issue.created_at.clone()),
            assigned_to: issue.assigned_to.clone(),
            due_date: None,
            description: issue.description.clone(),
        },
        comments: Vec::<BcfComment>::new(),
        viewpoints: viewpoint_guid
            .map(|guid| {
                vec![BcfViewpoint {
                    guid: guid.to_string(),
                    description: None,
                    snapshot: None,
                }]
            })
            .unwrap_or_default(),
    };
    markup.to_xml()
}

/// The issue's camera as a BCF 2.1 VisualizationInfo document, if it has one. The viewer orbits
/// `target` at `distance`, with `yaw` and `pitch` and Z up, in IFC coordinates. The BCF camera sits
/// at that eye and looks at the target. The viewer's field of view is 45 degrees.
///
/// Selections are not written: a selection needs the IFC GlobalId, and the viewpoint keeps element
/// ids, which are not GlobalIds. The guid is the issue id.
pub fn viewpoint_file(issue: &IssueRecord) -> Option<(String, String)> {
    let text = issue.viewpoint.as_deref()?;
    let viewpoint = crate::payload::Viewpoint::from_json_text(text).ok()?;
    let camera = viewpoint.camera?;
    let guid = issue.id.clone();
    Some((guid.clone(), visualization_info(&guid, &camera)))
}

/// The VisualizationInfo XML for a camera. See [`viewpoint_file`].
pub fn visualization_info(guid: &str, camera: &crate::payload::Camera) -> String {
    let [tx, ty, tz] = camera.target;
    let (cos_p, sin_p) = (camera.pitch.cos(), camera.pitch.sin());
    // Unit vector from the target towards the eye.
    let away = [cos_p * camera.yaw.cos(), cos_p * camera.yaw.sin(), sin_p];
    let eye = [
        tx + camera.distance * away[0],
        ty + camera.distance * away[1],
        tz + camera.distance * away[2],
    ];
    let direction = [-away[0], -away[1], -away[2]];
    let vector = |tag: &str, v: [f64; 3]| {
        format!(
            "    <{tag}><X>{}</X><Y>{}</Y><Z>{}</Z></{tag}>\n",
            v[0], v[1], v[2]
        )
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<VisualizationInfo Guid=\"{guid}\">\n  <PerspectiveCamera>\n{}{}{}    <FieldOfView>45</FieldOfView>\n  </PerspectiveCamera>\n</VisualizationInfo>\n",
        vector("CameraViewPoint", eye),
        vector("CameraDirection", direction),
        vector("CameraUpVector", [0.0, 0.0, 1.0]),
    )
}

/// Largest `.bcfzip` accepted on import.
pub const MAX_CONTAINER_BYTES: usize = 16 * 1024 * 1024;
/// Most topics one container may hold.
pub const MAX_TOPICS: usize = 1000;
/// Largest uncompressed markup document. Declared sizes in a zip can be forged, so this is enforced
/// on the bytes actually read.
const MAX_MARKUP_BYTES: u64 = 1024 * 1024;
/// Largest uncompressed total across all markup documents in one container.
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

const VERSION_XML: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Version VersionId=\"2.1\"/>\n";

/// The BCF topic guid for an issue. This is the imported guid if there is one, otherwise the issue id.
pub fn topic_guid(issue: &IssueRecord) -> String {
    issue.bcf_guid.clone().unwrap_or_else(|| issue.id.clone())
}

/// Pack issues into a BCF 2.1 container: `bcf.version` plus one `{guid}/markup.bcf` per issue.
pub fn export_container(issues: &[IssueRecord]) -> Result<Vec<u8>, String> {
    use std::io::{Cursor, Write};

    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("bcf.version", options)
        .map_err(|e| e.to_string())?;
    writer
        .write_all(VERSION_XML.as_bytes())
        .map_err(|e| e.to_string())?;
    for issue in issues {
        let view = viewpoint_file(issue);
        let markup = markup_for(issue, view.as_ref().map(|(guid, _)| guid.as_str()));
        writer
            .start_file(format!("{}/markup.bcf", topic_guid(issue)), options)
            .map_err(|e| e.to_string())?;
        writer
            .write_all(markup.as_bytes())
            .map_err(|e| e.to_string())?;
        if let Some((guid, xml)) = view {
            writer
                .start_file(format!("{}/{guid}.bcfv", topic_guid(issue)), options)
                .map_err(|e| e.to_string())?;
            writer
                .write_all(xml.as_bytes())
                .map_err(|e| e.to_string())?;
        }
    }
    writer
        .finish()
        .map(Cursor::into_inner)
        .map_err(|e| e.to_string())
}

/// Read every topic from a BCF container. Other entries (version, viewpoints) are skipped.
/// Anything that breaks the limits above, or a guid that appears twice, refuses the whole container.
pub fn import_container(bytes: &[u8]) -> Result<Vec<Imported>, ImportError> {
    use std::collections::HashSet;
    use std::io::{Cursor, Read};

    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ImportError::Malformed(format!("not a BCF container: {e}")))?;
    let mut topics = Vec::new();
    let mut seen = HashSet::new();
    let mut total: u64 = 0;

    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|e| ImportError::Malformed(format!("unreadable container entry: {e}")))?;
        let name = file
            .name()
            .map_err(|e| ImportError::Malformed(format!("unreadable entry name: {e}")))?
            .to_string();
        let is_topic = name.ends_with("/markup.bcf") && name.matches('/').count() == 1;
        if !is_topic {
            continue;
        }
        let mut text = String::new();
        // Read at most one byte past the limit, so an oversized entry is detected, not trusted.
        let read = file
            .by_ref()
            .take(MAX_MARKUP_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|_| ImportError::Malformed(format!("{name} is not UTF-8 text")))?;
        if read as u64 > MAX_MARKUP_BYTES {
            return Err(ImportError::Malformed(format!(
                "{name} is larger than 1 MiB"
            )));
        }
        total += read as u64;
        if total > MAX_TOTAL_BYTES {
            return Err(ImportError::Malformed(
                "container is larger than 64 MiB uncompressed".into(),
            ));
        }

        let topic = import(&text)?;
        if !seen.insert(topic.guid.clone()) {
            return Err(ImportError::Malformed(format!(
                "topic guid {} appears more than once",
                topic.guid
            )));
        }
        topics.push(topic);
        if topics.len() > MAX_TOPICS {
            return Err(ImportError::Malformed(format!(
                "more than {MAX_TOPICS} topics"
            )));
        }
    }
    Ok(topics)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../tests/fixtures/markup.bcf");

    fn record() -> IssueRecord {
        IssueRecord {
            id: "00000000-0000-4000-8000-000000000001".into(),
            project_id: "00000000-0000-0000-0000-000000000010".into(),
            title: "Wall clashes with beam".into(),
            status: "in_progress".into(),
            assigned_to: None,
            created_by: "00000000-0000-0000-0000-0000000000e1".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            description: Some("Two elements overlap.".into()),
            bcf_guid: Some("topic-1".into()),
            viewpoint: None,
        }
    }

    #[test]
    fn imports_the_sample_topic() {
        let got = import(SAMPLE).unwrap();
        assert_eq!(got.guid, "topic-1");
        assert_eq!(got.title, "Wall clashes with beam");
        assert_eq!(got.status, "in_progress");
        assert_eq!(got.description.as_deref(), Some("Two elements overlap."));
    }

    #[test]
    fn export_round_trips_through_import() {
        let xml = export(&record());
        let back = import(&xml).unwrap();
        assert_eq!(back.guid, "topic-1");
        assert_eq!(back.title, "Wall clashes with beam");
        assert_eq!(back.status, "in_progress");
        assert_eq!(back.description.as_deref(), Some("Two elements overlap."));
    }

    #[test]
    fn export_uses_issue_id_without_imported_guid() {
        let mut r = record();
        r.bcf_guid = None;
        let back = import(&export(&r)).unwrap();
        assert_eq!(back.guid, r.id);
    }

    #[test]
    fn container_round_trips_and_refuses_oversized_topics() {
        let mut r = record();
        let a = import_container(&export_container(std::slice::from_ref(&r)).unwrap()).unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].guid, "topic-1");

        r.description = Some("x".repeat(2 * 1024 * 1024));
        let err = import_container(&export_container(&[r]).unwrap()).unwrap_err();
        assert!(matches!(err, ImportError::Malformed(m) if m.contains("larger")));
    }

    #[test]
    fn container_refuses_bytes_that_are_not_a_zip() {
        assert!(matches!(
            import_container(b"plain text"),
            Err(ImportError::Malformed(_))
        ));
    }

    #[test]
    fn refuses_bad_markup() {
        assert!(matches!(import("not xml"), Err(ImportError::Malformed(_))));
        let unknown = SAMPLE.replace("in_progress", "on_hold");
        assert!(matches!(import(&unknown), Err(ImportError::UnknownStatus(s)) if s == "on_hold"));
    }
}

#[cfg(test)]
mod viewpoint_export_tests {
    use super::*;
    use std::io::{Cursor, Read};

    const ISSUE: &str = "00000000-0000-4000-8000-0000000000c1";

    fn issue(viewpoint: Option<&str>) -> IssueRecord {
        IssueRecord {
            id: ISSUE.into(),
            project_id: "00000000-0000-0000-0000-000000000010".into(),
            title: "Door clashes with beam".into(),
            status: "open".into(),
            assigned_to: None,
            created_by: "00000000-0000-0000-0000-0000000000e1".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            description: None,
            bcf_guid: None,
            viewpoint: viewpoint.map(str::to_string),
        }
    }

    const LOOKING_EAST: &str = r#"{"camera":{"target":[1,2,3],"yaw":0,"pitch":0,"distance":10},"section_height":null,"selected":[]}"#;

    #[test]
    fn the_camera_sits_at_the_eye_and_looks_at_the_target() {
        // Yaw 0 and pitch 0: the eye is 10 m east of the target, looking west (BCF direction -X).
        let (guid, xml) = viewpoint_file(&issue(Some(LOOKING_EAST))).expect("has a camera");
        assert_eq!(guid, ISSUE);
        assert!(
            xml.contains("<CameraViewPoint><X>11</X><Y>2</Y><Z>3</Z></CameraViewPoint>"),
            "{xml}"
        );
        assert!(xml.contains("<CameraDirection><X>-1</X>"), "{xml}");
        assert!(
            xml.contains("<CameraUpVector><X>0</X><Y>0</Y><Z>1</Z></CameraUpVector>"),
            "{xml}"
        );
        assert!(xml.contains("<FieldOfView>45</FieldOfView>"), "{xml}");
    }

    #[test]
    fn an_issue_without_a_camera_has_no_viewpoint_file() {
        assert!(viewpoint_file(&issue(None)).is_none());
        let selection_only = r#"{"camera":null,"section_height":null,"selected":[]}"#;
        assert!(viewpoint_file(&issue(Some(selection_only))).is_none());
    }

    #[test]
    fn the_container_carries_the_viewpoint_and_the_engine_reads_its_reference() {
        let bytes = export_container(&[issue(Some(LOOKING_EAST))]).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let names: Vec<String> = archive
            .file_names()
            .map(|n| n.expect("entry names are valid").into_owned())
            .collect();
        assert!(names.contains(&format!("{ISSUE}/markup.bcf")), "{names:?}");
        assert!(
            names.contains(&format!("{ISSUE}/{ISSUE}.bcfv")),
            "{names:?}"
        );

        let mut markup = String::new();
        archive
            .by_name(&format!("{ISSUE}/markup.bcf"))
            .unwrap()
            .read_to_string(&mut markup)
            .unwrap();
        // The engine's own reader accepts the markup, and finds the viewpoint it refers to.
        let parsed = tpt_c_bcf::BcfMarkup::from_xml(&markup).expect("engine reads the markup");
        assert_eq!(parsed.viewpoints.len(), 1);
        assert_eq!(parsed.viewpoints[0].guid, ISSUE);
    }

    #[test]
    fn a_container_without_cameras_is_unchanged_in_shape() {
        let bytes = export_container(&[issue(None)]).unwrap();
        let archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(archive.len(), 2, "version and one markup document");
    }
}
