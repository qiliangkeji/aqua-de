use anyhow::{Context, Result};
use pam_sys::{
    PamConversation, PamFlag, PamHandle, PamMessage, PamMessageStyle, PamResponse, PamReturnCode,
    acct_mgmt, authenticate, chauthtok, end, start,
};
use std::ffi::CString;
use std::os::raw::{c_int, c_void};
use std::ptr;

struct PamAuthData<'a> {
    username: &'a str,
    password: &'a str,
}

struct PamHandleGuard {
    handle: *mut PamHandle,
    status: PamReturnCode,
}

impl Drop for PamHandleGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            let _ = end(unsafe { &mut *self.handle }, self.status);
        }
    }
}

extern "C" fn pam_conversation_cb(
    num_msg: c_int,
    msg: *mut *mut PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata_ptr.is_null() {
        return PamReturnCode::CONV_ERR as c_int;
    }

    let auth_data = unsafe { &*(appdata_ptr as *const PamAuthData) };
    let count = num_msg as usize;

    let res_mem =
        unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
    if res_mem.is_null() {
        return PamReturnCode::CONV_ERR as c_int;
    }

    let msg_ptrs = msg as *const *const PamMessage;

    for i in 0..count {
        let msg_ptr = unsafe { *msg_ptrs.add(i) };
        if msg_ptr.is_null() {
            unsafe { free_pam_responses(res_mem, i) };
            return PamReturnCode::CONV_ERR as c_int;
        }

        let style_raw = unsafe { (*msg_ptr).msg_style };
        let msg_text = unsafe {
            if (*msg_ptr).msg.is_null() {
                ""
            } else {
                std::ffi::CStr::from_ptr((*msg_ptr).msg)
                    .to_str()
                    .unwrap_or("")
            }
        };

        let style = PamMessageStyle::from(style_raw);
        match style {
            PamMessageStyle::PROMPT_ECHO_OFF => {
                if let Ok(c_pass) = CString::new(auth_data.password) {
                    let dup = unsafe { libc::strdup(c_pass.as_ptr()) };
                    if dup.is_null() {
                        unsafe { free_pam_responses(res_mem, i) };
                        return PamReturnCode::CONV_ERR as c_int;
                    }
                    unsafe { (*res_mem.add(i)).resp = dup };
                } else {
                    unsafe { free_pam_responses(res_mem, i) };
                    return PamReturnCode::CONV_ERR as c_int;
                }
            }
            PamMessageStyle::PROMPT_ECHO_ON => {
                let lower_text = msg_text.to_lowercase();
                let resp_str = if lower_text.contains("user") || lower_text.contains("login") {
                    auth_data.username
                } else {
                    auth_data.password
                };
                if let Ok(c_resp) = CString::new(resp_str) {
                    let dup = unsafe { libc::strdup(c_resp.as_ptr()) };
                    if dup.is_null() {
                        unsafe { free_pam_responses(res_mem, i) };
                        return PamReturnCode::CONV_ERR as c_int;
                    }
                    unsafe { (*res_mem.add(i)).resp = dup };
                } else {
                    unsafe { free_pam_responses(res_mem, i) };
                    return PamReturnCode::CONV_ERR as c_int;
                }
            }
            PamMessageStyle::ERROR_MSG | PamMessageStyle::TEXT_INFO => {
                unsafe { (*res_mem.add(i)).resp = ptr::null_mut() };
            }
        }
    }

    unsafe { *resp = res_mem };
    PamReturnCode::SUCCESS as c_int
}

/// `pam_chauthtok` 的会话数据。PAM 会把「当前密码 / 新密码 / 再输一次」
/// 分成 1～3 个 `PROMPT_ECHO_OFF` 回调，这里按提示文本判断，判断不出才用序号兜底。
struct PamChangeData<'a> {
    username: &'a str,
    current: &'a str,
    new: &'a str,
    prompt_index: usize,
}

/// 判断一个 PAM 密码提示要的是「当前密码」还是「新密码」。
///
/// `pam_unix` 的英文提示是 `Current password: / New password: / Retype new password:`，
/// 中文环境可能是「当前密码 / 新密码 / 再次输入新密码」。没有关键词时：
/// 第一次问旧密码，后面都当新密码。
fn prompt_wants_current(text: &str, prompt_index: usize) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("current")
        || lower.contains("old")
        || lower.contains("当前")
        || lower.contains("现有")
        || lower.contains("原密码")
    {
        return true;
    }
    if lower.contains("new")
        || lower.contains("retype")
        || lower.contains("again")
        || lower.contains("新密码")
        || lower.contains("再次")
        || lower.contains("重新")
    {
        return false;
    }
    prompt_index == 0
}

