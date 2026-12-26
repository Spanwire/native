//! Notifications through Apple's push service (APNs) on the iPhone: the app's half (Spanwire/spanwire#464, step 3).
//!
//! Off unless the app is built with the `apple-push` feature, which needs the `aps-environment` entitlement and so a
//! paid Apple Developer team; without it there is no command and the page sees no `hub.push`. The hub's half is
//! Spanwire/spanwire#510 (ADR 0103): the app gives the hub its device token at `/api/v1/me/push/apple`, again at each
//! start while notifications are on, and opens the path a tapped notification carries (`url`) in the page.
//!
//! Apple's side is behind [`Apple`]: on the iPhone it asks the person, registers with APNs and waits for the device
//! token, and says which APNs the build's token is for (`apple`); the tests use a fake. The hub's side is behind
//! [`Api`], so the tests need no signed-in hub, and what the app remembers is behind [`Memory`].

// Only the iPhone's commands call it.
#![cfg_attr(not(target_os = "ios"), allow(dead_code))]

use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Mutex;

/// Where the app tells the hub its device token, and takes it back (Spanwire/spanwire#510).
pub const DEVICES: &str = "/api/v1/me/push/apple";

/// Apple's push service as the app sees it: permission, then the device's token, for one of APNs' two hosts.
pub trait Apple: Send + Sync {
    /// Asks the person to allow notifications (once; iOS remembers the answer), registers with APNs and returns the
    /// device token. An error when the person said no or APNs gave no token.
    fn token(&self) -> Result<Vec<u8>, String>;
    /// Which APNs the token is for, `development` or `production`: the `aps-environment` the build is signed with.
    fn environment(&self) -> Result<String, String>;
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

/// What the app remembers between starts: whether notifications are on, and in which language.
pub trait Memory {
    fn lang(&self) -> Option<String>;
    fn remember(&self, lang: Option<&str>) -> Result<(), String>;
}

/// The memory as a file in the app's own data folder, holding the language while notifications are on.
pub struct File(pub PathBuf);

impl Memory for File {
    fn lang(&self) -> Option<String> {
        let lang = std::fs::read_to_string(&self.0).ok()?;
        let lang = lang.trim();
        matches!(lang, "en" | "de").then(|| lang.to_string())
    }

    fn remember(&self, lang: Option<&str>) -> Result<(), String> {
        let done = match lang {
            Some(lang) => self
                .0
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|_| std::fs::write(&self.0, lang)),
            None => match std::fs::remove_file(&self.0) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            },
        };
        done.map_err(|e| e.to_string())
    }
}

/// The `aps-environment` in the provisioning profile the app was signed with (`embedded.mobileprovision`, a signed
/// plist), which is the entitlement Apple's token follows. A build from the App Store or TestFlight has no profile in
/// it and is always `production`; the simulator has none either and gets the sandbox's tokens, `development`.
pub fn aps_environment(profile: Option<&[u8]>, simulator: bool) -> Result<String, String> {
    let Some(profile) = profile else {
        return Ok(if simulator {
            "development"
        } else {
            "production"
        }
        .into());
    };
    let text = String::from_utf8_lossy(profile);
    let after = text
        .split_once("<key>aps-environment</key>")
        .map(|(_, after)| after.trim_start())
        .ok_or("the app is signed without the aps-environment entitlement")?;
    let value = after
        .strip_prefix("<string>")
        .and_then(|v| v.split_once("</string>"))
        .map(|(v, _)| v.trim());
    match value {
        Some(env @ ("development" | "production")) => Ok(env.into()),
        _ => Err(
            "the app's aps-environment entitlement is neither development nor production".into(),
        ),
    }
}

/// The token as APNs takes it in a request's path: lower-case hex.
pub fn hex(token: &[u8]) -> String {
    token.iter().map(|b| format!("{b:02x}")).collect()
}

