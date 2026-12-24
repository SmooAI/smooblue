//! Deck shell — rail + horizontally-scrolling columns + floating "+"
//! (compose) + the global compose sheet + the search-column add sheet.

use crate::components::{
    column::Column,
    compose::ComposeSheet,
    engagement::EngagementSheet,
    history_sheet::{DraftResumeChip, HistorySheet, ReopenToast},
    lightbox::LightboxSheet,
    messages_sheet::MessagesSheet,
    post::PostMenu,
    profile::ProfileSheet,
    profile_edit_sheet::ProfileEditSheet,
    report_sheet::ReportSheet,
    saved_feeds_sheet::SavedFeedsSheet,
    search_sheet::SearchSheet,
    settings_sheet::SettingsSheet,
    sidebar::Sidebar,
    thread::ThreadSheet,
    threads_web::ThreadsColumn,
};
use crate::icons;
use crate::keyboard::{self, KeyContext};
use crate::state::{
    ColumnKind, ColumnSpec, ComposeContext, EngagementFocus, FocusedItem, KeyboardHelp,
    LightboxFocus, PendingChord, ProfileFocus, ThemeMode, ThreadFocus, Tick, UpdateBanner,
};
use dioxus::prelude::*;
use smooblue_oauth::Session;
use std::time::Duration;

/// Picks the renderer. A list key only works on the item itself, so the
/// choice lives inside one keyed component.
#[component]
fn DeckColumn(spec: ColumnSpec) -> Element {
    match spec.kind {
        ColumnKind::Threads => rsx! { ThreadsColumn { spec } },
        _ => rsx! { Column { spec } },
    }
}

