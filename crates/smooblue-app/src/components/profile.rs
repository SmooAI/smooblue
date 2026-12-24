//! Profile detail view — modal sheet that opens when you click an
//! avatar anywhere in the deck.
//!
//! Layout (top → bottom):
//! - **Banner** image (or a smoo-gradient fallback when the actor
//!   hasn't set one). Avatar overlaps the bottom-left, half-on / half-off.
//! - **Header**: display name + handle + "follows you" badge.
//! - **Stat row**: posts / following / followers, tabular numerics.
//! - **Bio** (description). Preserves linebreaks.
//! - **Actions**: Follow/Following toggle (smoo-orange when not yet
//!   following), and "Add as column" — secondary, opens the actor's
//!   AuthorFeed as a permanent deck column.
//! - **Recent posts** — the actor's `getAuthorFeed` rendered with the
//!   same PostCard component used everywhere else, so likes /
//!   reposts / replies / thread-open all work inside the modal.

use crate::auth_refresh::fresh_client;
use crate::components::post::PostCard;
use crate::components::report_sheet::ReportTarget;
use crate::demo;
use crate::history::{NavHistory, NavKind};
use crate::icons;
use crate::state::{
    add_column_unique, ColumnSpec, ProfileEditOpen, ProfileFocus, ReportFocus, ThreadFocus,
};
use dioxus::prelude::*;
use smooblue_atproto::{ActorProfile, FeedItem, PostAuthor};
use smooblue_oauth::Session;

/// Combined snapshot loaded on open — one network round-trip for the
/// profile, one for the first page of their posts. Rendered together
/// so the user doesn't see two separate loading states.
#[derive(Clone, PartialEq)]
struct ProfileData {
    profile: ActorProfile,
    feed: Vec<FeedItem>,
}

#[component]
pub fn ProfileSheet() -> Element {
    let session = use_context::<Signal<Option<Session>>>();
    let mut focus = use_context::<Signal<ProfileFocus>>();
    let thread_focus = use_context::<Signal<ThreadFocus>>();
    let nav = use_context::<Signal<NavHistory>>();
    let mut cols = use_context::<Signal<Vec<ColumnSpec>>>();
    let snap = focus.read().0.clone();

    // Reactive: read the focus signal *inside* the resource so
    // Dioxus knows to re-run when the user opens the sheet on a
    // different actor. Capturing a cloned `key` from the outer
    // render would freeze the fetch on whoever was focused first.
    let data = use_resource(move || {
        let session_sig = session;
        let actor = focus.read().0.clone();
        async move {
            let Some(actor) = actor else {
                return Err::<ProfileData, String>("no focus".into());
            };
            if demo::is_active() {
                let (profile, feed) = demo::profile_for(&actor);
                return Ok(ProfileData { profile, feed });
            }
            let Some(client) = fresh_client(session_sig).await else {
                return Err("not signed in".into());
            };
            // Sequential is fine — profile load is one-off, not a poll.
            let profile = client
                .get_profile(&actor)
                .await
                .map_err(|e| e.to_string())?;
            let feed = client
                .get_author_feed(&actor, None, 30)
                .await
                .map(|r| r.feed)
                .map_err(|e| e.to_string())?;
            Ok(ProfileData { profile, feed })
        }
    });

    // Remember who was looked at, for the History sheet. Keyed by DID
    // so the same person opened by handle and by DID is one row.
    let mut recorded = use_signal(|| None::<String>);
    use_effect(move || {
        let Some(Ok(d)) = &*data.read() else {
            return;
        };
        let p = &d.profile;
        if recorded.peek().as_deref() == Some(p.did.as_str()) {
            return;
        }
        recorded.set(Some(p.did.clone()));
        let name = p
            .display_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| p.handle.clone());
        crate::history::record_in_background(
            NavKind::Profile,
            p.did.clone(),
            name,
            format!("@{}", p.handle),
        );
    });

    if snap.is_none() {
        return rsx! { Fragment {} };
    }
    // Empty handle/DID slipped through (e.g., a click site that
    // forgot to populate the focus). Close silently rather than
    // showing the user a confusing "no focus" error from the
    // resource's stale-cache branch.
    if snap.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true) {
        focus.set(ProfileFocus(None));
        return rsx! { Fragment {} };
    }

    let close = move |_| {
        focus.set(ProfileFocus(None));
    };
    let can_back = nav.read().can_go_back();
    let go_back = move |_| {
        crate::history::step(nav, thread_focus, focus, false);
    };
    // A thread opened from inside this profile paints above it.
    let backdrop_style = if thread_focus.read().0.is_some() && nav.read().thread_above_profile() {
        "z-index: 49;"
    } else {
        ""
    };

    rsx! {
        div { class: "modal__backdrop", style: "{backdrop_style}", onclick: close,
            div { class: "modal__sheet profile__sheet",
                onclick: move |e| e.stop_propagation(),
                if can_back {
                    button { class: "profile__back",
                        title: "Back (⌘[)",
                        onclick: go_back,
                        icons::ArrowLeft { size: icons::Size::Sm }
                    }
                }
                button { class: "profile__close",
                    title: "Close (Esc) — ⌘⇧T reopens",
                    onclick: close,
                    icons::X { size: icons::Size::Sm }
                }
                // Single scroll container for the ENTIRE profile (banner,
                // header, bio, stats, feed) so the whole page scrolls as
                // one. On a short viewport the header scrolls away instead
                // of pinning and starving the feed of its scroll area. The
                // close button above stays pinned (it's a sibling, not
                // inside this scroller).
                div { class: "profile__scroll",
                    match &*data.read_unchecked() {
                        Some(Ok(d)) => rsx! {
                            // A one-item list, because only list items honour
                            // `key`: opening B from A's profile must remount, or
                            // B's buttons keep (and act on) A's follow and block.
                            for d in [d.clone()] {
                                ProfileBody {
                                    key: "{d.profile.did}",
                                    data: d.clone(),
                                    on_add_column: move |spec: ColumnSpec| {
                                        add_column_unique(&mut cols, spec);
                                        focus.set(ProfileFocus(None));
                                    },
                                }
                            }
                        },
                        Some(Err(e)) => {
                            // Stale "no focus" Err from a prior render is
                            // not a user-visible error — it just means the
                            // sheet was re-opened on a new actor and the
                            // new fetch hasn't resolved yet. Show the
                            // loader instead of a scary red banner.
                            if e == "no focus" {
                                rsx! { div { class: "profile__loading", "Loading profile…" } }
                            } else {
                                rsx! { div { class: "profile__error", "Couldn't load profile: {e}" } }
                            }
                        },
                        None => rsx! {
                            div { class: "profile__loading", "Loading profile…" }
                        },
                    }
                }
            }
        }
    }
}

