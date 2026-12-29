use std::collections::{HashMap, HashSet};

use gpui_kit::*;
use teams_core::PostFollowState;

use crate::app_state::AppState;
use crate::runtime;

pub fn turn_off_notifications() -> String {
    app_base::ui_locale::tr("state.notifications.turn_off")
}

type PostKey = (String, String);

#[derive(Default)]
pub struct PostFollows {
    pub(crate) legacy: std::sync::Arc<crate::legacy_follows::Legacy>,
    states: HashMap<PostKey, PostFollowState>,
    requested: HashSet<PostKey>,
    list: Vec<FollowedThread>,
    refreshing: bool,
    discovered: Option<std::time::Instant>,
    discovering: bool,
    pending: bool,
}

fn post_key(channel_id: &str, root_id: &str) -> PostKey {
    (channel_id.to_owned(), root_id.to_owned())
}

/// Teams reads the explicit reply chain state first, then implicit participation.
pub fn post_followed(state: Option<PostFollowState>, participated: bool) -> bool {
    match state {
        Some(state) => state.followed(),
        None => participated,
    }
}

pub fn follow_label(followed: bool) -> String {
    if followed {
        app_base::ui_locale::tr("state.notifications.turn_off")
    } else {
        app_base::ui_locale::tr("state.notifications.turn_on")
    }
}

pub fn follow_notice(followed: bool) -> String {
    if followed {
        app_base::ui_locale::tr("state.post_follow.turned_on")
    } else {
        app_base::ui_locale::tr("state.post_follow.turned_off")
    }
}

pub fn follow_failure(followed: bool) -> String {
    if followed {
        app_base::ui_locale::tr("state.post_follow.turn_on_failed")
    } else {
        app_base::ui_locale::tr("state.post_follow.turn_off_failed")
    }
}

/// The state the store keeps from the channel feed, as a follow state.
fn stored_follow(record: &store::ThreadStateRecord) -> Option<PostFollowState> {
    PostFollowState::from_code(u64::try_from(record.follow?).ok()?)
}

/// A change made here or an answer of `getrcmetadata` first, then what the channel feed gave.
fn resolve_follow(
    known: Option<PostFollowState>,
    stored: Option<&store::ThreadStateRecord>,
) -> Option<PostFollowState> {
    known.or_else(|| stored.and_then(stored_follow))
}

/// Whether the channel feed already said something about following this thread (also that Teams
/// has none), so `getrcmetadata` has nothing to add.
fn feed_knows_follow(record: Option<&store::ThreadStateRecord>) -> bool {
    record.is_some_and(|record| record.follow.is_some())
}

/// Whether a thread has replies the feed marked unread: its newest reply is above the bookmark
/// Teams writes when a reply is marked unread (the bookmark is gone once the thread is read).
pub fn thread_has_unread(record: &store::ThreadStateRecord, newest_reply_id: i64) -> bool {
    record
        .unread_after
        .is_some_and(|bookmark| newest_reply_id > bookmark)
}

#[derive(Debug, PartialEq, Eq)]
pub struct FollowedThread {
    pub channel: String,
    pub root: String,
    pub latest: String,
    pub unread: bool,
    pub updated: i64,
}

