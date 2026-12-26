//! Module side of the libpam ABI (Linux-PAM). The only file in this crate
//! allowed to use `unsafe`; the client side lives in `metis-auth`.
//!
//! Every exported entry point is wrapped in `catch_unwind` and answers
//! `PAM_SYSTEM_ERR` if anything panics: unwinding across the C boundary
//! would abort the host process (greetd, sshd, login).
#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use metis_oidc::http::UreqClient;
use zeroize::Zeroizing;

use crate::args::ModuleArgs;
use crate::audit::{Audit, Level};
use crate::flow::{self, ConvError, Conversation, Env, Host, Notice, Settings, Verdict};

const PAM_SUCCESS: c_int = 0;
const PAM_SYSTEM_ERR: c_int = 4;
const PAM_AUTH_ERR: c_int = 7;
const PAM_AUTHINFO_UNAVAIL: c_int = 9;
const PAM_IGNORE: c_int = 25;

const PAM_USER: c_int = 2;
const PAM_AUTHTOK: c_int = 6;
const PAM_CONV: c_int = 5;

const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;

const LOG_ERR: c_int = 3;
const LOG_WARNING: c_int = 4;
const LOG_INFO: c_int = 6;
const LOG_DEBUG: c_int = 7;

/// Network timeout for each IdP request.
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// Most arguments a stack line can carry that we look at.
const MAX_ARGS: usize = 32;

pub enum PamHandle {}

#[repr(C)]
pub struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
pub struct PamResponse {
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
pub struct PamConv {
    conv: Option<ConvFn>,
    appdata_ptr: *mut c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_get_user(pamh: *mut PamHandle, user: *mut *const c_char, prompt: *const c_char)
    -> c_int;
    fn pam_get_item(pamh: *const PamHandle, item_type: c_int, item: *mut *const c_void) -> c_int;
    fn pam_set_item(pamh: *mut PamHandle, item_type: c_int, item: *const c_void) -> c_int;
    fn pam_syslog(pamh: *const PamHandle, priority: c_int, fmt: *const c_char, ...);
}

/// Run `body`, mapping a panic to `PAM_SYSTEM_ERR`.
fn guarded(body: impl FnOnce() -> c_int) -> c_int {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(PAM_SYSTEM_ERR)
}

/// # Safety
/// Called by libpam with a valid handle and `argc` valid, NUL-terminated
/// strings in `argv`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_authenticate(
    pamh: *mut PamHandle,
    _flags: c_int,
    argc: c_int,
    argv: *const *const c_char,
) -> c_int {
    guarded(|| {
        if pamh.is_null() {
            return PAM_SYSTEM_ERR;
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("PAM_METIS_TEST_PANIC").is_some() {
            panic!("PAM_METIS_TEST_PANIC set (debug builds only)");
        }
        // SAFETY: forwarded from this function's contract.
        let raw_args = unsafe { collect_args(argc, argv) };
        authenticate(pamh, &raw_args)
    })
}

/// # Safety
/// Called by libpam; arguments are not dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_setcred(
    _pamh: *mut PamHandle,
    _flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    guarded(|| PAM_SUCCESS)
}

/// # Safety
/// Called by libpam; arguments are not dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_acct_mgmt(
    _pamh: *mut PamHandle,
    _flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    guarded(|| PAM_IGNORE)
}

/// # Safety
/// Called by libpam; arguments are not dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_open_session(
    pamh: *mut PamHandle,
    _flags: c_int,
    argc: c_int,
    argv: *const *const c_char,
) -> c_int {
    guarded(|| {
        if pamh.is_null() {
            return PAM_SYSTEM_ERR;
        }
        // SAFETY: forwarded from this function's contract.
        let raw_args = unsafe { collect_args(argc, argv) };
        open_session(pamh, &raw_args);
        PAM_SUCCESS
    })
}

/// # Safety
/// Called by libpam; arguments are not dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_close_session(
    _pamh: *mut PamHandle,
    _flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    guarded(|| PAM_IGNORE)
}

/// # Safety
/// `argv` must hold `argc` valid NUL-terminated strings (or be null).
unsafe fn collect_args(argc: c_int, argv: *const *const c_char) -> Vec<String> {
    if argv.is_null() || argc <= 0 {
        return Vec::new();
    }
    let count = usize::try_from(argc).unwrap_or(0).min(MAX_ARGS);
    (0..count)
        .filter_map(|i| {
            // SAFETY: `i < argc`, so the slot exists.
            let ptr = unsafe { *argv.add(i) };
            if ptr.is_null() {
                return None;
            }
            // SAFETY: libpam passes NUL-terminated strings.
            Some(
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned(),
            )
        })
        .collect()
}

