use rusqlite::params;

use crate::error::Result;
use crate::store::Store;

/// The state of one thread of a Threads channel, as the channel feed gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStateRecord {
    pub root_id: String,
    /// Code of `PostFollowState`: 1 explicit follow, 2 implicit follow, 3 explicit unfollow, 0 when
    /// Teams says there is none; `None` when the feed never said.
    pub follow: Option<i64>,
    /// Newest reply id seen (`l2ch`).
    pub seen_reply_id: Option<i64>,
    /// Replies with a higher id are unread (`l2chBookmark`); `None` once the thread is read.
    pub unread_after: Option<i64>,
}

/// Lightweight index for the followed list. Full message bodies are loaded only for visible views.
#[derive(Debug, PartialEq, Eq)]
pub struct ThreadPreview {
    pub root: String,
    pub latest: String,
    pub updated: i64,
}

impl Store {
    /// One pass per channel, including the root when there are no replies.
    pub fn latest_thread_messages(
        &self,
        channel: &str,
        roots: &[String],
    ) -> Result<Vec<ThreadPreview>> {
        if roots.is_empty() {
            return Ok(Vec::new());
        }
        let connection = self.read()?;
        let mut query=connection.prepare_cached(
            "WITH ranked AS (
                SELECT COALESCE(NULLIF(reply_to_id,''),message_id) AS root, message_id, created_at,
                       ROW_NUMBER() OVER (PARTITION BY COALESCE(NULLIF(reply_to_id,''),message_id)
                                          ORDER BY created_at DESC, message_id DESC) AS rn
                FROM messages WHERE conversation_id=?1 AND deleted=0
                  AND COALESCE(NULLIF(reply_to_id,''),message_id) IN (SELECT value FROM json_each(?2))
            )
            SELECT requested.value, COALESCE(ranked.message_id,requested.value),
                   COALESCE(ranked.created_at,CAST(requested.value AS INTEGER))
            FROM json_each(?2) requested
            LEFT JOIN ranked ON ranked.root=requested.value AND ranked.rn=1
            LEFT JOIN messages m ON m.conversation_id=?1 AND m.message_id=requested.value
            WHERE m.deleted IS NULL OR m.deleted=0")?;
        let ids = serde_json::to_string(roots).unwrap_or_default();
        Ok(query
            .query_map(params![channel, ids], |r| {
                Ok(ThreadPreview {
                    root: r.get(0)?,
                    latest: r.get(1)?,
                    updated: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Discovery fills holes only. A batch may lack read markers and may have been
    /// overtaken by a channel refresh. Fill an unknown follow without touching read markers or explicit decisions.
    pub fn seed_discovered_threads(
        &self,
        channel: &str,
        states: &[ThreadStateRecord],
    ) -> Result<bool> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let mut changed = false;
        {
            let mut insert=transaction.prepare(
                "INSERT INTO thread_state (conversation_id, root_id, follow, seen_reply_id, unread_after)
                 VALUES (?1,?2,?3,?4,?5) ON CONFLICT(conversation_id,root_id) DO UPDATE
                 SET follow=excluded.follow
                 WHERE thread_state.follow IS NULL AND excluded.follow IS NOT NULL")?;
            for state in states {
                changed |= insert.execute(params![
                    channel,
                    state.root_id,
                    state.follow,
                    state.seen_reply_id,
                    state.unread_after
                ])? > 0;
            }
        }
        transaction.commit()?;
        Ok(changed)
    }

    /// Stores the state of the given threads. A thread the feed does not list (older than its page)
    /// keeps what it had, and so does a follow value the feed makes no statement about (`follow`
    /// is `None`): `Some(0)` says Teams has none. Returns whether anything differs from what was
    /// stored.
    pub fn upsert_thread_states(
        &self,
        conversation_id: &str,
        states: &[ThreadStateRecord],
    ) -> Result<bool> {
        if states.is_empty() {
            return Ok(false);
        }
        // Read, merge and write in one transaction on the one writing connection: two refreshes of
        // a channel cannot merge against a state the other has already replaced.
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let known = read_states(&transaction, conversation_id)?;
        let changed: Vec<ThreadStateRecord> = states
            .iter()
            .map(|state| {
                let stored = known.iter().find(|stored| stored.root_id == state.root_id);
                ThreadStateRecord {
                    follow: state.follow.or(stored.and_then(|stored| stored.follow)),
                    ..state.clone()
                }
            })
            .filter(|merged| {
                known.iter().find(|stored| stored.root_id == merged.root_id) != Some(merged)
            })
            .collect();
        if changed.is_empty() {
            return Ok(false);
        }
        {
            let mut upsert = transaction.prepare(
                "INSERT INTO thread_state (conversation_id, root_id, follow, seen_reply_id, unread_after)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (conversation_id, root_id) DO UPDATE SET
                     follow = excluded.follow,
                     seen_reply_id = excluded.seen_reply_id,
                     unread_after = excluded.unread_after",
            )?;
            for state in &changed {
                upsert.execute(params![
                    conversation_id,
                    state.root_id,
                    state.follow,
                    state.seen_reply_id,
                    state.unread_after
                ])?;
            }
        }
        transaction.commit()?;
        Ok(true)
    }

    /// A confirmed toggle only updates following. Read markers belong to the feed.
    pub fn confirm_thread_follow(&self, channel: &str, root: &str, follow: i64) -> Result<()> {
        self.lock()?.execute(
            "INSERT INTO thread_state (conversation_id, root_id, follow) VALUES (?1,?2,?3)
             ON CONFLICT(conversation_id,root_id) DO UPDATE SET follow=excluded.follow",
            params![channel, root, follow],
        )?;
        Ok(())
    }

    pub fn thread_state(
        &self,
        conversation_id: &str,
        root_id: &str,
    ) -> Result<Option<ThreadStateRecord>> {
        let connection = self.read()?;
        let mut statement = connection.prepare(
            "SELECT root_id, follow, seen_reply_id, unread_after FROM thread_state
             WHERE conversation_id = ?1 AND root_id = ?2",
        )?;
        let mut rows = statement.query_map(params![conversation_id, root_id], |row| {
            Ok(ThreadStateRecord {
                root_id: row.get(0)?,
                follow: row.get(1)?,
                seen_reply_id: row.get(2)?,
                unread_after: row.get(3)?,
            })
        })?;
        Ok(rows.next().transpose()?)
    }

    pub fn thread_states(&self, conversation_id: &str) -> Result<Vec<ThreadStateRecord>> {
        let connection = self.read()?;
        read_states(&connection, conversation_id)
    }
}

fn read_states(
    connection: &rusqlite::Connection,
    conversation_id: &str,
) -> Result<Vec<ThreadStateRecord>> {
    let mut statement = connection.prepare(
        "SELECT root_id, follow, seen_reply_id, unread_after FROM thread_state
         WHERE conversation_id = ?1 ORDER BY root_id",
    )?;
    let states = statement
        .query_map(params![conversation_id], |row| {
            Ok(ThreadStateRecord {
                root_id: row.get(0)?,
                follow: row.get(1)?,
                seen_reply_id: row.get(2)?,
                unread_after: row.get(3)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(states)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(root: &str, follow: Option<i64>, unread_after: Option<i64>) -> ThreadStateRecord {
        ThreadStateRecord {
            root_id: root.to_owned(),
            follow,
            seen_reply_id: Some(50),
            unread_after,
        }
    }

    #[test]
    fn states_are_kept_per_conversation_and_an_update_replaces_the_row() {
        let store = Store::open_in_memory().unwrap();
        assert!(
            store
                .upsert_thread_states("19:a", &[state("1", Some(2), None), state("2", None, None)])
                .unwrap()
        );
        store
            .upsert_thread_states("19:b", &[state("9", Some(1), None)])
            .unwrap();
        assert!(
            store
                .upsert_thread_states("19:a", &[state("1", Some(3), Some(40))])
                .unwrap()
        );
        assert_eq!(
            store.thread_states("19:a").unwrap(),
            vec![state("1", Some(3), Some(40)), state("2", None, None)]
        );
        assert_eq!(store.thread_states("19:b").unwrap().len(), 1);
        assert!(store.thread_states("19:none").unwrap().is_empty());
    }

    #[test]
    fn a_feed_that_says_nothing_about_following_keeps_the_stored_follow_and_none_clears_it() {
        let store = Store::open_in_memory().unwrap();
        store
            .upsert_thread_states("19:a", &[state("1", Some(3), None)])
            .unwrap();
        // No statement: only the markers move.
        assert!(
            store
                .upsert_thread_states("19:a", &[state("1", None, Some(40))])
                .unwrap()
        );
        let kept = store.thread_state("19:a", "1").unwrap().unwrap();
        assert_eq!((kept.follow, kept.unread_after), (Some(3), Some(40)));
        // The same markers again with no statement change nothing.
        assert!(
            !store
                .upsert_thread_states("19:a", &[state("1", None, Some(40))])
                .unwrap()
        );
        // Teams says it has none.
        assert!(
            store
                .upsert_thread_states("19:a", &[state("1", Some(0), Some(40))])
                .unwrap()
        );
        assert_eq!(
            store.thread_state("19:a", "1").unwrap().unwrap().follow,
            Some(0)
        );
        assert_eq!(store.thread_state("19:a", "2").unwrap(), None);
        assert_eq!(store.thread_state("19:b", "1").unwrap(), None);
    }

    #[test]
    fn discovery_fills_only_unknown_follows_and_keeps_read_markers() {
        let store = Store::open_in_memory().unwrap();
        for (root, known) in [("1", None), ("2", Some(0)), ("3", Some(3))] {
            store
                .upsert_thread_states("c", &[state(root, known, Some(40))])
                .unwrap();
            let mut discovered = state(root, Some(1), None);
            discovered.seen_reply_id = None;
            assert_eq!(
                store.seed_discovered_threads("c", &[discovered]).unwrap(),
                known.is_none()
            );
            assert_eq!(
                store.thread_state("c", root).unwrap(),
                Some(state(root, known.or(Some(1)), Some(40)))
            );
        }
    }

    #[test]
    fn writing_the_same_state_again_reports_no_change() {
        let store = Store::open_in_memory().unwrap();
        let states = [state("1", Some(2), None)];
        assert!(store.upsert_thread_states("19:a", &states).unwrap());
        assert!(!store.upsert_thread_states("19:a", &states).unwrap());
        assert!(!store.upsert_thread_states("19:a", &[]).unwrap());
    }
}
