// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-app-bim-server doctor`: checks that this deployment's configuration will work, and
//! prints one line per check. It exits non-zero if any check fails.
//!
//! It reads the same environment as the server. It connects to the database as the application
//! role, and writes and deletes one probe object in the blob store. It never prints the database
//! URL or any secret.

use bytes::Bytes;
use tpt_app_bim_api::store::BlobStore;
use tpt_app_bim_persist::migrate::{APP_TABLES, MIGRATIONS};

use crate::config::{self, ServiceConfig};
use crate::services;

/// The outcome of one check.
#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    Ok(String),
    Fail(String),
}

fn report(name: &str, check: &Check) {
    match check {
        Check::Ok(detail) => println!("ok    {name:<28} {detail}"),
        Check::Fail(detail) => println!("FAIL  {name:<28} {detail}"),
    }
}

/// The message of a database error, without the `db error` wrapper.
fn db_message(e: &tokio_postgres::Error) -> String {
    e.as_db_error()
        .map(|d| d.message().to_string())
        .unwrap_or_else(|| e.to_string())
}

/// Run every check. Returns true if none failed.
pub async fn run(lookup: impl Fn(&str) -> Option<String>) -> bool {
    // The owner's URL, if given, lets the migrations check read schema_migrations exactly.
    let owner_url = lookup("TPT_MIGRATION_DATABASE_URL");
    let mut results: Vec<(&str, Check)> = Vec::new();

    let cfg = match config::from_lookup(lookup) {
        Ok(cfg) => cfg,
        Err(e) => {
            results.push(("configuration", Check::Fail(e.to_string())));
            return finish(results);
        }
    };
    let Some(services) = cfg.services else {
        results.push((
            "configuration",
            Check::Ok("no services configured: only /health would be served. Set TPT_DATABASE_URL and a blob store to check them.".into()),
        ));
        return finish(results);
    };
    results.push(("configuration", Check::Ok("valid".into())));

    let database = check_database(&services).await;
    let database_ok = matches!(database, Check::Ok(_));
    results.push(("database connects", database));
    if database_ok {
        results.extend(check_with_database(&services, owner_url.as_deref()).await);
    }

    results.push(("blob store accepts writes", check_blobs(&services).await));
    finish(results)
}

fn finish(results: Vec<(&str, Check)>) -> bool {
    let mut all_ok = true;
    for (name, check) in &results {
        report(name, check);
        if matches!(check, Check::Fail(_)) {
            all_ok = false;
        }
    }
    if all_ok {
        println!("\nAll checks passed.");
    } else {
        println!("\nSome checks failed. Fix them before starting the server.");
    }
    all_ok
}

async fn connect(services: &ServiceConfig) -> Result<tokio_postgres::Client, String> {
    let (client, connection) =
        tokio_postgres::connect(&services.database_url, tokio_postgres::NoTls)
            .await
            .map_err(|e| format!("could not connect: {}", db_message(&e)))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(client)
}

async fn check_database(services: &ServiceConfig) -> Check {
    match connect(services).await {
        Ok(client) => match client.query_one("SELECT current_user", &[]).await {
            Ok(row) => Check::Ok(format!("connected as {}", row.get::<_, String>(0))),
            Err(e) => Check::Fail(format!("connected but a query failed: {}", db_message(&e))),
        },
        Err(m) => Check::Fail(m),
    }
}

/// The checks that need a database connection, as the application role.
async fn check_with_database(
    services: &ServiceConfig,
    owner_url: Option<&str>,
) -> Vec<(&'static str, Check)> {
    let mut out = Vec::new();
    let client = match connect(services).await {
        Ok(c) => c,
        Err(m) => {
            out.push(("database", Check::Fail(m)));
            return out;
        }
    };

    out.push((
        "role is not privileged",
        match client
            .query_one(
                "SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname = current_user",
                &[],
            )
            .await
        {
            Ok(row) if !row.get::<_, bool>(0) => {
                Check::Ok("not a superuser and no BYPASSRLS, so RLS applies".into())
            }
            Ok(_) => Check::Fail(
                "superuser or BYPASSRLS: row-level security would not apply (ADR-0005)".into(),
            ),
            Err(e) => Check::Fail(format!("could not read the role: {}", db_message(&e))),
        },
    ));

    out.push((
        "migrations applied",
        check_migrations(&client, owner_url).await,
    ));

    let mut no_grant = Vec::new();
    for table in APP_TABLES {
        match client
            .query_one(
                "SELECT has_table_privilege(current_user, $1, 'SELECT, INSERT, UPDATE, DELETE')",
                &[table],
            )
            .await
        {
            Ok(row) if row.get::<_, bool>(0) => {}
            _ => no_grant.push(*table),
        }
    }
    out.push((
        "app role has table grants",
        if no_grant.is_empty() {
            Check::Ok(format!("{} tables", APP_TABLES.len()))
        } else {
            Check::Fail(format!(
                "no SELECT/INSERT/UPDATE/DELETE on: {}. Run `migrate` with TPT_APP_ROLE set, or see the runbook.",
                no_grant.join(", ")
            ))
        },
    ));

    out.push((
        "app role may run recovery",
        match client
            .query_one(
                "SELECT has_function_privilege(current_user, 'recover_unfinished_clash_checks()', 'EXECUTE')",
                &[],
            )
            .await
        {
            Ok(row) if row.get::<_, bool>(0) => Check::Ok("EXECUTE granted".into()),
            Ok(_) => Check::Fail(
                "no EXECUTE on recover_unfinished_clash_checks(): clash checks will not requeue at startup".into(),
            ),
            Err(e) => Check::Fail(format!("function check failed: {}", db_message(&e))),
        },
    ));

    out
}

