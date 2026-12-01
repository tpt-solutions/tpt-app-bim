// SPDX-License-Identifier: MIT OR Apache-2.0
//! BCF markup interchange for issues (spec §7 `issues/import` and `issues/export`), via tpt-c-bcf.
//!
//! One issue corresponds to one BCF topic in one markup document. A `.bcfzip`
//! container with many topics is not handled yet. It needs a zip dependency,
//! which is a separate decision.

use std::fmt;

use tpt_c_bcf::{BcfComment, BcfMarkup, BcfTopic, TopicStatus};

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
        viewpoints: Vec::new(),
    };
    markup.to_xml()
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
    fn refuses_bad_markup() {
        assert!(matches!(import("not xml"), Err(ImportError::Malformed(_))));
        let unknown = SAMPLE.replace("in_progress", "on_hold");
        assert!(matches!(import(&unknown), Err(ImportError::UnknownStatus(s)) if s == "on_hold"));
    }
}
