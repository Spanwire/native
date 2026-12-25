//! Notifications through Apple's push service (APNs) on the iPhone: the app's half (Spanwire/spanwire#464, step 3).
//!
//! Off unless the app is built with the `apple-push` feature, which needs the `aps-environment` entitlement and so a
//! paid Apple Developer team; without it there is no command and the page sees no `hub.push`. The hub's half isn't
//! there yet: the app gives the hub its device token at `/api/v1/me/push/apple`, which the hub has to add next to its
//! Web Push devices (`/me/push/devices`), with a sender for APNs. Until then turning push on ends in the hub's 404.
//!
//! Apple's side is behind [`Apple`]: on the iPhone it asks the person, registers with APNs and waits for the device
//! token (`apple`); the tests use a fake. The hub's side is behind [`Api`], so the tests need no signed-in hub.

// Only the iPhone's commands call it.
#![cfg_attr(not(target_os = "ios"), allow(dead_code))]

use serde_json::{json, Value};

/// Where the app tells the hub its device token, and takes it back. Proposed: the hub has no such path yet.
pub const DEVICES: &str = "/api/v1/me/push/apple";

/// Apple's push service as the app sees it: permission, then the device's token.
pub trait Apple: Send + Sync {
    /// Asks the person to allow notifications (once; iOS remembers the answer), registers with APNs and returns the
    /// device token. An error when the person said no or APNs gave no token.
    fn token(&self) -> Result<Vec<u8>, String>;
}

/// The hub's API as the app calls it (`Hub::request`): `{ status, body }`.
pub trait Api {
    fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String>;
}

impl Api for crate::hub::Hub {
    fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        crate::hub::Hub::request(self, method, path, body)
    }
}

/// Which APNs the token is for: a development build is signed for the sandbox, a release for production.
pub const ENVIRONMENT: &str = if cfg!(debug_assertions) {
    "development"
} else {
    "production"
};

/// The token as APNs takes it in a request's path: lower-case hex.
pub fn hex(token: &[u8]) -> String {
    token.iter().map(|b| format!("{b:02x}")).collect()
}

/// Turns push on for this iPhone: the token from Apple, then to the hub with the language its notifications are
/// written in. Returns the token, so the page can show which device it is.
pub fn turn_on(apple: &dyn Apple, hub: &dyn Api, lang: &str) -> Result<String, String> {
    if !matches!(lang, "en" | "de") {
        return Err(format!("no such language: {lang}"));
    }
    let token = hex(&apple.token()?);
    let body = json!({ "token": token, "environment": ENVIRONMENT, "lang": lang });
    done(hub.request("POST", DEVICES, Some(body))?)?;
    Ok(token)
}

/// Turns push off for this iPhone: the hub forgets its token. Asks Apple for the token again, which it gives without
/// asking the person once they allowed notifications.
pub fn turn_off(apple: &dyn Apple, hub: &dyn Api) -> Result<(), String> {
    let token = hex(&apple.token()?);
    done(hub.request("DELETE", DEVICES, Some(json!({ "token": token })))?)
}

/// The hub's answer as a result: any 2xx is done, anything else its `error`, or its status.
fn done(reply: Value) -> Result<(), String> {
    let status = reply["status"].as_u64().unwrap_or(0);
    if (200..300).contains(&status) {
        return Ok(());
    }
    Err(reply["body"]["error"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| format!("the hub answered {status}")))
}

