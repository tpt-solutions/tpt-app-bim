// SPDX-License-Identifier: MIT OR Apache-2.0
//! Unified backend binary.
//!
//! Configuration is read from the environment (see `config.rs`). Without
//! service variables the server still answers `/health`, and model routes
//! return 503. TLS terminates at the ingress/load balancer (docs/adr/0002).
//!
//! Subcommands: `migrate`, `sweep`, and `dev-token` (prints a test token for local use).

mod blob_dir;
mod config;
mod doctor;
#[cfg(test)]
mod e2e;
mod seed;
mod services;
mod sweep;

use std::{
    convert::Infallible,
    io,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{body::Incoming, server::conn::http1, service::service_fn, Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};

/// Most connections served at once (see the accept loop).
const MAX_CONNECTIONS: usize = 256;
/// Longest a client may take to send a request's headers. A slower client is disconnected.
const HEADER_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
use tokio::net::TcpListener;
use tpt_app_bim_api::handle;

use services::AppServices;
use tpt_app_bim_persist::migrate::{self, MIGRATIONS};

/// `tpt-app-bim-server sweep`: remove pending models older than the grace period, with their blobs.
/// Uses `TPT_SWEEP_DATABASE_URL` (a BYPASSRLS role, ADR-0008) and the blob store settings.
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
    // Only the blob store settings: the sweeper's pod must not hold the JWT secret.
    let settings = config::blobs_from_lookup(|k| std::env::var(k).ok())
        .map_err(|e| invalid(&e.to_string()))?;
    let blobs = services::build_blobs(&settings).map_err(|e| io::Error::other(e.to_string()))?;

    let pg: tokio_postgres::Config = url
        .parse()
        .map_err(|e: tokio_postgres::Error| io::Error::other(format!("sweep database URL: {e}")))?;
    let pool =
        tpt_app_bim_persist::postgres::pool(pg, 2).map_err(|e| io::Error::other(e.to_string()))?;
    let db = tpt_app_bim_persist::postgres::Db::new(pool);

    let report = sweep::run(&db, &blobs, grace)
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
    // With TPT_APP_ROLE set, grant the application role what it needs, so a deployment cannot
    // leave it out (runbook, *Database grants*). Without it, the grants are made by hand.
    if let Ok(role) = std::env::var("TPT_APP_ROLE") {
        let sql = migrate::app_role_grants(&role)
            .map_err(|m| io::Error::new(io::ErrorKind::InvalidInput, m))?;
        client
            .batch_execute(&sql)
            .await
            .map_err(|e| io::Error::other(format!("granting the app role: {e}")))?;
        eprintln!("granted the application tables to {role}");
    }
    Ok(())
}

/// Default identities for `dev-token`: one tenant and one user, both fixed so local data stays
/// attached to the same owner across restarts.
const DEV_TENANT: &str = "11111111-1111-4111-8111-111111111111";
const DEV_USER: &str = "22222222-2222-4222-8222-222222222222";

/// True for the 8-4-4-4-12 hex form the API accepts for ids.
fn is_uuid_text(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    parts.len() == 5
        && parts
            .iter()
            .zip(lens)
            .all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `tpt-app-bim-server dev-token [tenant] [user]`: print an HS256 token for local testing.
/// Reads `TPT_JWT_SECRET` and `TPT_JWT_ISSUER`, which must match the running server. The token
/// is valid for 24 hours. It is a development aid: anyone who has the secret can mint tokens
/// anyway, so this adds no new power.
fn run_dev_token(args: &[String]) -> io::Result<()> {
    let invalid = |msg: &str| io::Error::new(io::ErrorKind::InvalidInput, msg.to_string());
    let tenant = args.first().map(String::as_str).unwrap_or(DEV_TENANT);
    let user = args.get(1).map(String::as_str).unwrap_or(DEV_USER);
    if !is_uuid_text(tenant) || !is_uuid_text(user) {
        return Err(invalid("tenant and user must be UUIDs"));
    }
    let secret = std::env::var("TPT_JWT_SECRET")
        .map_err(|_| invalid("TPT_JWT_SECRET must be set for `dev-token`"))?;
    if secret.len() < config::MIN_JWT_SECRET_LEN {
        return Err(invalid("TPT_JWT_SECRET is too short"));
    }
    let issuer = std::env::var("TPT_JWT_ISSUER")
        .map_err(|_| invalid("TPT_JWT_ISSUER must be set for `dev-token`"))?;
    // The issuer goes into the JSON as-is, so refuse characters that would need escaping.
    if issuer.is_empty()
        || issuer
            .bytes()
            .any(|b| b == b'"' || b == b'\\' || b.is_ascii_control())
    {
        return Err(invalid(
            "TPT_JWT_ISSUER contains characters this command cannot embed",
        ));
    }
    let exp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| io::Error::other(e.to_string()))?
        .as_secs()
        + 24 * 3600;
    let payload =
        format!(r#"{{"sub":"{user}","tenant_id":"{tenant}","iss":"{issuer}","exp":{exp}}}"#);
    println!(
        "{}",
        tpt_app_bim_auth::sign_hs256(&payload, secret.as_bytes())
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("migrate") => return run_migrations().await,
        Some("sweep") => return run_sweep().await,
        Some("dev-token") => return run_dev_token(&args[1..]),
        Some("seed") => {
            let cfg = config::from_lookup(|k| std::env::var(k).ok())
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
            let services = cfg.services.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "seed needs the database and a blob store configured",
                )
            })?;
            return seed::run(&services, DEV_TENANT, DEV_USER)
                .await
                .map_err(io::Error::other);
        }
        Some("doctor") => {
            let ok = doctor::run(|k| std::env::var(k).ok()).await;
            std::process::exit(if ok { 0 } else { 1 });
        }
        _ => {}
    }

    let cfg = config::from_lookup(|k| std::env::var(k).ok())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;

    let services: Option<Arc<AppServices>> = match &cfg.services {
        None => None,
        Some(s) => {
            let (built, jobs) = services::build(s)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
            built
                .verify_app_role()
                .await
                .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
            let built = Arc::new(built);
            tokio::spawn(tpt_app_bim_api::run_worker(built.clone(), jobs));
            // Checks left unfinished by a previous run go back on the queue (ADR-0013). A
            // failure here is logged, not fatal: the server still serves, and the checks can be
            // requeued on the next start.
            match tpt_app_bim_api::requeue_unfinished_clashes(built.as_ref()).await {
                Ok(0) => {}
                Ok(n) => eprintln!("requeued {n} unfinished clash check(s)"),
                Err(e) => eprintln!("could not requeue unfinished clash checks: {e}"),
            }
            Some(built)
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

    // A slot is taken before each accept, so at most MAX_CONNECTIONS are served at once. A socket
    // that has upgraded to live updates keeps its slot until it closes. Connections beyond the
    // limit wait in the accept queue.
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    loop {
        let slot = slots
            .clone()
            .acquire_owned()
            .await
            .expect("the connection semaphore is never closed");
        let (stream, _peer) = listener.accept().await?;
        let services = services.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let service = service_fn(move |req: Request<Incoming>| {
                let services = services.clone();
                async move { Ok::<_, Infallible>(serve(services.as_deref(), req).await) }
            });
            if let Err(err) = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_READ_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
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
