//! CTAP2 via Mozilla's authenticator service. Pinentry runs outside the page
//! and receives only browser-derived origin and RP information.
use super::*;
use authenticator::{
    authenticatorservice::{AuthenticatorService, RegisterArgs, SignArgs},
    crypto::COSEAlgorithm,
    ctap2::server::{
        PublicKeyCredentialDescriptor, PublicKeyCredentialParameters,
        PublicKeyCredentialUserEntity, RelyingParty, ResidentKeyRequirement,
        UserVerificationRequirement,
    },
    errors::AuthenticatorError,
    statecallback::StateCallback,
    Pin, StatusPinUv, StatusUpdate,
};
use engine::passkeys::UNSUPPORTED;
use pinentry::{ConfirmationDialog, PassphraseInput};
use secrecy::ExposeSecret;
use sha2::{Digest, Sha256};
use std::sync::mpsc::{self, Receiver};

fn error(err: AuthenticatorError) -> &'static str {
    match err {
        AuthenticatorError::CredentialExcluded => "InvalidStateError",
        AuthenticatorError::UnsupportedOption(_) | AuthenticatorError::NoConfiguredTransports => {
            UNSUPPORTED
        }
        _ => DENIED,
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn available() -> bool {
    false
}

#[cfg(target_os = "macos")]
const PINENTRY: &str = "pinentry-mac";
#[cfg(not(target_os = "macos"))]
const PINENTRY: &str = "pinentry";

fn confirm(message: &str, seconds: u16) -> Result<bool, &'static str> {
    ConfirmationDialog::with_binary(PINENTRY)
        .or_else(ConfirmationDialog::with_default_binary)
        .ok_or(UNSUPPORTED)?
        .with_title("Untitled Browser — Security key")
        .with_timeout(seconds)
        .confirm(message)
        .map_err(|_| DENIED)
}

fn status(rx: Receiver<StatusUpdate>, site: String, seconds: u16) {
    for event in rx {
        match event {
            StatusUpdate::PinUvError(StatusPinUv::PinRequired(tx)) => {
                let Some(mut input) = PassphraseInput::with_binary(PINENTRY)
                    .or_else(PassphraseInput::with_default_binary)
                else {
                    return;
                };
                let Ok(pin) = input
                    .with_title("Untitled Browser — Security key")
                    .with_description(&site)
                    .with_prompt("Security key PIN:")
                    .with_timeout(seconds)
                    .interact()
                else {
                    return;
                };
                let _ = tx.send(Pin::new(pin.expose_secret()));
            }
            StatusUpdate::SelectResultNotice(tx, users) => {
                let mut choice = None;
                for (i, user) in users.iter().enumerate() {
                    // Account labels come from the key. Keep them on a single
                    // line and out of the pinentry command language.
                    let name: String = user
                        .name
                        .as_deref()
                        .unwrap_or_default()
                        .chars()
                        .filter(|c| c.is_ascii_graphic() && *c != '%')
                        .take(80)
                        .collect();
                    match confirm(
                        &format!("{site} — Use account {} ({name})?", i + 1),
                        seconds,
                    ) {
                        Ok(true) => {
                            choice = Some(i);
                            break;
                        }
                        Ok(false) => continue,
                        Err(_) => break,
                    }
                }
                let _ = tx.send(choice);
            }
            _ => {}
        }
    }
}