/// Apple's push service on the iPhone, through UIKit and UserNotifications.
#[cfg(target_os = "ios")]
pub mod apple {
    use block2::RcBlock;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
    use objc2::{class, msg_send, sel};
    use std::ffi::c_void;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Mutex, Once};
    use std::time::Duration;

    /// The device token, or why there is none.
    type Token = Result<Vec<u8>, String>;

    /// Who waits for the token: set while `token` runs, answered by the app delegate's callbacks.
    static WAITING: Mutex<Option<Sender<Token>>> = Mutex::new(None);
    static CALLBACKS: Once = Once::new();

    /// The real one: the app's main thread does UIKit's part.
    pub struct Device(pub tauri::AppHandle);

    impl super::Apple for Device {
        fn token(&self) -> Result<Vec<u8>, String> {
            let (tx, rx) = channel();
            *WAITING.lock().unwrap() = Some(tx.clone());
            self.0
                .run_on_main_thread(move || ask_and_register(tx))
                .map_err(|e| e.to_string())?;
            let got = rx
                .recv_timeout(Duration::from_secs(60))
                .map_err(|_| "Apple gave no device token in time".to_string());
            *WAITING.lock().unwrap() = None;
            got?
        }
    }

    fn answer(result: Token) {
        if let Some(tx) = WAITING.lock().unwrap().take() {
            let _ = tx.send(result);
        }
    }

    /// Asks for alerts, sounds and badges; once allowed, registers with APNs. Runs on the main thread.
    fn ask_and_register(tx: Sender<Token>) {
        CALLBACKS.call_once(add_callbacks);
        let asked = RcBlock::new(move |granted: Bool, _error: *mut AnyObject| {
            if !granted.as_bool() {
                let _ = tx.send(Err("notifications are not allowed for Spanwire".into()));
                return;
            }
            // registerForRemoteNotifications is UIKit's, so back on the main thread.
            let main = RcBlock::new(|| unsafe {
                let app: *mut AnyObject = msg_send![class!(UIApplication), sharedApplication];
                let _: () = msg_send![app, registerForRemoteNotifications];
            });
            unsafe {
                let queue: *mut AnyObject = msg_send![class!(NSOperationQueue), mainQueue];
                let _: () = msg_send![queue, addOperationWithBlock: &*main];
            }
        });
        unsafe {
            let center: *mut AnyObject =
                msg_send![class!(UNUserNotificationCenter), currentNotificationCenter];
            // UNAuthorizationOptionBadge | Sound | Alert
            let options: usize = 1 | 2 | 4;
            let _: () = msg_send![center, requestAuthorizationWithOptions: options, completionHandler: &*asked];
        }
    }

    /// APNs answers the app's delegate, which is Tauri's: the two callbacks are added to its class, once.
    fn add_callbacks() {
        unsafe {
            let app: *mut AnyObject = msg_send![class!(UIApplication), sharedApplication];
            let delegate: *mut AnyObject = msg_send![app, delegate];
            let Some(delegate) = delegate.as_ref() else {
                return;
            };
            let cls = delegate.class() as *const AnyClass as *mut AnyClass;
            let types = c"v@:@@";
            objc2::ffi::class_addMethod(
                cls,
                sel!(application:didRegisterForRemoteNotificationsWithDeviceToken:),
                std::mem::transmute::<
                    extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject),
                    objc2::runtime::Imp,
                >(registered),
                types.as_ptr(),
            );
            objc2::ffi::class_addMethod(
                cls,
                sel!(application:didFailToRegisterForRemoteNotificationsWithError:),
                std::mem::transmute::<
                    extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject),
                    objc2::runtime::Imp,
                >(failed),
                types.as_ptr(),
            );
        }
    }

    extern "C-unwind" fn registered(
        _: *mut AnyObject,
        _: Sel,
        _: *mut AnyObject,
        token: *mut AnyObject,
    ) {
        let bytes = unsafe {
            let Some(token) = token.as_ref() else {
                return answer(Err("APNs gave an empty token".into()));
            };
            let len: usize = msg_send![token, length];
            let ptr: *const c_void = msg_send![token, bytes];
            std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec()
        };
        answer(Ok(bytes));
    }

    extern "C-unwind" fn failed(
        _: *mut AnyObject,
        _: Sel,
        _: *mut AnyObject,
        error: *mut AnyObject,
    ) {
        let message = unsafe {
            error.as_ref().map(|e| {
                let text: *mut objc2_foundation::NSString = msg_send![e, localizedDescription];
                text.as_ref().map(|t| t.to_string()).unwrap_or_default()
            })
        };
        answer(Err(format!(
            "APNs refused to register: {}",
            message.unwrap_or_default()
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Apple's push service, faked: a token, or a refusal.
    struct FakeApple(Result<Vec<u8>, String>);

    impl Apple for FakeApple {
        fn token(&self) -> Result<Vec<u8>, String> {
            self.0.clone()
        }
    }

    /// The hub, faked: what it was asked, and one answer for everything.
    struct FakeHub {
        asked: RefCell<Vec<(String, String, Option<Value>)>>,
        reply: Value,
    }

    impl FakeHub {
        fn answering(status: u64, body: Value) -> Self {
            FakeHub {
                asked: RefCell::new(vec![]),
                reply: json!({ "status": status, "body": body }),
            }
        }
    }

    impl Api for FakeHub {
        fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
            self.asked
                .borrow_mut()
                .push((method.into(), path.into(), body));
            Ok(self.reply.clone())
        }
    }

    #[test]
    fn turning_push_on_gives_the_hub_the_token_from_apple() {
        let hub = FakeHub::answering(204, Value::Null);
        let token = turn_on(&FakeApple(Ok(vec![0x0a, 0xff, 0x01])), &hub, "de").unwrap();
        assert_eq!(token, "0aff01");
        let asked = hub.asked.borrow();
        assert_eq!(asked.len(), 1);
        let (method, path, body) = &asked[0];
        assert_eq!((method.as_str(), path.as_str()), ("POST", DEVICES));
        assert_eq!(
            body.as_ref().unwrap(),
            &json!({ "token": "0aff01", "environment": "development", "lang": "de" })
        );
    }

    #[test]
    fn when_the_person_says_no_the_hub_is_not_asked() {
        let hub = FakeHub::answering(204, Value::Null);
        let refused = FakeApple(Err("notifications are not allowed for Spanwire".into()));
        assert_eq!(
            turn_on(&refused, &hub, "en"),
            Err("notifications are not allowed for Spanwire".into())
        );
        assert!(hub.asked.borrow().is_empty());
    }

    #[test]
    fn the_hub_s_refusal_is_the_error() {
        let apple = FakeApple(Ok(vec![1]));
        let missing = FakeHub::answering(404, json!({ "error": "not found" }));
        assert_eq!(turn_on(&apple, &missing, "en"), Err("not found".into()));
        let bare = FakeHub::answering(500, Value::Null);
        assert_eq!(
            turn_on(&apple, &bare, "en"),
            Err("the hub answered 500".into())
        );
    }

    #[test]
    fn only_the_languages_the_hub_writes_in() {
        let hub = FakeHub::answering(204, Value::Null);
        assert!(turn_on(&FakeApple(Ok(vec![1])), &hub, "fr").is_err());
        assert!(hub.asked.borrow().is_empty());
    }

    #[test]
    fn turning_push_off_takes_the_token_back() {
        let hub = FakeHub::answering(200, json!({ "removed": true }));
        turn_off(&FakeApple(Ok(vec![0xab])), &hub).unwrap();
        let asked = hub.asked.borrow();
        assert_eq!(asked[0].0, "DELETE");
        assert_eq!(asked[0].1, DEVICES);
        assert_eq!(asked[0].2, Some(json!({ "token": "ab" })));
    }
}
