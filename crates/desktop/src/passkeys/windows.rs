//! Windows WebAuthn owns the picker, user verification and key storage.
use super::*;
use windows_sys::Win32::{
    Networking::WindowsWebServices::*,
    System::Threading::GetCurrentProcessId,
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
};

pub(super) fn available() -> bool {
    let mut enabled = 0;
    // SAFETY: the API writes a BOOL to this stack slot.
    unsafe {
        WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable(&mut enabled) >= 0 && enabled != 0
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

// SAFETY: caller supplies a buffer from a live Windows WebAuthn result.
unsafe fn copy(p: *const u8, n: u32) -> Vec<u8> {
    if p.is_null() || n == 0 {
        return vec![];
    }
    unsafe { std::slice::from_raw_parts(p, n as usize) }.to_vec()
}

pub(super) fn perform(req: &Request, cancelled: std::sync::mpsc::Receiver<()>) -> Outcome {
    // SAFETY: no borrowed window handles escape the synchronous API call.
    let hwnd = unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != GetCurrentProcessId() {
            return Err(DENIED);
        }
        hwnd
    };
    let mut cancellation = windows_sys::core::GUID::default();
    // SAFETY: Windows initializes the caller-owned cancellation GUID. The
    // watcher holds a copy, never a pointer into this thread.
    if unsafe { WebAuthNGetCancellationId(&mut cancellation) } < 0 {
        return Err(DENIED);
    }
    std::thread::Builder::new()
        .spawn(move || {
            let _ = cancelled.recv();
            // SAFETY: a completed operation simply has no matching ID.
            unsafe { WebAuthNCancelCurrentOperation(&cancellation) };
        })
        .map_err(|_| DENIED)?;
    let rp = wide(&req.rp);
    let client = WEBAUTHN_CLIENT_DATA {
        dwVersion: 1,
        cbClientDataJSON: req.client.len().try_into().map_err(|_| DENIED)?,
        pbClientDataJSON: req.client.as_ptr().cast_mut(),
        pwszHashAlgId: WEBAUTHN_HASH_ALGORITHM_SHA_256,
    };
    let uv = match req.verification.as_str() {
        "required" => WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
        "discouraged" => WEBAUTHN_USER_VERIFICATION_REQUIREMENT_DISCOURAGED,
        _ => WEBAUTHN_USER_VERIFICATION_REQUIREMENT_PREFERRED,
    };
    let mut ids: Vec<_> = req
        .ids
        .iter()
        .map(|id| WEBAUTHN_CREDENTIAL {
            dwVersion: 1,
            cbId: id.len() as u32,
            pbId: id.as_ptr().cast_mut(),
            pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
        })
        .collect();
    let list = WEBAUTHN_CREDENTIALS {
        cCredentials: ids.len() as u32,
        pCredentials: if ids.is_empty() {
            std::ptr::null_mut()
        } else {
            ids.as_mut_ptr()
        },
    };
    if let Some(reg) = &req.registration {
        let rp_name = wide(&reg.rp_name);
        let name = wide(&reg.name);
        let display = wide(&reg.display);
        let entity = WEBAUTHN_RP_ENTITY_INFORMATION {
            dwVersion: 1,
            pwszId: rp.as_ptr(),
            pwszName: rp_name.as_ptr(),
            ..Default::default()
        };
        let user = WEBAUTHN_USER_ENTITY_INFORMATION {
            dwVersion: 1,
            cbId: reg.user_id.len() as u32,
            pbId: reg.user_id.as_ptr().cast_mut(),
            pwszName: name.as_ptr(),
            pwszDisplayName: display.as_ptr(),
            ..Default::default()
        };
        let mut algorithms: Vec<_> = reg
            .algorithms
            .iter()
            .map(|&alg| WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
                dwVersion: 1,
                pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
                lAlg: alg,
            })
            .collect();
        let params = WEBAUTHN_COSE_CREDENTIAL_PARAMETERS {
            cCredentialParameters: algorithms.len() as u32,
            pCredentialParameters: algorithms.as_mut_ptr(),
        };
        let options = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS {
            dwVersion: 4,
            dwTimeoutMilliseconds: req.timeout,
            pCancellationId: &mut cancellation,
            CredentialList: list,
            dwAuthenticatorAttachment: match reg.attachment.as_str() {
                "platform" => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_PLATFORM,
                "cross-platform" => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_CROSS_PLATFORM,
                _ => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_ANY,
            },
            bRequireResidentKey: (reg.resident == "required").into(),
            bPreferResidentKey: (reg.resident == "preferred").into(),
            dwUserVerificationRequirement: uv,
            dwAttestationConveyancePreference: WEBAUTHN_ATTESTATION_CONVEYANCE_PREFERENCE_NONE,
            ..Default::default()
        };
        let mut out = std::ptr::null_mut();
        // SAFETY: all input buffers remain alive through the call. Copy the
        // successful result before releasing it with its matching API.
        unsafe {
            if WebAuthNAuthenticatorMakeCredential(
                hwnd, &entity, &user, &params, &client, &options, &mut out,
            ) < 0
                || out.is_null()
            {
                return Err(DENIED);
            }
            let a = &*out;
            let result = Response::Created {
                id: copy(a.pbCredentialId, a.cbCredentialId),
                data: copy(a.pbAuthenticatorData, a.cbAuthenticatorData),
                attestation: copy(a.pbAttestationObject, a.cbAttestationObject),
            };
            WebAuthNFreeCredentialAttestation(out);
            Ok(result)
        }
    } else {
        let options = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS {
            dwVersion: 3,
            dwTimeoutMilliseconds: req.timeout,
            pCancellationId: &mut cancellation,
            CredentialList: list,
            dwUserVerificationRequirement: uv,
            ..Default::default()
        };
        let mut out = std::ptr::null_mut();
        // SAFETY: as above, with the assertion-specific release function.
        unsafe {
            if WebAuthNAuthenticatorGetAssertion(hwnd, rp.as_ptr(), &client, &options, &mut out) < 0
                || out.is_null()
            {
                return Err(DENIED);
            }
            let a = &*out;
            let result = Response::Assertion {
                id: copy(a.Credential.pbId, a.Credential.cbId),
                data: copy(a.pbAuthenticatorData, a.cbAuthenticatorData),
                signature: copy(a.pbSignature, a.cbSignature),
                user: (a.cbUserId > 0).then(|| copy(a.pbUserId, a.cbUserId)),
            };
            WebAuthNFreeAssertion(out);
            Ok(result)
        }
    }
}