fn authenticate(pamh: *mut PamHandle, raw_args: &[String]) -> c_int {
    let audit = PamAudit { pamh };
    let (args, unknown) = match ModuleArgs::parse(raw_args) {
        Ok(parsed) => parsed,
        Err(err) => {
            audit.log(Level::Error, &format!("bad module argument: {err}"));
            return PAM_AUTHINFO_UNAVAIL;
        }
    };
    for arg in unknown {
        audit.log(
            Level::Warning,
            &format!(
                "ignoring unknown argument {:?}",
                crate::audit::sanitize(&arg)
            ),
        );
    }
    // Root-owned files when running as root; the caller's own otherwise
    // (development and tests). Never "any owner".
    // SAFETY: geteuid has no preconditions.
    let file_owner = unsafe { libc::geteuid() };
    let settings = Settings { args, file_owner };
    let http = UreqClient::new(HTTP_TIMEOUT);
    let mut conversation = PamConversation { pamh };
    let mut host = PamHost { pamh };
    let mut env = Env {
        http: &http,
        conv: &mut conversation,
        host: &mut host,
        audit: &audit,
    };
    match flow::authenticate(&settings, &mut env) {
        Verdict::Success => PAM_SUCCESS,
        Verdict::Unavailable => PAM_AUTHINFO_UNAVAIL,
        Verdict::UseLocal => PAM_IGNORE,
        Verdict::Failed => PAM_AUTH_ERR,
    }
}

fn open_session(pamh: *mut PamHandle, raw_args: &[String]) {
    let audit = PamAudit { pamh };
    let (args, _) = match ModuleArgs::parse(raw_args) {
        Ok(parsed) => parsed,
        Err(err) => {
            audit.log(Level::Error, &format!("bad module argument: {err}"));
            return;
        }
    };
    // SAFETY: geteuid has no preconditions.
    let file_owner = unsafe { libc::geteuid() };
    let mut host = PamHost { pamh };
    let Some(user) = host.user() else {
        return;
    };
    let authtok = get_authtok(pamh);
    crate::keyring::open_session(
        &args.links,
        file_owner,
        &user,
        authtok.as_ref().map(|s| s.as_str()),
        &crate::keyring::UnixChkpwd,
    );
    let _ = audit;
}

fn get_authtok(pamh: *mut PamHandle) -> Option<Zeroizing<String>> {
    let mut item: *const c_void = std::ptr::null();
    // SAFETY: valid handle; `item` receives a libpam-owned pointer.
    let rc = unsafe { pam_get_item(pamh, PAM_AUTHTOK, &mut item) };
    if rc != PAM_SUCCESS || item.is_null() {
        return None;
    }
    // SAFETY: PAM_AUTHTOK is a NUL-terminated string owned by libpam.
    let text = unsafe { CStr::from_ptr(item.cast()) }.to_str().ok()?;
    if text.is_empty() {
        None
    } else {
        Some(Zeroizing::new(text.to_string()))
    }
}

struct PamAudit {
    pamh: *mut PamHandle,
}

impl Audit for PamAudit {
    fn log(&self, level: Level, message: &str) {
        let priority = match level {
            Level::Debug => LOG_DEBUG,
            Level::Info => LOG_INFO,
            Level::Warning => LOG_WARNING,
            Level::Error => LOG_ERR,
        };
        let clean: String = message
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let Ok(text) = CString::new(clean) else {
            return;
        };
        // SAFETY: `pamh` is the live handle libpam gave us; the format is a
        // constant `%s` so `text` is never interpreted as a format string.
        unsafe { pam_syslog(self.pamh, priority, c"%s".as_ptr(), text.as_ptr()) };
    }
}

struct PamHost {
    pamh: *mut PamHandle,
}

impl Host for PamHost {
    fn user(&mut self) -> Option<String> {
        let mut user: *const c_char = std::ptr::null();
        // SAFETY: valid handle; `user` receives a libpam-owned string.
        let rc = unsafe { pam_get_user(self.pamh, &mut user, std::ptr::null()) };
        if rc != PAM_SUCCESS || user.is_null() {
            return None;
        }
        // SAFETY: libpam returned a NUL-terminated string.
        unsafe { CStr::from_ptr(user) }
            .to_str()
            .ok()
            .map(str::to_string)
    }

