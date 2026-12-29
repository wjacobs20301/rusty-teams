//! Older previews saved a per-account list locally. Keep it as a read-only fallback.
//! Never publish an old local decision to Teams on the user's behalf.
use std::collections::HashMap;
use teams_core::PostFollowState;

#[derive(serde::Deserialize)]
struct Entry {
    channel: String,
    root: String,
    following: bool,
}

pub(crate) type Legacy = HashMap<String, HashMap<String, PostFollowState>>;

pub(crate) fn load(store: &store::Store) -> Legacy {
    let entries: Vec<Entry> = store
        .meta("channels.followed.v1")
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let mut list = Legacy::new();
    for entry in entries {
        let follow = if entry.following {
            PostFollowState::ExplicitFollow
        } else {
            PostFollowState::ExplicitUnfollow
        };
        list.entry(entry.channel)
            .or_default()
            .insert(entry.root, follow);
    }
    list
}
