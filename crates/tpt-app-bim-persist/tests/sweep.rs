// SPDX-License-Identifier: MIT OR Apache-2.0
//! Sweeper queries for stale pending models. Runs only when `TPT_TEST_DATABASE_URL`
//! is set. It points at a DISPOSABLE database and drops the `public` schema.
//! The admin role is used here because the sweeper needs BYPASSRLS (ADR-0008).

use tokio_postgres::{Config, NoTls};
use tpt_app_bim_persist::{
    migrate::{apply, MIGRATIONS},
    postgres::{pool, Db},
};

const TENANT: &str = "00000000-0000-0000-0000-00000000000a";
const PROJECT: &str = "00000000-0000-0000-0000-000000000010";
const STALE: &str = "00000000-0000-0000-0000-0000000000a1";
const FRESH: &str = "00000000-0000-0000-0000-0000000000a2";
const READY_OLD: &str = "00000000-0000-0000-0000-0000000000a3";

#[tokio::test]
async fn sweep_selects_only_stale_pending_models() {
    let Ok(url) = std::env::var("TPT_TEST_DATABASE_URL") else {
        eprintln!("skipping: TPT_TEST_DATABASE_URL not set");
        return;
    };
    let admin: Config = url.parse().unwrap();
    let (mut client, connection) = admin.connect(NoTls).await.unwrap();
    tokio::spawn(async move {
        let _ = connection.await;
    });
    client
        .batch_execute("DROP SCHEMA IF EXISTS public CASCADE; CREATE SCHEMA public;")
        .await
        .unwrap();
    apply(&mut client, MIGRATIONS).await.unwrap();

    client
        .batch_execute(&format!(
            "INSERT INTO projects (id, name, tenant_id) VALUES ('{PROJECT}', 'P', '{TENANT}');
             INSERT INTO models (id, project_id, name, object_key, status, created_at) VALUES
               ('{STALE}', '{PROJECT}', 's', 'k/stale', 'pending', NOW() - INTERVAL '2 hours'),
               ('{FRESH}', '{PROJECT}', 'f', 'k/fresh', 'pending', NOW()),
               ('{READY_OLD}', '{PROJECT}', 'r', 'k/ready', 'ready', NOW() - INTERVAL '2 hours');"
        ))
        .await
        .unwrap();

    let db = Db::new(pool(admin, 2).unwrap());

    let stale = db.stale_pending_models(3600).await.unwrap();
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert_eq!(stale[0].id, STALE);
    assert_eq!(stale[0].object_key, "k/stale");

    assert!(db.delete_stale_pending(STALE).await.unwrap());
    // A second delete finds nothing, and a ready model is never deleted this way.
    assert!(!db.delete_stale_pending(STALE).await.unwrap());
    assert!(!db.delete_stale_pending(READY_OLD).await.unwrap());

    let remaining: i64 = client
        .query_one("SELECT count(*) FROM models", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(remaining, 2, "fresh pending and ready-old must remain");
}
