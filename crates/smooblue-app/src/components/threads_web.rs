//! Threads column — the real threads.com, signed in, beside Bluesky.
//!
//! Meta's API has no endpoint for the For You or Following feeds, so
//! this column shows the website itself in a second web view laid over
//! the column body. threads.com refuses to load in an `<iframe>`, which
//! is why it has to be a native view.
//!
//! A native view always paints above the page, so [`LAYOUT_JS`] reports
//! where the column body is and whether a sheet covers it, and Rust
//! moves or hides the view to match.
//!
//! The view gets no bridge to Smooblue: no IPC handler and no access to
//! the Bluesky session. Its cookies live in WebKit's own store.

use crate::components::column::ColumnHeader;
use crate::state::{ColumnDrag, ColumnSpec, FocusColumn};
use dioxus::prelude::*;

const HOME_URL: &str = "https://www.threads.com/";
const FOLLOWING_URL: &str = "https://www.threads.com/following";

/// Runs inside every threads.com page. Links that ask for a new window
/// would otherwise do nothing, since the view can't open one: send them
/// through a normal navigation, where [`stays_in_column`] decides.
#[cfg(target_os = "macos")]
const PAGE_JS: &str = r#"
window.open = function(u) { if (u) location.href = new URL(u, location.href).href; return null; };
document.addEventListener('click', function(e) {
    const a = e.target.closest && e.target.closest('a[target="_blank"]');
    if (a && a.href) { e.preventDefault(); location.href = a.href; }
}, true);
"#;

/// Reports `[x, y, width, height, visible]` for the host element each
/// time it changes, until the element leaves the page. Hidden means a
/// sheet or menu is on top of it, or it is mostly scrolled out of view.
/// The bottom edge stops above floating buttons so they stay clickable.
#[cfg(target_os = "macos")]
const LAYOUT_JS: &str = r#"
const host = document.getElementById(HOST_ID);
if (!host) return;
const shell = host.closest('.deck-shell');
const deck = host.closest('.deck-columns');
const column = host.closest('.deck-column');
let last = '';
let finish;
const done = new Promise(function(r) { finish = r; });
function measure() {
    if (!host.isConnected) { cleanup(); return; }
    const r = host.getBoundingClientRect();
    const d = deck.getBoundingClientRect();
    const left = Math.max(r.left, d.left);
    const right = Math.min(r.right, d.right);
    let bottom = r.bottom;
    document.querySelectorAll('.fab, .update-toast, .draft-chip, .reopen-toast').forEach(function(f) {
        const b = f.getBoundingClientRect();
        if (b.width && b.left < right && b.right > left && b.top < bottom && b.top > r.top + r.height / 2) {
            bottom = b.top - 8;
        }
    });
    let visible = right - left > r.width * 0.6 && bottom - r.top > 80;
    if (visible) {
        const x = (left + right) / 2;
        visible = [0.2, 0.5, 0.8].every(function(f) {
            const hit = document.elementFromPoint(x, r.top + (bottom - r.top) * f);
            return hit && column.contains(hit);
        });
    }
    // Only the left edge is trimmed: the window clips the right one.
    const next = [Math.round(left), Math.round(r.top), Math.round(r.right - left), Math.round(bottom - r.top), visible];
    const key = next.join();
    if (key !== last) { last = key; dioxus.send(next); }
}
const resized = new ResizeObserver(measure);
resized.observe(host);
resized.observe(deck);
const changed = new MutationObserver(measure);
changed.observe(shell, { childList: true });
changed.observe(deck, { childList: true });
deck.addEventListener('scroll', measure, { passive: true });
const timer = setInterval(measure, 500);
function cleanup() {
    clearInterval(timer);
    resized.disconnect();
    changed.disconnect();
    deck.removeEventListener('scroll', measure);
    finish();
}
measure();
await done;
"#;

/// Whether a page opens inside the column. Threads signs in through
/// Instagram and Meta's account pages, so those stay. Everything else,
/// including Meta's `l.` link redirects, goes to the browser.
#[cfg(any(target_os = "macos", test))]
fn stays_in_column(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() == "about" {
        return true;
    }
    let Some(host) = parsed.host_str().filter(|_| parsed.scheme() == "https") else {
        return false;
    };
    if host.starts_with("l.") || host.starts_with("lm.") {
        return false;
    }
    [
        "threads.com",
        "threads.net",
        "instagram.com",
        "facebook.com",
    ]
    .iter()
    .any(|d| host == *d || host.strip_suffix(d).is_some_and(|s| s.ends_with('.')))
}