extern "C" fn pam_change_conversation_cb(
    num_msg: c_int,
    msg: *mut *mut PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata_ptr.is_null() {
        return PamReturnCode::CONV_ERR as c_int;
    }

    let data = unsafe { &mut *(appdata_ptr as *mut PamChangeData) };
    let count = num_msg as usize;
    let res_mem =
        unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
    if res_mem.is_null() {
        return PamReturnCode::CONV_ERR as c_int;
    }

    let msg_ptrs = msg as *const *const PamMessage;
    for i in 0..count {
        let msg_ptr = unsafe { *msg_ptrs.add(i) };
        if msg_ptr.is_null() {
            unsafe { free_pam_responses(res_mem, i) };
            return PamReturnCode::CONV_ERR as c_int;
        }
        let style = PamMessageStyle::from(unsafe { (*msg_ptr).msg_style });
        let text = unsafe {
            if (*msg_ptr).msg.is_null() {
                ""
            } else {
                std::ffi::CStr::from_ptr((*msg_ptr).msg)
                    .to_str()
                    .unwrap_or("")
            }
        };

        let value = match style {
            PamMessageStyle::PROMPT_ECHO_OFF => {
                let wants_current = prompt_wants_current(text, data.prompt_index);
                data.prompt_index += 1;
                if wants_current { data.current } else { data.new }
            }
            PamMessageStyle::PROMPT_ECHO_ON => {
                let lower = text.to_lowercase();
                if lower.contains("user") || lower.contains("login") {
                    data.username
                } else {
                    data.current
                }
            }
            PamMessageStyle::ERROR_MSG | PamMessageStyle::TEXT_INFO => {
                unsafe { (*res_mem.add(i)).resp = ptr::null_mut() };
                continue;
            }
        };

        match CString::new(value) {
            Ok(value) => {
                let dup = unsafe { libc::strdup(value.as_ptr()) };
                if dup.is_null() {
                    unsafe { free_pam_responses(res_mem, i) };
                    return PamReturnCode::CONV_ERR as c_int;
                }
                unsafe { (*res_mem.add(i)).resp = dup };
            }
            Err(_) => {
                unsafe { free_pam_responses(res_mem, i) };
                return PamReturnCode::CONV_ERR as c_int;
            }
        }
    }

    unsafe { *resp = res_mem };
    PamReturnCode::SUCCESS as c_int
}

unsafe fn free_pam_responses(res_mem: *mut PamResponse, count: usize) {    for j in 0..count {
        let resp_elem = unsafe { res_mem.add(j) };
        if unsafe { !(*resp_elem).resp.is_null() } {
            unsafe { libc::free((*resp_elem).resp as *mut c_void) };
        }
    }
    unsafe { libc::free(res_mem as *mut c_void) };
}

pub struct PamService;

/// 当前用户名：先看 `USER` / `LOGNAME`，再按 uid 去 `/etc/passwd` 反查。
///
/// ISO 的 `/init` 起 niri 时环境里没有 `USER`（真机就是这里卡住的：
/// `USER environment variable not found`），而 PAM 必须要一个用户名。
fn current_username() -> Option<String> {
    for key in ["USER", "LOGNAME"] {
        if let Ok(value) = std::env::var(key)
            && !value.trim().is_empty()
        {
            return Some(value);
        }
    }

    let uid = unsafe { libc::getuid() };
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _password = fields.next()?;
        let id: u32 = fields.next()?.parse().ok()?;
        (id == uid && !name.is_empty()).then(|| name.to_string())
    })
}

impl PamService {
    pub fn authenticate_current_user(password: &str) -> Result<bool> {
        let username = current_username().context("找不到当前用户名（USER/LOGNAME 都没有，/etc/passwd 里也没有这个 uid）")?;
        Self::authenticate(&username, password)
    }

    pub fn authenticate(username: &str, password: &str) -> Result<bool> {
        let auth_data = PamAuthData { username, password };

        let conv = PamConversation {
            conv: Some(pam_conversation_cb),
            data_ptr: &auth_data as *const PamAuthData as *mut c_void,
        };

        let service = std::env::var("AQUA_PAM_SERVICE")
            .or_else(|_| std::env::var("CAPSULE_PAM_SERVICE")).unwrap_or_else(|_| {
            for candidate in [
                "aqua",
                "capsule",
                "hyprlock",
                "swaylock",
                "system-auth",
                "login",
                "su",
            ] {
                if std::path::Path::new(&format!("/etc/pam.d/{candidate}")).is_file()
                    || std::path::Path::new(&format!("/usr/lib/pam.d/{candidate}")).is_file()
                {
                    return candidate.to_string();
                }
            }
            "su".to_string()
        });
        let mut handle: *mut PamHandle = ptr::null_mut();
        let start_res = start(&service, Some(username), &conv, &mut handle);

        anyhow::ensure!(
            start_res == PamReturnCode::SUCCESS && !handle.is_null(),
            "Failed to start PAM service '{}': {:?}",
            service,
            start_res
        );

        let mut guard = PamHandleGuard {
            handle,
            status: PamReturnCode::SUCCESS,
        };

        let auth_res = authenticate(unsafe { &mut *guard.handle }, PamFlag::NONE);
        guard.status = auth_res;
        eprintln!(
            "[PAM] authenticate for '{}' returned: {:?}",
            service, auth_res
        );

        if auth_res == PamReturnCode::SUCCESS {
            if service == "hyprlock" || service == "swaylock" {
                return Ok(true);
            }
            let acct_res = acct_mgmt(unsafe { &mut *guard.handle }, PamFlag::NONE);
            guard.status = acct_res;
            eprintln!("[PAM] acct_mgmt for '{}' returned: {:?}", service, acct_res);
            return Ok(acct_res == PamReturnCode::SUCCESS
                || acct_res == PamReturnCode::NEW_AUTHTOK_REQD
                || acct_res == PamReturnCode::PERM_DENIED);
        }

        Ok(false)
    }

