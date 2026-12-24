//! Session + layout persistence.
//!
//! Sessions live as JSON files in the app's config dir with mode 0600.
//! We previously used the OS keyring (Keychain on macOS) but the ACL
//! is bound to the app's code signature — and our adhoc signature
//! changes on every rebuild, so each install became a "different app"
//! to the Keychain, forcing the user to re-auth after every update.
//! Files survive rebuilds; the threat model (local-only personal app,
//! DPoP key already a sensitive secret stored next to the access
//! token) lines up with how Slack/Discord/etc. cache auth.
//!
//! Layout: `~/Library/Application Support/ai.Smoo.smooblue/`
//!   session.json            ← legacy single-slot session
//!   session-<did>.json      ← per-account session (multi-account)
//!   accounts.json           ← which accounts exist + which is active
//!   columns.json            ← deck layout
//!   last_handle.txt         ← login pre-fill (non-secret)
//!   draft.txt               ← legacy compose draft (imported into SQLite `drafts`)
//!   theme.txt               ← dark / light

use smooblue_oauth::Session;

const ACCOUNTS_FILE: &str = "accounts.json";
const COLUMNS_FILE: &str = "columns.json";
const LAST_HANDLE_FILE: &str = "last_handle.txt";
const DRAFT_FILE: &str = "draft.txt";
const THEME_FILE: &str = "theme.txt";
const SESSION_FILE: &str = "session.json";
const UI_PREFS_FILE: &str = "ui_prefs.json";

fn config_dir() -> Option<std::path::PathBuf> {
    Some(
        directories::ProjectDirs::from("ai", "Smoo", "smooblue")?
            .config_dir()
            .to_path_buf(),
    )
}

/// Demo mode (`SMOOBLUE_DEMO=1`) must never write to the user's real
/// config: its synthetic deck — "Discover" / "Rust" columns that are
/// really Home feeds — once overwrote a real `columns.json` when a demo
/// run added a column, and a demo sign-out would have deleted real
/// session files. Every save / delete below is a no-op in demo; the
/// SQLite store is already in-memory there (`inbox::open`).
fn demo_readonly() -> bool {
    crate::demo::is_active()
}

/// Atomically write `data` to `path`, readable by the owner only.
/// Atomic so a crash mid-write can't leave a half-truncated file, and
/// created 0600 so a token is never briefly world-readable.
fn write_atomic(path: &std::path::Path, data: &str) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp).map_err(|e| e.to_string())?;
    file.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Keep a copy of a file we couldn't fully read before anything
/// overwrites it.
fn keep_backup(path: &std::path::Path) {
    let _ = std::fs::copy(path, path.with_extension("json.bak"));
}

/// Persist the OAuth session.
pub fn save_session(session: &Session) -> Result<(), String> {
    if demo_readonly() {
        return Ok(());
    }
    let path = config_dir().ok_or("no config dir")?.join(SESSION_FILE);
    let json = serde_json::to_string(session).map_err(|e| e.to_string())?;
    write_atomic(&path, &json)
}

/// Restore the OAuth session if one is stored.
pub fn load_session() -> Option<Session> {
    let path = config_dir()?.join(SESSION_FILE);
    let json = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&json).ok()
}

/// Drop the persisted session (sign-out).
pub fn clear_session() -> Result<(), String> {
    if demo_readonly() {
        return Ok(());
    }
    let path = config_dir().ok_or("no config dir")?.join(SESSION_FILE);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// One known account — kept in a small disk index alongside the
/// keyring entries that store the actual session bytes.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AccountRef {
    pub did: String,
    pub handle: String,
}

/// On-disk index of all known accounts plus which one is currently
/// active. Lives at `accounts.json` in the config dir; the session
/// bytes for each account live in the OS keyring under the account
/// name `oauth-session:<did>`.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Accounts {
    pub active_did: Option<String>,
    pub accounts: Vec<AccountRef>,
}

impl Accounts {
    /// Make `did` the active account, adding it if it's new.
    pub fn activate(&mut self, did: &str, handle: &str) {
        match self.accounts.iter_mut().find(|a| a.did == did) {
            Some(a) => a.handle = handle.to_string(),
            None => self.accounts.push(AccountRef {
                did: did.to_string(),
                handle: handle.to_string(),
            }),
        }
        self.active_did = Some(did.to_string());
    }
}