/// `[x, y, width, height, visible]` as sent by [`LAYOUT_JS`].
#[cfg(any(target_os = "macos", test))]
fn parse_layout(v: &serde_json::Value) -> Option<([i32; 4], bool)> {
    let a = v.as_array()?;
    let n = |i: usize| a.get(i)?.as_f64().map(|f| f as i32);
    Some(([n(0)?, n(1)?, n(2)?, n(3)?], a.get(4)?.as_bool()?))
}

#[cfg(target_os = "macos")]
mod native {
    use super::{stays_in_column, HOME_URL, PAGE_JS};
    use dioxus_desktop::tao::platform::macos::WindowExtMacOS;
    use dioxus_desktop::wry::{
        self,
        dpi::{LogicalPosition, LogicalSize},
        raw_window_handle::{
            AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
        },
        Rect, WebView, WebViewBuilder,
    };
    use std::{ffi::c_void, ptr::NonNull};

    /// The window's current content view. tao's own handle names the
    /// view it created, which the main web view has since replaced.
    struct ContentView(NonNull<c_void>);

    impl HasWindowHandle for ContentView {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let raw = RawWindowHandle::AppKit(AppKitWindowHandle::new(self.0));
            // SAFETY: the view belongs to the app's only window, which
            // outlives this borrow.
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    fn content_view() -> Option<ContentView> {
        use objc2::{msg_send, runtime::AnyObject};
        let window = dioxus_desktop::window().window.ns_window() as *mut AnyObject;
        if window.is_null() {
            return None;
        }
        // SAFETY: a live NSWindow, on the main thread (Dioxus polls
        // component tasks there).
        let view: *mut AnyObject = unsafe { msg_send![window, contentView] };
        NonNull::new(view.cast()).map(ContentView)
    }

    fn rect([x, y, w, h]: [i32; 4]) -> Rect {
        Rect {
            position: LogicalPosition::new(x, y).into(),
            size: LogicalSize::new(w.max(1), h.max(1)).into(),
        }
    }

    pub fn open(bounds: [i32; 4]) -> Result<WebView, String> {
        let parent = content_view().ok_or("no window")?;
        WebViewBuilder::new_as_child(&parent)
            .with_bounds(rect(bounds))
            .with_back_forward_navigation_gestures(true)
            .with_initialization_script(PAGE_JS)
            .with_navigation_handler(|url| {
                let stays = stays_in_column(&url);
                if !stays {
                    if let Err(e) = crate::safe_open::open_in_browser(&url) {
                        tracing::warn!(error = %e, "threads: couldn't open link");
                    }
                }
                stays
            })
            .with_url(HOME_URL)
            .build()
            .map_err(|e: wry::Error| e.to_string())
    }

