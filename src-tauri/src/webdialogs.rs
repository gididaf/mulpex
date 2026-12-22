//! `alert()`, `confirm()` and `prompt()` for pages inside the window (macOS).
//!
//! WKWebView asks its UI delegate to show these, and wry's (0.55.1) has none of
//! the three methods: WebKit then answers at once — `confirm()` false, `prompt()`
//! null — so in a Docs or Sheets page "delete row" or "rename" did nothing.
//! The methods are added to wry's delegate class at runtime, each a native sheet
//! on the window. Should wry grow its own, `class_addMethod` refuses and theirs
//! stay. WebKitGTK draws its own dialogs, so Linux needs none of this.

use std::ffi::CStr;

use block2::{Block, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSModalResponse, NSTextField};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_web_kit::{WKFrameInfo, WKWebView};

/// Teach `window`'s page the three dialogs. Whatever goes wrong is logged; the
/// page is then as it was before.
pub fn install(window: &tauri::WebviewWindow) {
    let r = window.with_webview(|wv| {
        // SAFETY: `inner` is this window's live WKWebView, on the main thread.
        let webview: &WKWebView = unsafe { &*wv.inner().cast() };
        let Some(delegate) = (unsafe { webview.UIDelegate() }) else {
            eprintln!("[webview] no UI delegate: a page's confirm() and prompt() won't show");
            return;
        };
        let object: &AnyObject = delegate.as_ref();
        add_methods(object.class());
        // WebKit asks the delegate what it implements once, when it is set.
        unsafe {
            webview.setUIDelegate(None);
            webview.setUIDelegate(Some(&delegate));
        }
    });
    if let Err(e) = r {
        eprintln!("[webview] page dialogs not installed: {e}");
    }
}

type Alert = extern "C-unwind" fn(&AnyObject, Sel, &WKWebView, &NSString, &WKFrameInfo, &Block<dyn Fn()>);
type Confirm = extern "C-unwind" fn(&AnyObject, Sel, &WKWebView, &NSString, &WKFrameInfo, &Block<dyn Fn(Bool)>);
type Prompt = extern "C-unwind" fn(
    &AnyObject,
    Sel,
    &WKWebView,
    &NSString,
    Option<&NSString>,
    &WKFrameInfo,
    &Block<dyn Fn(*mut NSString)>,
);

fn add_methods(class: &AnyClass) {
    let add = |sel: Sel, imp: Imp, types: &CStr| {
        // SAFETY: each function has the signature WKUIDelegate declares for its
        // selector, and `types` describes it.
        let added = unsafe { objc2::ffi::class_addMethod(class as *const AnyClass as *mut AnyClass, sel, imp, types.as_ptr()) };
        if !added.as_bool() {
            eprintln!("[webview] {sel} is already there; left alone");
        }
    };
    // SAFETY: only the pointer type changes; the runtime calls each with its own.
    unsafe {
        add(
            sel!(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:),
            std::mem::transmute::<Alert, Imp>(alert),
            c"v@:@@@@?",
        );
        add(
            sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:),
            std::mem::transmute::<Confirm, Imp>(confirm),
            c"v@:@@@@?",
        );
        add(
            sel!(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:),
            std::mem::transmute::<Prompt, Imp>(prompt),
            c"v@:@@@@@?",
        );
    }
}

extern "C-unwind" fn alert(_: &AnyObject, _: Sel, wv: &WKWebView, msg: &NSString, frame: &WKFrameInfo, done: &Block<dyn Fn()>) {
    let done = done.copy();
    sheet(wv, msg, frame, false, None, move |_, _| done.call(()));
}

extern "C-unwind" fn confirm(_: &AnyObject, _: Sel, wv: &WKWebView, msg: &NSString, frame: &WKFrameInfo, done: &Block<dyn Fn(Bool)>) {
    let done = done.copy();
    sheet(wv, msg, frame, true, None, move |ok, _| done.call((Bool::new(ok),)));
}

extern "C-unwind" fn prompt(
    _: &AnyObject,
    _: Sel,
    wv: &WKWebView,
    msg: &NSString,
    default: Option<&NSString>,
    frame: &WKFrameInfo,
    done: &Block<dyn Fn(*mut NSString)>,
) {
    let done = done.copy();
    let default = default.map(|d| d.to_string()).unwrap_or_default();
    sheet(wv, msg, frame, true, Some(default), move |ok, text| match text.filter(|_| ok) {
        Some(t) => done.call((Retained::as_ptr(&t).cast_mut(),)),
        None => done.call((std::ptr::null_mut(),)),
    });
}

/// One native sheet. `answer` must run exactly once — WebKit throws when a
/// dialog's handler is dropped unanswered — so with no window it says no.
fn sheet(
    wv: &WKWebView,
    msg: &NSString,
    frame: &WKFrameInfo,
    cancel: bool,
    input: Option<String>,
    answer: impl Fn(bool, Option<Retained<NSString>>) + 'static,
) {
    let mtm = MainThreadMarker::from(wv);
    // A hidden-window test answers for the user: "no", or yes with this text.
    #[cfg(debug_assertions)]
    if let Ok(t) = std::env::var("MULPEX_TEST_DIALOGS") {
        eprintln!("[webview] dialog {msg}");
        return answer(t != "no", input.map(|_| NSString::from_str(&t)));
    }
    let Some(window) = wv.window() else {
        return answer(false, None);
    };
    let alert = NSAlert::new(mtm);
    let host = unsafe { frame.securityOrigin().host() }.to_string();
    if !host.is_empty() && host != "localhost" {
        alert.setMessageText(&NSString::from_str(&host));
        alert.setInformativeText(msg);
    } else {
        alert.setMessageText(msg);
    }
    alert.addButtonWithTitle(&NSString::from_str("OK"));
    if cancel {
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    }
    let field = input.map(|text| {
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(260.0, 24.0));
        let f = NSTextField::initWithFrame(NSTextField::alloc(mtm), rect);
        f.setStringValue(&NSString::from_str(&text));
        alert.setAccessoryView(Some(&f));
        alert.window().setInitialFirstResponder(Some(&f));
        f
    });
    let handler = RcBlock::new(move |r: NSModalResponse| {
        answer(r == NSAlertFirstButtonReturn, field.as_ref().map(|f| f.stringValue()));
    });
    alert.beginSheetModalForWindow_completionHandler(&window, Some(&handler));
}