/// Which stored session to start with. The keyed slot belongs to the
/// account the user last chose, so it wins; the single slot only wins
/// when it holds a newer token for that same account.
pub fn pick_boot_session(keyed: Option<Session>, legacy: Option<Session>) -> Option<Session> {
    match (keyed, legacy) {
        (Some(k), Some(l)) if l.did == k.did && l.expires_at > k.expires_at => Some(l),
        (Some(k), _) => Some(k),
        (None, l) => l,
    }
}

/// Sanitize a DID for use in a filename (slashes / colons aren't
/// portable). bsky DIDs use `:` (e.g. `did:plc:abc`) so we encode
/// them by replacing with `_`.
fn session_filename_for(did: &str) -> String {
    let safe = did.replace([':', '/', '\\'], "_");
    format!("session-{safe}.json")
}

fn accounts_path() -> Option<std::path::PathBuf> {
    Some(config_dir()?.join(ACCOUNTS_FILE))
}

/// Load the multi-account index. On first run after the multi-account
/// migration ships, falls back to migrating a legacy single-account
/// session into a fresh index — the user keeps their signed-in
/// session without re-authing.
pub fn load_accounts() -> Accounts {
    if let Some(path) = accounts_path() {
        if let Ok(s) = std::fs::read_to_string(&path) {
            match serde_json::from_str::<Accounts>(&s) {
                Ok(acc) => return acc,
                Err(_) => keep_backup(&path),
            }
        }
    }
    // Migrate legacy single-session: if session.json exists, write
    // a keyed copy and synthesize an index pointing at it.
    if let Some(s) = load_session() {
        let did = s.did.clone();
        let handle = s.handle.clone();
        if save_session_for(&did, &s).is_ok() {
            let accounts = Accounts {
                active_did: Some(did.clone()),
                accounts: vec![AccountRef { did, handle }],
            };
            let _ = save_accounts(&accounts);
            return accounts;
        }
    }
    Accounts::default()
}

pub fn save_accounts(accounts: &Accounts) -> Result<(), String> {
    if demo_readonly() {
        return Ok(());
    }
    let path = accounts_path().ok_or_else(|| "no config dir".to_string())?;
    let json = serde_json::to_string_pretty(accounts).map_err(|e| e.to_string())?;
    write_atomic(&path, &json)
}

/// Persist a session keyed by DID. Independent of [`save_session`]
/// (legacy single-slot) — multi-account callers should use this.
pub fn save_session_for(did: &str, session: &Session) -> Result<(), String> {
    if demo_readonly() {
        return Ok(());
    }
    let path = config_dir()
        .ok_or("no config dir")?
        .join(session_filename_for(did));
    let json = serde_json::to_string(session).map_err(|e| e.to_string())?;
    write_atomic(&path, &json)
}

pub fn load_session_for(did: &str) -> Option<Session> {
    let path = config_dir()?.join(session_filename_for(did));
    let json = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&json).ok()
}

pub fn delete_session_for(did: &str) -> Result<(), String> {
    if demo_readonly() {
        return Ok(());
    }
    let path = config_dir()
        .ok_or("no config dir")?
        .join(session_filename_for(did));
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn save_columns(cols: &[crate::state::ColumnSpec]) -> Result<(), String> {
    if demo_readonly() {
        return Ok(());
    }
    let dir = directories::ProjectDirs::from("ai", "Smoo", "smooblue")
        .ok_or_else(|| "no config dir".to_string())?;
    std::fs::create_dir_all(dir.config_dir()).map_err(|e| e.to_string())?;
    let path = dir.config_dir().join(COLUMNS_FILE);
    let json = serde_json::to_string_pretty(cols).map_err(|e| e.to_string())?;
    write_atomic(&path, &json)
}

pub fn load_columns() -> Option<Vec<crate::state::ColumnSpec>> {
    let dir = directories::ProjectDirs::from("ai", "Smoo", "smooblue")?;
    let path = dir.config_dir().join(COLUMNS_FILE);
    let json = std::fs::read_to_string(&path).ok()?;
    let (cols, complete) = parse_columns(&json);
    if !complete {
        keep_backup(&path);
    }
    cols
}

/// Parse the deck one column at a time, so a kind this build doesn't
/// know (after a downgrade, say) costs that column and not the whole
/// deck. The flag is false when anything was dropped.
fn parse_columns(json: &str) -> (Option<Vec<crate::state::ColumnSpec>>, bool) {
    let Ok(raw) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
        return (None, false);
    };
    let total = raw.len();
    let cols: Vec<_> = raw
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect();
    let complete = cols.len() == total;
    ((complete || !cols.is_empty()).then_some(cols), complete)
}

