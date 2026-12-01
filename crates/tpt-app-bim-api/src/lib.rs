// SPDX-License-Identifier: MIT OR Apache-2.0
//! HTTP gateway for tpt-app-bim, built directly on hyper.
//! Phase 0 exposes only `GET /health`. Routing is a plain match on method and path.

use bytes::Bytes;
use http::{header, Method, Request, Response, StatusCode};
use http_body_util::Full;

/// Handle one request. Generic over the request body, which is never read.
pub fn route<B>(req: &Request<B>) -> Response<Full<Bytes>> {
    match (req.method(), req.uri().path()) {
        (&Method::GET, "/health") => json(StatusCode::OK, r#"{"status":"ok"}"#),
        _ => json(StatusCode::NOT_FOUND, r#"{"error":"not_found"}"#),
    }
}

fn json(status: StatusCode, body: &'static str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from_static(body.as_bytes())))
        .expect("static response parts are valid")
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    async fn body_of(res: Response<Full<Bytes>>) -> Bytes {
        res.into_body().collect().await.unwrap().to_bytes()
    }

    #[tokio::test]
    async fn health_returns_ok() {
        let req = Request::builder().uri("/health").body(()).unwrap();
        let res = route(&req);
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(&body_of(res).await[..], br#"{"status":"ok"}"#);
    }

    #[tokio::test]
    async fn unknown_path_is_404() {
        let req = Request::builder().uri("/nope").body(()).unwrap();
        assert_eq!(route(&req).status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn health_rejects_post() {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/health")
            .body(())
            .unwrap();
        assert_eq!(route(&req).status(), StatusCode::NOT_FOUND);
    }
}