pub(super) fn perform(req: &Request, cancelled: Receiver<()>) -> Outcome {
    if req
        .registration
        .as_ref()
        .is_some_and(|r| r.attachment == "platform")
    {
        return Err(UNSUPPORTED);
    }
    let site = format!("{} (relying party {})", req.origin, req.rp);
    let action = if req.registration.is_some() {
        "Create a passkey"
    } else {
        "Sign in"
    };
    let seconds = (req.timeout / 1000) as u16;
    if !confirm(
        &format!("{action} for {site}? Insert your USB security key and touch it when prompted."),
        seconds,
    )? {
        return Err(DENIED);
    }
    if !matches!(cancelled.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        return Err(DENIED);
    }
    let mut service = AuthenticatorService::new().map_err(|_| UNSUPPORTED)?;
    service.add_u2f_usb_hid_platform_transports();
    let client_data_hash = Sha256::digest(&req.client).into();
    let user_verification_req = match req.verification.as_str() {
        "required" => UserVerificationRequirement::Required,
        "discouraged" => UserVerificationRequirement::Discouraged,
        _ => UserVerificationRequirement::Preferred,
    };
    let descriptors = req
        .ids
        .iter()
        .map(|id| PublicKeyCredentialDescriptor {
            id: id.clone(),
            transports: vec![],
        })
        .collect();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || status(rx, site, seconds))
        .map_err(|_| DENIED)?;
    let (done, result) = mpsc::channel();
    if let Some(reg) = &req.registration {
        let pub_cred_params: Vec<_> = reg
            .algorithms
            .iter()
            .filter_map(|&id| COSEAlgorithm::try_from(i64::from(id)).ok())
            .map(|alg| PublicKeyCredentialParameters { alg })
            .collect();
        if pub_cred_params.is_empty() {
            return Err(UNSUPPORTED);
        }
        let args = RegisterArgs {
            client_data_hash,
            origin: req.origin.clone(),
            relying_party: RelyingParty {
                id: req.rp.clone(),
                name: Some(reg.rp_name.clone()),
            },
            user: PublicKeyCredentialUserEntity {
                id: reg.user_id.clone(),
                name: Some(reg.name.clone()),
                display_name: Some(reg.display.clone()),
            },
            pub_cred_params,
            exclude_list: descriptors,
            user_verification_req,
            resident_key_req: match reg.resident.as_str() {
                "required" => ResidentKeyRequirement::Required,
                "preferred" => ResidentKeyRequirement::Preferred,
                _ => ResidentKeyRequirement::Discouraged,
            },
            extensions: Default::default(),
            pin: None,
            use_ctap1_fallback: false,
        };
        service
            .register(
                req.timeout.into(),
                args,
                tx,
                StateCallback::new(Box::new(
                    move |r: authenticator::Result<authenticator::RegisterResult>| {
                        let _ = done.send(r.map_err(error).and_then(|mut r| {
                            r.att_obj.anonymize();
                            let id = r
                                .att_obj
                                .auth_data
                                .credential_data
                                .as_ref()
                                .ok_or(DENIED)?
                                .credential_id
                                .clone();
                            Ok(Response::Created {
                                id,
                                data: r.att_obj.auth_data.to_vec(),
                                attestation: serde_cbor::to_vec(&r.att_obj).map_err(|_| DENIED)?,
                            })
                        }));
                    },
                )),
            )
            .map_err(|_| DENIED)?;
    } else {
        let args = SignArgs {
            client_data_hash,
            origin: req.origin.clone(),
            relying_party_id: req.rp.clone(),
            allow_list: descriptors,
            user_verification_req,
            user_presence_req: true,
            extensions: Default::default(),
            pin: None,
            use_ctap1_fallback: false,
        };
        let single = if req.ids.len() == 1 {
            Some(req.ids[0].clone())
        } else {
            None
        };
        service
            .sign(
                req.timeout.into(),
                args,
                tx,
                StateCallback::new(Box::new(
                    move |r: authenticator::Result<authenticator::SignResult>| {
                        let _ = done.send(r.map_err(error).and_then(|r| {
                            let a = r.assertion;
                            Ok(Response::Assertion {
                                id: a.credentials.map(|c| c.id).or(single).ok_or(DENIED)?,
                                data: a.auth_data.to_vec(),
                                signature: a.signature,
                                user: a.user.map(|u| u.id),
                            })
                        }));
                    },
                )),
            )
            .map_err(|_| DENIED)?;
    }
    loop {
        if !matches!(cancelled.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            let _ = service.cancel();
            return Err(DENIED);
        }
        match result.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(response) => return response,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(DENIED),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguish_duplicate_credentials_from_user_cancellation() {
        assert_eq!(
            error(AuthenticatorError::CredentialExcluded),
            "InvalidStateError"
        );
        assert_eq!(error(AuthenticatorError::CancelledByUser), DENIED);
        assert_eq!(
            error(AuthenticatorError::NoConfiguredTransports),
            UNSUPPORTED
        );
    }
}