#[component]
fn ProfileBody(data: ProfileData, on_add_column: EventHandler<ColumnSpec>) -> Element {
    let p = data.profile.clone();
    let session = use_context::<Signal<Option<Session>>>();
    let name = p
        .display_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&p.handle)
        .to_string();
    let handle = p.handle.clone();
    let did = p.did.clone();
    let banner = p.banner.clone();
    let avatar = p.avatar.clone();
    let description = p.description.clone().unwrap_or_default();
    let posts = p.posts_count.unwrap_or(0);
    let following = p.follows_count.unwrap_or(0);
    let followers = p.followers_count.unwrap_or(0);
    let followed_by = p
        .viewer
        .as_ref()
        .and_then(|v| v.followed_by.as_ref())
        .is_some();

    // Follow state — server truth from viewer.following plus an
    // optimistic flip on click (mirrors the PostCard like/repost pattern).
    let initial_follow_uri = p
        .viewer
        .as_ref()
        .and_then(|v| v.following.as_ref().cloned());
    let mut follow_uri = use_signal(|| initial_follow_uri.clone());
    let mut follow_pending = use_signal(|| false);
    let is_following = follow_uri.read().is_some();

    // Mute is a server-side preference, not a record — no URI to track,
    // just a bool. We seed from viewer.muted and flip optimistically.
    let initial_muted = p.viewer.as_ref().and_then(|v| v.muted).unwrap_or(false);
    let mut is_muted = use_signal(|| initial_muted);
    let mut mute_pending = use_signal(|| false);

    // Block IS a record (others need to see your block list). Track
    // the AT-URI so we can deleteRecord on unblock.
    let initial_block_uri = p.viewer.as_ref().and_then(|v| v.blocking.as_ref().cloned());
    let mut block_uri = use_signal(|| initial_block_uri.clone());
    let mut block_pending = use_signal(|| false);
    let is_blocking = block_uri.read().is_some();

    let did_for_follow = did.clone();
    let toggle_follow = move |_| {
        if *follow_pending.read() {
            return;
        }
        if session.read().is_none() {
            return;
        }
        follow_pending.set(true);
        let did_clone = did_for_follow.clone();
        let currently_following = follow_uri.read().clone();
        spawn(async move {
            let Some(client) = fresh_client(session).await else {
                follow_pending.set(false);
                return;
            };
            if let Some(uri) = currently_following {
                // Unfollow.
                match client.delete_record(&uri).await {
                    Ok(_) => follow_uri.set(None),
                    Err(e) => tracing::warn!(error = %e, "smooblue: unfollow failed"),
                }
            } else {
                match client.create_follow(&did_clone).await {
                    Ok(rec) => follow_uri.set(Some(rec.uri)),
                    Err(e) => tracing::warn!(error = %e, "smooblue: follow failed"),
                }
            }
            follow_pending.set(false);
        });
    };

    let did_for_column = did.clone();
    let name_for_column = name.clone();
    let add_column = move |_| {
        on_add_column.call(ColumnSpec::author(
            did_for_column.clone(),
            name_for_column.clone(),
        ));
    };

    // "Search posts" — add a Search column pre-scoped to this
    // actor via bsky's `from:<handle>` filter operator (the same
    // syntax bsky.app's own profile-search button uses).
    let handle_for_search = handle.clone();
    let name_for_search = name.clone();
    let search_user_posts = move |_| {
        let q = format!("from:{}", handle_for_search);
        on_add_column.call(ColumnSpec {
            id: format!("search:{}", q),
            title: format!("Search · @{}", name_for_search),
            kind: crate::state::ColumnKind::Search { query: q },
            settings: crate::state::ColumnSettings::default(),
        });
    };

    let did_for_mute = did.clone();
    let toggle_mute = move |_| {
        if *mute_pending.read() {
            return;
        }
        if session.read().is_none() {
            return;
        }
        mute_pending.set(true);
        let did_clone = did_for_mute.clone();
        let currently_muted = *is_muted.read();
        spawn(async move {
            let Some(client) = fresh_client(session).await else {
                mute_pending.set(false);
                return;
            };
            let result = if currently_muted {
                client.unmute_actor(&did_clone).await
            } else {
                client.mute_actor(&did_clone).await
            };
            match result {
                Ok(_) => is_muted.set(!currently_muted),
                Err(e) => tracing::warn!(error = %e, "smooblue: mute toggle failed"),
            }
            mute_pending.set(false);
        });
    };

    // True when this profile sheet is showing the signed-in user's
    // own profile. Drives the "Edit profile" affordance and hides
    // self-actions (follow/mute/block/report yourself).
    let is_self = session
        .read()
        .as_ref()
        .map(|s| s.did == did)
        .unwrap_or(false);
    let mut profile_edit_open = use_context::<Signal<ProfileEditOpen>>();
    let open_edit_profile = move |_| {
        profile_edit_open.set(ProfileEditOpen(true));
    };

    let did_for_report = did.clone();
    let mut report_focus = use_context::<Signal<ReportFocus>>();
    let open_report = move |_| {
        report_focus.set(ReportFocus(Some(ReportTarget::Account {
            did: did_for_report.clone(),
        })));
    };

    let did_for_block = did.clone();
    let toggle_block = move |_| {
        if *block_pending.read() {
            return;
        }
        if session.read().is_none() {
            return;
        }
        block_pending.set(true);
        let did_clone = did_for_block.clone();
        let currently_blocking = block_uri.read().clone();
        spawn(async move {
            let Some(client) = fresh_client(session).await else {
                block_pending.set(false);
                return;
            };
            if let Some(uri) = currently_blocking {
                match client.delete_record(&uri).await {
                    Ok(_) => block_uri.set(None),
                    Err(e) => tracing::warn!(error = %e, "smooblue: unblock failed"),
                }
            } else {
                match client.create_block(&did_clone).await {
                    Ok(rec) => block_uri.set(Some(rec.uri)),
                    Err(e) => tracing::warn!(error = %e, "smooblue: block failed"),
                }
            }
            block_pending.set(false);
        });
    };

    let banner_style = match banner.as_deref() {
        Some(url) if !url.is_empty() => format!(
            "background-image: url('{url}'); background-size: cover; background-position: center;"
        ),
        _ => "background: var(--gradient-brand);".to_string(),
    };
    let follow_button_class = if is_following {
        "btn btn--secondary profile__follow profile__follow--following"
    } else {
        "btn btn--primary profile__follow"
    };
    let follow_label = if *follow_pending.read() {
        "…"
    } else if is_following {
        "Following"
    } else {
        "Follow"
    };

    rsx! {
        div { class: "profile__banner", style: "{banner_style}" }
        div { class: "profile__head",
            div { class: "profile__avatar-frame",
                if let Some(url) = avatar.as_ref() {
                    img { loading: "lazy", decoding: "async", class: "profile__avatar", src: "{url}", alt: "{handle}" }
                } else {
                    div { class: "profile__avatar profile__avatar--placeholder",
                        icons::User { size: icons::Size::Lg }
                    }
                }
            }
            div { class: "profile__actions",
                if session.read().is_some() && is_self {
                    // Own profile — show "Edit profile" instead of
                    // follow/mute/block/report.
                    button { class: "btn btn--primary",
                        onclick: open_edit_profile,
                        "Edit profile"
                    }
                }
                if session.read().is_some() && !is_self {
                    button {
                        class: "{follow_button_class}",
                        disabled: *follow_pending.read(),
                        onclick: toggle_follow,
                        "{follow_label}"
                    }
                    // Mute toggles via the procedure call (no record).
                    // Icon flips between Volume (currently muted) and
                    // VolumeOff (currently unmuted, click to mute).
                    button {
                        class: if *is_muted.read() {
                            "profile__icon-action profile__icon-action--active"
                        } else {
                            "profile__icon-action"
                        },
                        disabled: *mute_pending.read(),
                        title: if *is_muted.read() { "Unmute" } else { "Mute" },
                        onclick: toggle_mute,
                        if *is_muted.read() {
                            icons::Volume { size: icons::Size::Sm }
                        } else {
                            icons::VolumeOff { size: icons::Size::Sm }
                        }
                    }
                    // Block is more destructive — visually offset in red
                    // when active so the user knows the relationship.
                    button {
                        class: if is_blocking {
                            "profile__icon-action profile__icon-action--danger profile__icon-action--active"
                        } else {
                            "profile__icon-action profile__icon-action--danger"
                        },
                        disabled: *block_pending.read(),
                        title: if is_blocking { "Unblock" } else { "Block" },
                        onclick: toggle_block,
                        icons::Ban { size: icons::Size::Sm }
                    }
                    // Report opens the ReportSheet pre-targeted at this actor.
                    button {
                        class: "profile__icon-action profile__icon-action--danger",
                        title: "Report account",
                        onclick: open_report,
                        icons::Flag { size: icons::Size::Sm }
                    }
                }
                button {
                    class: "btn btn--ghost profile__add-column",
                    title: "Open a search column scoped to this user's posts (bsky `from:` filter)",
                    onclick: search_user_posts,
                    icons::Search { size: icons::Size::Sm }
                    " Search posts"
                }
                button {
                    class: "btn btn--ghost profile__add-column",
                    title: "Add this profile as a permanent deck column",
                    onclick: add_column,
                    "+ Column"
                }
            }
        }
        div { class: "profile__identity",
            div { class: "profile__name-row",
                span { class: "profile__name", "{name}" }
                if followed_by {
                    span { class: "profile__followed-by", "Follows you" }
                }
            }
            span { class: "profile__handle", "@{handle}" }
        }
        if !description.trim().is_empty() {
            p { class: "profile__bio", "{description}" }
        }
        KnownFollowersRow { actor: did.clone() }
        div { class: "profile__stats",
            div { class: "profile__stat",
                span { class: "profile__stat-num", "{format_count(posts)}" }
                span { class: "profile__stat-label", "posts" }
            }
            div { class: "profile__stat",
                span { class: "profile__stat-num", "{format_count(following)}" }
                span { class: "profile__stat-label", "following" }
            }
            div { class: "profile__stat",
                span { class: "profile__stat-num", "{format_count(followers)}" }
                span { class: "profile__stat-label", "followers" }
            }
        }
        div { class: "profile__feed",
            if data.feed.is_empty() {
                div { class: "profile__feed-empty", "No posts yet." }
            } else {
                {
                    let pinned_uri = data.profile.pinned_post.as_ref().map(|r| r.uri.clone());
                    let pinned = pinned_uri
                        .as_ref()
                        .and_then(|uri| data.feed.iter().find(|it| &it.post.uri == uri).cloned());
                    rsx! {
                        if let Some(item) = pinned {
                            div { class: "profile__pinned",
                                div { class: "profile__pinned-chip", "📌 Pinned" }
                                PostCard { key: "pinned-{item.post.uri}", post: item.post.clone() }
                            }
                        }
                        for item in data.feed.iter() {
                            if Some(&item.post.uri) != pinned_uri.as_ref() {
                                PostCard { key: "{item.post.uri}", post: item.post.clone() }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// "Followed by alice, bob and 12 others you follow" — the mutuals
/// social-proof row that bsky.app shows under the bio. Loads
/// `app.bsky.graph.getKnownFollowers` lazily. Silent on failure
/// (just renders nothing) so a transient network blip doesn't
/// pollute the profile.
#[component]
fn KnownFollowersRow(actor: String) -> Element {
    let session = use_context::<Signal<Option<Session>>>();
    let key = actor.clone();
    let followers = use_resource(move || {
        let actor = key.clone();
        let session_sig = session;
        async move {
            if demo::is_active() {
                return Ok::<Vec<PostAuthor>, String>(demo::known_followers_for(&actor));
            }
            let Some(client) = fresh_client(session_sig).await else {
                return Err("not signed in".into());
            };
            client
                .get_known_followers(&actor, None, 12)
                .await
                .map(|r| r.followers)
                .map_err(|e| e.to_string())
        }
    });

    let snap = followers.read_unchecked();
    let Some(Ok(list)) = snap.as_ref() else {
        // Either still loading or errored — render nothing rather
        // than a placeholder; the row is purely additive.
        return rsx! { Fragment {} };
    };
    if list.is_empty() {
        return rsx! { Fragment {} };
    }
    // Show up to 3 avatars + names inline, then "+N others you follow"
    // for the remainder. Counts above 12 are capped by the API call's
    // limit anyway; we surface the visible-count as a rough lower bound.
    let inline_n = list.len().min(3);
    let inline: Vec<PostAuthor> = list.iter().take(inline_n).cloned().collect();
    let extra = list.len().saturating_sub(inline_n);

    rsx! {
        div { class: "profile__mutuals",
            div { class: "profile__mutuals-avatars",
                for (i, a) in inline.iter().enumerate() {
                    if let Some(url) = a.avatar.as_ref() {
                        img {
                            key: "{i}",
                            class: "profile__mutuals-avatar",
                            src: "{url}",
                            alt: "{a.handle}",
                            title: "{a.handle}",
                        }
                    }
                }
            }
            span { class: "profile__mutuals-text",
                "Followed by "
                for (i, a) in inline.iter().enumerate() {
                    span { key: "{i}", class: "profile__mutuals-name",
                        if let Some(name) = a.display_name.as_ref().filter(|s| !s.is_empty()) {
                            "{name}"
                        } else {
                            "@{a.handle}"
                        }
                    }
                    if i + 1 < inline.len() {
                        ", "
                    }
                }
                if extra > 0 {
                    " and {extra} other"
                    if extra != 1 { "s" }
                    " you follow"
                }
            }
        }
    }
}

/// Render large counts compactly: 1234 → "1.2K", 1_234_567 → "1.2M".
fn format_count(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        let v = n as f64 / 1_000.0;
        if v >= 100.0 {
            format!("{v:.0}K")
        } else {
            format!("{v:.1}K")
        }
    } else {
        let v = n as f64 / 1_000_000.0;
        if v >= 100.0 {
            format!("{v:.0}M")
        } else {
            format!("{v:.1}M")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_count_picks_compact_suffix() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(42), "42");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1.0K");
        assert_eq!(format_count(1_234), "1.2K");
        assert_eq!(format_count(99_999), "100.0K");
        assert_eq!(format_count(100_000), "100K");
        assert_eq!(format_count(1_234_567), "1.2M");
        assert_eq!(format_count(123_456_789), "123M");
    }
}
