//! The iPhone's sign-in sheet (ASWebAuthenticationSession): it shows the hub's sign-in over the app and comes back
//! with the address the hub sent it to once that has the app's scheme. The system hands that address to the app that
//! opened the sheet and to no other, so another app that claims the same scheme never sees the code (RFC 8252 §8.1);
//! PKCE makes a code worthless without the verifier the app keeps (`hub.rs`).

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_authentication_services::{
    ASPresentationAnchor, ASWebAuthenticationPresentationContextProviding,
    ASWebAuthenticationSession, ASWebAuthenticationSessionCallback,
    ASWebAuthenticationSessionErrorCode,
};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_ui_kit::{UIApplication, UIWindowScene};
use std::cell::RefCell;
use std::sync::mpsc;

/// The app's own address, which it registers with the hub: the reverse-domain form of a private-use scheme, from the
/// app's identifier (RFC 8252 §7.1), `app.spanwire.ios:/callback`.
pub fn redirect(app: &tauri::AppHandle) -> String {
    format!("{}:/callback", app.config().identifier)
}

define_class!(
    /// Tells the sheet which window to show itself over: the app's.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpanwireSignInAnchor"]
    struct Anchor;

    unsafe impl NSObjectProtocol for Anchor {}

    unsafe impl ASWebAuthenticationPresentationContextProviding for Anchor {
        #[unsafe(method_id(presentationAnchorForWebAuthenticationSession:))]
        fn anchor(&self, _session: &ASWebAuthenticationSession) -> Retained<ASPresentationAnchor> {
            window(self.mtm())
        }
    }
);

impl Anchor {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

/// The app's window: the key window of its first window scene.
fn window(mtm: MainThreadMarker) -> Retained<ASPresentationAnchor> {
    let app = UIApplication::sharedApplication(mtm);
    let scenes = app.connectedScenes();
    for scene in scenes.iter() {
        if let Ok(scene) = scene.downcast::<UIWindowScene>() {
            let key = scene.keyWindow();
            if let Some(w) = key.or_else(|| scene.windows().firstObject()) {
                return w.into_super().into_super().into_super();
            }
        }
    }
    // No window yet: the sheet then says it has nothing to show over, and the sign-in ends with that error.
    NSObject::new()
}

thread_local! {
    /// The sheet that is open and its anchor, kept until it comes back: the system holds neither.
    static OPEN: RefCell<Option<(Retained<ASWebAuthenticationSession>, Retained<Anchor>)>> =
        const { RefCell::new(None) };
}

/// Shows the sheet at `url` until it comes to an address with `scheme`; returns that address. Waits, so it is called
/// off the main thread, where the sheet runs.
pub fn show(app: &tauri::AppHandle, url: &str, scheme: &str) -> Result<String, String> {
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    let (url, scheme) = (url.to_string(), scheme.to_string());
    app.run_on_main_thread(move || {
        let mtm = MainThreadMarker::new().expect("on the main thread");
        if let Err(e) = start(mtm, &url, &scheme, tx.clone()) {
            let _ = tx.send(Err(e));
        }
    })
    .map_err(|e| e.to_string())?;
    rx.recv()
        .map_err(|_| "the sign-in sheet closed".to_string())?
}

fn start(
    mtm: MainThreadMarker,
    url: &str,
    scheme: &str,
    tx: mpsc::Sender<Result<String, String>>,
) -> Result<(), String> {
    if OPEN.with(|o| o.borrow().is_some()) {
        return Err("a sign-in is open already".into());
    }
    let url = NSURL::URLWithString(&NSString::from_str(url)).ok_or("not an address")?;
    let done = RcBlock::new(move |came: *mut NSURL, error: *mut NSError| {
        OPEN.with(|o| o.borrow_mut().take());
        let came = unsafe { came.as_ref() };
        let error = unsafe { error.as_ref() };
        let result = match (came.and_then(|u| u.absoluteString()), error) {
            (Some(address), None) => Ok(address.to_string()),
            (_, Some(e)) if e.code() == ASWebAuthenticationSessionErrorCode::CanceledLogin.0 => {
                Err("sign-in was cancelled".to_string())
            }
            (_, Some(e)) => Err(format!(
                "the sign-in sheet failed: {}",
                e.localizedDescription()
            )),
            (None, None) => Err("the sign-in came back without an address".to_string()),
        };
        let _ = tx.send(result);
    });
    let session = unsafe {
        let callback = ASWebAuthenticationSessionCallback::callbackWithCustomScheme(
            &NSString::from_str(scheme),
        );
        ASWebAuthenticationSession::initWithURL_callback_completionHandler(
            ASWebAuthenticationSession::alloc(),
            &url,
            &callback,
            RcBlock::as_ptr(&done),
        )
    };
    let anchor = Anchor::new(mtm);
    unsafe {
        session.setPresentationContextProvider(Some(ProtocolObject::from_ref(&*anchor)));
        // The sheet shares no cookies with Safari: the app keeps its own tokens, and the system asks no "wants to use
        // … to sign in" question first.
        session.setPrefersEphemeralWebBrowserSession(true);
    }
    OPEN.with(|o| *o.borrow_mut() = Some((session.clone(), anchor)));
    if !unsafe { session.start() } {
        OPEN.with(|o| o.borrow_mut().take());
        return Err("the sign-in sheet could not open".into());
    }
    Ok(())
}
