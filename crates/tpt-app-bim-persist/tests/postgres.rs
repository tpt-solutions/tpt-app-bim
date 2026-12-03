// SPDX-License-Identifier: MIT OR Apache-2.0
//! Postgres adapter against a real database, with tenant isolation enforced by RLS.
//!
//! Runs only when `TPT_TEST_DATABASE_URL` is set. It points at a DISPOSABLE
//! database: the test drops and recreates the `public` schema. Optional
//! `TPT_TEST_APP_PASSWORD` is used for the app role if the server requires one.
//!
//! Example:
//!   TPT_TEST_DATABASE_URL=postgres://postgres@127.0.0.1:5544/tpt_test cargo test -p tpt-app-bim-persist --test postgres

use tokio_postgres::{Config, NoTls};
use tpt_app_bim_persist::postgres::{pool, Db, DbError, NewIssueRow};

const TENANT_A: &str = "00000000-0000-0000-0000-00000000000a";
const TENANT_B: &str = "00000000-0000-0000-0000-00000000000b";
const PROJECT: &str = "00000000-0000-0000-0000-000000000010";
const MODEL: &str = "00000000-0000-0000-0000-000000000020";
const APP_ROLE: &str = "tpt_app_test";

#[tokio::test]
async fn adapter_isolates_tenants() {
    let Ok(url) = std::env::var("TPT_TEST_DATABASE_URL") else {
        eprintln!("skipping: TPT_TEST_DATABASE_URL not set");
        return;
    };
    let admin_config: Config = url.parse().expect("valid TPT_TEST_DATABASE_URL");

    reset_schema(&admin_config).await;

    let mut app_config = admin_config.clone();
    app_config.user(APP_ROLE);
    if let Ok(pw) = std::env::var("TPT_TEST_APP_PASSWORD") {
        app_config.password(pw);
    }
    let db = Db::new(pool(app_config, 4).expect("pool"));

    // Tenant A creates a project and a model under it.
    db.create_project(TENANT_A, PROJECT, "Hospital wing")
        .await
        .unwrap();
    db.create_model(
        TENANT_A,
        MODEL,
        PROJECT,
        "Structure",
        "models/a/structure.ifc",
    )
    .await
    .unwrap();

    // A new model is pending and hidden until its upload is confirmed.
    assert!(db.list_models(TENANT_A, PROJECT).await.unwrap().is_empty());
    assert!(db.mark_model_ready(TENANT_A, MODEL).await.unwrap());
    // Marking it again does nothing, and another tenant cannot mark it.
    assert!(!db.mark_model_ready(TENANT_A, MODEL).await.unwrap());
    assert!(!db.mark_model_ready(TENANT_B, MODEL).await.unwrap());

    // Projects are visible only to their own tenant.
    let a_projects = db.list_projects(TENANT_A).await.unwrap();
    assert_eq!(a_projects.len(), 1);
    assert_eq!(a_projects[0].id, PROJECT);
    assert_eq!(a_projects[0].name, "Hospital wing");
    assert!(db.list_projects(TENANT_B).await.unwrap().is_empty());

    // Models: A sees its model; B sees nothing and cannot read or write it.
    let a_models = db.list_models(TENANT_A, PROJECT).await.unwrap();
    assert_eq!(a_models.len(), 1);
    assert_eq!(a_models[0].object_key, "models/a/structure.ifc");
    assert!(db.list_models(TENANT_B, PROJECT).await.unwrap().is_empty());
    assert!(db.get_model(TENANT_B, MODEL).await.unwrap().is_none());
    assert!(db.get_model(TENANT_A, MODEL).await.unwrap().is_some());

    let cross_write = db
        .create_model(
            TENANT_B,
            "00000000-0000-0000-0000-000000000021",
            PROJECT,
            "x",
            "k",
        )
        .await;
    assert!(
        matches!(cross_write, Err(DbError::Forbidden)),
        "cross-tenant insert should be Forbidden, got {cross_write:?}"
    );

    // Duplicate ids surface as Conflict.
    let dup = db.create_project(TENANT_A, PROJECT, "again").await;
    assert!(matches!(dup, Err(DbError::Conflict)), "got {dup:?}");

    // An empty tenant id sees nothing (NULLIF guards the cast).
    assert!(db.list_projects("").await.unwrap().is_empty());

    // Issues: created open, patched in place, and invisible across tenants.
    const ISSUE: &str = "00000000-0000-0000-0000-000000000030";
    const USER: &str = "00000000-0000-0000-0000-0000000000e1";
    let created = db
        .create_issue(
            TENANT_A,
            &NewIssueRow {
                id: ISSUE,
                project_id: PROJECT,
                title: "Column clash",
                status: "open",
                created_by: USER,
                assigned_to: None,
                description: Some("Two columns overlap."),
                bcf_guid: Some("topic-1"),
                viewpoint: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.status, "open");
    assert_eq!(created.assigned_to, None);
    assert_eq!(created.created_by, USER);
    assert_eq!(created.description.as_deref(), Some("Two columns overlap."));
    assert_eq!(created.bcf_guid.as_deref(), Some("topic-1"));

    // The same BCF guid cannot be used twice in one project.
    let dup = db
        .create_issue(
            TENANT_A,
            &NewIssueRow {
                id: "00000000-0000-0000-0000-000000000031",
                project_id: PROJECT,
                title: "Duplicate",
                status: "open",
                created_by: USER,
                assigned_to: None,
                description: None,
                bcf_guid: Some("topic-1"),
                viewpoint: None,
            },
        )
        .await;
    assert!(matches!(dup, Err(DbError::Conflict)), "{dup:?}");

    let renamed = db
        .update_issue(
            TENANT_A,
            ISSUE,
            Some("Column clash, level 2"),
            Some("in_progress"),
            true,
            Some(USER),
        )
        .await
        .unwrap()
        .expect("own issue updates");
    assert_eq!(renamed.title, "Column clash, level 2");
    assert_eq!(renamed.status, "in_progress");
    assert_eq!(renamed.assigned_to.as_deref(), Some(USER));

    // Leaving assign=false keeps the assignee; assign=true with None unassigns.
    let kept = db
        .update_issue(TENANT_A, ISSUE, None, Some("resolved"), false, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept.assigned_to.as_deref(), Some(USER));
    let unassigned = db
        .update_issue(TENANT_A, ISSUE, None, None, true, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unassigned.assigned_to, None);

    assert!(db
        .update_issue(TENANT_B, ISSUE, None, Some("closed"), false, None)
        .await
        .unwrap()
        .is_none());
    assert!(db.list_issues(TENANT_B, PROJECT).await.unwrap().is_empty());
    assert_eq!(db.list_issues(TENANT_A, PROJECT).await.unwrap().len(), 1);

    // A batch is all or nothing: the second row clashes on the guid already stored, so the first is rolled back too.
    let batch = |id: &'static str, guid: &'static str| NewIssueRow {
        id,
        project_id: PROJECT,
        title: "Batch row",
        status: "open",
        created_by: USER,
        assigned_to: None,
        description: None,
        bcf_guid: Some(guid),
        viewpoint: None,
    };
    let refused = db
        .create_issues(
            TENANT_A,
            &[
                batch("00000000-0000-0000-0000-000000000041", "batch-1"),
                batch("00000000-0000-0000-0000-000000000042", "topic-1"),
            ],
        )
        .await;
    assert!(matches!(refused, Err(DbError::Conflict)), "{refused:?}");
    assert_eq!(
        db.list_issues(TENANT_A, PROJECT).await.unwrap().len(),
        1,
        "partial batch was stored"
    );

    let stored = db
        .create_issues(
            TENANT_A,
            &[
                batch("00000000-0000-0000-0000-000000000043", "batch-2"),
                batch("00000000-0000-0000-0000-000000000044", "batch-3"),
            ],
        )
        .await
        .unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(db.list_issues(TENANT_A, PROJECT).await.unwrap().len(), 3);
    // Clash checks: pending until finished, then completed, and invisible across tenants.
    const CLASH: &str = "00000000-0000-0000-0000-000000000050";
    let pending = db
        .create_clash(TENANT_A, CLASH, PROJECT, MODEL, MODEL, 0.05)
        .await
        .unwrap();
    assert_eq!(pending.status, "pending");
    assert_eq!(pending.completed_at, None);
    assert!((pending.tolerance - 0.05).abs() < 1e-12);

    let done = db
        .set_clash_status(
            TENANT_A,
            CLASH,
            "completed",
            Some("projects/x/clash-checks/c.json"),
            None,
        )
        .await
        .unwrap()
        .expect("own check updates");
    assert_eq!(done.status, "completed");
    assert!(done.completed_at.is_some());
    assert_eq!(
        done.result_key.as_deref(),
        Some("projects/x/clash-checks/c.json")
    );

    assert!(db.get_clash(TENANT_B, CLASH).await.unwrap().is_none());
    assert!(db
        .set_clash_status(TENANT_B, CLASH, "failed", None, Some("x"))
        .await
        .unwrap()
        .is_none());
    assert_eq!(db.list_clashes(TENANT_A, PROJECT).await.unwrap().len(), 1);
    assert!(db.list_clashes(TENANT_B, PROJECT).await.unwrap().is_empty());

    // Recovery (ADR-0013): unfinished checks of any tenant, and no finished ones.
    const RECOVERY_CLASH: &str = "00000000-0000-0000-0000-0000000000c1";
    db.create_clash(TENANT_A, RECOVERY_CLASH, PROJECT, MODEL, MODEL, 0.0)
        .await
        .unwrap();
    let unfinished = db.unfinished_clashes().await.unwrap();
    assert!(
        unfinished.iter().any(|u| u.clash_id == RECOVERY_CLASH
            && u.tenant_id == TENANT_A
            && u.project_id == PROJECT),
        "{unfinished:?}"
    );
    db.set_clash_status(TENANT_A, RECOVERY_CLASH, "completed", Some("k.json"), None)
        .await
        .unwrap();
    assert!(!db
        .unfinished_clashes()
        .await
        .unwrap()
        .iter()
        .any(|u| u.clash_id == RECOVERY_CLASH));

    // Clash approvals (ADR-0016): record, replace, list, withdraw, tenant scoped.
    const EL_A: &str = "00000000-0000-0000-0000-0000000000d1";
    const EL_B: &str = "00000000-0000-0000-0000-0000000000d2";
    const APPROVER: &str = "00000000-0000-0000-0000-0000000000e1";
    let (first, inserted) = db
        .upsert_approval(TENANT_A, PROJECT, EL_A, EL_B, Some("by design"), APPROVER)
        .await
        .unwrap();
    assert!(inserted, "first approval is new");
    assert_eq!(first.reason.as_deref(), Some("by design"));
    let (second, inserted) = db
        .upsert_approval(TENANT_A, PROJECT, EL_A, EL_B, Some("checked"), APPROVER)
        .await
        .unwrap();
    assert!(!inserted, "a second write replaces the reason");
    assert_eq!(second.reason.as_deref(), Some("checked"));
    assert_eq!(db.list_approvals(TENANT_A, PROJECT).await.unwrap().len(), 1);
    assert!(db
        .list_approvals(TENANT_B, PROJECT)
        .await
        .unwrap()
        .is_empty());
    assert!(!db
        .delete_approval(TENANT_B, PROJECT, EL_A, EL_B)
        .await
        .unwrap());
    assert!(db
        .delete_approval(TENANT_A, PROJECT, EL_A, EL_B)
        .await
        .unwrap());
    assert!(!db
        .delete_approval(TENANT_A, PROJECT, EL_A, EL_B)
        .await
        .unwrap());

    // An issue keeps its viewpoint text (ADR-0017, migration 0011).
    let viewed = db
        .create_issue(
            TENANT_A,
            &NewIssueRow {
                id: "00000000-0000-4000-8000-000000000f01",
                project_id: PROJECT,
                title: "from the view",
                status: "open",
                created_by: APPROVER,
                assigned_to: None,
                description: None,
                bcf_guid: None,
                viewpoint: Some(r#"{"camera":null,"section_height":2.5,"selected":[]}"#),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        viewed.viewpoint.as_deref(),
        Some(r#"{"camera":null,"section_height":2.5,"selected":[]}"#)
    );

    // Rule set library (ADR-0019): versions are stored once, listed without bodies, and tenant scoped.
    const RS_ID: &str = "00000000-0000-4000-8000-0000000000a1";
    let stored = db
        .insert_rule_set(
            TENANT_A,
            RS_ID,
            PROJECT,
            "acme/checks",
            "1.0.0",
            "Checks",
            "convention",
            "{\"meta\":{}}",
            APPROVER,
        )
        .await
        .unwrap();
    assert_eq!(stored.rule_set_id, "acme/checks");
    assert_eq!(stored.body.as_deref(), Some("{\"meta\":{}}"));
    let again = db
        .insert_rule_set(
            TENANT_A,
            "00000000-0000-4000-8000-0000000000a2",
            PROJECT,
            "acme/checks",
            "1.0.0",
            "Checks",
            "convention",
            "{}",
            APPROVER,
        )
        .await;
    assert!(matches!(again, Err(DbError::Conflict)), "{again:?}");
    let listed = db.list_rule_sets(TENANT_A, PROJECT).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].body.is_none(), "listings carry no body");
    assert!(db
        .list_rule_sets(TENANT_B, PROJECT)
        .await
        .unwrap()
        .is_empty());
    assert!(db.get_rule_set(TENANT_B, RS_ID).await.unwrap().is_none());
    assert_eq!(
        db.get_rule_set(TENANT_A, RS_ID)
            .await
            .unwrap()
            .and_then(|r| r.body)
            .as_deref(),
        Some("{\"meta\":{}}")
    );
}

async fn reset_schema(config: &Config) {
    let (client, connection) = config.connect(NoTls).await.expect("admin connection");
    tokio::spawn(async move {
        let _ = connection.await;
    });

    client
        .batch_execute("DROP SCHEMA IF EXISTS public CASCADE; CREATE SCHEMA public;")
        .await
        .expect("reset schema");
    for m in tpt_app_bim_persist::migrate::MIGRATIONS {
        client.batch_execute(m.sql).await.expect("apply migration");
    }
    client
        .batch_execute(&format!(
            "DO $$ BEGIN \
               IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{APP_ROLE}') THEN \
                 CREATE ROLE {APP_ROLE} LOGIN; \
               END IF; \
             END $$; \
             GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE}; \n             GRANT EXECUTE ON FUNCTION recover_unfinished_clash_checks() TO {APP_ROLE};"
        ))
        .await
        .expect("create app role");
}