fn followed_list(
    store: &store::Store,
    channels: Vec<String>,
    known: HashMap<PostKey, PostFollowState>,
    legacy: &crate::legacy_follows::Legacy,
) -> store::Result<Vec<FollowedThread>> {
    let mut overrides = HashMap::<String, HashMap<String, PostFollowState>>::new();
    for ((channel, root), value) in known {
        overrides.entry(channel).or_default().insert(root, value);
    }
    let mut list = Vec::new();
    for channel in channels {
        let records = store.thread_states(&channel)?;
        let mut follows = overrides.remove(&channel).unwrap_or_default();
        let mut states = HashMap::new();
        for record in records {
            if let Some(value) = stored_follow(&record) {
                follows.entry(record.root_id.clone()).or_insert(value);
            }
            states.insert(record.root_id.clone(), record);
        }
        if let Some(old) = legacy.get(&channel) {
            for (root, value) in old {
                if !feed_knows_follow(states.get(root)) {
                    follows.entry(root.clone()).or_insert(*value);
                }
            }
        }
        let roots = follows
            .into_iter()
            .filter_map(|(root, value)| value.followed().then_some(root))
            .collect::<Vec<_>>();
        for preview in store.latest_thread_messages(&channel, &roots)? {
            let unread = preview.latest != preview.root
                && states.get(&preview.root).is_some_and(|record| {
                    preview
                        .latest
                        .parse()
                        .ok()
                        .is_some_and(|id| thread_has_unread(record, id))
                });
            list.push(FollowedThread {
                channel: channel.clone(),
                root: preview.root,
                latest: preview.latest,
                updated: preview.updated,
                unread,
            });
        }
    }
    list.sort_by(|a, b| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| a.channel.cmp(&b.channel))
            .then_with(|| b.root.cmp(&a.root))
    });
    Ok(list)
}

impl AppState {
    pub fn followed_threads(&self) -> &[FollowedThread] {
        &self.post_follows.list
    }
    pub fn unread_threads(&self) -> usize {
        self.followed_threads().iter().filter(|t| t.unread).count()
    }

