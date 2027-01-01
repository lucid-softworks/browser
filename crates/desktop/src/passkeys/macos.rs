//! AuthenticationServices presents the system passkey sheet and handles Touch ID.
//! All AppKit objects, including the controller's weak delegate, stay on the main queue.
use super::*;
use block2::RcBlock;
use dispatch2::DispatchQueue;
use engine::passkeys::UNSUPPORTED;
use objc2::{
    available, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
    AnyThread, DefinedClass, MainThreadOnly,
};
use objc2_app_kit::NSApplication;
use objc2_authentication_services::*;
use objc2_foundation::{
    MainThreadMarker, NSArray, NSData, NSError, NSObject, NSObjectProtocol, NSString,
};
use std::{
    cell::RefCell,
    ffi::c_void,
    ptr,
    sync::{
        mpsc::{self, Receiver, Sender},
        OnceLock,
    },
    time::Duration,
};

type Manager = ASAuthorizationWebBrowserPublicKeyCredentialManager;
type Permission = ASAuthorizationWebBrowserPublicKeyCredentialManagerAuthorizationState;
type Platform = ASAuthorizationPlatformPublicKeyCredentialProvider;
type Descriptor = ASAuthorizationPlatformPublicKeyCredentialDescriptor;
type Key = ASAuthorizationSecurityKeyPublicKeyCredentialProvider;
type KeyDescriptor = ASAuthorizationSecurityKeyPublicKeyCredentialDescriptor;
type Reply = Result<(Vec<u8>, Response), &'static str>;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecTaskCreateFromSelf(allocator: *const c_void) -> *const c_void;
    fn SecTaskCopyValueForEntitlement(
        task: *const c_void,
        key: &NSString,
        error: *mut *const c_void,
    ) -> *const c_void;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: *const c_void;
    fn CFRelease(object: *const c_void);
}

pub(super) fn available() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        if !available!(macos = 14.4) {
            return false;
        }
        let name = NSString::from_str("com.apple.developer.web-browser.public-key-credential");
        // SAFETY: NSString is toll-free bridged to CFString. Both Create/Copy
        // results are owned here and CFBoolean values are singletons.
        unsafe {
            let task = SecTaskCreateFromSelf(ptr::null());
            if task.is_null() {
                return false;
            }
            let value = SecTaskCopyValueForEntitlement(task, &name, ptr::null_mut());
            CFRelease(task);
            if value.is_null() {
                return false;
            }
            let enabled = value == kCFBooleanTrue;
            CFRelease(value);
            enabled
        }
    })
}

struct Context {
    window: Retained<NSObject>,
    reply: Sender<Reply>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. The two protocols
    // deliver their callbacks on the main thread with the declared signatures.
    #[unsafe(super=NSObject)]
    #[name = "UntitledBrowserPasskeyDelegate"]
    #[thread_kind=MainThreadOnly]
    #[ivars=Context]
    struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl ASAuthorizationControllerPresentationContextProviding for Delegate {
        #[unsafe(method_id(presentationAnchorForAuthorizationController:))]
        fn anchor(
            &self,
            _controller: &ASAuthorizationController,
        ) -> Retained<ASPresentationAnchor> {
            self.ivars().window.clone()
        }
    }
    unsafe impl ASAuthorizationControllerDelegate for Delegate {
        #[unsafe(method(authorizationController:didCompleteWithAuthorization:))]
        fn success(
            &self,
            _controller: &ASAuthorizationController,
            authorization: &ASAuthorization,
        ) {
            let _ = self.ivars().reply.send(response(authorization));
        }
        #[unsafe(method(authorizationController:didCompleteWithError:))]
        fn failure(&self, _controller: &ASAuthorizationController, _error: &NSError) {
            let _ = self.ivars().reply.send(Err(DENIED));
        }
    }
);

thread_local! {
    static ACTIVE: RefCell<Option<(Retained<ASAuthorizationController>,Retained<Delegate>)>>=const{RefCell::new(None)};
}

fn auth_data(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    use serde_cbor::Value;
    let Ok(Value::Map(mut map)) = serde_cbor::from_slice(bytes) else {
        return Err(DENIED);
    };
    match map.remove(&Value::Text("authData".into())) {
        Some(Value::Bytes(data)) => Ok(data),
        _ => Err(DENIED),
    }
}