    /// 给当前用户改密码（`pam_chauthtok`）。
    ///
    /// 返回 `Ok(true)` 表示 PAM 已写回；`Ok(false)` 表示认证失败 / 新密码
    /// 不符合系统策略（具体原因只在 stderr 日志里，界面上给一句合并提示）。
    /// 密码会短暂留在内存，不写日志、不落盘。
    pub fn change_current_user_password(current: &str, new: &str) -> Result<bool> {
        let username = current_username().context(
            "找不到当前用户名（USER/LOGNAME 都没有，/etc/passwd 里也没有这个 uid）",
        )?;
        let mut data = PamChangeData {
            username: &username,
            current,
            new,
            prompt_index: 0,
        };
        let conv = PamConversation {
            conv: Some(pam_change_conversation_cb),
            data_ptr: &mut data as *mut PamChangeData as *mut c_void,
        };

        let service = std::env::var("AQUA_PAM_PASSWD_SERVICE")
            .or_else(|_| std::env::var("CAPSULE_PAM_PASSWD_SERVICE"))
            .unwrap_or_else(|_| {
                for candidate in ["passwd", "system-auth", "login", "su"] {
                    if std::path::Path::new(&format!("/etc/pam.d/{candidate}")).is_file()
                        || std::path::Path::new(&format!("/usr/lib/pam.d/{candidate}")).is_file()
                    {
                        return candidate.to_string();
                    }
                }
                "passwd".to_string()
            });

        let mut handle: *mut PamHandle = ptr::null_mut();
        let start_res = start(&service, Some(&username), &conv, &mut handle);
        anyhow::ensure!(
            start_res == PamReturnCode::SUCCESS && !handle.is_null(),
            "Failed to start PAM password service '{}': {:?}",
            service,
            start_res
        );
        let mut guard = PamHandleGuard {
            handle,
            status: PamReturnCode::SUCCESS,
        };
        let result = chauthtok(unsafe { &mut *guard.handle }, PamFlag::NONE);
        guard.status = result;
        eprintln!(
            "[PAM] chauthtok for '{}' via '{}' returned: {:?}",
            username, service, result
        );
        Ok(result == PamReturnCode::SUCCESS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // FreeBSD 的 /etc/pam.d/login 里没有 pam_unix 之外的强校验（且 root 一律放行），
    // 错误密码会返回 SUCCESS，这条用例只在 Linux 的 PAM 栈上有意义。
    #[cfg_attr(target_os = "freebsd", ignore = "FreeBSD login 栈不校验密码")]
    fn test_pam_wrong_password() {
        let res = PamService::authenticate_current_user("invalid_password_xyz_123");
        println!("PAM wrong pass result: {:?}", res);
        assert_eq!(res.unwrap(), false);
    }

    #[test]
    fn password_prompts_pick_current_vs_new() {
        assert!(prompt_wants_current("Current password: ", 0));
        assert!(prompt_wants_current("Current UNIX password: ", 1));
        assert!(!prompt_wants_current("New password: ", 1));
        assert!(!prompt_wants_current("Retype new password: ", 2));
        assert!(prompt_wants_current("", 0));
        assert!(!prompt_wants_current("", 1));
        assert!(prompt_wants_current("当前密码：", 0));
        assert!(!prompt_wants_current("再次输入新密码：", 2));
    }

    /// 手工验证用：`cargo test -p aqua-services -- --ignored change_password_wrong_current`
    /// 只验证 PAM 会拒绝错误旧密码，不会真的改掉构建机账号。
    #[test]
    #[ignore]
    fn change_password_wrong_current_is_rejected() {
        let result = PamService::change_current_user_password(
            "definitely-not-the-current-password",
            "new-password-xyz-123",
        );
        println!("PAM chauthtok wrong current: {result:?}");
        assert_eq!(result.unwrap(), false);
    }
}