/// Every compiled migration is recorded as applied. The owner's URL reads `schema_migrations`
/// exactly. The app role cannot read that table, so without the owner's URL the check looks at
/// the newest objects instead.
async fn check_migrations(app: &tokio_postgres::Client, owner_url: Option<&str>) -> Check {
    if let Some(url) = owner_url {
        let owner = match tokio_postgres::connect(url, tokio_postgres::NoTls).await {
            Ok((c, connection)) => {
                tokio::spawn(async move {
                    let _ = connection.await;
                });
                c
            }
            Err(e) => return Check::Fail(format!("cannot connect as the owner: {e}")),
        };
        return match owner
            .query("SELECT version FROM schema_migrations", &[])
            .await
        {
            Ok(rows) => {
                let applied: Vec<String> = rows.iter().map(|r| r.get::<_, String>(0)).collect();
                let missing: Vec<&str> = MIGRATIONS
                    .iter()
                    .map(|m| m.version)
                    .filter(|v| !applied.iter().any(|a| a == v))
                    .collect();
                if missing.is_empty() {
                    Check::Ok(format!(
                        "all {} applied (read as the owner)",
                        MIGRATIONS.len()
                    ))
                } else {
                    Check::Fail(format!(
                        "not applied: {}. Run `migrate`.",
                        missing.join(", ")
                    ))
                }
            }
            Err(e) => Check::Fail(format!("cannot read schema_migrations: {}", db_message(&e))),
        };
    }
    // The newest objects: the approvals table and the viewpoint column. If they exist, the
    // migrations have run up to at least the last one.
    let newest = app
        .query_one(
            "SELECT to_regclass('clash_approvals') IS NOT NULL              AND EXISTS (SELECT 1 FROM information_schema.columns                          WHERE table_name = 'issues' AND column_name = 'viewpoint')",
            &[],
        )
        .await;
    match newest {
        Ok(row) if row.get::<_, bool>(0) => Check::Ok(
            "the newest tables and columns exist. Set TPT_MIGRATION_DATABASE_URL for an exact check".into(),
        ),
        Ok(_) => Check::Fail("the newest tables or columns are missing. Run `migrate`.".into()),
        Err(e) => Check::Fail(format!("schema check failed: {}", db_message(&e))),
    }
}

/// Write and delete one probe object. Proves the store is reachable, the credentials sign, and
/// the bucket or folder accepts writes.
async fn check_blobs(services: &ServiceConfig) -> Check {
    let blobs = match services::build_blobs(&services.blobs) {
        Ok(b) => b,
        Err(e) => return Check::Fail(format!("cannot build the blob store: {e}")),
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let key = format!("doctor/probe-{nanos}");
    if let Err(e) = blobs.put(&key, Bytes::from_static(b"doctor")).await {
        return Check::Fail(format!("write failed: {}", e.0));
    }
    match blobs.delete(&key).await {
        Ok(()) => Check::Ok("wrote and removed a probe object".into()),
        Err(e) => Check::Fail(format!("wrote the probe but could not remove it: {}", e.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k: &str| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[tokio::test]
    async fn without_services_only_the_configuration_is_checked() {
        let ok = run(lookup(&[("TPT_BIND", "127.0.0.1:0")])).await;
        assert!(ok);
    }

    #[tokio::test]
    async fn a_partial_configuration_fails_and_names_what_is_missing() {
        let ok = run(lookup(&[("TPT_DATABASE_URL", "postgres://app@db/tpt")])).await;
        assert!(!ok);
    }

    #[tokio::test]
    async fn an_unreachable_database_fails_without_echoing_the_url() {
        // Port 1 is closed. The URL carries a password, which must not reach the output.
        let vars = [
            ("TPT_DATABASE_URL", "postgres://app:s3cret@127.0.0.1:1/tpt"),
            ("TPT_JWT_SECRET", "0123456789abcdef0123456789abcdef"),
            ("TPT_JWT_ISSUER", "https://issuer.example/auth/v1"),
            ("TPT_BLOB_DIR", "C:/tmp/tpt-doctor-test"),
        ];
        let db = check_database(&ServiceConfig {
            database_url: vars[0].1.to_string(),
            pool_size: 1,
            max_upload_bytes: 64 * 1024 * 1024,
            blobs: config::BlobSettings::Dir("C:/tmp/tpt-doctor-test".into()),
            jwt_secret: vars[1].1.as_bytes().to_vec(),
            jwt_issuer: vars[2].1.to_string(),
        })
        .await;
        match db {
            Check::Fail(m) => assert!(!m.contains("s3cret"), "{m}"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }
}
