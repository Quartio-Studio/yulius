//! Superagent chats (SPEC-708 CHT-001): one row per chat, and the marks of what was brought over.

use async_trait::async_trait;
use rusqlite::{OptionalExtension, Row, Transaction, params};
use yulius_app::error::{AppError, AppResult};
use yulius_app::ports::store_ext::{CHATS_LISTED, SuperagentChatStore};
use yulius_app::superagent_chats::{ChatChange, ChatRecord};
use yulius_domain::ids::{SandboxId, UserId};
use yulius_domain::time::Timestamp;

use crate::{DbResult, SqliteStore};

const COLS: &str =
    "id, user_id, title, pinned, folder, origin_sandbox, created_at, opened_at, archived_at";

/// The order of a list: pinned first, then by last opened, newest first.
const ORDER: &str = "ORDER BY pinned DESC, opened_at DESC, id";

fn from_row(row: &Row<'_>) -> rusqlite::Result<ChatRecord> {
    let user: String = row.get("user_id")?;
    let origin: Option<String> = row.get("origin_sandbox")?;
    Ok(ChatRecord {
        id: row.get("id")?,
        user: UserId::parse(&user).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other(err.to_string())),
            )
        })?,
        title: row.get("title")?,
        pinned: row.get::<_, i64>("pinned")? != 0,
        folder: row.get("folder")?,
        origin_sandbox: origin.and_then(|id| SandboxId::parse(&id).ok()),
        created_at: Timestamp(row.get("created_at")?),
        opened_at: Timestamp(row.get("opened_at")?),
        archived_at: row.get::<_, Option<i64>>("archived_at")?.map(Timestamp),
    })
}

/// How many chats of `user` are not archived.
fn open_count(tx: &Transaction<'_>, user: &str) -> DbResult<u64> {
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM superagent_chats WHERE user_id = ?1 AND archived_at IS NULL",
        [user],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(count).unwrap_or(0))
}

fn one(tx: &Transaction<'_>, user: &str, id: &str) -> DbResult<Option<ChatRecord>> {
    Ok(tx
        .query_row(
            &format!("SELECT {COLS} FROM superagent_chats WHERE user_id = ?1 AND id = ?2"),
            [user, id],
            from_row,
        )
        .optional()?)
}

