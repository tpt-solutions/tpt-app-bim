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
mod sweep;

use std::{convert::Infallible, io, sync::Arc};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{body::Incoming, server::conn::http1, service::service_fn, Request, Response};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tpt_app_bim_api::handle;

use services::AppServices;
use tpt_app_bim_persist::migrate::{self, MIGRATIONS};

/// `tpt-app-bim-server sweep`: remove pending models older than the grace period, with their blobs.
/// Uses `TPT_SWEEP_DATABASE_URL` (a BYPASSRLS role, ADR-0008) and the object store settings.
/// `TPT_SWEEP_GRACE_SECS` defaults to 3600 and must be at least 300.
async fn run_sweep() -> io::Result<()> {
    let invalid = |msg: &str| io::Error::new(io::ErrorKind::InvalidInput, msg.to_string());
    let url = std::env::var("TPT_SWEEP_DATABASE_URL")
        .map_err(|_| invalid("TPT_SWEEP_DATABASE_URL must be set for `sweep`"))?;
    let grace: i64 =
        match std::env::var("TPT_SWEEP_GRACE_SECS") {
            Err(_) => 3600,
            Ok(raw) => raw.parse().ok().filter(|g| *g >= 300).ok_or_else(|| {
                invalid("TPT_SWEEP_GRACE_SECS must be an integer of at least 300")
            })?,
        };
    let cfg =
        config::from_lookup(|k| std::env::var(k).ok()).map_err(|e| invalid(&e.to_string()))?;
    let s = cfg
        .services
        .ok_or_else(|| invalid("object store settings are required for `sweep`"))?;

    let pg: tokio_postgres::Config = url
        .parse()
        .map_err(|e: tokio_postgres::Error| io::Error::other(format!("sweep database URL: {e}")))?;
    let pool =
        tpt_app_bim_persist::postgres::pool(pg, 2).map_err(|e| io::Error::other(e.to_string()))?;
    let store = tpt_app_bim_persist::object_store::ObjectStore::new(
        tpt_app_bim_persist::object_store::ObjectStoreConfig {
            endpoint: s.s3_endpoint,
            region: s.s3_region,
            credentials: tpt_app_bim_persist::sigv4::Credentials::new(
                s.s3_access_key,
                s.s3_secret_key,
            ),
        },
    )
    .map_err(|e| io::Error::other(e.to_string()))?;

    let db = tpt_app_bim_persist::postgres::Db::new(pool);
    let report = sweep::run(&db, &store, &s.s3_bucket, grace)
        .await
        .map_err(|e| io::Error::other(e.to_string()))?;
    eprintln!(
        "sweep: removed {}, failed {}",
        report.removed, report.failed
    );
    if report.failed > 0 {
        return Err(io::Error::other(
            "some blobs could not be deleted; see messages above",
        ));
    }
    Ok(())
}

/// `tpt-app-bim-server migrate`: apply pending SQL migrations, then exit.
/// Uses `TPT_MIGRATION_DATABASE_URL`, which must be the schema owner's role, not the app role.
/// The URL is never logged, because it contains a password.
async fn run_migrations() -> io::Result<()> {
    let url = std::env::var("TPT_MIGRATION_DATABASE_URL").map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "TPT_MIGRATION_DATABASE_URL must be set for `migrate`",
        )
    })?;
    let (mut client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls)
        .await
        .map_err(|e| io::Error::other(format!("connect for migrations: {e}")))?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            eprintln!("migration connection error: {e}");
        }
    });
    let applied = migrate::apply(&mut client, MIGRATIONS)
        .await
        .map_err(|e| io::Error::other(e.to_string()))?;
    if applied.is_empty() {
        eprintln!("schema is up to date");
    }
    for version in applied {
        eprintln!("applied {version}");
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("migrate") => return run_migrations().await,
        Some("sweep") => return run_sweep().await,
        _ => {}
    }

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
