//! The text size the person chose on the iPhone (Settings, Display & Brightness, Text Size; Accessibility, Larger
//! Text), for the page (Spanwire/spanwire#465). The web UI sizes its text in pixels, which Dynamic Type doesn't reach,
//! and WKWebView's page zoom scales the page on iOS without laying it out again, so the app tells the page the size as
//! a share of the default (bridge.js: `--spanwire-text-size` on `<html>`), and the web UI's own CSS applies it. The app
//! adds no styles.

#[cfg(target_os = "ios")]
use {
    block2::RcBlock,
    objc2::rc::Retained,
    objc2::runtime::AnyObject,
    objc2::{class, msg_send},
    objc2_foundation::NSString,
    std::ptr::NonNull,
    tauri::Emitter,
};

/// The text size as a share of the default: the size of body text in that category over the default's (17 pt,
/// "Large"), capped at the first of the accessibility sizes, where a phone's page still has room for its words. Pure,
/// so it's tested on a computer too.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub fn scale(category: &str) -> f64 {
    let points = match category.trim_start_matches("UICTContentSizeCategory") {
        "XS" => 14.0,
        "S" => 15.0,
        "M" => 16.0,
        "L" => 17.0,
        "XL" => 19.0,
        "XXL" => 21.0,
        "XXXL" => 23.0,
        c if c.starts_with("Accessibility") => 28.0,
        _ => 17.0,
    };
    points / 17.0
}

/// The person's text size now, as a share of the default. Runs on the main thread (UIKit).
#[cfg(target_os = "ios")]
pub fn text_size() -> f64 {
    unsafe {
        let app: *mut AnyObject = msg_send![class!(UIApplication), sharedApplication];
        let Some(app) = app.as_ref() else {
            return 1.0;
        };
        let name: Option<Retained<NSString>> = msg_send![app, preferredContentSizeCategory];
        scale(&name.map(|n| n.to_string()).unwrap_or_default())
    }
}

/// Tells the page (`phone:text-size`) each time the person changes the text size while the app runs.
#[cfg(target_os = "ios")]
pub fn watch(app: tauri::AppHandle) {
    let changed = RcBlock::new(move |_note: NonNull<AnyObject>| {
        let _ = app.emit("phone:text-size", text_size());
    });
    unsafe {
        let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
        let queue: *mut AnyObject = msg_send![class!(NSOperationQueue), mainQueue];
        let name = NSString::from_str("UIContentSizeCategoryDidChangeNotification");
        let nothing: *const AnyObject = std::ptr::null();
        // The center keeps the observer for the app's lifetime; it's never removed.
        let _token: *mut AnyObject = msg_send![
            center,
            addObserverForName: &*name,
            object: nothing,
            queue: queue,
            usingBlock: &*changed
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::scale;

    #[test]
    fn the_default_text_size_is_the_page_s_own() {
        assert_eq!(scale("UICTContentSizeCategoryL"), 1.0);
        assert_eq!(scale("something new"), 1.0);
    }

    #[test]
    fn larger_text_is_a_larger_share_up_to_a_limit() {
        assert!(scale("UICTContentSizeCategoryXS") < 1.0);
        assert!(scale("UICTContentSizeCategoryXXXL") > scale("UICTContentSizeCategoryXL"));
        assert_eq!(
            scale("UICTContentSizeCategoryAccessibilityXXXL"),
            scale("UICTContentSizeCategoryAccessibilityM")
        );
    }
}
