// SPDX-License-Identifier: MIT OR Apache-2.0
//! Unified backend binary. Bind address comes from `TPT_BIND` (default `0.0.0.0:8080`).
//! TLS is terminated at the ingress/load balancer (see docs/adr/0002).

use std::{convert::Infallible, io};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{body::Incoming, server::conn::http1, service::service_fn, Request, Response};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let addr = std::env::var("TPT_BIND").unwrap_or_else(|_| "0.0.0.0:8080".to_string());
    let listener = TcpListener::bind(&addr).await?;
    eprintln!("tpt-app-bim-server listening on {addr}");

    loop {
        let (stream, _peer) = listener.accept().await?;
        tokio::spawn(async move {
            let service =
                service_fn(
                    |req: Request<Incoming>| async move { Ok::<_, Infallible>(handle(req)) },
                );
            if let Err(err) = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await
            {
                eprintln!("connection error: {err}");
            }
        });
    }
}

fn handle(req: Request<Incoming>) -> Response<Full<Bytes>> {
    tpt_app_bim_api::route(&req)
}
