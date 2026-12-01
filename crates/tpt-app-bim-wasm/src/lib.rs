// SPDX-License-Identifier: MIT OR Apache-2.0
//! WASM bindings for tpt-app-bim (spec §9). Phase 2 starts with a client-side
//! IFC summary, so the browser can show a file's name and element count before upload.
//!
//! The logic is in plain Rust functions, so it is tested natively. The
//! `wasm_bindgen` items are thin wrappers over them.

use wasm_bindgen::prelude::*;

/// Summary of an IFC file: the project name and the number of elements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub project_name: String,
    pub element_count: usize,
}

/// Parse and map an IFC file. Same rules as the server's ingestion
/// (`tpt-app-bim-api::ifc`), kept as a small copy because the server's module
/// depends on networking crates that must not reach the browser build.
pub fn summarize(text: &str) -> Result<Summary, String> {
    let doc = tpt_c_ifc::parse(text).map_err(|e| e.to_string())?;
    let project = tpt_c_ifc::to_model(&doc).map_err(|e| e.to_string())?;
    Ok(Summary {
        project_name: project.name,
        element_count: project.elements.len(),
    })
}

/// JavaScript-facing summary. Fields are read-only getters.
#[wasm_bindgen]
pub struct IfcSummary {
    inner: Summary,
}

#[wasm_bindgen]
impl IfcSummary {
    #[wasm_bindgen(getter, js_name = projectName)]
    pub fn project_name(&self) -> String {
        self.inner.project_name.clone()
    }

    #[wasm_bindgen(getter, js_name = elementCount)]
    pub fn element_count(&self) -> usize {
        self.inner.element_count
    }
}

/// Parse IFC text in the browser. Throws a JavaScript error if the text is not a valid IFC file.
#[wasm_bindgen(js_name = summarizeIfc)]
pub fn summarize_ifc(text: &str) -> Result<IfcSummary, JsError> {
    summarize(text)
        .map(|inner| IfcSummary { inner })
        .map_err(|msg| JsError::new(&msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../../tpt-app-bim-api/tests/fixtures/sample.ifc");

    #[test]
    fn summarizes_sample() {
        let s = summarize(SAMPLE).unwrap();
        assert_eq!(s.project_name, "Riverside Office Building");
        assert!(s.element_count > 0);
    }

    #[test]
    fn rejects_non_ifc() {
        assert!(summarize("hello").is_err());
    }
}
