//! [`DesktopAppleSignIn`]: Sign in with Apple on macOS through
//! `AuthenticationServices`.
//!
//! The controller, its delegate and the presentation anchor are main
//! thread objects: a call from another thread is queued on the main queue
//! and its answer awaited, never blocking the caller's thread on the main
//! thread. One sign-in runs at a time per process.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::{Mutex, Once, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::NSApplication;
use objc2_authentication_services::{
    ASAuthorization, ASAuthorizationAppleIDCredential, ASAuthorizationAppleIDProvider,
    ASAuthorizationAppleIDProviderCredentialRevokedNotification,
    ASAuthorizationAppleIDProviderCredentialState, ASAuthorizationController,
    ASAuthorizationControllerDelegate, ASAuthorizationControllerPresentationContextProviding,
    ASAuthorizationError, ASAuthorizationErrorDomain, ASAuthorizationRequest, ASAuthorizationScope,
    ASAuthorizationScopeEmail, ASAuthorizationScopeFullName, ASPresentationAnchor,
    ASUserDetectionStatus,
};
use objc2_foundation::{
    NSArray, NSBundle, NSData, NSError, NSNotification, NSNotificationCenter,
    NSPersonNameComponents, NSString,
};

use crate::{
    AppleIdCredential, AppleIdRequest, AppleIdScope, AppleSignIn, AppleSignInAvailability,
    AppleSignInError, CredentialRevoked, CredentialState, PersonName, RealUserStatus,
};

/// Backlog of revocation events per subscriber; older ones are dropped
/// when a subscriber does not read (one event already means "sign out").
const REVOCATION_BACKLOG: usize = 4;

/// macOS backend.
///
/// Needs a signed `.app` bundle whose provisioning profile carries the
/// Sign in with Apple capability and the
/// `com.apple.developer.applesignin` entitlement; outside a bundle
/// [`availability`](AppleSignIn::availability) reports
/// [`AppleSignInAvailability::NotBundled`] and calls fail with
/// [`AppleSignInError::Unavailable`]. The sheet is attached to the key
/// window (else the main window, else the first window).
///
/// Dropping a pending [`sign_in`](AppleSignIn::sign_in) future does not
/// close the sheet; the next call fails with
/// [`AppleSignInError::AlreadyInProgress`] until the user closes it.
#[derive(Debug, Clone, Copy, Default)]
pub struct DesktopAppleSignIn;

impl AppleSignIn for DesktopAppleSignIn {
    async fn availability(&self) -> AppleSignInAvailability {
        if is_bundled() {
            AppleSignInAvailability::Available
        } else {
            AppleSignInAvailability::NotBundled
        }
    }

    async fn sign_in(
        &self,
        request: AppleIdRequest,
    ) -> Result<AppleIdCredential, AppleSignInError> {
        request.validate()?;
        if !is_bundled() {
            return Err(not_bundled());
        }
        let (reply, answer) = oneshot::channel();
        on_main(move |mtm| start(mtm, &request, reply)).await??;
        answer.await.map_err(|_| {
            AppleSignInError::Backend("the authorization controller dropped the request".to_owned())
        })?
    }

    async fn credential_state(&self, user: String) -> Result<CredentialState, AppleSignInError> {
        if !is_bundled() {
            return Err(not_bundled());
        }
        let (reply, answer) = oneshot::channel();
        query_state(&user, reply);
        answer.await.map_err(|_| {
            AppleSignInError::Backend("the credential state query never answered".to_owned())
        })?
    }

    fn revocations(&self) -> flume::Receiver<CredentialRevoked> {
        let (sender, receiver) = flume::bounded(REVOCATION_BACKLOG);
        Revocations::subscribe(sender);
        receiver
    }
}

/// Ask the provider for `user`'s state; the answer arrives on `reply`.
fn query_state(user: &str, reply: oneshot::Sender<Result<CredentialState, AppleSignInError>>) {
    let reply = Mutex::new(Some(reply));
    let handler = RcBlock::new(
        move |state: ASAuthorizationAppleIDProviderCredentialState, error: *mut NSError| {
            // SAFETY: the provider passes a valid `NSError` or nil for the
            // duration of the call.
            let error = unsafe { error.as_ref() };
            let result = map_state(state, error);
            let reply = reply.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(reply) = reply {
                let _ = reply.send(result);
            }
        },
    );
    // SAFETY: `ASAuthorizationAppleIDProvider` has no initialisation
    // preconditions.
    let provider = unsafe { ASAuthorizationAppleIDProvider::new() };
    // SAFETY: a live provider, a valid string and a block taking the
    // documented `(CredentialState, NSError *)` arguments; the provider
    // copies the block.
    unsafe { provider.getCredentialStateForUserID_completion(&NSString::from_str(user), &handler) };
}

