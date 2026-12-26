//! Device-local follows. Store only identifiers and read state in this org's
//! store. Previews come from the normal message cache.
use crate::app_state::{AppEvent, AppState};
use chrono::{DateTime, Utc};
use gpui_kit::Context;
use serde::{Deserialize, Serialize};
use store::{MessageRecord, Store};

const KEY: &str = "channels.followed.v1";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FollowedThread {
    pub channel: String,
    pub root: String,
    pub latest: String,
    pub updated: DateTime<Utc>,
    pub unread: bool,
    // Retain explicit opt-outs across subsequent automatic follows.
    pub following: bool,
}

impl FollowedThread {
    pub fn matches(&self, channel: &str, root: &str) -> bool {
        self.channel == channel && self.root == root
    }
}

pub(crate) fn load(store: &Store) -> Vec<FollowedThread> {
    store
        .meta(KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn update(
    items: &mut Vec<FollowedThread>,
    message: &MessageRecord,
    auto: bool,
    unread: bool,
) -> bool {
    let channel = &message.conversation_id;
    let root = message.reply_to_id.as_ref().unwrap_or(&message.message_id);
    if message.deleted {
        return false;
    }
    if let Some(item) = items.iter_mut().find(|t| t.matches(channel, root)) {
        if !item.following
            || (item.updated, &item.latest) >= (message.created_at, &message.message_id)
        {
            return false;
        }
        item.latest = message.message_id.clone();
        item.updated = message.created_at;
        item.unread = unread;
    } else if auto {
        items.push(FollowedThread {
            channel: channel.clone(),
            root: root.clone(),
            latest: message.message_id.clone(),
            updated: message.created_at,
            unread,
            following: true,
        });
    } else {
        return false;
    }
    true
}

/// Keep a reachable preview when the latest reply was deleted or evicted.
fn reconcile(store: &Store, channel: &str, items: &mut Vec<FollowedThread>) -> bool {
    let ids = items
        .iter()
        .filter(|t| t.following && t.channel == channel)
        .map(|t| t.latest.clone())
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return false;
    }
    let Ok(cached) = store.messages_by_id(channel, &ids) else {
        return false;
    };
    let mut changed = false;
    items.retain_mut(|t| {
        if !t.following || t.channel != channel || cached.get(&t.latest).is_some_and(|m| !m.deleted)
        {
            return true;
        }
        let Ok(records) = store.thread_messages(channel, &t.root) else {
            return true;
        };
        changed = true;
        let Some(last) = records.iter().rev().find(|m| !m.deleted) else {
            return false;
        };
        t.latest = last.message_id.clone();
        t.updated = last.created_at;
        t.unread = false;
        true
    });
    changed
}

impl AppState {
    fn save_follows(&mut self, cx: &mut Context<Self>) {
        self.followed_threads
            .sort_by_key(|t| std::cmp::Reverse(t.updated));
        if let Ok(raw) = serde_json::to_string(&self.followed_threads) {
            let _ = self.store.set_meta(KEY, &raw);
        }
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }

    pub fn unread_threads(&self) -> usize {
        self.followed_threads
            .iter()
            .filter(|t| {
                t.following
                    && t.unread
                    && self
                        .sidebar
                        .teams
                        .iter()
                        .flat_map(|team| &team.channels)
                        .any(|c| c.id == t.channel)
            })
            .count()
    }

    pub fn follows_thread(&self, channel: &str, root: &str) -> bool {
        self.followed_threads
            .iter()
            .any(|t| t.matches(channel, root) && t.following)
    }

    pub fn set_thread_follow(
        &mut self,
        channel: &str,
        root: &str,
        follow: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(item) = self
            .followed_threads
            .iter_mut()
            .find(|t| t.matches(channel, root))
        {
            item.following = follow;
            item.unread = false;
        } else if !follow {
            return;
        }
        if follow
            && let Ok(records) = self.store.thread_messages(channel, root)
            && let Some(m) = records.iter().rev().find(|m| !m.deleted)
        {
            update(&mut self.followed_threads, m, true, false);
        }
        self.save_follows(cx);
    }

    pub fn read_followed_thread(&mut self, channel: &str, root: &str, cx: &mut Context<Self>) {
        if let Some(item) = self
            .followed_threads
            .iter_mut()
            .find(|t| t.matches(channel, root) && t.unread)
        {
            item.unread = false;
            self.save_follows(cx);
        }
    }

    pub(crate) fn track_channel_replies(&mut self, channel: &str, cx: &mut Context<Self>) {
        let Some(channel_info) = self
            .sidebar
            .teams
            .iter()
            .flat_map(|team| &team.channels)
            .find(|c| c.id == channel)
        else {
            return;
        };
        let me = self
            .directory
            .me
            .as_ref()
            .map(|m| m.user_id.as_str())
            .filter(|id| !id.is_empty());
        let Ok(records) = self.store.messages(channel, None, 100) else {
            return;
        };
        let read_until = self.store.channel_read_until(channel).ok().flatten();
        let mut changed = reconcile(&self.store, channel, &mut self.followed_threads);
        let roots = records
            .iter()
            .filter_map(|m| m.reply_to_id.clone())
            .collect::<Vec<_>>();
        let parents = self
            .store
            .messages_by_id(channel, &roots)
            .unwrap_or_default();
        let known_roots = self
            .followed_threads
            .iter()
            .filter(|t| t.channel == channel)
            .map(|t| t.root.clone())
            .collect::<std::collections::HashSet<_>>();
        for m in &records {
            let own = me.is_some() && m.sender_id.as_deref() == me;
            let mine = me.is_some()
                && m.reply_to_id
                    .as_ref()
                    .and_then(|id| parents.get(id))
                    .and_then(|p| p.sender_id.as_deref())
                    == me;
            let mentioned = me.is_some()
                && !m.mentions_json.is_empty()
                && m.mentions_json != "[]"
                && teams_core::mentions(m)
                    .iter()
                    .any(|mention| mention.user_id.as_deref() == me);
            let auto = mentioned || mine || (own && m.reply_to_id.is_some());
            let known = known_roots.contains(m.reply_to_id.as_ref().unwrap_or(&m.message_id));
            changed |= update(
                &mut self.followed_threads,
                m,
                auto,
                !own && (known
                    || (channel_info.unread && read_until.is_some_and(|time| m.created_at > time))),
            );
        }
        if changed {
            self.save_follows(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui_kit::test]
    fn participation_follows_a_thread_and_new_replies_respect_opt_out(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use crate::demo;
        use gpui_kit::AppContext as _;
        cx.update(gpui_kit::init);
        let store = std::sync::Arc::new(Store::open_in_memory().unwrap());
        demo::seed(&store);
        let channel = "demo-channel-1-2";
        let messages = store.messages(channel, None, 100).unwrap();
        let root = messages
            .iter()
            .find(|m| m.sender_id.as_deref() == Some(demo::DEMO_USER_ID) && m.reply_to_id.is_some())
            .unwrap()
            .reply_to_id
            .clone()
            .unwrap();
        let app = cx.new(|_| {
            let mut state = AppState::new(
                store.clone(),
                crate::app_state::Mode {
                    demo: true,
                    ..Default::default()
                },
            );
            state.sidebar.teams = store.sidebar().unwrap().teams;
            demo::seed_directory(&mut state);
            state
        });
        app.update(cx, |state, cx| {
            state.track_channel_replies(channel, cx);
            assert!(state.follows_thread(channel, &root));
            let mut reply = MessageRecord {
                conversation_id: channel.into(),
                message_id: "fresh".into(),
                reply_to_id: Some(root.clone()),
                sender_id: Some("someone".into()),
                created_at: messages.last().unwrap().created_at + chrono::Duration::minutes(1),
                ..Default::default()
            };
            store.upsert_messages(&[reply.clone()]).unwrap();
            state.track_channel_replies(channel, cx);
            assert!(
                state
                    .followed_threads
                    .iter()
                    .any(|t| t.matches(channel, &root) && t.unread)
            );
            state.read_followed_thread(channel, &root, cx);
            state.track_channel_replies(channel, cx);
            assert!(
                !state
                    .followed_threads
                    .iter()
                    .any(|t| t.matches(channel, &root) && t.unread)
            );
            state.set_thread_follow(channel, &root, false, cx);
            reply.message_id = "own".into();
            reply.sender_id = Some(demo::DEMO_USER_ID.into());
            reply.created_at += chrono::Duration::minutes(1);
            store.upsert_messages(&[reply]).unwrap();
            state.track_channel_replies(channel, cx);
            assert!(!state.follows_thread(channel, &root));
            assert_eq!(load(&store), state.followed_threads);
        });
    }

    #[test]
    fn a_deleted_reply_falls_back_to_the_root_and_clears_the_badge() {
        let store = Store::open_in_memory().unwrap();
        let root = MessageRecord {
            conversation_id: "chat".into(),
            message_id: "root".into(),
            ..Default::default()
        };
        let reply = MessageRecord {
            message_id: "reply".into(),
            reply_to_id: Some("root".into()),
            ..root.clone()
        };
        let mut items = Vec::new();
        update(&mut items, &reply, true, true);
        store
            .upsert_messages(&[
                root,
                MessageRecord {
                    deleted: true,
                    ..reply
                },
            ])
            .unwrap();
        assert!(reconcile(&store, "chat", &mut items));
        assert_eq!(items[0].latest, "root");
        assert!(!items[0].unread);
        assert!(!reconcile(&store, "chat", &mut items));
    }

    #[test]
    fn a_new_reply_only_marks_its_thread_and_unfollow_survives_refresh() {
        let mut items = Vec::new();
        let mut m = MessageRecord {
            conversation_id: "one".into(),
            message_id: "1".into(),
            reply_to_id: Some("root".into()),
            ..Default::default()
        };
        assert!(update(&mut items, &m, true, false));
        m.conversation_id = "two".into();
        assert!(update(&mut items, &m, true, false));
        m.message_id = "2".into();
        assert!(update(&mut items, &m, false, true));
        assert!(!items[0].unread && items[1].unread);
        items[1].following = false;
        m.message_id = "3".into();
        assert!(!update(&mut items, &m, true, true));
        let db = Store::open_in_memory().unwrap();
        db.set_meta(KEY, &serde_json::to_string(&items).unwrap())
            .unwrap();
        assert_eq!(load(&db), items);
    }
}
