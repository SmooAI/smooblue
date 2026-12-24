//! Pre-flight session-refresh helper used by every fetch site.
//!
//! Before any XRPC call, callers run [`fresh_client`]. If the access
//! token has more than ~30s left, this is a fast read from the
//! Signal. If it's expiring, we transparently swap in a fresh token
//! via the refresh-token flow (DPoP-signed POST to the token
//! endpoint) and persist the rotated session.
//!
//! ## Single-flight
//!
//! Multiple columns poll concurrently. Without a guard they all
//! call `refresh_session` in parallel with the SAME refresh token
//! when it's expiring. ATproto refresh tokens **rotate** — only one
//! call wins and gets the new token; the others fail with
//! `invalid_grant`, which we used to interpret as "refresh token
//! revoked, sign the user out." Result: the user got bounced to
//! login every ~2h.
//!
//! [`REFRESH_LOCK`] is a global `tokio::sync::Mutex` — the first
//! caller actually hits the network; concurrent callers await the
//! lock, then re-check expiry (it's now fresh) and skip the network
//! call entirely.
//!
//! ## Sign-out semantics
//!
//! We only flip session → None on `invalid_grant` from the server
//! when we DID hold the lock (so we're certain we used the canonical
//! refresh token, not a stale one). Transient errors (network /
//! 5xx) never sign the user out; the next call retries.
//!
//! Demo mode bypasses refresh entirely.

use crate::persistence;
use dioxus::prelude::{Readable, Signal, Writable};
use smooblue_atproto::AtClient;
use smooblue_oauth::{OAuthClientConfig, Session};
use std::sync::OnceLock;
use tokio::sync::Mutex;
use url::Url;

/// Process-global lock so only one refresh hits the network at a
/// time. tokio::Mutex (not std::Mutex) so concurrent awaiters yield
/// instead of blocking the runtime worker.
fn refresh_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Return a ready-to-use [`AtClient`] for the current session,
/// refreshing the access token first if it's expired or expiring.
/// Returns `None` if the user isn't signed in or a refresh failed
/// hard enough to require re-auth.
pub async fn fresh_client(session_sig: Signal<Option<Session>>) -> Option<AtClient> {
    let session = ensure_fresh_session(session_sig).await?;
    client_for(session)
}

/// One [`AtClient`] per access token, shared by every column.
///
/// Building a client per call threw away two things each time: the
/// connection pool (a new TCP + TLS handshake for every poll) and the
/// PDS's DPoP nonce (so each request could be rejected with
/// `use_dpop_nonce` and sent twice). Clones share both.
///
/// Keyed on the token, so a refresh or an account switch can never be
/// served the previous session's client.
fn client_for(session: Session) -> Option<AtClient> {
    static CACHE: parking_lot::Mutex<Option<(String, String, AtClient)>> =
        parking_lot::Mutex::new(None);
    let mut slot = CACHE.lock();
    if let Some((did, token, client)) = slot.as_ref() {
        if *did == session.did && *token == session.access_token {
            return Some(client.clone());
        }
    }
    let base = Url::parse(&session.pds).ok()?;
    let (did, token) = (session.did.clone(), session.access_token.clone());
    let client = AtClient::new(session, base);
    *slot = Some((did, token, client.clone()));
    Some(client)
}

/// Lower-level: return the (possibly refreshed) Session without
/// wrapping in an AtClient. Used by the OAuth-driven sign-in flow
/// where the caller needs the bare session.
pub async fn ensure_fresh_session(session_sig: Signal<Option<Session>>) -> Option<Session> {
    let session = session_sig.read().clone()?;
    if crate::demo::is_active() {
        // Demo mode bypasses the network entirely; the synthetic
        // session is happy for 24h and never needs refreshing.
        return Some(session);
    }
    if !session.is_expired() {
        return Some(session);
    }
    // Run detached from the calling component. Refresh tokens rotate:
    // closing a sheet mid-refresh used to be able to drop this future
    // after the server had retired the old token but before the new one
    // was saved, which signs the user out.
    let (tx, rx) = tokio::sync::oneshot::channel();
    dioxus::prelude::spawn_forever(async move {
        let _ = tx.send(refresh_locked(session_sig).await);
    });
    rx.await.ok().flatten()
}

async fn refresh_locked(session_sig: Signal<Option<Session>>) -> Option<Session> {
    // Serialize with the global refresh lock. Concurrent callers
    // await here; only the first one actually hits the network.
    let _guard = refresh_lock().lock().await;
    // Re-check after acquiring the lock — another task may have
    // refreshed while we were waiting. Reading the signal here
    // picks up the freshly-installed session.
    let session = session_sig.read().clone()?;
    if !session.is_expired() {
        return Some(session);
    }
    refresh_and_persist(session, session_sig).await
}

