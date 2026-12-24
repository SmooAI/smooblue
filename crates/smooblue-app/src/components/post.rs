//! Single post card.

use crate::auth_refresh::fresh_client;
use crate::components::embed::EmbedView;
use crate::icons;
use crate::state::{
    ComposeContext, Engagement, EngagementFocus, OptimisticMap, ProfileFocus, ReplyTarget,
    ThreadFocus,
};
use dioxus::prelude::*;
use smooblue_atproto::feed::PostView;
use smooblue_oauth::Session;

#[component]
pub fn PostCard(
    post: PostView,
    /// Display name of the actor who reposted this — drives the
    /// "Reposted by X" chip above the card. None on first-hand posts.
    #[props(default)]
    reposter: Option<String>,
    /// Handle of the post being replied to — drives the
    /// "Replying to @X" chip. None on top-level posts.
    #[props(default)]
    reply_parent_handle: Option<String>,
) -> Element {
    // NOTE: this component does NOT subscribe to the global Tick
    // signal — the relative timestamp ("11s" → "12s") is rendered
    // via icons::TimeAgo, which has its own tick subscription. With
    // a 500-post column, full-card re-renders every second pegged
    // a CPU core; lifting the subscription into the tiny text node
    // dropped steady-state CPU to ~0% (scale=large smoke-tested
    // 2026-05-24).
    let mut optimistic = use_context::<Signal<OptimisticMap>>();
    let mut compose_ctx = use_context::<Signal<ComposeContext>>();
    let mut thread_focus = use_context::<Signal<ThreadFocus>>();
    let mut profile_focus = use_context::<Signal<ProfileFocus>>();
    let mut engagement_focus = use_context::<Signal<EngagementFocus>>();
    let mut post_menu_focus = use_context::<Signal<crate::state::PostMenuFocus>>();
    let deleted_posts = use_context::<Signal<crate::state::DeletedPosts>>();
    let session = use_context::<Signal<Option<Session>>>();

    let post_uri = post.uri.clone();
    let post_cid = post.cid.clone();
    let server_like_uri = post.viewer.as_ref().and_then(|v| v.like.clone());
    let server_repost_uri = post.viewer.as_ref().and_then(|v| v.repost.clone());

    // Combine server state + optimistic intent. Optimistic always wins
    // for `liked`/`reposted` while it has an explicit Some(_) — that's the
    // whole point of the optimistic flip. The next poll cycle reconciles.
    // Memoized per URI so liking one post doesn't re-render every card.
    let uri_dep = post_uri.clone();
    let opt_state = use_memo(use_reactive!(|(uri_dep,)| optimistic
        .read()
        .get(&uri_dep)
        .cloned()
        .unwrap_or_default()))
    .read()
    .clone();
    let uri_dep = post_uri.clone();
    let is_deleted = use_memo(use_reactive!(|(uri_dep,)| deleted_posts
        .read()
        .0
        .contains(&uri_dep)));

    let is_liked = match opt_state.liked {
        Some(b) => b,
        None => server_like_uri.is_some(),
    };
    let is_bookmarked = match opt_state.bookmarked {
        Some(b) => b,
        None => post
            .viewer
            .as_ref()
            .and_then(|v| v.bookmarked)
            .unwrap_or(false),
    };
    let is_reposted = match opt_state.reposted {
        Some(b) => b,
        None => server_repost_uri.is_some(),
    };

    // Adjust displayed counts to reflect optimistic deltas.
    let server_was_liked = server_like_uri.is_some();
    let like_delta: i64 = match (server_was_liked, opt_state.liked) {
        (false, Some(true)) => 1,
        (true, Some(false)) => -1,
        _ => 0,
    };
    let display_likes = (post.like_count + like_delta).max(0);

    let server_was_reposted = server_repost_uri.is_some();
    let repost_delta: i64 = match (server_was_reposted, opt_state.reposted) {
        (false, Some(true)) => 1,
        (true, Some(false)) => -1,
        _ => 0,
    };
    let display_reposts = (post.repost_count + repost_delta).max(0);

    // Content-label warning. When the post carries any "show me first"
    // moderation label (porn / nudity / graphic-media / etc.), we
    // render an interstitial in place of the body until the user
    // taps "Show anyway". Per-card state so revealing one post
    // doesn't reveal others with the same labels.
    let needs_warning = post.needs_content_warning();
    let warning_summary = if needs_warning {
        post.warning_label_summary()
    } else {
        String::new()
    };
    let mut content_revealed = use_signal(|| false);
    let show_warning = needs_warning && !*content_revealed.read();

    // Is this the signed-in user's own post? Gates the Delete action
    // in the overflow menu (rendered at the deck level — see PostMenu).
    let is_mine = session
        .read()
        .as_ref()
        .map(|s| s.did == post.author.did)
        .unwrap_or(false);

    let name = post.display_name().to_string();
    let handle = post.author.handle.clone();
    let time_initial = post.relative_time();
    let time_source = post
        .indexed_at
        .clone()
        .or_else(|| post.record.created_at.clone());
    let text = post.record.text.clone();
    let avatar = post.author.avatar.clone();
    let embed = post.embed.clone();
    let replies = post.reply_count;
    let quote_count = post.quote_count;
    let actor_did = post.author.did.clone();

    // Click handlers for the tap-the-count modals. Each one stashes
    // the post URI in the EngagementFocus signal — the EngagementSheet
    // (mounted at the deck level) picks it up and runs the right
    // lexicon call. Stop propagation so the click doesn't ALSO open
    // the thread via the wider post-body click target.
    let uri_for_likes = post_uri.clone();
    let open_likes = move |evt: MouseEvent| {
        evt.stop_propagation();
        engagement_focus.set(EngagementFocus(Some(Engagement::Likes(
            uri_for_likes.clone(),
        ))));
    };
    let uri_for_reposters = post_uri.clone();
    let open_reposters = move |evt: MouseEvent| {
        evt.stop_propagation();
        engagement_focus.set(EngagementFocus(Some(Engagement::Reposters(
            uri_for_reposters.clone(),
        ))));
    };
    let uri_for_quotes = post_uri.clone();
    let open_quotes = move |evt: MouseEvent| {
        evt.stop_propagation();
        engagement_focus.set(EngagementFocus(Some(Engagement::Quotes(
            uri_for_quotes.clone(),
        ))));
    };
    // Quote-this-post: opens the compose sheet with the quoted post
    // pinned above the textarea + an app.bsky.embed.record attached
    // on submit. Mutually exclusive with reply mode (compose clears
    // reply_to when quote_to is set + vice versa).
    let post_uri_quote = post_uri.clone();
    let post_cid_quote = post_cid.clone();
    let handle_quote = handle.clone();
    let text_quote = text.clone();
    let open_quote_compose = move |evt: MouseEvent| {
        evt.stop_propagation();
        compose_ctx.write().open_quote(crate::state::QuoteTarget {
            uri: post_uri_quote.clone(),
            cid: post_cid_quote.clone(),
            handle: handle_quote.clone(),
            text: text_quote.clone(),
        });
    };

    // Click an avatar → open the profile sheet (modal with banner +
    // bio + follow + recent posts). The sheet itself has an
    // "Add as column" button if the user wants a permanent column.
    let open_profile = move |evt: MouseEvent| {
        // Some parents (thread replies, search rows) are clickable too.
        evt.stop_propagation();
        profile_focus.set(ProfileFocus(Some(actor_did.clone())));
    };

    // Click anywhere on the body (text / timestamp / empty space, but
    // not on the action buttons — they stop_propagation) opens this
    // post in the thread sheet.
    let post_uri_thread = post_uri.clone();
    let open_thread = move |_evt: MouseEvent| {
        thread_focus.set(ThreadFocus(Some(post_uri_thread.clone())));
    };

    // ── Like ────────────────────────────────────────────────────────
    let post_uri_l = post_uri.clone();
    let post_cid_l = post_cid.clone();
    let server_like_uri_l = server_like_uri.clone();
    let opt_state_l = opt_state.clone();
    let mut toggle_like = move |_evt: MouseEvent| {
        // Just need to know we *have* a session here — fresh_client
        // inside the spawn will re-read + refresh if needed.
        if session.read().is_none() {
            return;
        };
        let want_liked = !is_liked;
        let known_like_uri = opt_state_l
            .like_uri
            .clone()
            .or_else(|| server_like_uri_l.clone());
        {
            let mut map = optimistic.write();
            let entry = map.entry(post_uri_l.clone()).or_default();
            entry.liked = Some(want_liked);
            entry.like_uri = known_like_uri.clone();
        }
        let post_uri_owned = post_uri_l.clone();
        let post_cid_owned = post_cid_l.clone();
        // Outlives the card: closing the sheet right after the click
        // must not cancel the write.
        spawn_forever(async move {
            let Some(client) = fresh_client(session).await else {
                if let Some(entry) = optimistic.write().get_mut(&post_uri_owned) {
                    entry.liked = None;
                }
                return;
            };
            if want_liked {
                match client.create_like(&post_uri_owned, &post_cid_owned).await {
                    Ok(rec) => {
                        let mut map = optimistic.write();
                        let entry = map.entry(post_uri_owned.clone()).or_default();
                        entry.liked = Some(true);
                        entry.like_uri = Some(rec.uri);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "smooblue: create_like failed");
                        let mut map = optimistic.write();
                        if let Some(entry) = map.get_mut(&post_uri_owned) {
                            entry.liked = None;
                        }
                    }
                }
            } else if let Some(uri) = known_like_uri {
                match client.delete_record(&uri).await {
                    Ok(_) => {
                        let mut map = optimistic.write();
                        let entry = map.entry(post_uri_owned.clone()).or_default();
                        entry.liked = Some(false);
                        entry.like_uri = None;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "smooblue: delete_record (unlike) failed");
                        let mut map = optimistic.write();
                        if let Some(entry) = map.get_mut(&post_uri_owned) {
                            entry.liked = None;
                        }
                    }
                }
            }
        });
    };

    // ── Save (Bluesky bookmark) ────────────────────────────────────
    // Same optimistic shape as like: flip now, reconcile on the next
    // poll, roll back if the server says no. Saves are private and
    // sync with bsky.app / the mobile apps' "Saved" list.
    let post_uri_b = post_uri.clone();
    let post_cid_b = post_cid.clone();
    let mut toggle_bookmark = move |_evt: MouseEvent| {
        if session.read().is_none() {
            return;
        }
        let want = !is_bookmarked;
        optimistic
            .write()
            .entry(post_uri_b.clone())
            .or_default()
            .bookmarked = Some(want);
        let uri = post_uri_b.clone();
        let cid = post_cid_b.clone();
        // Outlives the card: closing the sheet right after the click
        // must not cancel the write.
        spawn_forever(async move {
            if crate::demo::is_active() {
                return;
            }
            let Some(client) = fresh_client(session).await else {
                if let Some(entry) = optimistic.write().get_mut(&uri) {
                    entry.bookmarked = None;
                }
                return;
            };
            let result = if want {
                client.create_bookmark(&uri, &cid).await
            } else {
                client.delete_bookmark(&uri).await
            };
            if let Err(e) = result {
                tracing::warn!(error = %e, want, "smooblue: bookmark toggle failed");
                if let Some(entry) = optimistic.write().get_mut(&uri) {
                    entry.bookmarked = None;
                }
            }
        });
    };

    // ── Repost ─────────────────────────────────────────────────────
    let post_uri_r = post_uri.clone();
    let post_cid_r = post_cid.clone();
    let server_repost_uri_r = server_repost_uri.clone();
    let opt_state_r = opt_state.clone();
    let mut toggle_repost = move |_evt: MouseEvent| {
        if session.read().is_none() {
            return;
        };
        let want_reposted = !is_reposted;
        let known_repost_uri = opt_state_r
            .repost_uri
            .clone()
            .or_else(|| server_repost_uri_r.clone());
        {
            let mut map = optimistic.write();
            let entry = map.entry(post_uri_r.clone()).or_default();
            entry.reposted = Some(want_reposted);
            entry.repost_uri = known_repost_uri.clone();
        }
        let post_uri_owned = post_uri_r.clone();
        let post_cid_owned = post_cid_r.clone();
        // Outlives the card: closing the sheet right after the click
        // must not cancel the write.
        spawn_forever(async move {
            let Some(client) = fresh_client(session).await else {
                if let Some(entry) = optimistic.write().get_mut(&post_uri_owned) {
                    entry.reposted = None;
                }
                return;
            };
            if want_reposted {
                match client.create_repost(&post_uri_owned, &post_cid_owned).await {
                    Ok(rec) => {
                        let mut map = optimistic.write();
                        let entry = map.entry(post_uri_owned.clone()).or_default();
                        entry.reposted = Some(true);
                        entry.repost_uri = Some(rec.uri);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "smooblue: create_repost failed");
                        let mut map = optimistic.write();
                        if let Some(entry) = map.get_mut(&post_uri_owned) {
                            entry.reposted = None;
                        }
                    }
                }
            } else if let Some(uri) = known_repost_uri {
                match client.delete_record(&uri).await {
                    Ok(_) => {
                        let mut map = optimistic.write();
                        let entry = map.entry(post_uri_owned.clone()).or_default();
                        entry.reposted = Some(false);
                        entry.repost_uri = None;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "smooblue: delete_record (unrepost) failed");
                        let mut map = optimistic.write();
                        if let Some(entry) = map.get_mut(&post_uri_owned) {
                            entry.reposted = None;
                        }
                    }
                }
            }
        });
    };

    // ── Reply ──────────────────────────────────────────────────────
    // Opens the compose sheet with the parent post in context. The
    // ComposeSheet itself is mounted at the deck level, so reply just
    // needs to set the compose context + flip the open signal there.
    let post_uri_reply = post_uri.clone();
    let post_cid_reply = post_cid.clone();
    let handle_reply = handle.clone();
    let text_reply = text.clone();
    // Thread root for the new reply: if this post is itself a reply,
    // inherit its `reply.root`; otherwise this post IS the root. Using
    // the immediate parent as root would orphan the reply (bsky threads
    // by root — a mid-thread post is not a valid root). See th-f603e2.
    let (reply_root_uri, reply_root_cid) = post
        .record
        .reply_root_ref()
        .unwrap_or_else(|| (post_uri.clone(), post_cid.clone()));
    let mut open_reply = move |_evt: MouseEvent| {
        compose_ctx.write().open_reply(ReplyTarget {
            uri: post_uri_reply.clone(),
            cid: post_cid_reply.clone(),
            root_uri: reply_root_uri.clone(),
            root_cid: reply_root_cid.clone(),
            handle: handle_reply.clone(),
            text: text_reply.clone(),
        });
    };

    let like_class = if is_liked {
        "post__action post__action--clickable post__action--liked"
    } else {
        "post__action post__action--clickable"
    };
    let bookmark_class = if is_bookmarked {
        "post__action post__action--clickable post__action--saved"
    } else {
        "post__action post__action--clickable"
    };
    let repost_class = if is_reposted {
        "post__action post__action--clickable post__action--reposted"
    } else {
        "post__action post__action--clickable"
    };

    // Optimistically removed after a successful delete — render nothing.
    // (All hooks above have already run, so this early return is safe.)
    if *is_deleted.read() {
        return rsx! { Fragment {} };
    }

    // Open the deck-level overflow menu, anchored at the click point and
    // carrying this post's identity. Rendered up at the deck so it
    // escapes the column overflow + the card's `contain: paint` clip.
    let open_post_menu = {
        let uri = post_uri.clone();
        let cid = post_cid.clone();
        let did = post.author.did.clone();
        let author_handle = post.author.handle.clone();
        move |e: MouseEvent| {
            e.stop_propagation();
            let c = e.client_coordinates();
            post_menu_focus.set(crate::state::PostMenuFocus(Some(
                crate::state::PostMenuState {
                    uri: uri.clone(),
                    cid: cid.clone(),
                    author_did: did.clone(),
                    author_handle: author_handle.clone(),
                    is_mine,
                    x: c.x,
                    y: c.y,
                },
            )));
        }
    };

    rsx! {
        article { class: "post",
            // Context chips above the card — repost attribution and
            // reply-to context. Both wrap the whole card so the user
            // sees them before scanning the body, matching bsky.app.
            if reposter.is_some() || reply_parent_handle.is_some() {
                div { class: "post__context",
                    if let Some(name) = reposter.as_ref() {
                        span { class: "post__context-chip",
                            icons::Repeat2 { size: icons::Size::Sm }
                            " Reposted by {name}"
                        }
                    }
                    if let Some(handle) = reply_parent_handle.as_ref() {
                        span { class: "post__context-chip post__context-chip--reply",
                            icons::MessageCircle { size: icons::Size::Sm }
                            " Replying to @{handle}"
                        }
                    }
                }
            }
            div { class: "post__avatar post__avatar--clickable",
                onclick: open_profile,
                title: "Open profile column",
                if let Some(url) = avatar {
                    // Eager: avatars are tiny and ALWAYS rendered for
                    // every row. Lazy here means a 100-300ms blank
                    // circle on every newly-visible card during fast
                    // column scroll. The bytes are already in the
                    // WebKit image cache after first paint, so eager
                    // pays nothing on the re-scroll path.
                    img { loading: "eager", decoding: "async", src: "{smooblue_atproto::avatar_thumb(&url)}", alt: "{handle}" }
                }
            }
            div { class: "post__body",
                div { class: "post__body--clickable",
                    onclick: open_thread,
                    title: "Open thread",
                    div { class: "post__head",
                        // Name + handle stacked vertically so long
                        // display names ("Doctor Charlton Cussans PhD")
                        // don't push the handle off-screen or wrap into
                        // a 4-line word salad. Both lines truncate with
                        // ellipsis if they exceed the column width.
                        div { class: "post__identity",
                            span { class: "post__name", "{name}" }
                            span { class: "post__handle", "@{handle}" }
                        }
                        // Timestamp is a permalink to bsky.app — opens
                        // in the system default browser.
                        button {
                            class: "post__time post__time--link",
                            title: "Open on bsky.app",
                            onclick: {
                                let uri = post_uri.clone();
                                let handle = post.author.handle.clone();
                                move |e: MouseEvent| {
                                    e.stop_propagation();
                                    if let Some(rkey) = uri.rsplit('/').next() {
                                        let url = format!("https://bsky.app/profile/{handle}/post/{rkey}");
                                        let _ = crate::safe_open::open_in_browser(&url);
                                    }
                                }
                            },
                            icons::TimeAgo { text_at_render: time_initial.clone(), source_ts: time_source.clone() }
                        }
                    }
                    if show_warning {
                        // Interstitial replaces the body until user
                        // taps to reveal. Per-card state so revealing
                        // one labeled post doesn't reveal others.
                        div { class: "post__warning",
                            onclick: move |evt: MouseEvent| {
                                evt.stop_propagation();
                                content_revealed.set(true);
                            },
                            span { class: "post__warning-label", "{warning_summary}" }
                            span { class: "post__warning-action", "Tap to show" }
                        }
                    } else if !text.is_empty() {
                        p { class: "post__text",
                            crate::components::rich_text::RichText {
                                record: post.record.clone(),
                            }
                        }
                    }
                }
                if !show_warning {
                    if let Some(e) = embed {
                        div { class: "post__embed",
                            EmbedView { embed: e }
                        }
                    }
                }
                div { class: "post__actions",
                    // Each icon + count is wrapped in a .post__action-pair
                    // span (tight internal gap). The outer .post__actions
                    // sets the larger inter-pair gap so the row reads as
                    // distinct groups instead of a uniform spread.
                    span { class: "post__action-pair",
                        button { class: "post__action post__action--clickable",
                            onclick: move |evt: MouseEvent| { evt.stop_propagation(); open_reply(evt); },
                            title: "Reply",
                            icons::MessageCircle { size: icons::Size::Sm }
                        }
                        if replies > 0 {
                            span { class: "post__action-count", "{replies}" }
                        } else {
                            span { class: "post__action-count post__action-count--zero", "0" }
                        }
                    }
                    // Repost: icon toggles, count opens the reposters sheet.
                    span { class: "post__action-pair",
                        button { class: "{repost_class}",
                            onclick: move |evt: MouseEvent| { evt.stop_propagation(); toggle_repost(evt); },
                            title: if is_reposted { "Undo repost" } else { "Repost" },
                            icons::Repeat2 { size: icons::Size::Sm }
                        }
                        if display_reposts > 0 {
                            button { class: "post__action-count",
                                onclick: open_reposters,
                                title: "See who reposted",
                                "{display_reposts}"
                            }
                        } else {
                            span { class: "post__action-count post__action-count--zero", "0" }
                        }
                    }
                    // Quote — pair the "quote this post" icon with the
                    // quote count (when any). Distinct MessageQuote vs
                    // Quote icons so the two affordances don't read as
                    // one button.
                    span { class: "post__action-pair",
                        button { class: "post__action post__action--clickable",
                            onclick: open_quote_compose,
                            title: "Quote this post",
                            icons::MessageQuote { size: icons::Size::Sm }
                        }
                        if quote_count > 0 {
                            button { class: "post__action-count",
                                onclick: open_quotes,
                                title: "See who quoted",
                                "{quote_count}"
                            }
                        } else {
                            span { class: "post__action-count post__action-count--zero", "0" }
                        }
                    }
                    // Like: icon toggles, count opens the likers sheet.
                    span { class: "post__action-pair",
                        button { class: "{like_class}",
                            onclick: move |evt: MouseEvent| { evt.stop_propagation(); toggle_like(evt); },
                            title: if is_liked { "Unlike" } else { "Like" },
                            icons::Heart { size: icons::Size::Sm }
                        }
                        if display_likes > 0 {
                            button { class: "post__action-count",
                                onclick: open_likes,
                                title: "See who liked",
                                "{display_likes}"
                            }
                        } else {
                            span { class: "post__action-count post__action-count--zero", "0" }
                        }
                    }
                    // Save: private Bluesky bookmark (the "Saved" column).
                    button { class: "{bookmark_class}",
                        onclick: move |evt: MouseEvent| { evt.stop_propagation(); toggle_bookmark(evt); },
                        title: if is_bookmarked { "Remove from Saved" } else { "Save" },
                        icons::Bookmark { size: icons::Size::Sm }
                    }
                    // Overflow ("…") button — opens the deck-level
                    // PostMenu anchored at the click. Rendered up there
                    // (not inline) so the menu isn't clipped by the
                    // card's `contain: paint` or the column's overflow.
                    button {
                        class: "post__action post__action--right",
                        title: "More",
                        onclick: open_post_menu,
                        icons::MoreHorizontal { size: icons::Size::Sm }
                    }
                }
            }
        }
    }
}

