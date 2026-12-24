//! Hand-written libpam and passwd FFI (no `pam-sys` / bindgen). The only
//! module in `metis-auth` allowed to use `unsafe`.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};

use zeroize::Zeroize;

use crate::conversation::{Conversation, Style};
use crate::{AuthError, AuthOptions};

const PAM_SUCCESS: c_int = 0;
const PAM_BUF_ERR: c_int = 5;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
/// Linux-PAM's limit on messages per conversation call.
const PAM_MAX_NUM_MSG: c_int = 32;
const PAM_USER: c_int = 2;
const PAM_DISALLOW_NULL_AUTHTOK: c_int = 0x0001;

#[repr(C)]
pub(crate) struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
pub(crate) struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

type ConvFn = unsafe extern "C" fn(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int;

#[repr(C)]
struct PamConv {
    conv: Option<ConvFn>,
    appdata_ptr: *mut c_void,
}

enum PamHandle {}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conv: *const PamConv,
        handle: *mut *mut PamHandle,
    ) -> c_int;
    fn pam_authenticate(handle: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_acct_mgmt(handle: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_get_item(handle: *const PamHandle, item_type: c_int, item: *mut *const c_void) -> c_int;
    fn pam_strerror(handle: *mut PamHandle, errnum: c_int) -> *const c_char;
    fn pam_end(handle: *mut PamHandle, status: c_int) -> c_int;
}

/// Start a PAM transaction, authenticate, optionally check the account, and
/// return `PAM_USER`.
pub(crate) fn run(
    service: &CStr,
    user: Option<&CStr>,
    conversation: &mut Conversation<'_>,
    opts: AuthOptions,
) -> Result<String, AuthError> {
    let conv = PamConv {
        conv: Some(converse),
        appdata_ptr: (conversation as *mut Conversation<'_>).cast::<c_void>(),
    };
    let flags = if opts.disallow_null_authtok {
        PAM_DISALLOW_NULL_AUTHTOK
    } else {
        0
    };
    let mut handle: *mut PamHandle = std::ptr::null_mut();
    // SAFETY: `service`/`user` are NUL-terminated and outlive the call;
    // `conv` and the `Conversation` it points to live on this stack frame
    // until after `pam_end`, so libpam never sees a dangling appdata pointer.
    let start = unsafe {
        pam_start(
            service.as_ptr(),
            user.map_or(std::ptr::null(), CStr::as_ptr),
            &conv,
            &mut handle,
        )
    };
    if start != PAM_SUCCESS || handle.is_null() {
        return Err(AuthError::Start {
            service: service.to_string_lossy().into_owned(),
            code: start,
            reason: reason(std::ptr::null_mut(), start),
        });
    }

    // SAFETY: `handle` is a live handle from `pam_start` until `pam_end`.
    let auth = unsafe { pam_authenticate(handle, flags) };
    let result = if auth != PAM_SUCCESS {
        Err(if conversation.cancelled {
            AuthError::Cancelled
        } else {
            AuthError::Auth {
                code: auth,
                reason: reason(handle, auth),
            }
        })
    } else {
        // SAFETY: as above.
        let acct = if opts.check_account {
            unsafe { pam_acct_mgmt(handle, flags) }
        } else {
            PAM_SUCCESS
        };
        if acct != PAM_SUCCESS {
            Err(AuthError::Account {
                code: acct,
                reason: reason(handle, acct),
            })
        } else {
            Ok(pam_user(handle).unwrap_or_default())
        }
    };
    let status = match &result {
        Ok(_) => PAM_SUCCESS,
        Err(err) => err.pam_code().unwrap_or(PAM_CONV_ERR),
    };
    // SAFETY: last use of `handle`; it is not touched afterwards.
    unsafe { pam_end(handle, status) };
    result
}

fn pam_user(handle: *mut PamHandle) -> Option<String> {
    let mut item: *const c_void = std::ptr::null();
    // SAFETY: live handle; on success `item` points at a NUL-terminated
    // string owned by libpam, copied out before the handle is released.
    unsafe {
        if pam_get_item(handle, PAM_USER, &mut item) != PAM_SUCCESS || item.is_null() {
            return None;
        }
        CStr::from_ptr(item.cast::<c_char>())
            .to_str()
            .ok()
            .map(str::to_string)
    }
}

fn reason(handle: *mut PamHandle, code: c_int) -> String {
    // SAFETY: Linux-PAM's `pam_strerror` ignores the handle (NULL is fine) and
    // returns a static string or NULL.
    let text = unsafe { pam_strerror(handle, code) };
    if text.is_null() {
        return format!("PAM error {code}");
    }
    // SAFETY: non-null static NUL-terminated string.
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

/// libpam conversation callback. Never unwinds into C and never reports
/// success unless every prompt got a real answer.
unsafe extern "C" fn converse(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    // SAFETY: forwarded verbatim; `converse_inner` validates every pointer.
    catch_unwind(AssertUnwindSafe(|| unsafe {
        converse_inner(num_msg, msg, resp, appdata_ptr)
    }))
    .unwrap_or(PAM_CONV_ERR)
}

/// # Safety
/// libpam contract: `msg` points at `num_msg` message pointers, `resp` is
/// writable, and `appdata_ptr` is the `Conversation` passed in [`run`].
unsafe fn converse_inner(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    if !(1..=PAM_MAX_NUM_MSG).contains(&num_msg)
        || msg.is_null()
        || resp.is_null()
        || appdata_ptr.is_null()
    {
        return PAM_CONV_ERR;
    }
    // SAFETY: `run` set appdata to a `Conversation` that outlives the
    // transaction, and libpam calls us on the thread that called `run`.
    let conversation = unsafe { &mut *appdata_ptr.cast::<Conversation<'_>>() };
    let count = num_msg as usize;
    // SAFETY: calloc zero-fills, so every `resp` starts NULL.
    let responses =
        unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) }.cast::<PamResponse>();
    if responses.is_null() {
        return PAM_BUF_ERR;
    }
    for i in 0..count {
        // SAFETY: `i < num_msg`; libpam guarantees that many entries.
        let message = unsafe { *msg.add(i) };
        // SAFETY: checked non-null; libpam owns the message for this call.
        let parsed = unsafe { message.as_ref() }.and_then(|m| {
            let style = match m.msg_style {
                PAM_PROMPT_ECHO_OFF => Style::Secret,
                PAM_PROMPT_ECHO_ON => Style::Visible,
                PAM_TEXT_INFO => Style::Info,
                PAM_ERROR_MSG => Style::Error,
                _ => return None,
            };
            // SAFETY: non-null NUL-terminated message text.
            (!m.msg.is_null()).then(|| (style, unsafe { CStr::from_ptr(m.msg) }))
        });
        let Some((style, text)) = parsed else {
            // SAFETY: `responses` holds `count` entries from calloc.
            unsafe { free_responses(responses, count) };
            return PAM_CONV_ERR;
        };
        let text = text.to_string_lossy();
        let answer = catch_unwind(AssertUnwindSafe(|| conversation.handle(style, &text)));
        let answer = match answer {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => {
                unsafe { free_responses(responses, count) };
                return PAM_CONV_ERR;
            }
            Err(_) => {
                tracing::error!("PAM conversation UI panicked; cancelling");
                conversation.cancelled = true;
                // SAFETY: as above.
                unsafe { free_responses(responses, count) };
                return PAM_CONV_ERR;
            }
        };
        if let Some(answer) = answer {
            let Some(copy) = c_copy(answer.as_bytes()) else {
                // SAFETY: as above.
                unsafe { free_responses(responses, count) };
                return PAM_CONV_ERR;
            };
            // SAFETY: `i < count`.
            unsafe { (*responses.add(i)).resp = copy };
        }
    }
    // SAFETY: `resp` is writable per the libpam contract; libpam now owns
    // `responses` and every string in it.
    unsafe { *resp = responses };
    PAM_SUCCESS
}

/// malloc'd NUL-terminated copy for libpam to free. `None` on interior NUL
/// (would silently truncate a secret) or allocation failure.
fn c_copy(bytes: &[u8]) -> Option<*mut c_char> {
    if bytes.contains(&0) {
        return None;
    }
    // SAFETY: allocate len + 1 bytes, copy `bytes` and terminate in bounds.
    unsafe {
        let out = libc::malloc(bytes.len() + 1).cast::<u8>();
        if out.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
        *out.add(bytes.len()) = 0;
        Some(out.cast::<c_char>())
    }
}

/// Wipe and free a response array we are not handing to libpam.
///
/// # Safety
/// `responses` came from `calloc(count, ..)` and each non-null `resp` from
/// [`c_copy`].
unsafe fn free_responses(responses: *mut PamResponse, count: usize) {
    for i in 0..count {
        // SAFETY: caller contract.
        unsafe {
            let entry = &mut *responses.add(i);
            if !entry.resp.is_null() {
                let len = libc::strlen(entry.resp);
                std::slice::from_raw_parts_mut(entry.resp.cast::<u8>(), len).zeroize();
                libc::free(entry.resp.cast::<c_void>());
                entry.resp = std::ptr::null_mut();
            }
        }
    }
    // SAFETY: caller contract.
    unsafe { libc::free(responses.cast::<c_void>()) };
}

/// Login name for the real uid, via the re-entrant `getpwuid_r`.
pub(crate) fn passwd_name() -> Option<String> {
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let mut buf: Vec<c_char> = vec![0; 1024];
    loop {
        // SAFETY: zeroed `passwd` is a valid out-parameter.
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `buf` is writable for `buf.len()` bytes; string fields in
        // `pwd` point into `buf`, which outlives their use below.
        let rc =
            unsafe { libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result) };
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_name.is_null() {
            return None;
        }
        // SAFETY: NUL-terminated within `buf`.
        let name = unsafe { CStr::from_ptr(pwd.pw_name) };
        return name
            .to_str()
            .ok()
            .filter(|n| !n.is_empty())
            .map(str::to_string);
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;

    use super::*;
    use crate::conversation::tests::ScriptUi;
    use crate::{Cancelled, Info, Prompt};

    /// Drive `converse` like libpam would. Returns the PAM code and the
    /// answers (freed afterwards).
    fn call(ui: &mut ScriptUi, messages: &[(c_int, &str)]) -> (c_int, Vec<Option<String>>) {
        let texts: Vec<CString> = messages
            .iter()
            .map(|(_, t)| CString::new(*t).unwrap())
            .collect();
        let structs: Vec<PamMessage> = messages
            .iter()
            .zip(&texts)
            .map(|((style, _), text)| PamMessage {
                msg_style: *style,
                msg: text.as_ptr(),
            })
            .collect();
        let mut pointers: Vec<*const PamMessage> = structs.iter().map(|m| m as *const _).collect();
        let mut conversation = Conversation::new(ui);
        let mut resp: *mut PamResponse = std::ptr::null_mut();
        let code = unsafe {
            converse(
                pointers.len() as c_int,
                pointers.as_mut_ptr(),
                &mut resp,
                (&mut conversation as *mut Conversation<'_>).cast(),
            )
        };
        let mut answers = Vec::new();
        if code == PAM_SUCCESS {
            assert!(!resp.is_null());
            for i in 0..messages.len() {
                let r = unsafe { (*resp.add(i)).resp };
                answers.push(
                    (!r.is_null())
                        .then(|| unsafe { CStr::from_ptr(r) }.to_string_lossy().into_owned()),
                );
            }
            unsafe { free_responses(resp, messages.len()) };
        } else {
            assert!(resp.is_null(), "no responses may leak to libpam on failure");
        }
        (code, answers)
    }

    #[test]
    fn answers_prompts_in_order() {
        let mut ui = ScriptUi {
            answers: vec![Ok("jane"), Ok("hunter2")],
            ..Default::default()
        };
        let (code, answers) = call(
            &mut ui,
            &[
                (PAM_PROMPT_ECHO_ON, "login:"),
                (PAM_TEXT_INFO, "Welcome"),
                (PAM_PROMPT_ECHO_OFF, "Password: "),
            ],
        );
        assert_eq!(code, PAM_SUCCESS);
        assert_eq!(
            answers,
            vec![Some("jane".into()), None, Some("hunter2".into())]
        );
        assert_eq!(ui.infos, vec![Info::Text("Welcome".into())]);
        assert_eq!(
            ui.prompts[1],
            Prompt::Secret {
                label: "Password: ".into()
            }
        );
    }

    #[test]
    fn cancel_is_conv_err() {
        let mut ui = ScriptUi {
            answers: vec![Ok("first"), Err(Cancelled)],
            ..Default::default()
        };
        let (code, _) = call(
            &mut ui,
            &[
                (PAM_PROMPT_ECHO_OFF, "Password: "),
                (PAM_PROMPT_ECHO_OFF, "OTP: "),
            ],
        );
        assert_eq!(code, PAM_CONV_ERR);
    }

    #[test]
    fn panicking_ui_is_conv_err() {
        let mut ui = ScriptUi {
            panic_on_prompt: true,
            ..Default::default()
        };
        let (code, _) = call(&mut ui, &[(PAM_PROMPT_ECHO_OFF, "Password: ")]);
        assert_eq!(code, PAM_CONV_ERR);
    }

    #[test]
    fn rejects_bad_input() {
        let mut ui = ScriptUi::default();
        assert_eq!(call(&mut ui, &[(99, "weird style")]).0, PAM_CONV_ERR);
        let mut ui = ScriptUi {
            answers: vec![Ok("a\0b")],
            ..Default::default()
        };
        assert_eq!(
            call(&mut ui, &[(PAM_PROMPT_ECHO_OFF, "PIN")]).0,
            PAM_CONV_ERR
        );

        let mut conversation = Conversation::new(&mut ui);
        let appdata = (&mut conversation as *mut Conversation<'_>).cast();
        let mut resp: *mut PamResponse = std::ptr::null_mut();
        let mut one: *const PamMessage = std::ptr::null();
        for n in [0, -1, PAM_MAX_NUM_MSG + 1] {
            assert_eq!(
                unsafe { converse(n, &mut one, &mut resp, appdata) },
                PAM_CONV_ERR
            );
        }
        assert_eq!(
            unsafe { converse(1, std::ptr::null_mut(), &mut resp, appdata) },
            PAM_CONV_ERR
        );
        // A null message pointer inside the array.
        assert_eq!(
            unsafe { converse(1, &mut one, &mut resp, appdata) },
            PAM_CONV_ERR
        );
        assert!(resp.is_null());
    }

    #[test]
    fn current_user_resolves() {
        assert!(passwd_name().is_some_and(|n| !n.is_empty()));
    }
}