/// Whether the process runs from an `.app` bundle: entitlements, and so
/// Sign in with Apple, need one.
fn is_bundled() -> bool {
    let bundle = NSBundle::mainBundle();
    bundle.bundleIdentifier().is_some()
        && std::path::Path::new(&bundle.bundlePath().to_string())
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
}

fn not_bundled() -> AppleSignInError {
    AppleSignInError::Unavailable(
        "Sign in with Apple needs a signed .app bundle with the \
         com.apple.developer.applesignin entitlement"
            .to_owned(),
    )
}

/// Run `work` on the main thread: inline when already there, else queued
/// on the main queue and awaited.
async fn on_main<R: Send + 'static>(
    work: impl FnOnce(MainThreadMarker) -> R + Send + 'static,
) -> Result<R, AppleSignInError> {
    if let Some(mtm) = MainThreadMarker::new() {
        return Ok(work(mtm));
    }
    let (tx, rx) = oneshot::channel();
    dispatch2::DispatchQueue::main().exec_async(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            let _ = tx.send(work(mtm));
        }
    });
    rx.await
        .map_err(|_| AppleSignInError::Backend("the main queue dropped the call".to_owned()))
}

type Reply = oneshot::Sender<Result<AppleIdCredential, AppleSignInError>>;

/// The controller and delegate of the sign-in being shown.
struct Active {
    _controller: Retained<ASAuthorizationController>,
    _delegate: Retained<Delegate>,
}

thread_local! {
    /// Only ever touched on the main thread. The controller keeps only a
    /// weak reference to its delegate, so this keeps both alive until the
    /// delegate answers.
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

fn start(
    mtm: MainThreadMarker,
    request: &AppleIdRequest,
    reply: Reply,
) -> Result<(), AppleSignInError> {
    if ACTIVE.with(|active| active.borrow().is_some()) {
        return Err(AppleSignInError::AlreadyInProgress);
    }
    // SAFETY: `ASAuthorizationAppleIDProvider` has no initialisation
    // preconditions.
    let provider = unsafe { ASAuthorizationAppleIDProvider::new() };
    // SAFETY: a live provider; `createRequest` returns a new request.
    let apple_request = unsafe { provider.createRequest() };
    let scopes: Vec<&ASAuthorizationScope> = request.scopes.iter().map(|s| scope(*s)).collect();
    let scopes = NSArray::from_slice(&scopes);
    // SAFETY: setter on a live request with an array of the documented
    // scope constants.
    unsafe { apple_request.setRequestedScopes(Some(&scopes)) };
    let nonce = request.hashed_nonce.as_deref().map(NSString::from_str);
    // SAFETY: setter on a live request.
    unsafe { apple_request.setNonce(nonce.as_deref()) };
    let state = request.state.as_deref().map(NSString::from_str);
    // SAFETY: setter on a live request.
    unsafe { apple_request.setState(state.as_deref()) };

    let requests: Retained<NSArray<ASAuthorizationRequest>> =
        NSArray::from_retained_slice(&[Retained::into_super(Retained::into_super(apple_request))]);
    // SAFETY: a fresh allocation initialised with one Apple ID request, as
    // `init(authorizationRequests:)` documents.
    let controller = unsafe {
        ASAuthorizationController::initWithAuthorizationRequests(
            ASAuthorizationController::alloc(),
            &requests,
        )
    };
    let delegate = Delegate::new(mtm, reply);
    // SAFETY: the delegate outlives the request (kept in `ACTIVE` until it
    // answers) and implements the protocol's callbacks.
    unsafe { controller.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
    // SAFETY: as above, for the presentation context provider.
    unsafe {
        controller.setPresentationContextProvider(Some(ProtocolObject::from_ref(&*delegate)));
    }
    ACTIVE.with(|active| {
        *active.borrow_mut() = Some(Active {
            _controller: controller.clone(),
            _delegate: delegate,
        });
    });
    // SAFETY: on the main thread, with delegate and presentation context
    // provider set.
    unsafe { controller.performRequests() };
    Ok(())
}

fn scope(scope: AppleIdScope) -> &'static ASAuthorizationScope {
    match scope {
        // SAFETY: immutable string constants exported by the framework.
        AppleIdScope::FullName => unsafe { ASAuthorizationScopeFullName },
        // SAFETY: as above.
        AppleIdScope::Email => unsafe { ASAuthorizationScopeEmail },
    }
}

/// Forget the finished sign-in, after the delegate callback that ended it
/// has returned (dropping the delegate inside its own method would free
/// the receiver).
fn finish() {
    dispatch2::DispatchQueue::main().exec_async(|| {
        ACTIVE.with(|active| active.borrow_mut().take());
    });
}

/// Ivars of [`Delegate`].
struct DelegateIvars {
    reply: RefCell<Option<Reply>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class
    // implements no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "IstmoAppleSignInDelegate"]
    #[ivars = DelegateIvars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl ASAuthorizationControllerDelegate for Delegate {
        #[unsafe(method(authorizationController:didCompleteWithAuthorization:))]
        fn did_complete(
            &self,
            _controller: &ASAuthorizationController,
            authorization: &ASAuthorization,
        ) {
            self.answer(credential(authorization));
        }

        #[unsafe(method(authorizationController:didCompleteWithError:))]
        fn did_fail(&self, _controller: &ASAuthorizationController, error: &NSError) {
            self.answer(Err(map_error(error)));
        }
    }

    unsafe impl ASAuthorizationControllerPresentationContextProviding for Delegate {
        #[unsafe(method_id(presentationAnchorForAuthorizationController:))]
        fn anchor(
            &self,
            _controller: &ASAuthorizationController,
        ) -> Retained<ASPresentationAnchor> {
            presentation_anchor(self.mtm())
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker, reply: Reply) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars {
            reply: RefCell::new(Some(reply)),
        });
        // SAFETY: NSObject's `init` on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }

    fn answer(&self, result: Result<AppleIdCredential, AppleSignInError>) {
        if let Some(reply) = self.ivars().reply.borrow_mut().take() {
            let _ = reply.send(result);
        }
        finish();
    }
}

