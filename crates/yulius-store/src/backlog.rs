//! A sandbox's Backlog (SPEC-703): items added and removed, at most so many per sandbox.

use async_trait::async_trait;
use rusqlite::{Row, params};
use yulius_app::backlog::BacklogRecord;
use yulius_app::error::{AppError, AppResult};
use yulius_app::ports::store_ext::BacklogStore;
use yulius_domain::ids::SandboxId;
use yulius_domain::time::Timestamp;

use crate::SqliteStore;

fn from_row(row: &Row<'_>) -> rusqlite::Result<(String, String, String, String, i64)> {
    Ok((
        row.get("id")?,
        row.get("sandbox_id")?,
        row.get("text")?,
        row.get("created_by")?,
        row.get("created_at")?,
    ))
}

#[async_trait]
impl BacklogStore for SqliteStore {
    async fn backlog_items(&self, sandbox: &SandboxId) -> AppResult<Vec<BacklogRecord>> {
        let sid = sandbox.as_str().to_owned();
        let rows = self
            .call(move |c| {
                let mut stmt = c.prepare(
                    "SELECT id, sandbox_id, text, created_by, created_at FROM backlog_items \
                     WHERE sandbox_id = ?1 ORDER BY created_at, rowid",
                )?;
                let rows = stmt
                    .query_map([sid], from_row)?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await?;
        rows.into_iter()
            .map(|(id, sid, text, created_by, at)| {
                Ok(BacklogRecord {
                    id,
                    sandbox_id: SandboxId::parse(&sid)
                        .map_err(|e| AppError::Internal(format!("backlog sandbox id: {e}")))?,
                    text,
                    created_by,
                    created_at: Timestamp(at),
                })
            })
            .collect()
    }

    async fn insert_backlog_item(
        &self,
        item: &BacklogRecord,
        max_per_sandbox: u32,
    ) -> AppResult<bool> {
        let item = item.clone();
        self.call(move |c| {
            // One statement: the count and the insert cannot interleave with another add.
            let changed = c.execute(
                "INSERT INTO backlog_items (id, sandbox_id, text, created_by, created_at) \
                 SELECT ?1, ?2, ?3, ?4, ?5 \
                 WHERE (SELECT COUNT(*) FROM backlog_items WHERE sandbox_id = ?2) < ?6",
                params![
                    item.id,
                    item.sandbox_id.as_str(),
                    item.text,
                    item.created_by,
                    item.created_at.0,
                    i64::from(max_per_sandbox)
                ],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    async fn delete_backlog_item(&self, sandbox: &SandboxId, id: &str) -> AppResult<bool> {
        let (sid, id) = (sandbox.as_str().to_owned(), id.to_owned());
        self.call(move |c| {
            let changed = c.execute(
                "DELETE FROM backlog_items WHERE sandbox_id = ?1 AND id = ?2",
                params![sid, id],
            )?;
            Ok(changed == 1)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn store() -> Result<SqliteStore, Box<dyn std::error::Error>> {
        let store = SqliteStore::open_in_memory()?;
        store
            .call(|c| {
                Ok(c.execute_batch(
                    "INSERT INTO users (id, display_name, created_at) VALUES ('u1', 'U', 1);
                     INSERT INTO sandboxes (id, slug, repo_owner, repo_name, default_branch, profile, port_base, port_count, created_by, onboarding_state, created_at)
                       VALUES ('s1', 's', 'o', 'r', 'main', '{}', 20000, 10, 'u1', 'not_needed', 1),
                              ('s2', 't', 'o', 'q', 'main', '{}', 20010, 10, 'u1', 'not_needed', 1);",
                )?)
            })
            .await?;
        Ok(store)
    }

    fn item(id: &str, sandbox: &str, at: i64) -> Result<BacklogRecord, Box<dyn std::error::Error>> {
        Ok(BacklogRecord {
            id: id.into(),
            sandbox_id: SandboxId::parse(sandbox)?,
            text: format!("do {id}"),
            created_by: "alice".into(),
            created_at: Timestamp(at),
        })
    }

    #[tokio::test]
    async fn items_are_kept_per_sandbox_oldest_first_up_to_the_bound() -> TestResult {
        let store = store().await?;
        let s1 = SandboxId::parse("s1")?;
        assert!(store.insert_backlog_item(&item("b", "s1", 20)?, 2).await?);
        assert!(store.insert_backlog_item(&item("a", "s1", 10)?, 2).await?);
        // Full at 2: nothing stored; another sandbox has its own room.
        assert!(!store.insert_backlog_item(&item("c", "s1", 30)?, 2).await?);
        assert!(store.insert_backlog_item(&item("d", "s2", 5)?, 2).await?);
        let ids: Vec<String> = store
            .backlog_items(&s1)
            .await?
            .into_iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(store.backlog_items(&s1).await?[0], item("a", "s1", 10)?);

        // Removed only from its own sandbox.
        assert!(!store.delete_backlog_item(&s1, "d").await?);
        assert!(store.delete_backlog_item(&s1, "a").await?);
        assert!(!store.delete_backlog_item(&s1, "a").await?);
        assert!(store.insert_backlog_item(&item("c", "s1", 30)?, 2).await?);
        let ids: Vec<String> = store
            .backlog_items(&s1)
            .await?
            .into_iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(ids, ["b", "c"]);

        // A sandbox deleted takes its items with it.
        store
            .call(|c| Ok(c.execute("DELETE FROM sandboxes WHERE id = 's2'", [])?))
            .await?;
        let left: i64 = store
            .call(|c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM backlog_items WHERE sandbox_id = 's2'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .await?;
        assert_eq!(left, 0);
        Ok(())
    }
}