    pub fn place(view: &WebView, bounds: [i32; 4], visible: bool) {
        let res = view
            .set_bounds(rect(bounds))
            .and_then(|()| view.set_visible(visible));
        if let Err(e) = res {
            tracing::warn!(error = %e, "threads: couldn't place the view");
        }
    }
}

#[component]
pub fn ThreadsColumn(spec: ColumnSpec) -> Element {
    let host_id = format!("threads-host-{}", spec.id);
    let mut failed = use_signal(|| None::<String>);

    // Dropped with the column, which removes the view and ends its page.
    #[cfg(target_os = "macos")]
    let view = use_hook(|| {
        std::rc::Rc::new(std::cell::RefCell::new(
            None::<dioxus_desktop::wry::WebView>,
        ))
    });

    #[cfg(target_os = "macos")]
    let on_host_mounted = {
        let view = view.clone();
        let host_id = host_id.clone();
        move |_| {
            let view = view.clone();
            let id = serde_json::to_string(&host_id).unwrap_or_default();
            spawn(async move {
                let mut layout = dioxus::document::eval(&LAYOUT_JS.replace("HOST_ID", &id));
                while let Ok(v) = layout.recv::<serde_json::Value>().await {
                    let Some((bounds, visible)) = parse_layout(&v) else {
                        continue;
                    };
                    let mut slot = view.borrow_mut();
                    match slot.as_ref() {
                        Some(v) => native::place(v, bounds, visible),
                        None if visible => match native::open(bounds) {
                            Ok(v) => *slot = Some(v),
                            Err(e) => {
                                tracing::warn!(error = %e, "threads: couldn't open the view");
                                failed.set(Some(e));
                                return;
                            }
                        },
                        None => {}
                    }
                }
            });
        }
    };
    #[cfg(not(target_os = "macos"))]
    let on_host_mounted = move |_| {
        failed.set(Some("only available on macOS for now".to_string()));
    };

    #[cfg(target_os = "macos")]
    let go = use_callback(move |url: &'static str| {
        if let Some(v) = view.borrow().as_ref() {
            if let Err(e) = v.load_url(url) {
                tracing::warn!(error = %e, "threads: couldn't load page");
            }
        }
    });
    #[cfg(not(target_os = "macos"))]
    let go = use_callback(|url: &'static str| {
        let _ = crate::safe_open::open_in_browser(url);
    });

    let mut root_el = use_signal::<Option<std::rc::Rc<MountedData>>>(|| None);
    let focus = use_context::<Signal<FocusColumn>>();
    let id_for_focus = spec.id.clone();
    use_effect(move || {
        if focus.read().id.as_deref() != Some(id_for_focus.as_str()) {
            return;
        }
        let el = root_el.peek().clone();
        spawn(async move {
            if let Some(el) = el {
                let _ = el.scroll_to(ScrollBehavior::Smooth).await;
            }
        });
    });

    let drag = use_context::<Signal<ColumnDrag>>();
    let drag = drag.read();
    let class = if drag.dragging.as_deref() == Some(spec.id.as_str()) {
        "deck-column deck-column--dragging"
    } else if drag.target.as_deref() == Some(spec.id.as_str()) {
        "deck-column deck-column--drop-target"
    } else {
        "deck-column"
    };

    rsx! {
        section { class: "{class}",
            onmounted: move |e| root_el.set(Some(e.data())),
            ColumnHeader {
                id: spec.id.clone(),
                title: spec.title.clone(),
                kind: spec.kind.clone(),
                filter_open: None,
                settings_open: None,
                mark_all_read: None,
                button { class: "deck-column__tab", onclick: move |_| go.call(HOME_URL), "For you" }
                button { class: "deck-column__tab", onclick: move |_| go.call(FOLLOWING_URL), "Following" }
            }
            div {
                id: "{host_id}",
                class: "deck-column__body",
                onmounted: on_host_mounted,
                if let Some(e) = failed.read().as_ref() {
                    div { class: "deck-column__empty",
                        p { "Threads couldn't open here: {e}." }
                        button { class: "btn",
                            onclick: move |_| {
                                let _ = crate::safe_open::open_in_browser(HOME_URL);
                            },
                            "Open Threads in your browser"
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_and_threads_pages_stay() {
        for url in [
            HOME_URL,
            FOLLOWING_URL,
            "https://threads.com/@someone/post/abc",
            "https://www.instagram.com/accounts/login/",
            "https://accountscenter.instagram.com/",
            "about:blank",
        ] {
            assert!(stays_in_column(url), "{url}");
        }
    }

    #[test]
    fn everything_else_leaves() {
        for url in [
            "https://l.threads.com/?u=https%3A%2F%2Fexample.com",
            "https://example.com/",
            "https://evilthreads.com/",
            "https://threads.com.evil.example/",
            "http://www.threads.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "",
        ] {
            assert!(!stays_in_column(url), "{url}");
        }
    }

    #[test]
    fn layout_parses_or_is_ignored() {
        let v = serde_json::json!([10, 20, 320, 700, true]);
        assert_eq!(parse_layout(&v), Some(([10, 20, 320, 700], true)));
        assert_eq!(parse_layout(&serde_json::json!([1, 2])), None);
        assert_eq!(parse_layout(&serde_json::Value::Null), None);
    }
}
