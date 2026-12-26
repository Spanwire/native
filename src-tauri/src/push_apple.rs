//! Apple's push service on the iPhone, through UIKit and UserNotifications (push.rs's `Apple`), and the notification
//! center's delegate: notifications shown while the app is open, and the path of a tapped one for the page.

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
        let _: () =
            msg_send![center, requestAuthorizationWithOptions: options, completionHandler: &*asked];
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

extern "C-unwind" fn failed(_: *mut AnyObject, _: Sel, _: *mut AnyObject, error: *mut AnyObject) {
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