#[async_trait]
impl SuperagentChatStore for SqliteStore {
    async fn superagent_chats(&self, user: &UserId, archived: bool) -> AppResult<Vec<ChatRecord>> {
        let user = user.as_str().to_owned();
        self.call(move |c| {
            let filter = if archived { "IS NOT NULL" } else { "IS NULL" };
            let mut stmt = c.prepare(&format!(
                "SELECT {COLS} FROM superagent_chats WHERE user_id = ?1 AND archived_at {filter} {ORDER} LIMIT {CHATS_LISTED}"
            ))?;
            let rows = stmt.query_map([user], from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
    }

    async fn superagent_chat(&self, user: &UserId, id: &str) -> AppResult<Option<ChatRecord>> {
        let (user, id) = (user.as_str().to_owned(), id.to_owned());
        self.call(move |c| {
            let tx = c.transaction()?;
            let found = one(&tx, &user, &id)?;
            tx.commit()?;
            Ok(found)
        })
        .await
    }

    async fn insert_superagent_chat(
        &self,
        chat: &ChatRecord,
        max_open: usize,
        source: Option<&str>,
    ) -> AppResult<bool> {
        let chat = chat.clone();
        let source = source.map(str::to_owned);
        self.call(move |c| {
            let tx = c.transaction()?;
            let user = chat.user.as_str();
            if open_count(&tx, user)? >= u64::try_from(max_open).unwrap_or(u64::MAX) {
                return Ok(false);
            }
            if let Some(source) = &source {
                let marked = tx.execute(
                    "INSERT INTO superagent_chat_imports (user_id, source, imported_at) \
                     VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
                    params![user, source, chat.created_at.0],
                )?;
                if marked == 0 {
                    return Ok(false);
                }
            }
            // A folder its person's chats already have is not taken twice; the mark goes too.
            let inserted = tx.execute(
                &format!(
                    "INSERT INTO superagent_chats ({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                     ON CONFLICT (user_id, folder) DO NOTHING"
                ),
                params![
                    chat.id,
                    user,
                    chat.title,
                    i64::from(chat.pinned),
                    chat.folder,
                    chat.origin_sandbox.as_ref().map(SandboxId::as_str),
                    chat.created_at.0,
                    chat.opened_at.0,
                    chat.archived_at.map(|t| t.0),
                ],
            )?;
            if inserted == 0 {
                return Ok(false);
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    async fn update_superagent_chat(
        &self,
        user: &UserId,
        id: &str,
        change: &ChatChange,
        max_open: usize,
    ) -> AppResult<Option<ChatRecord>> {
        let (user, id, change) = (user.as_str().to_owned(), id.to_owned(), change.clone());
        self.call(move |c| {
            let tx = c.transaction()?;
            let Some(mut chat) = one(&tx, &user, &id)? else {
                return Ok(None);
            };
            if let Some(archived) = change.archived_at {
                let restoring = archived.is_none() && chat.archived_at.is_some();
                if restoring
                    && open_count(&tx, &user)? >= u64::try_from(max_open).unwrap_or(u64::MAX)
                {
                    return Err(AppError::Conflict(format!(
                        "you have {max_open} chats; archive one before restoring another"
                    ))
                    .into());
                }
                chat.archived_at = archived;
            }
            if let Some(title) = change.title {
                chat.title = title;
            }
            if let Some(pinned) = change.pinned {
                chat.pinned = pinned;
            }
            if let Some(opened) = change.opened_at {
                chat.opened_at = opened;
            }
            tx.execute(
                "UPDATE superagent_chats SET title = ?3, pinned = ?4, opened_at = ?5, \
                 archived_at = ?6 WHERE user_id = ?1 AND id = ?2",
                params![
                    user,
                    id,
                    chat.title,
                    i64::from(chat.pinned),
                    chat.opened_at.0,
                    chat.archived_at.map(|t| t.0),
                ],
            )?;
            tx.commit()?;
            Ok(Some(chat))
        })
        .await
    }

    async fn superagent_chat_in(
        &self,
        user: &UserId,
        folder: &str,
    ) -> AppResult<Option<ChatRecord>> {
        let (user, folder) = (user.as_str().to_owned(), folder.to_owned());
        self.call(move |c| {
            Ok(c.query_row(
                &format!("SELECT {COLS} FROM superagent_chats WHERE user_id = ?1 AND folder = ?2"),
                [user, folder],
                from_row,
            )
            .optional()?)
        })
        .await
    }

    async fn superagent_chat_imported(&self, user: &UserId, source: &str) -> AppResult<bool> {
        let (user, source) = (user.as_str().to_owned(), source.to_owned());
        self.call(move |c| {
            let found: Option<i64> = c
                .query_row(
                    "SELECT 1 FROM superagent_chat_imports WHERE user_id = ?1 AND source = ?2",
                    [user, source],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(found.is_some())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn chat(user: &str, id: &str, opened: i64) -> Result<ChatRecord, Box<dyn std::error::Error>> {
        Ok(ChatRecord {
            id: id.to_owned(),
            user: UserId::parse(user)?,
            title: format!("chat {id}"),
            pinned: false,
            folder: format!("chats/{id}"),
            origin_sandbox: None,
            created_at: Timestamp(opened),
            opened_at: Timestamp(opened),
            archived_at: None,
        })
    }

    async fn store() -> Result<SqliteStore, Box<dyn std::error::Error>> {
        let store = SqliteStore::open_in_memory()?;
        store
            .call(|c| {
                Ok(c.execute_batch(
                    "INSERT INTO users (id, display_name, created_at) VALUES ('u1', 'U', 1), ('u2', 'V', 1);",
                )?)
            })
            .await?;
        Ok(store)
    }

    #[tokio::test]
    async fn chats_list_pinned_first_then_newest_opened() -> TestResult {
        let store = store().await?;
        for (id, opened) in [("a", 10), ("b", 30), ("c", 20)] {
            assert!(
                store
                    .insert_superagent_chat(&chat("u1", id, opened)?, 200, None)
                    .await?
            );
        }
        assert!(
            store
                .insert_superagent_chat(&chat("u2", "d", 99)?, 200, None)
                .await?
        );
        let u1 = UserId::parse("u1")?;
        let pin = ChatChange {
            pinned: Some(true),
            ..ChatChange::default()
        };
        store
            .update_superagent_chat(&u1, "a", &pin, 200)
            .await?
            .ok_or("a")?;
        let ids: Vec<String> = store
            .superagent_chats(&u1, false)
            .await?
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["a", "b", "c"]);
        // Another person's chat is not theirs.
        assert_eq!(store.superagent_chat(&u1, "d").await?, None);
        assert_eq!(
            store.update_superagent_chat(&u1, "d", &pin, 200).await?,
            None
        );
        Ok(())
    }

    #[tokio::test]
    async fn archived_chats_are_listed_apart_and_bounded_on_restore() -> TestResult {
        let store = store().await?;
        let u1 = UserId::parse("u1")?;
        assert!(
            store
                .insert_superagent_chat(&chat("u1", "a", 1)?, 2, None)
                .await?
        );
        assert!(
            store
                .insert_superagent_chat(&chat("u1", "b", 2)?, 2, None)
                .await?
        );
        // The bound counts chats not archived.
        assert!(
            !store
                .insert_superagent_chat(&chat("u1", "c", 3)?, 2, None)
                .await?
        );
        let archive = ChatChange {
            archived_at: Some(Some(Timestamp(5))),
            ..ChatChange::default()
        };
        store
            .update_superagent_chat(&u1, "a", &archive, 2)
            .await?
            .ok_or("a")?;
        assert!(
            store
                .insert_superagent_chat(&chat("u1", "c", 3)?, 2, None)
                .await?
        );
        let archived = store.superagent_chats(&u1, true).await?;
        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0].archived_at, Some(Timestamp(5)));
        let restore = ChatChange {
            archived_at: Some(None),
            ..ChatChange::default()
        };
        let refused = store.update_superagent_chat(&u1, "a", &restore, 2).await;
        assert!(matches!(refused, Err(AppError::Conflict(_))), "{refused:?}");
        store
            .update_superagent_chat(&u1, "c", &archive, 2)
            .await?
            .ok_or("c")?;
        let restored = store
            .update_superagent_chat(&u1, "a", &restore, 2)
            .await?
            .ok_or("a")?;
        assert_eq!(restored.archived_at, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_source_is_brought_over_once() -> TestResult {
        let store = store().await?;
        let u1 = UserId::parse("u1")?;
        assert!(!store.superagent_chat_imported(&u1, "sandbox:s1").await?);
        assert!(
            store
                .insert_superagent_chat(&chat("u1", "a", 1)?, 200, Some("sandbox:s1"))
                .await?
        );
        assert!(
            !store
                .insert_superagent_chat(&chat("u1", "b", 2)?, 200, Some("sandbox:s1"))
                .await?
        );
        assert!(store.superagent_chat_imported(&u1, "sandbox:s1").await?);
        assert_eq!(store.superagent_chats(&u1, false).await?.len(), 1);
        // A folder taken already: neither the chat nor its mark.
        let mut twin = chat("u1", "e", 4)?;
        twin.folder = "chats/a".into();
        assert!(
            !store
                .insert_superagent_chat(&twin, 200, Some("sandbox:s2"))
                .await?
        );
        assert!(!store.superagent_chat_imported(&u1, "sandbox:s2").await?);
        // Over the bound nothing is marked, so it is brought over once there is room.
        assert!(
            !store
                .insert_superagent_chat(&chat("u1", "c", 3)?, 1, Some("global"))
                .await?
        );
        assert!(!store.superagent_chat_imported(&u1, "global").await?);
        Ok(())
    }
}
