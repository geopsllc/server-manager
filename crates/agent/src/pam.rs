//! Minimal Linux-PAM binding: pam_start → pam_authenticate → pam_acct_mgmt → pam_end.
//! Written by hand (instead of a bindgen crate) so building only needs libpam0g-dev.

use std::ffi::{CString, c_char, c_int, c_void};
use std::ptr;

const PAM_SUCCESS: c_int = 0;
const PAM_CONV_ERR: c_int = 19;
const PAM_BUF_ERR: c_int = 5;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_SILENT: c_int = 0x8000;
const PAM_DISALLOW_NULL_AUTHTOK: c_int = 0x0001;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

type ConvFn = extern "C" fn(c_int, *mut *const PamMessage, *mut *mut PamResponse, *mut c_void) -> c_int;

#[repr(C)]
struct PamConv {
    conv: ConvFn,
    appdata_ptr: *mut c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(service: *const c_char, user: *const c_char, conv: *const PamConv, pamh: *mut *mut c_void) -> c_int;
    fn pam_authenticate(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_acct_mgmt(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut c_void, status: c_int) -> c_int;
}

struct Creds {
    user: CString,
    pass: CString,
}

extern "C" fn conversation(
    n: c_int,
    msgs: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata: *mut c_void,
) -> c_int {
    if n <= 0 || msgs.is_null() || resp.is_null() || appdata.is_null() {
        return PAM_CONV_ERR;
    }
    // SAFETY: PAM passes back the appdata pointer we gave pam_start, and arrays of `n` messages.
    unsafe {
        let creds = &*(appdata as *const Creds);
        // PAM frees the response array and each `resp` string with free(), so allocate with libc.
        let out = libc::calloc(n as usize, std::mem::size_of::<PamResponse>()) as *mut PamResponse;
        if out.is_null() {
            return PAM_BUF_ERR;
        }
        for i in 0..n as usize {
            let m = &**msgs.add(i);
            let r = &mut *out.add(i);
            r.resp = match m.msg_style {
                PAM_PROMPT_ECHO_OFF => libc::strdup(creds.pass.as_ptr()),
                PAM_PROMPT_ECHO_ON => libc::strdup(creds.user.as_ptr()),
                _ => ptr::null_mut(), // error / info text: nothing to answer
            };
        }
        *resp = out;
    }
    PAM_SUCCESS
}

/// True if PAM accepts the password and the account is usable (not expired/locked).
pub fn authenticate(service: &str, username: &str, password: &str) -> bool {
    let (Ok(svc), Ok(user), Ok(pass)) = (CString::new(service), CString::new(username), CString::new(password))
    else {
        return false;
    };
    let creds = Box::new(Creds { user: user.clone(), pass });
    let conv = PamConv { conv: conversation, appdata_ptr: &*creds as *const Creds as *mut c_void };
    let mut h: *mut c_void = ptr::null_mut();
    // SAFETY: all pointers outlive the PAM transaction, which ends with pam_end below.
    unsafe {
        let mut rc = pam_start(svc.as_ptr(), user.as_ptr(), &conv, &mut h);
        if rc != PAM_SUCCESS {
            return false;
        }
        rc = pam_authenticate(h, PAM_SILENT | PAM_DISALLOW_NULL_AUTHTOK);
        if rc == PAM_SUCCESS {
            rc = pam_acct_mgmt(h, PAM_SILENT | PAM_DISALLOW_NULL_AUTHTOK);
        }
        pam_end(h, rc);
        rc == PAM_SUCCESS
    }
}
