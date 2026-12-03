// SPDX-License-Identifier: MIT OR Apache-2.0
//! Migration runner. Applies the SQL files in `migrations/` in order and records
//! each one in `schema_migrations` with a SHA-256 checksum.
//!
//! - Each migration runs in its own transaction, together with its record.
//! - A session advisory lock serializes concurrent runs, such as two pods starting at once.
//! - An applied migration whose file changed is an error. Nothing is re-run silently.
//!
//! Run with a role that owns the schema (the admin role), not the app role.
//! The app role must not own the tables, because FORCE RLS would not stop the owner from changing them.

use std::fmt;

use tokio_postgres::Client;

use crate::sigv4::sha256_hex;

/// One migration: a version label and its SQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    pub version: &'static str,
    pub sql: &'static str,
}

/// Every migration, in order. The SQL is compiled in, so the binary carries its own schema.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: "0001_projects",
        sql: include_str!("../../../migrations/0001_projects.sql"),
    },
    Migration {
        version: "0002_models",
        sql: include_str!("../../../migrations/0002_models.sql"),
    },
    Migration {
        version: "0003_clash_checks",
        sql: include_str!("../../../migrations/0003_clash_checks.sql"),
    },
    Migration {
        version: "0004_issues",
        sql: include_str!("../../../migrations/0004_issues.sql"),
    },
    Migration {
        version: "0005_row_level_security",
        sql: include_str!("../../../migrations/0005_row_level_security.sql"),
    },
    Migration {
        version: "0006_model_status",
        sql: include_str!("../../../migrations/0006_model_status.sql"),
    },
    Migration {
        version: "0007_issue_bcf",
        sql: include_str!("../../../migrations/0007_issue_bcf.sql"),
    },
    Migration {
        version: "0008_clash_checks_models",
        sql: include_str!("../../../migrations/0008_clash_checks_models.sql"),
    },
    Migration {
        version: "0009_clash_recovery",
        sql: include_str!("../../../migrations/0009_clash_recovery.sql"),
    },
    Migration {
        version: "0010_clash_approvals",
        sql: include_str!("../../../migrations/0010_clash_approvals.sql"),
    },
    Migration {
        version: "0011_issue_viewpoint",
        sql: include_str!("../../../migrations/0011_issue_viewpoint.sql"),
    },
    Migration {
        version: "0012_rule_sets",
        sql: include_str!("../../../migrations/0012_rule_sets.sql"),
    },
];

/// Advisory lock key for migration runs. Arbitrary, but fixed across releases.
const LOCK_KEY: i64 = 0x0074_7074_5f6d_6967; // "tpt_mig"

#[derive(Debug)]
pub enum MigrateError {
    /// A database call failed.
    Db(tokio_postgres::Error),
    /// A migration already applied has a different checksum than its file now.
    ChecksumMismatch { version: String },
}

impl fmt::Display for MigrateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MigrateError::Db(e) => write!(f, "migration database error: {e}"),
            MigrateError::ChecksumMismatch { version } => write!(
                f,
                "migration {version} was applied with different contents; refusing to continue"
            ),
        }
    }
}

impl std::error::Error for MigrateError {}

impl From<tokio_postgres::Error> for MigrateError {
    fn from(e: tokio_postgres::Error) -> Self {
        MigrateError::Db(e)
    }
}

/// Apply every pending migration. Returns the versions applied in this run.
pub async fn apply(
    client: &mut Client,
    migrations: &[Migration],
) -> Result<Vec<String>, MigrateError> {
    client
        .execute("SELECT pg_advisory_lock($1)", &[&LOCK_KEY])
        .await?;
    let result = apply_locked(client, migrations).await;
    // Release even on error. If the connection drops, Postgres releases it anyway.
    let _ = client
        .execute("SELECT pg_advisory_unlock($1)", &[&LOCK_KEY])
        .await;
    result
}

async fn apply_locked(
    client: &mut Client,
    migrations: &[Migration],
) -> Result<Vec<String>, MigrateError> {
    client
        .batch_execute(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version    TEXT PRIMARY KEY,
                 checksum   TEXT NOT NULL,
                 applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
             );",
        )
        .await?;

    let mut applied = Vec::new();
    for m in migrations {
        let checksum = sha256_hex(m.sql.as_bytes());
        let existing = client
            .query_opt(
                "SELECT checksum FROM schema_migrations WHERE version = $1",
                &[&m.version],
            )
            .await?;
        if let Some(row) = existing {
            let stored: String = row.get(0);
            if stored != checksum {
                return Err(MigrateError::ChecksumMismatch {
                    version: m.version.to_string(),
                });
            }
            continue;
        }

        let tx = client.transaction().await?;
        tx.batch_execute(m.sql).await?;
        tx.execute(
            "INSERT INTO schema_migrations (version, checksum) VALUES ($1, $2)",
            &[&m.version, &checksum],
        )
        .await?;
        tx.commit().await?;
        applied.push(m.version.to_string());
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_unique_and_ordered() {
        let versions: Vec<&str> = MIGRATIONS.iter().map(|m| m.version).collect();
        let mut sorted = versions.clone();
        sorted.sort();
        assert_eq!(versions, sorted);
        sorted.dedup();
        assert_eq!(versions.len(), sorted.len());
    }

    #[test]
    fn every_migration_has_sql() {
        for m in MIGRATIONS {
            assert!(
                m.sql.contains("CREATE") || m.sql.contains("ALTER"),
                "{}",
                m.version
            );
        }
    }
}

/// Tables the application role reads and writes. `schema_migrations` is not one of them.
pub const APP_TABLES: &[&str] = &[
    "projects",
    "models",
    "clash_checks",
    "clash_approvals",
    "issues",
    "rule_sets",
];

/// The grants the application role needs after the migrations have run (ADR-0005, runbook
/// *Database grants*). The role name is checked before it is put into SQL.
pub fn app_role_grants(role: &str) -> Result<String, String> {
    let plain = !role.is_empty()
        && role.len() <= 63
        && role
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !role.as_bytes()[0].is_ascii_digit();
    if !plain {
        return Err(format!(
            "`{role}` is not a plain role name: lowercase letters, digits and underscores, not starting with a digit"
        ));
    }
    Ok(format!(
        "GRANT USAGE ON SCHEMA public TO {role};\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON {} TO {role};\n\
         GRANT EXECUTE ON FUNCTION recover_unfinished_clash_checks() TO {role};\n",
        APP_TABLES.join(", ")
    ))
}

#[cfg(test)]
mod grant_tests {
    use super::*;

    #[test]
    fn grants_name_only_the_application_tables() {
        let sql = app_role_grants("tpt_app").unwrap();
        assert!(sql.contains("GRANT SELECT, INSERT, UPDATE, DELETE ON projects, models, clash_checks, clash_approvals, issues, rule_sets TO tpt_app;"));
        assert!(!sql.contains("schema_migrations"));
        assert!(sql.contains("EXECUTE ON FUNCTION recover_unfinished_clash_checks() TO tpt_app"));
    }

    #[test]
    fn role_names_are_checked_before_use_in_sql() {
        for bad in [
            "",
            "Tpt_App",
            "tpt-app",
            "1app",
            "app; DROP TABLE projects",
            "a b",
        ] {
            assert!(app_role_grants(bad).is_err(), "{bad} should be refused");
        }
        assert!(app_role_grants("tpt_app_2").is_ok());
    }
}