/// Turns push on for this iPhone: the token from Apple, then to the hub with the APNs it is for and the language its
/// notifications are written in, and remembers it for the next start. Returns the token, so the page can show which
/// device it is.
pub fn turn_on(
    apple: &dyn Apple,
    hub: &dyn Api,
    memory: &dyn Memory,
    lang: &str,
) -> Result<String, String> {
    if !matches!(lang, "en" | "de") {
        return Err(format!("no such language: {lang}"));
    }
    let token = hex(&apple.token()?);
    let body = json!({ "token": token, "environment": apple.environment()?, "lang": lang });
    done(hub.request("POST", DEVICES, Some(body))?)?;
    memory.remember(Some(lang))?;
    Ok(token)
}

/// Turns push off for this iPhone: the hub forgets its token, the app that it was on. Asks Apple for the token again,
/// which it gives without asking the person once they allowed notifications.
pub fn turn_off(apple: &dyn Apple, hub: &dyn Api, memory: &dyn Memory) -> Result<(), String> {
    let token = hex(&apple.token()?);
    done(hub.request("DELETE", DEVICES, Some(json!({ "token": token })))?)?;
    memory.remember(None)
}

/// At each start while notifications are on: the token again, since Apple may have changed it and the hub drops one
/// Apple no longer knows. `None` when they are off.
pub fn again(
    apple: &dyn Apple,
    hub: &dyn Api,
    memory: &dyn Memory,
) -> Option<Result<String, String>> {
    let lang = memory.lang()?;
    Some(turn_on(apple, hub, memory, &lang))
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

/// The path a tapped notification's `url` names, when the page may open it: one of the page's own paths, starting
/// with a single `/`. Not `//host` or `/\host`, which a browser takes for another site, nor a whole address, nor
/// anything with spaces or control characters.
pub fn openable(url: &str) -> Option<&str> {
    let rest = url.strip_prefix('/')?;
    if rest.starts_with(['/', '\\']) || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    Some(url)
}

/// The path of the last tapped notification, until the page takes it: a tap that starts the app comes before the
/// page is there to hear of it.
static OPENED: Mutex<Option<String>> = Mutex::new(None);

/// A notification was tapped: keeps its path for the page, when it may open it. Whether it did.
pub fn tapped(url: Option<&str>) -> bool {
    let Some(path) = url.and_then(openable) else {
        return false;
    };
    *OPENED.lock().unwrap() = Some(path.to_string());
    true
}

/// The path to open, once.
pub fn take_opened() -> Option<String> {
    OPENED.lock().unwrap().take()
}

/// Apple's push service on the iPhone, through UIKit and UserNotifications.
#[cfg(target_os = "ios")]
pub mod apple {
    use block2::{Block, RcBlock};
    use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
    use objc2::{class, msg_send, sel};
    use objc2_foundation::NSString;
    use std::ffi::c_void;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Mutex, Once, OnceLock};
    use std::time::Duration;
    use tauri::Emitter;

    // UNUserNotificationCenter and its delegate's types.
    #[link(name = "UserNotifications", kind = "framework")]
    extern "C" {}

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

        fn environment(&self) -> Result<String, String> {
            let profile = std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.parent()?.join("embedded.mobileprovision")))
                .and_then(|path| std::fs::read(path).ok());
            super::aps_environment(profile.as_deref(), cfg!(target_abi = "sim"))
        }
    }

    /// The app, for telling the page of a tap.
    static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

    /// At start, on the main thread, before the app has finished launching: the app's delegate becomes the
    /// notification center's, so a tap that starts the app reaches it too, and a notification shows while the app is
    /// open. `active` runs once the app is first active: before, the keychain may not answer yet.
    pub fn start(app: tauri::AppHandle, active: impl FnOnce() + Send + 'static) {
        let _ = APP.set(app);
        CALLBACKS.call_once(add_callbacks);
        unsafe {
            let ui: *mut AnyObject = msg_send![class!(UIApplication), sharedApplication];
            let delegate: *mut AnyObject = msg_send![ui, delegate];
            let center: *mut AnyObject =
                msg_send![class!(UNUserNotificationCenter), currentNotificationCenter];
            let _: () = msg_send![center, setDelegate: delegate];
        }
        let once = Mutex::new(Some(active));
        let became = RcBlock::new(move |_note: std::ptr::NonNull<AnyObject>| {
            if let Some(active) = once.lock().unwrap().take() {
                std::thread::spawn(active);
            }
        });
        unsafe {
            let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
            let queue: *mut AnyObject = msg_send![class!(NSOperationQueue), mainQueue];
            let name = NSString::from_str("UIApplicationDidBecomeActiveNotification");
            let nothing: *const AnyObject = std::ptr::null();
            // Kept for the app's lifetime; after the first time it does nothing.
            let _token: *mut AnyObject = msg_send![
                center,
                addObserverForName: &*name,
                object: nothing,
                queue: queue,
                usingBlock: &*became
            ];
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
            let options: usize = (1 << 0) | (1 << 1) | (1 << 2);
            let _: () = msg_send![center, requestAuthorizationWithOptions: options, completionHandler: &*asked];
        }
    }

    /// APNs and the notification center answer the app's delegate, which is Tauri's: the callbacks are added to its
    /// class, once.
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
            let with_handler = c"v@:@@@?";
            objc2::ffi::class_addMethod(
                cls,
                sel!(userNotificationCenter:willPresentNotification:withCompletionHandler:),
                std::mem::transmute::<
                    extern "C-unwind" fn(
                        *mut AnyObject,
                        Sel,
                        *mut AnyObject,
                        *mut AnyObject,
                        *mut Block<dyn Fn(usize)>,
                    ),
                    objc2::runtime::Imp,
                >(will_present),
                with_handler.as_ptr(),
            );
            objc2::ffi::class_addMethod(
                cls,
                sel!(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:),
                std::mem::transmute::<
                    extern "C-unwind" fn(
                        *mut AnyObject,
                        Sel,
                        *mut AnyObject,
                        *mut AnyObject,
                        *mut Block<dyn Fn()>,
                    ),
                    objc2::runtime::Imp,
                >(did_receive),
                with_handler.as_ptr(),
            );
        }
    }

    /// A notification while the app is open: shown as a banner, in the list, with its sound, as when it is closed.
    extern "C-unwind" fn will_present(
        _: *mut AnyObject,
        _: Sel,
        _: *mut AnyObject,
        _: *mut AnyObject,
        handler: *mut Block<dyn Fn(usize)>,
    ) {
        // UNNotificationPresentationOptionSound | List | Banner
        let options: usize = (1 << 1) | (1 << 3) | (1 << 4);
        if let Some(handler) = unsafe { handler.as_ref() } {
            handler.call((options,));
        }
    }

    /// A tapped notification: its `url` is kept for the page, which is told; the page takes it when it is there.
    extern "C-unwind" fn did_receive(
        _: *mut AnyObject,
        _: Sel,
        _: *mut AnyObject,
        response: *mut AnyObject,
        handler: *mut Block<dyn Fn()>,
    ) {
        let url = unsafe {
            response.as_ref().and_then(|response| {
                let notification: *mut AnyObject = msg_send![response, notification];
                let request: *mut AnyObject = msg_send![notification, request];
                let content: *mut AnyObject = msg_send![request, content];
                let info: *mut AnyObject = msg_send![content, userInfo];
                let key = NSString::from_str("url");
                let value: *mut AnyObject = msg_send![info, objectForKey: &*key];
                let value = value.as_ref()?;
                let is_text: bool = msg_send![value, isKindOfClass: class!(NSString)];
                is_text.then(|| (*(value as *const AnyObject as *const NSString)).to_string())
            })
        };
        if super::tapped(url.as_deref()) {
            if let Some(app) = APP.get() {
                let _ = app.emit("push:opened", ());
            }
        }
        if let Some(handler) = unsafe { handler.as_ref() } {
            handler.call(());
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

    /// Apple's push service, faked: a token or a refusal, for one of APNs' hosts.
    struct FakeApple(Result<Vec<u8>, String>, &'static str);

    impl Apple for FakeApple {
        fn token(&self) -> Result<Vec<u8>, String> {
            self.0.clone()
        }
        fn environment(&self) -> Result<String, String> {
            aps_environment(Some(profile(self.1).as_bytes()), false)
        }
    }

    fn apple(token: &[u8]) -> FakeApple {
        FakeApple(Ok(token.to_vec()), "development")
    }

    /// A provisioning profile as Xcode embeds it: the plist between the signature's bytes.
    fn profile(environment: &str) -> String {
        format!(
            "0\u{80}\u{6}\t*\u{86}H<?xml version=\"1.0\"?>\n<plist version=\"1.0\">\n<dict>\n\t<key>Entitlements</key>\n\t<dict>\n\
             \t\t<key>application-identifier</key>\n\t\t<string>TEAM.app.spanwire.ios</string>\n\
             \t\t<key>aps-environment</key>\n\t\t<string>{environment}</string>\n\t</dict>\n</dict>\n</plist>\u{a0}\u{82}"
        )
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

    /// What the app remembers, in memory.
    #[derive(Default)]
    struct Remembered(RefCell<Option<String>>);

    impl Memory for Remembered {
        fn lang(&self) -> Option<String> {
            self.0.borrow().clone()
        }
        fn remember(&self, lang: Option<&str>) -> Result<(), String> {
            *self.0.borrow_mut() = lang.map(str::to_string);
            Ok(())
        }
    }

    #[test]
    fn turning_push_on_gives_the_hub_the_token_from_apple_and_remembers_it() {
        let hub = FakeHub::answering(201, json!({ "id": "d1" }));
        let memory = Remembered::default();
        let token = turn_on(&apple(&[0x0a, 0xff, 0x01]), &hub, &memory, "de").unwrap();
        assert_eq!(token, "0aff01");
        let asked = hub.asked.borrow();
        assert_eq!(asked.len(), 1);
        let (method, path, body) = &asked[0];
        assert_eq!((method.as_str(), path.as_str()), ("POST", DEVICES));
        assert_eq!(
            body.as_ref().unwrap(),
            &json!({ "token": "0aff01", "environment": "development", "lang": "de" })
        );
        assert_eq!(memory.lang().as_deref(), Some("de"));
    }

    #[test]
    fn the_environment_sent_is_the_one_the_build_is_signed_with() {
        for environment in ["development", "production"] {
            let hub = FakeHub::answering(201, Value::Null);
            let signed = FakeApple(Ok(vec![1]), environment);
            turn_on(&signed, &hub, &Remembered::default(), "en").unwrap();
            assert_eq!(
                hub.asked.borrow()[0].2.as_ref().unwrap()["environment"],
                environment
            );
        }
    }

    #[test]
    fn the_environment_comes_from_the_signed_profile() {
        let read = |env: &str| aps_environment(Some(profile(env).as_bytes()), false);
        assert_eq!(read("development"), Ok("development".into()));
        assert_eq!(read("production"), Ok("production".into()));
        assert!(read("staging").is_err());
        let without = "<plist><dict><key>Entitlements</key><dict></dict></dict></plist>";
        assert_eq!(
            aps_environment(Some(without.as_bytes()), false),
            Err("the app is signed without the aps-environment entitlement".into())
        );
    }

    #[test]
    fn without_a_profile_the_app_store_s_build_is_production_and_the_simulator_s_development() {
        assert_eq!(aps_environment(None, false), Ok("production".into()));
        assert_eq!(aps_environment(None, true), Ok("development".into()));
    }

    #[test]
    fn a_build_signed_without_the_entitlement_sends_nothing() {
        let hub = FakeHub::answering(201, Value::Null);
        let memory = Remembered::default();
        let unsigned = FakeApple(Ok(vec![1]), "none");
        assert!(turn_on(&unsigned, &hub, &memory, "en").is_err());
        assert!(hub.asked.borrow().is_empty());
        assert_eq!(memory.lang(), None);
    }

    #[test]
    fn when_the_person_says_no_the_hub_is_not_asked() {
        let hub = FakeHub::answering(201, Value::Null);
        let refused = FakeApple(
            Err("notifications are not allowed for Spanwire".into()),
            "development",
        );
        assert_eq!(
            turn_on(&refused, &hub, &Remembered::default(), "en"),
            Err("notifications are not allowed for Spanwire".into())
        );
        assert!(hub.asked.borrow().is_empty());
    }

    #[test]
    fn the_hub_s_refusal_is_the_error_and_nothing_is_remembered() {
        let memory = Remembered::default();
        let missing = FakeHub::answering(404, json!({ "error": "not found" }));
        assert_eq!(
            turn_on(&apple(&[1]), &missing, &memory, "en"),
            Err("not found".into())
        );
        let bare = FakeHub::answering(500, Value::Null);
        assert_eq!(
            turn_on(&apple(&[1]), &bare, &memory, "en"),
            Err("the hub answered 500".into())
        );
        assert_eq!(memory.lang(), None);
    }

    #[test]
    fn only_the_languages_the_hub_writes_in() {
        let hub = FakeHub::answering(201, Value::Null);
        assert!(turn_on(&apple(&[1]), &hub, &Remembered::default(), "fr").is_err());
        assert!(hub.asked.borrow().is_empty());
    }

    #[test]
    fn turning_push_off_takes_the_token_back_and_forgets_it() {
        let hub = FakeHub::answering(200, json!({ "removed": true }));
        let memory = Remembered(RefCell::new(Some("en".into())));
        turn_off(&apple(&[0xab]), &hub, &memory).unwrap();
        let asked = hub.asked.borrow();
        assert_eq!(asked[0].0, "DELETE");
        assert_eq!(asked[0].1, DEVICES);
        assert_eq!(asked[0].2, Some(json!({ "token": "ab" })));
        assert_eq!(memory.lang(), None);
    }

    #[test]
    fn at_each_start_the_token_goes_again_while_push_is_on() {
        let hub = FakeHub::answering(201, Value::Null);
        let memory = Remembered(RefCell::new(Some("de".into())));
        assert_eq!(again(&apple(&[0x0c]), &hub, &memory), Some(Ok("0c".into())));
        assert_eq!(
            hub.asked.borrow()[0].2,
            Some(json!({ "token": "0c", "environment": "development", "lang": "de" }))
        );
    }

    #[test]
    fn at_a_start_with_push_off_nothing_is_sent() {
        let hub = FakeHub::answering(201, Value::Null);
        assert_eq!(again(&apple(&[1]), &hub, &Remembered::default()), None);
        assert!(hub.asked.borrow().is_empty());
    }

    #[test]
    fn the_memory_is_a_file_that_is_gone_when_push_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let file = File(dir.path().join("push").join("apple"));
        assert_eq!(file.lang(), None);
        file.remember(Some("de")).unwrap();
        assert_eq!(file.lang().as_deref(), Some("de"));
        file.remember(None).unwrap();
        assert_eq!(file.lang(), None);
        file.remember(None).unwrap();
        std::fs::write(&file.0, "fr").unwrap();
        assert_eq!(file.lang(), None);
    }

    #[test]
    fn a_tap_opens_only_the_page_s_own_paths() {
        for ok in [
            "/",
            "/sessions/studio/abc-123",
            "/account",
            "/sessions/a?x=1#y",
        ] {
            assert_eq!(openable(ok), Some(ok), "{ok}");
        }
        for no in [
            "",
            "sessions/x",
            "//evil.example/x",
            "/\\evil.example",
            "https://evil.example/",
            "javascript:alert(1)",
            " /account",
            "/account\n",
            "/a b",
            "/a\u{0}",
        ] {
            assert_eq!(openable(no), None, "{no:?}");
        }
    }

    #[test]
    fn a_tapped_path_is_taken_once() {
        assert!(!tapped(None));
        assert!(!tapped(Some("//evil.example")));
        assert_eq!(take_opened(), None);
        assert!(tapped(Some("/sessions/studio/abc")));
        assert_eq!(take_opened().as_deref(), Some("/sessions/studio/abc"));
        assert_eq!(take_opened(), None);
    }
}