fn response(authorization: &ASAuthorization) -> Reply {
    // SAFETY: the typed credential is checked before using each protocol.
    // Copy Apple's exact signed bytes before leaving the delegate callback.
    unsafe {
        let credential = authorization.credential();
        let obj: &AnyObject = credential.as_ref();
        if let Some(reg) =
            obj.downcast_ref::<ASAuthorizationPlatformPublicKeyCredentialRegistration>()
        {
            let attestation = reg.rawAttestationObject().ok_or(DENIED)?.to_vec();
            let data = auth_data(&attestation)?;
            return Ok((
                reg.rawClientDataJSON().to_vec(),
                Response::Created {
                    id: reg.credentialID().to_vec(),
                    attestation,
                    data,
                },
            ));
        }
        if let Some(a) = obj.downcast_ref::<ASAuthorizationPlatformPublicKeyCredentialAssertion>() {
            return assertion(a);
        }
        if let Some(a) =
            obj.downcast_ref::<ASAuthorizationSecurityKeyPublicKeyCredentialAssertion>()
        {
            return assertion(a);
        }
    }
    Err(DENIED)
}

fn assertion(a: &(impl ASAuthorizationPublicKeyCredentialAssertion + objc2::Message)) -> Reply {
    // SAFETY: the delegate has downcast the credential to an assertion.
    unsafe {
        let user = a.userID().to_vec();
        Ok((
            a.rawClientDataJSON().to_vec(),
            Response::Assertion {
                id: a.credentialID().to_vec(),
                data: a.rawAuthenticatorData().to_vec(),
                signature: a.signature().to_vec(),
                user: (!user.is_empty()).then_some(user),
            },
        ))
    }
}

fn requests(req: &Request) -> Result<Retained<NSArray<ASAuthorizationRequest>>, &'static str> {
    let rp = NSString::from_str(&req.rp);
    // SAFETY: called on the main queue after checking OS version, entitlement
    // and user authorization. All request values are copied by the framework.
    unsafe {
        let provider = Platform::initWithRelyingPartyIdentifier(Platform::alloc(), &rp);
        let client = ASPublicKeyCredentialClientData::initWithChallenge_origin(
            ASPublicKeyCredentialClientData::alloc(),
            &NSData::with_bytes(&req.challenge),
            &NSString::from_str(&req.origin),
        );
        client.setCrossOrigin(
            ASPublicKeyCredentialClientDataCrossOriginValue::SameOriginWithAncestors,
        );
        let uv = match req.verification.as_str() {
            "required" => ASAuthorizationPublicKeyCredentialUserVerificationPreferenceRequired,
            "discouraged" => {
                ASAuthorizationPublicKeyCredentialUserVerificationPreferenceDiscouraged
            }
            _ => ASAuthorizationPublicKeyCredentialUserVerificationPreferencePreferred,
        }
        .ok_or(UNSUPPORTED)?;
        let descriptors: Vec<_> = req
            .ids
            .iter()
            .map(|id| {
                Descriptor::initWithCredentialID(Descriptor::alloc(), &NSData::with_bytes(id))
            })
            .collect();
        let ids = NSArray::from_retained_slice(&descriptors);
        if let Some(reg) = &req.registration {
            let r = provider.createCredentialRegistrationRequestWithClientData_name_userID(
                &client,
                &NSString::from_str(&reg.name),
                &NSData::with_bytes(&reg.user_id),
            );
            r.setDisplayName(Some(&NSString::from_str(&reg.display)));
            r.setExcludedCredentials(Some(&ids));
            r.setUserVerificationPreference(uv);
            return Ok(NSArray::from_retained_slice(&[r.into_super()]));
        }
        let a = provider.createCredentialAssertionRequestWithClientData(&client);
        a.setAllowedCredentials(&ids);
        a.setUserVerificationPreference(uv);
        // Let a user with a previously registered USB key select it in the
        // same system sheet without issuing a second prompt on cancellation.
        let keys = Key::initWithRelyingPartyIdentifier(Key::alloc(), &rp);
        let key = keys.createCredentialAssertionRequestWithClientData(&client);
        let transports = ASAuthorizationAllSupportedPublicKeyCredentialDescriptorTransports();
        let descriptors: Vec<_> = req
            .ids
            .iter()
            .map(|id| {
                KeyDescriptor::initWithCredentialID_transports(
                    KeyDescriptor::alloc(),
                    &NSData::with_bytes(id),
                    &transports,
                )
            })
            .collect();
        key.setAllowedCredentials(&NSArray::from_retained_slice(&descriptors));
        key.setUserVerificationPreference(uv);
        Ok(NSArray::from_retained_slice(&[
            a.into_super(),
            key.into_super(),
        ]))
    }
}