    pub(crate) fn discover_followed_threads(&mut self, cx: &mut Context<Self>) {
        self.refresh_followed_threads(cx);
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if self.post_follows.discovering
            || self
                .post_follows
                .discovered
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(300))
        {
            return;
        }
        self.post_follows.discovering = true;
        let receiver = runtime::spawn(async move { engine.discover_followed_threads().await });
        cx.spawn(async move |this, cx| {
            let result = receiver.await;
            this.update(cx, |state, cx| {
                state.post_follows.discovering = false;
                if matches!(result, Ok(Ok(()))) {
                    state.post_follows.discovered = Some(std::time::Instant::now());
                    state.refresh_followed_threads(cx);
                } else {
                    log::warn!("Thread stream unavailable, showing cached channel feeds");
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn refresh_followed_threads(&mut self, cx: &mut Context<Self>) {
        if self.post_follows.refreshing {
            self.post_follows.pending = true;
            return;
        }
        self.post_follows.refreshing = true;
        let store = self.store.clone();
        let known = self.post_follows.states.clone();
        let legacy = self.post_follows.legacy.clone();
        let channels = self
            .sidebar
            .teams
            .iter()
            .flat_map(|team| team.channels.iter().map(|channel| channel.id.clone()))
            .collect();
        // Coalesce a burst into at most one additional scan. Continuous events must not
        // starve the view by cancelling every in-flight read.
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(80))
                .await;
            let result = cx
                .background_spawn(async move { followed_list(&store, channels, known, &legacy) })
                .await;
            this.update(cx, |state, cx| {
                state.post_follows.refreshing = false;
                if let Ok(list) = result
                    && list != state.post_follows.list
                {
                    state.post_follows.list = list;
                    cx.emit(crate::app_state::AppEvent::Sidebar);
                    cx.notify();
                }
                if std::mem::take(&mut state.post_follows.pending) {
                    state.refresh_followed_threads(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// A change made here or an answer of `getrcmetadata` first, then what the channel feed gave.
    pub fn post_follow_state(&self, channel_id: &str, root_id: &str) -> Option<PostFollowState> {
        let known = self
            .post_follows
            .states
            .get(&post_key(channel_id, root_id))
            .copied();
        if known.is_some() {
            return known;
        }
        let stored = self.store.thread_state(channel_id, root_id).ok()?;
        if feed_knows_follow(stored.as_ref()) {
            return stored.as_ref().and_then(stored_follow);
        }
        self.post_follows
            .legacy
            .get(channel_id)?
            .get(root_id)
            .copied()
    }

    /// The roots of the threads of a channel that Teams said are followed when the channel feed was
    /// last read for them. A cache: a thread that has since left the newest page of the feed keeps
    /// the state it had, so it may be listed although it was unfollowed on another device.
    pub fn followed_thread_roots(&self, channel_id: &str) -> Vec<String> {
        self.store
            .thread_states(channel_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|record| {
                let known = self
                    .post_follows
                    .states
                    .get(&post_key(channel_id, &record.root_id))
                    .copied();
                resolve_follow(known, Some(record)).is_some_and(PostFollowState::followed)
            })
            .map(|record| record.root_id)
            .collect()
    }

    /// The stored state of a thread, for `thread_has_unread` with the newest reply id it has.
    pub fn thread_state(
        &self,
        channel_id: &str,
        root_id: &str,
    ) -> Option<store::ThreadStateRecord> {
        self.store.thread_state(channel_id, root_id).ok()?
    }

    pub fn request_post_follow_state(
        &mut self,
        channel_id: &str,
        root_id: &str,
        cx: &mut Context<Self>,
    ) {
        let key = post_key(channel_id, root_id);
        let stored = self.store.thread_state(channel_id, root_id).ok().flatten();
        if self.post_follows.states.contains_key(&key)
            || feed_knows_follow(stored.as_ref())
            || !self.post_follows.requested.insert(key)
        {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let (channel, root) = (channel_id.to_owned(), root_id.to_owned());
        let requested = vec![root.clone()];
        let requested_channel = channel.clone();
        let receiver = runtime::spawn(async move {
            engine
                .post_follow_states(&requested_channel, &requested)
                .await
        });
        cx.spawn(async move |this, cx| {
            let outcome = receiver.await;
            this.update(cx, |state, cx| match outcome {
                Ok(Ok(states)) => {
                    if let Some(follow_state) = states.get(&root) {
                        state
                            .post_follows
                            .states
                            .entry(post_key(&channel, &root))
                            .or_insert(*follow_state);
                        state.refresh_followed_threads(cx);
                        cx.emit(crate::app_state::AppEvent::Directory);
                        cx.notify();
                    }
                }
                _ => {
                    state
                        .post_follows
                        .requested
                        .remove(&post_key(&channel, &root));
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn set_post_followed(
        &mut self,
        channel_id: &str,
        root_id: &str,
        followed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(engine_or_demo) = self.chat_action_engine(cx) else {
            return;
        };
        let key = post_key(channel_id, root_id);
        let previous = self.post_follows.states.get(&key).copied();
        let next = if followed {
            PostFollowState::ExplicitFollow
        } else {
            PostFollowState::ExplicitUnfollow
        };
        self.post_follows.states.insert(key.clone(), next);
        self.refresh_followed_threads(cx);
        cx.emit(crate::app_state::AppEvent::Directory);
        cx.notify();
        let Some(engine) = engine_or_demo else {
            self.raise_notice(follow_notice(followed), None, cx);
            return;
        };
        let (channel, root) = (channel_id.to_owned(), root_id.to_owned());
        self.run_channel_action(
            follow_failure(followed),
            async move {
                let annotation_failure =
                    engine.set_post_followed(&channel, &root, followed).await?;
                if let Some(error) = annotation_failure {
                    log::warn!("post follow annotation not written: {error}");
                }
                Ok(())
            },
            move |state, cx| {
                if state.post_follows.states.get(&key) != Some(&next) {
                    return;
                }
                match previous {
                    Some(previous) => state.post_follows.states.insert(key, previous),
                    None => state.post_follows.states.remove(&key),
                };
                state.refresh_followed_threads(cx);
                cx.emit(crate::app_state::AppEvent::Directory);
                cx.notify();
            },
            Some(follow_notice(followed)),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use teams_core::PostFollowState;

    use super::{
        feed_knows_follow, follow_failure, follow_label, follow_notice, post_followed,
        resolve_follow, stored_follow, thread_has_unread,
    };

    fn record(follow: Option<i64>, unread_after: Option<i64>) -> store::ThreadStateRecord {
        store::ThreadStateRecord {
            root_id: "1".to_owned(),
            follow,
            seen_reply_id: Some(90),
            unread_after,
        }
    }

    #[test]
    fn a_stored_follow_code_is_read_back_as_the_state_teams_gave() {
        assert_eq!(
            stored_follow(&record(Some(3), None)),
            Some(PostFollowState::ExplicitUnfollow)
        );
        assert_eq!(
            stored_follow(&record(Some(2), None)),
            Some(PostFollowState::ImplicitFollow)
        );
        assert_eq!(stored_follow(&record(None, None)), None);
        assert_eq!(stored_follow(&record(Some(99), None)), None);
    }

    #[test]
    fn a_thread_the_feed_said_something_about_needs_no_metadata_request() {
        assert!(feed_knows_follow(Some(&record(Some(2), None))));
        assert!(
            feed_knows_follow(Some(&record(Some(0), None))),
            "Teams has none: also known"
        );
        assert!(
            !feed_knows_follow(Some(&record(None, Some(40)))),
            "markers only"
        );
        assert!(!feed_knows_follow(None));
    }

    #[test]
    fn what_was_done_here_wins_over_what_the_feed_stored() {
        let stored = record(Some(3), None);
        assert_eq!(
            resolve_follow(Some(PostFollowState::ExplicitFollow), Some(&stored)),
            Some(PostFollowState::ExplicitFollow)
        );
        assert_eq!(
            resolve_follow(None, Some(&stored)),
            Some(PostFollowState::ExplicitUnfollow)
        );
        assert_eq!(resolve_follow(None, Some(&record(Some(0), None))), None);
        assert_eq!(resolve_follow(None, None), None);
    }

    #[test]
    fn a_thread_is_unread_only_when_a_reply_is_above_the_bookmark() {
        assert!(thread_has_unread(&record(None, Some(60)), 90));
        assert!(!thread_has_unread(&record(None, Some(90)), 90));
        assert!(
            !thread_has_unread(&record(None, None), 90),
            "bookmark gone: read"
        );
    }

    #[test]
    fn explicit_state_wins_over_participation() {
        assert!(!post_followed(
            Some(PostFollowState::ExplicitUnfollow),
            true
        ));
        assert!(post_followed(Some(PostFollowState::ExplicitFollow), false));
        assert!(post_followed(Some(PostFollowState::ImplicitFollow), false));
        assert!(post_followed(None, true));
        assert!(!post_followed(None, false));
    }

    #[test]
    fn labels_and_notices_use_teams_strings() {
        assert_eq!(follow_label(true), "Turn off notifications");
        assert_eq!(follow_label(false), "Turn on notifications");
        assert_eq!(follow_notice(false), "Notifications turned off");
        assert_eq!(follow_notice(true), "Notifications turned on");
        assert_eq!(follow_failure(false), "Couldn't turn off notifications");
        assert_eq!(follow_failure(true), "Couldn't turn on notifications");
    }
}

#[cfg(test)]
mod followed_list_tests {
    use super::{HashMap, PostFollowState, followed_list, post_key};

    fn message(channel: &str, id: i64, root: Option<&str>, deleted: bool) -> store::MessageRecord {
        store::MessageRecord {
            conversation_id: channel.into(),
            message_id: id.to_string(),
            reply_to_id: root.map(str::to_owned),
            sender_id: None,
            sender_name: None,
            created_at: chrono::DateTime::from_timestamp_millis(id).unwrap(),
            edited_at: None,
            deleted,
            body_html: String::new(),
            attachments_json: "[]".into(),
            reactions_json: "[]".into(),
            mentions_json: "[]".into(),
            sender_application_id: None,
            links_json: "[]".into(),
            subject: None,
            call_event_json: None,
            importance: Default::default(),
        }
    }

    #[test]
    fn followed_threads_keep_local_choices_only_until_a_server_decision() {
        let store = store::Store::open_in_memory().unwrap();
        store.set_meta("channels.followed.v1", r#"[{"channel":"a","root":"1","following":true},{"channel":"a","root":"2","following":false}]"#).unwrap();
        let old = crate::legacy_follows::load(&store);
        let list = || followed_list(&store, vec!["a".into()], HashMap::new(), &old).unwrap();
        assert_eq!(list()[0].root, "1");
        assert_eq!(list().len(), 1);
        store.confirm_thread_follow("a", "1", 0).unwrap();
        assert!(list().is_empty());
    }

    #[test]
    fn followed_threads_can_open_before_the_channel_is_cached() {
        let store = store::Store::open_in_memory().unwrap();
        let record = store::ThreadStateRecord {
            root_id: "100".into(),
            follow: Some(1),
            seen_reply_id: Some(110),
            unread_after: Some(104),
        };
        assert!(
            store
                .seed_discovered_threads("a", &[record.clone()])
                .unwrap()
        );
        let list = followed_list(
            &store,
            vec!["a".into()],
            HashMap::new(),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(list[0].latest, "100");
        let delayed = store::ThreadStateRecord {
            follow: Some(3),
            seen_reply_id: None,
            unread_after: None,
            ..record.clone()
        };
        assert!(!store.seed_discovered_threads("a", &[delayed]).unwrap());
        assert_eq!(store.thread_state("a", "100").unwrap(), Some(record));
    }

    #[test]
    fn followed_threads_across_channels_use_server_bookmarks_and_latest_visible_reply() {
        let store = store::Store::open_in_memory().unwrap();
        for (channel, follow, reply, bookmark) in
            [("a", 1, 23, 23), ("b", 2, 55, 32), ("c", 3, 88, 1)]
        {
            store
                .upsert_messages(&[
                    message(channel, 1, None, false),
                    message(channel, reply, Some("1"), false),
                    message(channel, 99, Some("1"), true),
                ])
                .unwrap();
            store
                .upsert_thread_states(
                    channel,
                    &[store::ThreadStateRecord {
                        root_id: "1".into(),
                        follow: Some(follow),
                        seen_reply_id: None,
                        unread_after: Some(bookmark),
                    }],
                )
                .unwrap();
        }
        let channels = || vec!["a".into(), "b".into(), "c".into()];
        let list = followed_list(&store, channels(), HashMap::new(), &Default::default()).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].channel, "b");
        assert!(list[0].unread);
        assert_eq!(list[1].latest, "23");
        assert!(!list[1].unread);
        let overrides = HashMap::from([
            (post_key("a", "1"), PostFollowState::ExplicitUnfollow),
            (post_key("c", "1"), PostFollowState::ExplicitFollow),
        ]);
        let changed = followed_list(&store, channels(), overrides, &Default::default()).unwrap();
        assert_eq!(changed.len(), 2);
        assert_eq!(changed[0].channel, "c");
    }

    #[test]
    fn followed_threads_include_old_roots_without_replies_and_skip_deleted_roots() {
        let store = store::Store::open_in_memory().unwrap();
        let mut posts = (1..=60)
            .map(|id| message("a", id, None, id == 2))
            .collect::<Vec<_>>();
        posts.push(message("a", 65, Some("2"), false));
        store.upsert_messages(&posts).unwrap();
        let known = HashMap::from([
            (post_key("a", "1"), PostFollowState::ExplicitFollow),
            (post_key("a", "2"), PostFollowState::ExplicitFollow),
        ]);
        let list = followed_list(&store, vec!["a".into()], known, &Default::default()).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].latest, "1");
        assert!(!list[0].unread);
    }
}