/// The key window, else the main window, else the first window, else a
/// new window: `AuthenticationServices` wants some window to attach the
/// sheet to.
fn presentation_anchor(mtm: MainThreadMarker) -> Retained<ASPresentationAnchor> {
    let app = NSApplication::sharedApplication(mtm);
    let window = app
        .keyWindow()
        .or_else(|| app.mainWindow())
        .or_else(|| app.windows().firstObject())
        .unwrap_or_else(|| {
            // SAFETY: a plain window created on the main thread; it only
            // anchors the sheet.
            unsafe { objc2_app_kit::NSWindow::new(mtm) }
        });
    Retained::into_super(Retained::into_super(window))
}

fn credential(authorization: &ASAuthorization) -> Result<AppleIdCredential, AppleSignInError> {
    // SAFETY: a live authorization handed to the delegate.
    let credential = unsafe { authorization.credential() };
    let object: &AnyObject = credential.as_ref();
    let Some(apple) = object.downcast_ref::<ASAuthorizationAppleIDCredential>() else {
        return Err(AppleSignInError::InvalidResponse(
            "the authorization carries no Apple ID credential".to_owned(),
        ));
    };
    // SAFETY: getter on a live credential.
    let token = utf8(unsafe { apple.identityToken() }, "identity token")?;
    // SAFETY: getter on a live credential.
    let code = utf8(unsafe { apple.authorizationCode() }, "authorization code")?;
    // SAFETY: getter on a live credential.
    let scopes = unsafe { apple.authorizedScopes() };
    let authorized_scopes = scopes
        .iter()
        .filter_map(|s| {
            // SAFETY: immutable string constants exported by the framework.
            let (full_name, email) = (unsafe { ASAuthorizationScopeFullName }, unsafe {
                ASAuthorizationScopeEmail
            });
            if *s == *full_name {
                Some(AppleIdScope::FullName)
            } else if *s == *email {
                Some(AppleIdScope::Email)
            } else {
                None
            }
        })
        .collect();
    // SAFETY: getter on a live credential.
    let user = unsafe { apple.user() }.to_string();
    // SAFETY: getter on a live credential.
    let email = unsafe { apple.email() }.map(|e| e.to_string());
    // SAFETY: getter on a live credential.
    let full_name = unsafe { apple.fullName() }
        .map(|name| person_name(&name))
        .filter(|name| !name.is_empty());
    // SAFETY: getter on a live credential.
    let real_user_status = match unsafe { apple.realUserStatus() } {
        ASUserDetectionStatus::LikelyReal => RealUserStatus::LikelyReal,
        ASUserDetectionStatus::Unknown => RealUserStatus::Undetermined,
        _ => RealUserStatus::Unsupported,
    };
    // SAFETY: getter on a live credential.
    let state = unsafe { apple.state() }.map(|s| s.to_string());
    Ok(AppleIdCredential {
        user,
        identity_token: token,
        authorization_code: code,
        authorized_scopes,
        email,
        full_name,
        real_user_status,
        state,
    })
}