/// Deck-level overflow menu for a post. Driven by [`PostMenuFocus`];
/// rendered once near the app root (see deck) so it floats above every
/// column with `position: fixed` and can't be clipped. Anchors its
/// bottom-right corner at the click point so it opens up-and-left from
/// the "…" button.
#[component]
pub fn PostMenu() -> Element {
    let mut focus = use_context::<Signal<crate::state::PostMenuFocus>>();
    let mut deleted_posts = use_context::<Signal<crate::state::DeletedPosts>>();
    let mut report_focus = use_context::<Signal<crate::state::ReportFocus>>();
    let session = use_context::<Signal<Option<Session>>>();

    let Some(state) = focus.read().0.clone() else {
        return rsx! { Fragment {} };
    };

    let close = move || focus.set(crate::state::PostMenuFocus(None));

    // Anchor: pin the menu's bottom-right at the click, opening up-left
    // (the "…" sits at the bottom-right of the action bar). Clamp into
    // the viewport with min().
    let right = format!("max(8px, calc(100vw - {}px))", state.x);
    let bottom = format!("max(8px, calc(100vh - {}px))", state.y);
    let anchor = format!("right: {right}; bottom: {bottom};");

    let bsky_url = state.uri.rsplit('/').next().map(|rkey| {
        format!(
            "https://bsky.app/profile/{}/post/{rkey}",
            state.author_handle
        )
    });

    let copy_link = {
        let url = bsky_url.clone();
        let mut close = close;
        move |e: MouseEvent| {
            e.stop_propagation();
            if let Some(url) = url.clone() {
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(url);
                }
            }
            close();
        }
    };
    let open_in_browser = {
        let url = bsky_url.clone();
        let mut close = close;
        move |e: MouseEvent| {
            e.stop_propagation();
            if let Some(url) = url.clone() {
                let _ = crate::safe_open::open_in_browser(&url);
            }
            close();
        }
    };
    let delete_post = {
        let uri = state.uri.clone();
        let mut close = close;
        move |e: MouseEvent| {
            e.stop_propagation();
            let uri = uri.clone();
            close();
            spawn(async move {
                if crate::demo::is_active() {
                    deleted_posts.write().0.insert(uri);
                    return;
                }
                if let Some(client) = fresh_client(session).await {
                    if client.delete_record(&uri).await.is_ok() {
                        deleted_posts.write().0.insert(uri);
                    }
                }
            });
        }
    };
    let mute_author = {
        let did = state.author_did.clone();
        let mut close = close;
        move |e: MouseEvent| {
            e.stop_propagation();
            let did = did.clone();
            close();
            spawn(async move {
                if let Some(client) = fresh_client(session).await {
                    let _ = client.mute_actor(&did).await;
                }
            });
        }
    };
    let block_author = {
        let did = state.author_did.clone();
        let mut close = close;
        move |e: MouseEvent| {
            e.stop_propagation();
            let did = did.clone();
            close();
            spawn(async move {
                if let Some(client) = fresh_client(session).await {
                    let _ = client.create_block(&did).await;
                }
            });
        }
    };
    let report_post = {
        let uri = state.uri.clone();
        let cid = state.cid.clone();
        let mut close = close;
        move |e: MouseEvent| {
            e.stop_propagation();
            report_focus.set(crate::state::ReportFocus(Some(
                crate::components::report_sheet::ReportTarget::Post {
                    uri: uri.clone(),
                    cid: cid.clone(),
                },
            )));
            close();
        }
    };

    rsx! {
        // Full-viewport backdrop — any outside click closes the menu.
        div {
            class: "post__menu-backdrop",
            onclick: move |e: MouseEvent| {
                e.stop_propagation();
                let mut close = close;
                close();
            },
        }
        div {
            class: "post__menu",
            style: "{anchor}",
            onclick: move |e: MouseEvent| e.stop_propagation(),
            button { class: "post__menu-item", onclick: copy_link,
                icons::Link { size: icons::Size::Sm }
                "Copy link"
            }
            button { class: "post__menu-item", onclick: open_in_browser,
                icons::ExternalLink { size: icons::Size::Sm }
                "Open in browser"
            }
            if state.is_mine {
                button { class: "post__menu-item post__menu-item--danger",
                    onclick: delete_post,
                    icons::Trash2 { size: icons::Size::Sm }
                    "Delete post"
                }
            } else {
                button { class: "post__menu-item", onclick: mute_author,
                    icons::VolumeOff { size: icons::Size::Sm }
                    "Mute @{state.author_handle}"
                }
                button { class: "post__menu-item", onclick: block_author,
                    icons::Ban { size: icons::Size::Sm }
                    "Block @{state.author_handle}"
                }
                button { class: "post__menu-item post__menu-item--danger",
                    onclick: report_post,
                    icons::Flag { size: icons::Size::Sm }
                    "Report post"
                }
            }
        }
    }
}