fn present(req: &Request, reply: Sender<Reply>) -> Result<(), &'static str> {
    let main = MainThreadMarker::new().ok_or(DENIED)?;
    let app = NSApplication::sharedApplication(main);
    if !app.isActive() {
        return Err(DENIED);
    }
    let window = app.keyWindow().ok_or(DENIED)?.into_super().into_super();
    let requests = requests(req)?;
    // SAFETY: init is NSObject's designated initializer. Keep the weak
    // delegate and presentation provider alive until completion or abort.
    unsafe {
        let delegate = Delegate::alloc(main).set_ivars(Context { window, reply });
        let delegate: Retained<Delegate> = msg_send![super(delegate), init];
        let controller = ASAuthorizationController::initWithAuthorizationRequests(
            ASAuthorizationController::alloc(),
            &requests,
        );
        controller.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        controller.setPresentationContextProvider(Some(ProtocolObject::from_ref(&*delegate)));
        ACTIVE.set(Some((controller.clone(), delegate)));
        controller.performRequests();
    }
    Ok(())
}

fn wait<T>(rx: Receiver<T>, cancelled: &Receiver<()>) -> Result<T, &'static str> {
    loop {
        if !matches!(cancelled.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            return Err(DENIED);
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(value) => return Ok(value),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(DENIED),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

pub(super) fn perform(req: &mut Request, cancelled: Receiver<()>) -> Outcome {
    if !available()
        || req
            .registration
            .as_ref()
            .is_some_and(|reg| reg.attachment == "cross-platform")
    {
        return usb::perform(req, cancelled);
    }
    if req
        .registration
        .as_ref()
        .is_some_and(|r| !r.algorithms.contains(&-7))
    {
        return Err(UNSUPPORTED);
    }
    let queue = DispatchQueue::main();
    let (send, permission) = mpsc::channel();
    // SAFETY: the browser manager is only used on the main queue. Its
    // completion block captures only a thread-safe channel sender.
    queue.exec_async(move || unsafe {
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(main);
        if !app.isActive() || app.keyWindow().is_none() {
            return;
        }
        let manager = Manager::new();
        let state = manager.authorizationStateForPlatformCredentials();
        if state == Permission::NotDetermined {
            let keep_alive = manager.clone();
            let done = RcBlock::new(move |state: Permission| {
                let _manager = &keep_alive;
                let _ = send.send(state);
            });
            manager.requestAuthorizationForPublicKeyCredentials(&done);
        } else {
            let _ = send.send(state);
        }
    });
    if wait(permission, &cancelled)? != Permission::Authorized {
        return Err(DENIED);
    }
    let (send, rx) = mpsc::channel();
    let request = req.clone();
    queue.exec_async(move || {
        if let Err(e) = present(&request, send.clone()) {
            let _ = send.send(Err(e));
        }
    });
    let result = wait(rx, &cancelled);
    let cancel = result.is_err();
    queue.exec_async(move || {
        if let Some((controller, _delegate)) = ACTIVE.take() {
            if cancel {
                // SAFETY: still on the main queue with a retained controller.
                unsafe { controller.cancel() }
            }
        }
    });
    let (client, response) = result??;
    req.client = client;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_extracts_only_the_attested_authenticator_bytes() {
        assert_eq!(
            auth_data(b"\xa1\x68authData\x43\x00\x01\xff"),
            Ok(vec![0, 1, 255])
        );
        assert_eq!(auth_data(b"\xa1\x68authData\x61x"), Err(DENIED));
        assert_eq!(auth_data(b"\xa0"), Err(DENIED));
        assert_eq!(auth_data(b"\xa1"), Err(DENIED));
    }

    #[test]
    fn retired_page_discards_even_a_queued_authorization() {
        let (cancel, cancelled) = mpsc::channel();
        let (send, rx) = mpsc::channel();
        send.send(Permission::Authorized).unwrap();
        drop(cancel);
        assert_eq!(wait(rx, &cancelled), Err(DENIED));
    }
}
