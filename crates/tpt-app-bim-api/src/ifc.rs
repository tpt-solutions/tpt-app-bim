// SPDX-License-Identifier: MIT OR Apache-2.0
//! IFC ingestion: parse an uploaded file and map it onto the tpt-construction
//! neutral model. Phase 1 uses the summary only. Persisting the neutral model
//! needs a serializer, which is a separate decision (ADR-0003).

use std::fmt;

/// What the server records about an accepted IFC file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfcSummary {
    /// Name of the `IfcProject` entity.
    pub project_name: String,
    /// Number of elements in the neutral model.
    pub element_count: usize,
}

/// Why an uploaded file was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IfcIngestError {
    /// Not valid UTF-8, so not a STEP file.
    NotText,
    /// Parser or mapper rejected the document.
    Invalid(String),
}

impl fmt::Display for IfcIngestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IfcIngestError::NotText => write!(f, "IFC file must be UTF-8 text"),
            IfcIngestError::Invalid(msg) => write!(f, "invalid IFC file: {msg}"),
        }
    }
}

impl std::error::Error for IfcIngestError {}

/// Parse and map an IFC file, returning a summary.
pub fn summarize(bytes: &[u8]) -> Result<IfcSummary, IfcIngestError> {
    let text = std::str::from_utf8(bytes).map_err(|_| IfcIngestError::NotText)?;
    let doc = tpt_c_ifc::parse(text).map_err(|e| IfcIngestError::Invalid(e.to_string()))?;
    let project = tpt_c_ifc::to_model(&doc).map_err(|e| IfcIngestError::Invalid(e.to_string()))?;
    Ok(IfcSummary {
        project_name: project.name,
        element_count: project.elements.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[u8] = include_bytes!("../tests/fixtures/sample.ifc");

    #[test]
    fn summarizes_sample_file() {
        let s = summarize(SAMPLE).unwrap();
        assert_eq!(s.project_name, "Riverside Office Building");
        assert!(s.element_count > 0);
    }

    #[test]
    fn rejects_non_text() {
        assert_eq!(summarize(&[0xff, 0xfe, 0x00]), Err(IfcIngestError::NotText));
    }

    #[test]
    fn rejects_non_step_text() {
        let err = summarize(b"hello world").unwrap_err();
        assert!(matches!(err, IfcIngestError::Invalid(_)), "got {err:?}");
    }
}