async fn refresh_and_persist(
    session: Session,
    mut session_sig: Signal<Option<Session>>,
) -> Option<Session> {
    // Every fetch waits on this while the lock is held, so a connection
    // that died during sleep must not hang it.
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .ok()?;
    // The user may switch accounts or sign out while we wait. The result
    // still belongs to `session`'s account, but only the active account
    // may touch the live session.
    let still_active =
        || session_sig.peek().as_ref().map(|s| s.did.as_str()) == Some(session.did.as_str());
    let cfg = OAuthClientConfig::default_public();
    match smooblue_oauth::refresh_session(&http, &session, &cfg.client_id).await {
        Ok(new_session) => {
            // Best-effort persist. We update the in-memory signal
            // either way so the current session keeps working until
            // exit — if the write fails the user just has to re-auth
            // on next launch instead of immediately.
            //
            // Write BOTH the legacy single slot AND the multi-account
            // keyed-by-DID slot. The boot path prefers the keyed slot
            // (state.rs), so skipping it leaves an old refresh token
            // there that fails with invalid_grant on next launch.
            let active = still_active();
            // Don't resurrect the file of an account that was signed out.
            if active || persistence::load_session_for(&new_session.did).is_some() {
                if let Err(e) = persistence::save_session_for(&new_session.did, &new_session) {
                    tracing::warn!(error = %e, "smooblue: failed to persist refreshed session (keyed slot)");
                }
            }
            if !active {
                return None;
            }
            if let Err(e) = persistence::save_session(&new_session) {
                tracing::warn!(error = %e, "smooblue: failed to persist refreshed session (legacy slot)");
            }
            session_sig.set(Some(new_session.clone()));
            Some(new_session)
        }
        Err(e) => {
            // Refresh failed. We're holding the global refresh lock,
            // so this isn't a "lost a race against another refresh"
            // false positive — if the server said invalid_grant, the
            // refresh token really is dead and the user has to re-auth.
            //
            // Even so, leave the in-memory session untouched and let
            // the next fetch attempt retry; the only thing we drop is
            // the access token's effective freshness. Sign out only
            // on confirmed invalid_grant.
            let msg = e.to_string();
            if msg.contains("invalid_grant") || msg.contains("re-auth") {
                tracing::warn!(error = %msg, "smooblue: refresh rejected (invalid_grant) — signing out");
                let active = still_active();
                let _ = persistence::delete_session_for(&session.did);
                if active {
                    let _ = persistence::clear_session();
                    session_sig.set(None);
                }
            } else {
                tracing::warn!(error = %msg, "smooblue: refresh failed (transient) — will retry");
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(did: &str, token: &str, pds: &str) -> Session {
        Session {
            did: did.into(),
            handle: "a.test".into(),
            pds: pds.into(),
            issuer: pds.into(),
            access_token: token.into(),
            refresh_token: "rt".into(),
            token_type: "DPoP".into(),
            expires_at: chrono::Utc::now().timestamp() + 3600,
            dpop_pem: smooblue_oauth::dpop::DpopKey::generate()
                .to_pkcs8_pem()
                .unwrap(),
            dpop_nonce: None,
            token_endpoint: None,
        }
    }

    /// The nonce the server hands out on one call must be used by the
    /// next one, and a different account must never get that client.
    #[tokio::test]
    async fn calls_share_a_nonce_but_accounts_do_not_share_a_client() {
        use wiremock::{matchers::any, Mock, MockServer, Request, ResponseTemplate};
        let server = MockServer::start().await;
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let h = hits.clone();
        Mock::given(any())
            .respond_with(move |_: &Request| {
                // Reject the very first request, as a PDS does when the
                // proof carries no nonce.
                if h.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    ResponseTemplate::new(401)
                        .insert_header("DPoP-Nonce", "n1")
                        .set_body_json(serde_json::json!({ "error": "use_dpop_nonce" }))
                } else {
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({ "feed": [] }))
                }
            })
            .mount(&server)
            .await;

        let alice = session("did:plc:alice", "tok-a", &server.uri());
        for _ in 0..2 {
            let c = client_for(alice.clone()).unwrap();
            c.get_timeline(None, 1).await.unwrap();
        }
        assert_eq!(
            client_for(alice).unwrap().session().dpop_nonce.as_deref(),
            Some("n1")
        );
        // Two calls, one nonce rejection.
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 3);

        let bob = session("did:plc:bob", "tok-b", &server.uri());
        let bob = client_for(bob).unwrap().session();
        assert_eq!(bob.did, "did:plc:bob");
        assert_eq!(bob.dpop_nonce, None);
    }
}