    fn set_user(&mut self, user: &str) -> bool {
        let Ok(name) = CString::new(user) else {
            return false;
        };
        // SAFETY: valid handle; libpam copies the string.
        unsafe { pam_set_item(self.pamh, PAM_USER, name.as_ptr().cast()) == PAM_SUCCESS }
    }

    fn account_uid(&self, user: &str) -> Option<u32> {
        let name = CString::new(user).ok()?;
        let mut buf = vec![0u8; 4096];
        loop {
            let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
            let mut found: *mut libc::passwd = std::ptr::null_mut();
            // SAFETY: all pointers are valid for the lengths given; the
            // result points into `pwd`/`buf`, which outlive the read below.
            let rc = unsafe {
                libc::getpwnam_r(
                    name.as_ptr(),
                    pwd.as_mut_ptr(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    &mut found,
                )
            };
            if rc == libc::ERANGE && buf.len() < 1 << 20 {
                buf.resize(buf.len() * 2, 0);
                continue;
            }
            if rc != 0 || found.is_null() {
                return None;
            }
            // SAFETY: `found` is non-null and was filled in by getpwnam_r.
            return Some(unsafe { (*found).pw_uid });
        }
    }

    fn now(&self) -> u64 {
        metis_oidc::now_unix()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

struct PamConversation {
    pamh: *mut PamHandle,
}

impl PamConversation {
    /// Send one message; returns the answer for prompt styles.
    fn converse(
        &mut self,
        style: c_int,
        text: &str,
    ) -> Result<Option<Zeroizing<String>>, ConvError> {
        let mut item: *const c_void = std::ptr::null();
        // SAFETY: valid handle; `item` receives a libpam-owned pointer.
        let rc = unsafe { pam_get_item(self.pamh, PAM_CONV, &mut item) };
        if rc != PAM_SUCCESS || item.is_null() {
            return Err(ConvError);
        }
        // SAFETY: PAM_CONV items are `struct pam_conv`.
        let conv = unsafe { &*item.cast::<PamConv>() };
        let Some(callback) = conv.conv else {
            return Err(ConvError);
        };
        let c_text = CString::new(text.replace('\0', " ")).map_err(|_| ConvError)?;
        let message = PamMessage {
            msg_style: style,
            msg: c_text.as_ptr(),
        };
        let mut message_ptr: *const PamMessage = &message;
        let mut response: *mut PamResponse = std::ptr::null_mut();
        // SAFETY: one valid message; the application owns `response`.
        let rc = unsafe { callback(1, &mut message_ptr, &mut response, conv.appdata_ptr) };
        let answer = take_response(response);
        if rc != PAM_SUCCESS {
            return Err(ConvError);
        }
        if style == PAM_PROMPT_ECHO_ON || style == PAM_PROMPT_ECHO_OFF {
            answer.map(Some).ok_or(ConvError)
        } else {
            Ok(None)
        }
    }
}

/// Copy the first response out, wipe and free the application's buffers.
fn take_response(response: *mut PamResponse) -> Option<Zeroizing<String>> {
    if response.is_null() {
        return None;
    }
    // SAFETY: the application allocated one `pam_response` with malloc and
    // handed ownership to us (PAM conversation contract).
    unsafe {
        let first = &mut *response;
        let text = if first.resp.is_null() {
            None
        } else {
            let bytes = CStr::from_ptr(first.resp).to_bytes();
            let owned = Zeroizing::new(String::from_utf8_lossy(bytes).into_owned());
            let len = bytes.len();
            std::ptr::write_bytes(first.resp.cast::<u8>(), 0, len);
            libc::free(first.resp.cast());
            first.resp = std::ptr::null_mut();
            Some(owned)
        };
        libc::free(response.cast());
        text
    }
}

impl Conversation for PamConversation {
    fn prompt_visible(&mut self, text: &str) -> Result<Zeroizing<String>, ConvError> {
        self.converse(PAM_PROMPT_ECHO_ON, text)?.ok_or(ConvError)
    }

    fn notify(&mut self, notice: Notice, text: &str) -> Result<(), ConvError> {
        let style = match notice {
            Notice::Info => PAM_TEXT_INFO,
            Notice::Error => PAM_ERROR_MSG,
        };
        self.converse(style, text).map(|_| ())
    }
}