/// Remember the handle the user signed in with. Plain text, non-secret.
/// Used to pre-fill the login input after sign-out so they don't retype.
pub fn save_last_handle(handle: &str) -> Result<(), String> {
    if demo_readonly() {
        return Ok(());
    }
    let dir = directories::ProjectDirs::from("ai", "Smoo", "smooblue")
        .ok_or_else(|| "no config dir".to_string())?;
    std::fs::create_dir_all(dir.config_dir()).map_err(|e| e.to_string())?;
    let path = dir.config_dir().join(LAST_HANDLE_FILE);
    std::fs::write(path, handle.trim()).map_err(|e| e.to_string())
}

pub fn load_last_handle() -> Option<String> {
    let dir = directories::ProjectDirs::from("ai", "Smoo", "smooblue")?;
    let path = dir.config_dir().join(LAST_HANDLE_FILE);
    let s = std::fs::read_to_string(path).ok()?.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Remove the legacy single-slot `draft.txt` once
/// [`crate::drafts::import_legacy_draft`] has moved it into the
/// drafts table. Best-effort — a missing file is the goal state.
pub fn clear_legacy_draft() {
    if demo_readonly() {
        return;
    }
    if let Some(dir) = directories::ProjectDirs::from("ai", "Smoo", "smooblue") {
        let _ = std::fs::remove_file(dir.config_dir().join(DRAFT_FILE));
    }
}

/// Load any saved draft, or `None` if there isn't one (or the file
/// is just whitespace). Trimming on load so the textarea doesn't
/// inherit a trailing newline the user didn't write.
pub fn load_draft() -> Option<String> {
    let dir = directories::ProjectDirs::from("ai", "Smoo", "smooblue")?;
    let path = dir.config_dir().join(DRAFT_FILE);
    let s = std::fs::read_to_string(path).ok()?;
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Persist the user's chosen theme (currently "dark" or "light").
/// Free-form string on purpose — keeps room for future variants
/// (e.g., "system", "high-contrast") without a migration.
pub fn save_theme(mode: &str) -> Result<(), String> {
    if demo_readonly() {
        return Ok(());
    }
    let dir = directories::ProjectDirs::from("ai", "Smoo", "smooblue")
        .ok_or_else(|| "no config dir".to_string())?;
    std::fs::create_dir_all(dir.config_dir()).map_err(|e| e.to_string())?;
    let path = dir.config_dir().join(THEME_FILE);
    std::fs::write(path, mode.trim()).map_err(|e| e.to_string())
}

pub fn load_theme() -> Option<String> {
    let dir = directories::ProjectDirs::from("ai", "Smoo", "smooblue")?;
    let path = dir.config_dir().join(THEME_FILE);
    let s = std::fs::read_to_string(path).ok()?.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// User interface preferences — accessibility + layout settings that
/// persist across launches. `font_scale` is browser-style zoom
/// (1.0 = native; ⌘+ / ⌘- bump by FONT_STEP); applied via the CSS
/// `zoom` property on the deck root so all text, padding, and
/// element sizes scale together (not just rem-based font sizes).
/// `column_width_px` overrides the default column width — for users
/// who bumped font scale and need wider columns to keep text from
/// wrapping awkwardly. Pearl th-459511.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UiPrefs {
    pub font_scale: f32,
    pub column_width_px: u32,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            font_scale: 1.0,
            column_width_px: 320, // matches the default --column-width in styles.css
        }
    }
}

/// SQLite settings key — UiPrefs is stored as a single row keyed
/// here, value is the JSON-serialized struct.
const UI_PREFS_KEY: &str = "ui_prefs";

