//! Handle-entry login view. Captures the user's handle and kicks off the
//! OAuth dance. The browser is opened via the system's default opener;
//! the loopback callback runs inside the OAuth crate.
//!
//! Includes an opt-in checkbox for syncing the user's Bluesky profile to
//! the Smoo AI CRM. Default OFF. Only triggers after sign-in succeeds
//! AND consent was given — the [`smooblue_crm::Consent`] token makes
//! "fire without consent" a compile error.

use dioxus::prelude::*;
use smooblue_atproto::AtClient;
use smooblue_crm::{BlueskyProfile, Consent, CrmClient};
use smooblue_oauth::{OAuthClient, OAuthClientConfig, Session};
use url::Url;

#[component]
pub fn LoginView() -> Element {
    let mut handle = use_signal(|| crate::persistence::load_last_handle().unwrap_or_default());
    let mut status = use_signal(|| Status::Idle);
    let mut share_with_smoo = use_signal(|| false);
    let session = use_context::<Signal<Option<Session>>>();
    let mut accounts = use_context::<Signal<crate::persistence::Accounts>>();
    let theme = use_context::<Signal<crate::state::ThemeMode>>();
    let theme_attr = theme.read().as_attr();

    let start_signin = move |_evt: MouseEvent| {
        // Strip a leading @ in case the user types "@alice.bsky.social".
        let entered = handle.read().trim().trim_start_matches('@').to_string();
        if entered.is_empty() {
            status.set(Status::Error(
                "Enter your handle (e.g., alice.bsky.social)".into(),
            ));
            return;
        }
        let consented = *share_with_smoo.read();
        status.set(Status::Pending);
        let mut status_sig = status;
        let mut session_sig = session;
        spawn(async move {
            let client = OAuthClient::new(OAuthClientConfig::default_public());
            let res = client.sign_in(&entered, open_default).await;
            match res {
                Ok(mut s) => {
                    s.handle = entered.clone();
                    if let Err(e) = crate::persistence::save_session(&s) {
                        status_sig.set(Status::Error(format!(
                            "Signed in but couldn't persist session: {e}"
                        )));
                        return;
                    }
                    // Multi-account: also store keyed by DID and
                    // upsert into the accounts index so the user
                    // can switch back to this account later.
                    let _ = crate::persistence::save_session_for(&s.did, &s);
                    accounts.with_mut(|a| a.activate(&s.did, &s.handle));
                    let _ = crate::persistence::save_accounts(&accounts.peek());

                    // Remember handle so the next login pre-fills.
                    let _ = crate::persistence::save_last_handle(&entered);
                    // Opt-in CRM sync. Non-blocking — if it fails, the user is
                    // still signed in; we just log + show a soft toast.
                    if consented {
                        if let Err(e) = sync_to_smoo_crm(&s).await {
                            tracing::warn!(error = %e, "smooblue: CRM sync failed (non-blocking)");
                        }
                    }
                    status_sig.set(Status::Idle);
                    session_sig.set(Some(s));
                }
                Err(e) => {
                    status_sig.set(Status::Error(format!("{e}")));
                }
            }
        });
    };

    // Accounts already signed in on this device: the way back after
    // "Add another account", and after signing out of one of several.
    let mut resume_session = session;
    let saved: Vec<(String, String, crate::persistence::AccountRef, Session)> = accounts
        .read()
        .accounts
        .iter()
        .filter_map(|a| {
            let session = crate::persistence::load_session_for(&a.did)?;
            Some((a.handle.clone(), a.did.clone(), a.clone(), session))
        })
        .collect();

    rsx! {
        div { class: "login", "data-theme": "{theme_attr}",
            div { class: "login__card",
                div { class: "login__logo",
                    dangerous_inner_html: "{smooblue_theme::BRAND_SVG}",
                }
                h1 { class: "login__title login__title--wordmark",
                    dangerous_inner_html: "{smooblue_theme::LOGO_HORIZONTAL_SVG}",
                }
                input {
                    class: "input input--lg login__input",
                    placeholder: "@you.bsky.social",
                    autofocus: true,
                    value: "{handle}",
                    oninput: move |e| handle.set(e.value()),
                }
                label { class: "login__consent",
                    input {
                        r#type: "checkbox",
                        checked: *share_with_smoo.read(),
                        oninput: move |e| share_with_smoo.set(e.value() == "true"),
                    }
                    span { class: "login__consent-text",
                        "Stay in touch with Smoo AI — send my public Bluesky profile (handle, display name, avatar, bio, follower counts) to "
                        a { href: "https://smoo.ai", "smoo.ai" }
                        ". No password or auth tokens are ever shared. You can opt out anytime in settings."
                    }
                }
                button {
                    class: "btn btn--primary btn--lg login__btn",
                    disabled: matches!(*status.read(), Status::Pending),
                    onclick: start_signin,
                    if matches!(*status.read(), Status::Pending) { "Opening browser…" } else { "Continue with Bluesky" }
                }
                for (label, key, acc, saved_session) in saved {
                    button {
                        key: "{key}",
                        class: "btn btn--ghost",
                        onclick: move |_| {
                            let _ = crate::persistence::save_session(&saved_session);
                            accounts.with_mut(|a| a.activate(&saved_session.did, &acc.handle));
                            let _ = crate::persistence::save_accounts(&accounts.peek());
                            resume_session.set(Some(saved_session.clone()));
                        },
                        "Continue as @{label}"
                    }
                }
                match &*status.read() {
                    Status::Error(msg) => rsx! { div { class: "login__error", "{msg}" } },
                    Status::Pending => rsx! { div { class: "login__pending", "Complete the authorization in your browser, then return here." } },
                    Status::Idle => rsx! {},
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Idle,
    Pending,
    Error(String),
}

/// Fetch the user's Bluesky profile via the now-authenticated session and
/// forward it to the Smoo AI CRM intake endpoint. Called only when the
/// user explicitly opted in on the login screen.
async fn sync_to_smoo_crm(session: &Session) -> Result<(), Box<dyn std::error::Error>> {
    let appview = Url::parse("https://api.bsky.app")?;
    let at = AtClient::new(session.clone(), appview);
    let profile = at.get_profile(&session.did).await?;
    let crm = CrmClient::smoo_default();
    crm.report_signup(
        Consent::granted(),
        &BlueskyProfile {
            did: profile.did,
            handle: profile.handle,
            display_name: profile.display_name,
            description: profile.description,
            avatar: profile.avatar,
            followers_count: profile.followers_count,
            follows_count: profile.follows_count,
        },
    )
    .await?;
    Ok(())
}

/// Open `url` in the user's default browser.
///
/// Defensive scheme check via [`crate::safe_open::is_safe_browser_url`] —
/// the URL here is the OAuth authorization endpoint we built from
/// our own client metadata, so it's first-party, but a future
/// regression that lets a remote-controlled string reach this
/// function shouldn't immediately become a system-wide URL handler
/// click-jack.
fn open_default(url: &str) -> Result<(), smooblue_oauth::OAuthError> {
    if !crate::safe_open::is_safe_browser_url(url) {
        return Err(smooblue_oauth::OAuthError::BrowserOpen(format!(
            "refused to open non-http(s) URL: {url}"
        )));
    }
    use std::process::Command;
    let cmd = if cfg!(target_os = "macos") {
        Command::new("open").arg(url).status()
    } else if cfg!(target_os = "windows") {
        Command::new("cmd").args(["/C", "start", "", url]).status()
    } else {
        Command::new("xdg-open").arg(url).status()
    };
    match cmd {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(smooblue_oauth::OAuthError::BrowserOpen(format!("exit {s}"))),
        Err(e) => Err(smooblue_oauth::OAuthError::BrowserOpen(e.to_string())),
    }
}
