// SPDX-License-Identifier: MIT OR Apache-2.0
//! Migration runner against a real database. Runs only when `TPT_TEST_DATABASE_URL`
//! is set. It points at a DISPOSABLE database and drops the `public` schema.

use tokio_postgres::NoTls;
use tpt_app_bim_persist::migrate::{apply, MigrateError, Migration, MIGRATIONS};

/// Both tests reset the same schema, so they must not run at the same time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn connect(url: &str) -> tokio_postgres::Client {
    let (client, connection) = tokio_postgres::connect(url, NoTls).await.expect("connect");
    tokio::spawn(async move {
        let _ = connection.await;
    });
    client
}

async fn reset(client: &tokio_postgres::Client) {
    client
        .batch_execute("DROP SCHEMA IF EXISTS public CASCADE; CREATE SCHEMA public;")
        .await
        .expect("reset schema");
}

#[tokio::test]
async fn applies_once_and_refuses_changed_history() {
    let Ok(url) = std::env::var("TPT_TEST_DATABASE_URL") else {
        eprintln!("skipping: TPT_TEST_DATABASE_URL not set");
        return;
    };
    let _serial = SERIAL.lock().await;
    let mut client = connect(&url).await;
    reset(&client).await;

    // Fresh database: every migration applies, in order.
    let first = apply(&mut client, MIGRATIONS).await.expect("first run");
    assert_eq!(first.len(), MIGRATIONS.len());
    assert_eq!(first[0], "0001_projects");

    // The tables exist.
    let tables: i64 = client
        .query_one(
            "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public' AND table_name IN ('projects','models','clash_checks','issues')",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(tables, 4);

    // A second run applies nothing.
    let second = apply(&mut client, MIGRATIONS).await.expect("second run");
    assert!(second.is_empty(), "re-applied: {second:?}");

    // If an applied file's checksum no longer matches, refuse rather than skip silently.
    client
        .execute(
            "UPDATE schema_migrations SET checksum = 'tampered' WHERE version = '0002_models'",
            &[],
        )
        .await
        .unwrap();
    let err = apply(&mut client, MIGRATIONS).await.unwrap_err();
    assert!(
        matches!(&err, MigrateError::ChecksumMismatch { version } if version == "0002_models"),
        "{err:?}"
    );
}

#[tokio::test]
async fn failed_migration_rolls_back_and_is_not_recorded() {
    let Ok(url) = std::env::var("TPT_TEST_DATABASE_URL") else {
        eprintln!("skipping: TPT_TEST_DATABASE_URL not set");
        return;
    };
    let _serial = SERIAL.lock().await;
    let mut client = connect(&url).await;
    reset(&client).await;

    let migrations = [
        Migration {
            version: "t1_good",
            sql: "CREATE TABLE good_table (id INT);",
        },
        Migration {
            version: "t2_broken",
            // The first statement would succeed, but the second fails, so the whole migration must roll back.
            sql: "CREATE TABLE half_table (id INT); CREATE TABLE half_table (id INT);",
        },
    ];
    let err = apply(&mut client, &migrations).await.unwrap_err();
    assert!(matches!(err, MigrateError::Db(_)), "{err:?}");

    let recorded: Vec<String> = client
        .query(
            "SELECT version FROM schema_migrations ORDER BY version",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(recorded, vec!["t1_good".to_string()]);

    let half_exists: bool = client
        .query_one("SELECT to_regclass('public.half_table') IS NOT NULL", &[])
        .await
        .unwrap()
        .get(0);
    assert!(!half_exists, "partial migration was not rolled back");
}