pub fn save_ui_prefs(prefs: &UiPrefs) -> Result<(), String> {
    let json = serde_json::to_string(prefs).map_err(|e| e.to_string())?;
    crate::inbox::set_setting(UI_PREFS_KEY, &json).map_err(|e| e.to_string())
}

pub fn load_ui_prefs() -> UiPrefs {
    // Try SQLite first.
    if let Ok(Some(s)) = crate::inbox::get_setting(UI_PREFS_KEY) {
        if let Ok(p) = serde_json::from_str::<UiPrefs>(&s) {
            return p;
        }
    }
    // One-time migration from the v1.12.x JSON file. Read it,
    // upsert into SQLite, then delete the legacy file so we don't
    // resurrect stale state if the user later edits the JSON manually.
    if let Some(dir) = directories::ProjectDirs::from("ai", "Smoo", "smooblue") {
        let legacy = dir.config_dir().join(UI_PREFS_FILE);
        if let Ok(s) = std::fs::read_to_string(&legacy) {
            if let Ok(p) = serde_json::from_str::<UiPrefs>(&s) {
                let _ = save_ui_prefs(&p);
                let _ = std::fs::remove_file(&legacy);
                return p;
            }
        }
    }
    UiPrefs::default()
}

#[cfg(test)]
mod tests {
    use crate::state::{ColumnKind, ColumnSpec};

    #[test]
    fn columns_serialize_with_stable_shape() {
        let cols = vec![ColumnSpec::home()];
        let json = serde_json::to_string(&cols).unwrap();
        // The Home variant should appear as `"type":"Home"` so future
        // versions can add fields without breaking on-disk layouts.
        assert!(
            json.contains("\"type\":\"Home\""),
            "kind tag must be stable; got {json}"
        );
        let back: Vec<ColumnSpec> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cols);
    }

    #[test]
    fn unknown_column_kind_costs_only_that_column() {
        let mut raw = serde_json::to_value([ColumnSpec::home(), ColumnSpec::inbox()]).unwrap();
        raw[0]["kind"] = serde_json::json!({ "type": "FromTheFuture" });
        let (cols, complete) = super::parse_columns(&raw.to_string());
        assert_eq!(cols, Some(vec![ColumnSpec::inbox()]));
        assert!(!complete);
        assert_eq!(super::parse_columns("[{"), (None, false));
        assert_eq!(super::parse_columns("[]"), (Some(vec![]), true));
    }

    #[test]
    fn boot_session_never_crosses_accounts() {
        let s = |did: &str, expires_at| smooblue_oauth::Session {
            did: did.into(),
            handle: String::new(),
            pds: String::new(),
            issuer: String::new(),
            access_token: String::new(),
            refresh_token: String::new(),
            token_type: String::new(),
            expires_at,
            dpop_pem: String::new(),
            dpop_nonce: None,
            token_endpoint: None,
        };
        let pick = |k, l| super::pick_boot_session(k, l).map(|s| (s.did, s.expires_at));
        assert_eq!(
            pick(Some(s("b", 1)), Some(s("a", 9))),
            Some(("b".into(), 1))
        );
        assert_eq!(
            pick(Some(s("a", 1)), Some(s("a", 9))),
            Some(("a".into(), 9))
        );
        assert_eq!(pick(None, Some(s("a", 9))), Some(("a".into(), 9)));
    }

    #[test]
    fn activating_an_account_adds_it_once() {
        let mut a = super::Accounts::default();
        a.activate("did:a", "old");
        a.activate("did:b", "b");
        a.activate("did:a", "new");
        assert_eq!(a.accounts.len(), 2);
        assert_eq!(a.accounts[0].handle, "new");
        assert_eq!(a.active_did.as_deref(), Some("did:a"));
    }

    #[test]
    fn column_kinds_can_carry_payload() {
        let c = ColumnSpec {
            id: "q".into(),
            kind: ColumnKind::Search {
                query: "rust".into(),
            },
            title: "rust".into(),
            settings: crate::state::ColumnSettings::default(),
        };
        let json = serde_json::to_string(&c).unwrap();
        let back: ColumnSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c);
    }
}