#[component]
pub fn DeckShell() -> Element {
    let cols = use_context::<Signal<Vec<ColumnSpec>>>();
    let columns = cols.read().clone();
    let mut compose_ctx = use_context::<Signal<ComposeContext>>();
    let search_open = use_signal(|| false);
    let saved_feeds_open = use_signal(|| false);
    let settings_open = use_signal(|| false);
    let history_open = use_signal(|| false);

    // Bundle every signal the vim keyboard handler needs so we
    // don't have to thread a dozen args through the onkeydown
    // closure each render.
    let mut key_ctx = KeyContext {
        focus: use_context::<Signal<FocusedItem>>(),
        help: use_context::<Signal<KeyboardHelp>>(),
        chord: use_context::<Signal<PendingChord>>(),
        cols,
        compose: compose_ctx,
        thread: use_context::<Signal<ThreadFocus>>(),
        profile: use_context::<Signal<ProfileFocus>>(),
        engagement: use_context::<Signal<EngagementFocus>>(),
        session: use_context::<Signal<Option<Session>>>(),
        search_open,
        saved_feeds_open,
        settings_open,
        lightbox: use_context::<Signal<LightboxFocus>>(),
        analytics_expanded: use_context::<Signal<crate::state::AnalyticsExpanded>>(),
        nav: use_context::<Signal<crate::history::NavHistory>>(),
        history_open,
        messages: use_context::<Signal<crate::state::MessagesFocus>>(),
        report: use_context::<Signal<crate::state::ReportFocus>>(),
        profile_edit: use_context::<Signal<crate::state::ProfileEditOpen>>(),
    };

    // One observer for both sheets' focus → the back / forward
    // timeline, stacking order and "last closed" (crate::history).
    crate::history::use_nav_observer();

    // Drafts index for the active account (resume chip + the
    // composer's Drafts list). Reloads when the account changes; the
    // first load also imports a pre-multi-draft `draft.txt`.
    let session_for_drafts = key_ctx.session;
    let drafts_index = use_context::<Signal<crate::state::DraftsIndex>>();
    use_effect(move || {
        let did = session_for_drafts.read().as_ref().map(|s| s.did.clone());
        spawn(async move {
            if !crate::demo::is_active() {
                let res = tokio::task::spawn_blocking(crate::drafts::import_legacy_draft).await;
                if let Ok(Err(e)) = res {
                    tracing::warn!(error = %e, "drafts: legacy import failed");
                }
            }
            crate::state::refresh_drafts_index(drafts_index, did);
        });
    });

    // Likes, reposts and deletes are remembered per post, but they belong
    // to the account that made them: forget them when it changes.
    let account = use_memo(move || {
        session_for_drafts
            .read()
            .as_ref()
            .map(|s| s.did.clone())
            .unwrap_or_default()
    });
    let mut optimistic = use_context::<Signal<crate::state::OptimisticMap>>();
    let mut deleted = use_context::<Signal<crate::state::DeletedPosts>>();
    use_effect(move || {
        let _ = account.read();
        optimistic.write().clear();
        deleted.write().0.clear();
    });

    // Chord-timeout: clear PendingChord after 1.5s so a stray `g`
    // doesn't sit there waiting forever for the second key. Bsky's
    // own web client uses the same idle.
    let chord_sig = key_ctx.chord;
    use_future(move || {
        let mut chord = chord_sig;
        async move {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                // If the chord has been hanging > 1.5s, drop it.
                // (We don't track press time precisely — the polling
                // cadence is the chord-timeout granularity.)
                if chord.read().prefix.is_some() {
                    // Sleep one more interval then clear if still set.
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    if chord.peek().prefix.is_some() {
                        chord.set(PendingChord { prefix: None });
                    }
                }
            }
        }
    });

    // Self-update check — single GitHub releases API call on boot.
    // Stays silent on failure. Skipped in demo mode (would always
    // claim an update against the synthetic version).
    let mut update_banner = use_context::<Signal<UpdateBanner>>();
    use_future(move || async move {
        // Sparkle owns updates when it's running (its own dialog, its
        // own schedule); the toast is the fallback for everything else.
        if crate::demo::is_active() || crate::sparkle::is_active() {
            return;
        }
        // Single-shot: delay 5s so the boot animation finishes
        // before we maybe show a toast.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let http = reqwest::Client::new();
        if let Some(update) = crate::updates::check_for_updates(&http).await {
            update_banner.set(UpdateBanner(Some(update)));
        }
    });

    // 1-second tick that drives time-relative re-renders (post timestamps
    // ticking "11s" → "12s" etc.). Reading the Tick context in
    // PostCard/NotificationCard subscribes them; the signal bump here
    // triggers their re-render.
    let tick = use_context::<Signal<Tick>>();
    use_future(move || {
        let mut tick = tick;
        async move {
            let mut counter: u64 = 0;
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                counter = counter.wrapping_add(1);
                tick.set(Tick(counter));
            }
        }
    });

    let open_compose = move |_| compose_ctx.write().open_new();

    // "Update available" toast. Bottom-left, dismissible, links to
    // the GitHub release page. Auto-installer is a future pearl —
    // for now the user reads the changelog and downloads the new
    // .app on their schedule.
    #[component]
    fn UpdateToast() -> Element {
        let mut banner = use_context::<Signal<UpdateBanner>>();
        let snap = banner.read().0.clone();
        let Some(update) = snap else {
            return rsx! { Fragment {} };
        };
        let url = update.url.clone();
        let open_url = move |_| {
            // GitHub release URL — scheme-allowlisted defensively
            // even though the source is github.com/SmooAI/smooblue.
            let _ = crate::safe_open::open_in_browser(&url);
        };
        let dismiss = move |_| banner.set(UpdateBanner(None));
        rsx! {
            div { class: "update-toast",
                div { class: "update-toast__body",
                    span { class: "update-toast__label", "Update available" }
                    button { class: "update-toast__tag", onclick: open_url,
                        "{update.tag} ↗"
                    }
                }
                button { class: "update-toast__dismiss",
                    onclick: dismiss,
                    icons::X { size: icons::Size::Sm }
                }
            }
        }
    }

    // Keyboard help overlay — shown with `?` or `<space>?`. Stays
    // out of the main deck render to keep the keymap close to its
    // documentation, which is also where users will look first.
    #[component]
    fn KeyboardHelpSheet() -> Element {
        let mut help = use_context::<Signal<KeyboardHelp>>();
        if !help.read().0 {
            return rsx! { Fragment {} };
        }
        let close = move |_| help.set(KeyboardHelp(false));
        rsx! {
            div { class: "modal__backdrop", onclick: close,
                div { class: "modal__sheet kbd-help__sheet",
                    onclick: move |e| e.stop_propagation(),
                    div { class: "kbd-help__head",
                        span { class: "kbd-help__title", "Keyboard shortcuts" }
                        button { class: "kbd-help__close",
                            onclick: close,
                            icons::X { size: icons::Size::Sm }
                        }
                    }
                    div { class: "kbd-help__body",
                        // Section: Navigation
                        h3 { class: "kbd-help__section", "Navigation" }
                        KbdRow { keys: "j / k", action: "Next / previous post" }
                        KbdRow { keys: "h / l", action: "Previous / next column" }
                        KbdRow { keys: "g g", action: "Top of column" }
                        KbdRow { keys: "G", action: "Bottom of column" }
                        KbdRow { keys: "Space + 1–9", action: "Focus column N" }
                        KbdRow { keys: "⌘[  ·  ⌘]", action: "Back / forward in a thread or profile" }
                        KbdRow { keys: "⌘⇧T", action: "Reopen the thread or profile you just closed" }
                        KbdRow { keys: "⌘Y", action: "History — recently viewed threads & profiles" }

                        // Section: Add / open columns
                        h3 { class: "kbd-help__section", "Go to column" }
                        KbdRow { keys: "g h", action: "Home" }
                        KbdRow { keys: "g n", action: "Notifications" }
                        KbdRow { keys: "g d", action: "Discover" }
                        KbdRow { keys: "g s", action: "Suggested follows" }
                        KbdRow { keys: "g b", action: "Saved posts" }
                        KbdRow { keys: "g t", action: "Threads" }
                        KbdRow { keys: "g p", action: "Your profile" }

                        // Section: Compose
                        h3 { class: "kbd-help__section", "Compose" }
                        KbdRow { keys: "n  ·  Space + n", action: "New post" }
                        KbdRow { keys: "⌘↵", action: "Post (the whole thread, inside compose)" }
                        KbdRow { keys: "Esc", action: "Close any sheet — drafts are kept" }

                        // Section: Quick actions
                        h3 { class: "kbd-help__section", "Quick actions" }
                        KbdRow { keys: "⌘K  ·  Space + /", action: "Search" }
                        KbdRow { keys: "Space + s", action: "Settings" }
                        KbdRow { keys: "Space + f", action: "Saved feeds & lists" }
                        KbdRow { keys: "?", action: "Toggle this help" }
                    }
                }
            }
        }
    }

    #[component]
    fn KbdRow(keys: String, action: String) -> Element {
        rsx! {
            div { class: "kbd-help__row",
                span { class: "kbd-help__keys", "{keys}" }
                span { class: "kbd-help__action", "{action}" }
            }
        }
    }

    let theme = use_context::<Signal<ThemeMode>>();
    let theme_attr = theme.read().as_attr();

    // Browser-style zoom: ⌘= / ⌘+ zoom in, ⌘- zoom out, ⌘0 reset.
    // Caught BEFORE the keyboard chord dispatcher so the user's
    // muscle memory wins over any future j/k chord that happens to
    // collide. Pearl th-459511. Same step size as Chrome (10%).
    let mut ui_prefs = use_context::<Signal<crate::persistence::UiPrefs>>();
    const ZOOM_STEP: f32 = 0.1;
    const ZOOM_MIN: f32 = 0.5;
    const ZOOM_MAX: f32 = 3.0;
    let apply_zoom = move |new_scale: f32| {
        let clamped = new_scale.clamp(ZOOM_MIN, ZOOM_MAX);
        ui_prefs.with_mut(|p| p.font_scale = clamped);
    };
    let mut apply_zoom_for_key = apply_zoom;

    let onkeydown = move |evt: KeyboardEvent| {
        let modifiers = evt.modifiers();
        let key = evt.key();
        let cmd = modifiers.meta() || modifiers.ctrl();
        // Zoom shortcuts. Match the actual characters the OS produces
        // for shifted-equals on US/international keyboards: both
        // Character("+") (no-shift on some layouts) and Character("=")
        // (with-shift treated as +) count. ⌘0 (zero) resets.
        if cmd {
            if let Key::Character(s) = &key {
                match s.as_str() {
                    "+" | "=" => {
                        let cur = ui_prefs.peek().font_scale;
                        apply_zoom_for_key(cur + ZOOM_STEP);
                        evt.prevent_default();
                        return;
                    }
                    "-" | "_" => {
                        let cur = ui_prefs.peek().font_scale;
                        apply_zoom_for_key(cur - ZOOM_STEP);
                        evt.prevent_default();
                        return;
                    }
                    "0" => {
                        // ⌘0 = "reset to defaults" for the whole a11y
                        // surface, not just font_scale. The Settings
                        // "Reset to defaults" button does the same
                        // — keep these two paths writing the SAME
                        // value (UiPrefs::default()) so the keyboard
                        // shortcut can't drift from the visible UI.
                        ui_prefs.set(crate::persistence::UiPrefs::default());
                        evt.prevent_default();
                        return;
                    }
                    _ => {}
                }
            }
        }
        if keyboard::dispatch(&mut key_ctx, &key, modifiers) {
            evt.prevent_default();
        }
    };

    // Note: Cmd+wheel zoom was removed in v1.15.x — too easy to
    // trigger by accident while scrolling a column with the Cmd key
    // tap-held (focus pivot, etc), which yanked the entire UI
    // mid-scroll. ⌘+ / ⌘- / ⌘0 keyboard shortcuts + the Settings
    // sliders cover the same surface area without that footgun.

    // Window-level image drop: anywhere on the deck shell, drop an
    // image file and compose opens with it attached. Same channel as
    // the screenshot-floater overlay (file_promise::emit_drop), so
    // both drop paths land in the App-level listener that pushes to
    // pending_drops + flips compose open. Compose's own ondrop
    // handler calls stop_propagation, so drops landing INSIDE the
    // compose sheet aren't double-processed by this root handler.
    //
    // dragover MUST prevent_default to tell Wry "yes, we accept
    // drops here" — otherwise the browser refuses to fire ondrop.
    let on_window_dragover = move |e: DragEvent| {
        e.prevent_default();
    };
    let on_window_drop = move |e: DragEvent| {
        use dioxus::html::HasFileData;
        e.prevent_default();
        let Some(file_engine) = e.files() else {
            return;
        };
        for name in file_engine.files() {
            let path = std::path::PathBuf::from(&name);
            if !path.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(
                ext.as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "gif" | "heic"
            ) {
                continue;
            }
            crate::file_promise::emit_drop(path);
        }
    };

    rsx! {
        // tabindex=0 so the deck div can receive keyboard focus on
        // launch — otherwise document.activeElement is body and
        // synthetic keydown might miss the bubble.
        div { class: "deck-shell",
            tabindex: "0",
            "data-theme": "{theme_attr}",
            onkeydown: onkeydown,
            ondragover: on_window_dragover,
            ondrop: on_window_drop,
            Sidebar { search_open, saved_feeds_open, settings_open, history_open }
            // Keyed by account as well as column, so switching accounts
            // remounts the deck instead of merging the new account's feed
            // into the old one's.
            div { class: "deck-columns",
                for spec in columns {
                    DeckColumn { key: "{account}|{spec.id}", spec: spec.clone() }
                }
            }
            DraftResumeChip {}
            button {
                class: "fab",
                title: "New post",
                onclick: open_compose,
                icons::Plus { size: icons::Size::Lg }
            }
            ComposeSheet {}
            SearchSheet { open: search_open }
            SavedFeedsSheet { open: saved_feeds_open }
            SettingsSheet { open: settings_open }
            ThreadSheet {}
            MessagesSheet {}
            ProfileSheet {}
            EngagementSheet {}
            ReportSheet {}
            PostMenu {}
            LightboxSheet {}
            ProfileEditSheet {}
            HistorySheet { open: history_open }
            KeyboardHelpSheet {}
            crate::components::AnalyticsModal {}
            UpdateToast {}
            ReopenToast {}
        }
    }
}
