// SPDX-License-Identifier: MIT OR Apache-2.0
//! Unified backend binary.
//!
//! Configuration is read from the environment (see `config.rs`). Without
//! service variables the server still answers `/health`, and model routes
//! return 503. TLS terminates at the ingress/load balancer (docs/adr/0002).

mod config;
#[cfg(test)]
mod e2e;
mod services;

use std::{convert::Infallible, io, sync::Arc};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{body::Incoming, server::conn::http1, service::service_fn, Request, Response};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tpt_app_bim_api::handle;

use services::AppServices;

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let cfg = config::from_lookup(|k| std::env::var(k).ok())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;

    let services: Option<Arc<AppServices>> = match &cfg.services {
        None => None,
        Some(s) => {
            let built = services::build(s)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
            Some(Arc::new(built))
        }
    };

    let listener = TcpListener::bind(&cfg.bind).await?;
    eprintln!(
        "tpt-app-bim-server listening on {} (services: {})",
        cfg.bind,
        if services.is_some() {
            "configured"
        } else {
            "not configured"
        }
    );

    loop {
        let (stream, _peer) = listener.accept().await?;
        let services = services.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req: Request<Incoming>| {
                let services = services.clone();
                async move { Ok::<_, Infallible>(serve(services.as_deref(), req).await) }
            });
            if let Err(err) = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await
            {
                eprintln!("connection error: {err}");
            }
        });
    }
}

async fn serve(services: Option<&AppServices>, req: Request<Incoming>) -> Response<Full<Bytes>> {
    handle(services, req).await
}
