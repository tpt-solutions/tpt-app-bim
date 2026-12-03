// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-app-bim-server seed`: a demo project with two models and a finished clash check, so the
//! web app can be shown with data in one step.
//!
//! It goes through the HTTP handler, with a token for the dev tenant and user, so the seed is
//! checked the same way a client's requests are. It needs the database and blob store configured
//! as for the server. The second model is the same geometry with every GlobalId changed, a
//! different design whose elements overlap the first (the same shape the browser check uses).

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use tpt_app_bim_api::{handle, run_worker};

use crate::config::ServiceConfig;
use crate::services::{self, AppServices};

/// The sample building: the engine's extruded-walls fixture, which has geometry.
const SAMPLE: &[u8] =
    include_bytes!("../../../crates/tpt-app-bim-api/tests/fixtures/extruded-walls-openings.ifc");

/// Reverse the GlobalId in each IFC entity line, so the second model has new element ids.
pub fn with_new_global_ids(ifc: &str) -> String {
    let mut out = String::with_capacity(ifc.len());
    let mut rest = ifc;
    while let Some(at) = rest.find("=IFC") {
        let (before, from_here) = rest.split_at(at);
        out.push_str(before);
        // The first quoted argument of the entity is its GlobalId.
        match from_here.find("('") {
            Some(open) if open < 64 => {
                let start = open + 2;
                match from_here[start..].find('\'') {
                    Some(len) => {
                        out.push_str(&from_here[..start]);
                        let id: String = from_here[start..start + len].chars().rev().collect();
                        out.push_str(&id);
                        rest = &from_here[start + len..];
                    }
                    None => {
                        out.push_str(from_here);
                        rest = "";
                    }
                }
            }
            _ => {
                out.push_str("=IFC");
                rest = &from_here["=IFC".len()..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A token for the dev tenant and user, signed with the configured secret.
fn dev_token(cfg: &ServiceConfig, tenant: &str, user: &str) -> Result<String, String> {
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs()
        + 24 * 3600;
    let payload = format!(
        r#"{{"sub":"{user}","tenant_id":"{tenant}","iss":"{}","exp":{exp}}}"#,
        cfg.jwt_issuer
    );
    let secret =
        std::str::from_utf8(&cfg.jwt_secret).map_err(|_| "secret is not UTF-8".to_string())?;
    Ok(tpt_app_bim_auth::sign_hs256(&payload, secret.as_bytes()))
}

async fn call(
    svc: &AppServices,
    method: Method,
    uri: &str,
    token: &str,
    content_type: &str,
    body: Vec<u8>,
) -> Result<(StatusCode, String), String> {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", content_type)
        .body(Full::new(Bytes::from(body)))
        .map_err(|e| e.to_string())?;
    let res = handle(Some(svc), req).await;
    let status = res.status();
    // A `Full` body cannot fail, so its error type is uninhabited.
    let bytes = match res.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(never) => match never {},
    };
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

/// The `id` of the first object in a response body. The API's ids are the first `"id"` field.
fn first_id(body: &str) -> Option<String> {
    body.split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .map(str::to_string)
}

/// Create the demo project. Prints what it made. Returns an error text for the caller to print.
pub async fn run(cfg: &ServiceConfig, tenant: &str, user: &str) -> Result<(), String> {
    let (svc, jobs) = services::build(cfg).map_err(|e| e.to_string())?;
    svc.verify_app_role().await?;
    let svc = Arc::new(svc);
    tokio::spawn(run_worker(svc.clone(), jobs));
    let token = dev_token(cfg, tenant, user)?;

    let (status, body) = call(
        &svc,
        Method::POST,
        "/api/v1/projects",
        &token,
        "application/json",
        br#"{"name":"Demo building"}"#.to_vec(),
    )
    .await?;
    if status != StatusCode::CREATED {
        return Err(format!("creating the project failed: {status} {body}"));
    }
    let project = first_id(&body).ok_or("no project id in the response")?;
    let models_uri = format!("/api/v1/projects/{project}/models");

    let mut model_ids = Vec::new();
    let second = with_new_global_ids(&String::from_utf8_lossy(SAMPLE));
    for bytes in [SAMPLE.to_vec(), second.into_bytes()] {
        let (status, body) = call(
            &svc,
            Method::POST,
            &models_uri,
            &token,
            "application/octet-stream",
            bytes,
        )
        .await?;
        if status != StatusCode::CREATED {
            return Err(format!("uploading a model failed: {status} {body}"));
        }
        model_ids.push(first_id(&body).ok_or("no model id in the response")?);
    }

    let check_body = format!(
        r#"{{"model_a":"{}","model_b":"{}","tolerance":0}}"#,
        model_ids[0], model_ids[1]
    );
    let (status, body) = call(
        &svc,
        Method::POST,
        &format!("/api/v1/projects/{project}/clash-checks"),
        &token,
        "application/json",
        check_body.into_bytes(),
    )
    .await?;
    if status != StatusCode::ACCEPTED && status != StatusCode::CREATED {
        return Err(format!("starting the clash check failed: {status} {body}"));
    }
    let check = first_id(&body).ok_or("no check id in the response")?;
    let mut outcome = String::from("pending");
    for _ in 0..240 {
        let (_, body) = call(
            &svc,
            Method::GET,
            &format!("/api/v1/projects/{project}/clash-checks/{check}"),
            &token,
            "application/json",
            Vec::new(),
        )
        .await?;
        if body.contains(r#""status":"completed""#) || body.contains(r#""status":"failed""#) {
            outcome = if body.contains("completed") {
                "completed".into()
            } else {
                "failed".into()
            };
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    println!("project {project}");
    println!(
        "models  {} (sample) and {} (same shapes, new GlobalIds)",
        model_ids[0], model_ids[1]
    );
    println!("clash   {check} {outcome}");
    println!("Open the web app, choose Demo building, then View 3D and the Review panel.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_model_gets_new_global_ids_and_keeps_the_geometry() {
        let original = String::from_utf8_lossy(SAMPLE).into_owned();
        let changed = with_new_global_ids(&original);
        assert_ne!(changed, original);
        assert!(
            changed.contains("IFCWALL('a-llaw-oeg'"),
            "{}",
            changed
                .lines()
                .find(|l| l.contains("IFCWALL"))
                .unwrap_or("")
        );
        // Only the GlobalIds change. Every other line is the same.
        let before: Vec<&str> = original.lines().collect();
        let after: Vec<&str> = changed.lines().collect();
        assert_eq!(before.len(), after.len());
        let mut changed_lines = 0;
        for (a, b) in before.iter().zip(after.iter()) {
            if a != b {
                changed_lines += 1;
                assert!(a.contains("=IFC"), "only entity lines change: {a}");
            }
        }
        assert!(changed_lines > 0);
    }

    #[test]
    fn reading_the_first_id_from_a_response() {
        assert_eq!(first_id(r#"{"id":"abc","x":1}"#).as_deref(), Some("abc"));
        assert_eq!(first_id("[]"), None);
    }
}