/// `data` as UTF-8 text: Apple encodes the identity token and the
/// authorization code with `NSUTF8StringEncoding`.
fn utf8(data: Option<Retained<NSData>>, what: &str) -> Result<String, AppleSignInError> {
    let data = data.ok_or_else(|| AppleSignInError::InvalidResponse(format!("no {what}")))?;
    String::from_utf8(data.to_vec())
        .map_err(|_| AppleSignInError::InvalidResponse(format!("{what} is not UTF-8")))
}

fn person_name(name: &NSPersonNameComponents) -> PersonName {
    let text = |value: Option<Retained<NSString>>| value.map(|v| v.to_string());
    PersonName {
        given: text(name.givenName()),
        middle: text(name.middleName()),
        family: text(name.familyName()),
        nickname: text(name.nickname()),
        prefix: text(name.namePrefix()),
        suffix: text(name.nameSuffix()),
    }
}

fn map_error(error: &NSError) -> AppleSignInError {
    let message = error.localizedDescription().to_string();
    // SAFETY: immutable string constant exported by the framework.
    let domain = unsafe { ASAuthorizationErrorDomain };
    if *error.domain() != *domain {
        return AppleSignInError::Backend(message);
    }
    match ASAuthorizationError(error.code()) {
        ASAuthorizationError::Canceled => AppleSignInError::Cancelled,
        ASAuthorizationError::Failed => AppleSignInError::Failed(message),
        ASAuthorizationError::InvalidResponse => AppleSignInError::InvalidResponse(message),
        ASAuthorizationError::NotHandled => AppleSignInError::NotHandled,
        ASAuthorizationError::NotInteractive => AppleSignInError::NotInteractive,
        ASAuthorizationError::Unknown => AppleSignInError::Unknown(message),
        _ => AppleSignInError::Backend(message),
    }
}

fn map_state(
    state: ASAuthorizationAppleIDProviderCredentialState,
    error: Option<&NSError>,
) -> Result<CredentialState, AppleSignInError> {
    match state {
        // The provider passes an error along with `notFound`.
        ASAuthorizationAppleIDProviderCredentialState::NotFound => Ok(CredentialState::NotFound),
        _ if error.is_some() => Err(error.map_or_else(
            || AppleSignInError::Backend("credential state query failed".to_owned()),
            map_error,
        )),
        ASAuthorizationAppleIDProviderCredentialState::Authorized => {
            Ok(CredentialState::Authorized)
        }
        ASAuthorizationAppleIDProviderCredentialState::Revoked => Ok(CredentialState::Revoked),
        ASAuthorizationAppleIDProviderCredentialState::Transferred => {
            Ok(CredentialState::Transferred)
        }
        other => Err(AppleSignInError::Backend(format!(
            "unknown credential state {}",
            other.0
        ))),
    }
}

/// Process-wide `credentialRevokedNotification` observer fanning out to
/// every open [`revocations`](AppleSignIn::revocations) stream.
struct Revocations;

static SUBSCRIBERS: Mutex<Vec<flume::Sender<CredentialRevoked>>> = Mutex::new(Vec::new());
static OBSERVER: Once = Once::new();

impl Revocations {
    fn subscribe(sender: flume::Sender<CredentialRevoked>) {
        SUBSCRIBERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(sender);
        OBSERVER.call_once(Self::observe);
    }

    /// Install the observer once; it lives as long as the process.
    fn observe() {
        let block = RcBlock::new(|_: NonNull<NSNotification>| Self::publish());
        // SAFETY: immutable notification name exported by the framework.
        let name = unsafe { ASAuthorizationAppleIDProviderCredentialRevokedNotification };
        // SAFETY: a valid name, no object filter, no queue (the block runs
        // on the posting thread and only touches thread-safe state); the
        // center copies the block.
        let token = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(name),
                None,
                None,
                &block,
            )
        };
        // The observer stays registered for the process: the token is
        // never removed.
        std::mem::forget(token);
    }

    fn publish() {
        let event = CredentialRevoked {
            received_at_unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| {
                    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
                }),
        };
        SUBSCRIBERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|sender| match sender.try_send(event) {
                Ok(()) | Err(flume::TrySendError::Full(_)) => true,
                Err(flume::TrySendError::Disconnected(_)) => false,
            });
    }
}
