use anyhow::{Context, Result};
use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::process::Command;
use zbus::zvariant::{OwnedValue, Value};
use zbus::{connection, interface};

const POLKIT_AGENT_HELPER_SOCKET: &str = "/run/polkit/agent-helper.socket";

fn is_setuid(path: &std::path::Path) -> bool {
    if let Ok(metadata) = std::fs::metadata(path) {
        let mode = metadata.permissions().mode();
        return (mode & 0o4000) != 0;
    }
    false
}

fn get_username_from_uid(uid: u32) -> Option<String> {
    unsafe {
        let pw = libc::getpwuid(uid as libc::uid_t);
        if !pw.is_null() && !(*pw).pw_name.is_null() {
            let c_str = std::ffi::CStr::from_ptr((*pw).pw_name);
            if let Ok(s) = c_str.to_str() {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn get_current_session_id() -> Option<String> {
    let env_session = std::env::var("XDG_SESSION_ID").ok();
    let env_cookie = std::env::var("XDG_SESSION_COOKIE").ok();
    // 会话 ID 的读法按平台走（FreeBSD 没有 procfs 的这个节点，返回 None）。
    let proc_session = aqua_platform::sysinfo::session_id();
    session_id_from([
        env_session.as_deref(),
        env_cookie.as_deref(),
        proc_session.as_deref(),
    ])
}

/// 按 `XDG_SESSION_ID` → `XDG_SESSION_COOKIE` → `/proc/self/sessionid` 的顺序取第一个可用值。
/// 内核在没有会话时给 `4294967295`（`u32::MAX`），必须当无效值跳过——否则 polkit 会拿着
/// 这个假 id 去问 logind，认证必然失败，而且不容易看出原因。
fn session_id_from(candidates: [Option<&str>; 3]) -> Option<String> {
    candidates
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty() && *value != "4294967295")
        .map(str::to_string)
}

#[derive(Debug, Clone)]
pub struct PolkitAuthRequest {
    pub action_id: String,
    pub message: String,
    pub icon_name: String,
    pub user_name: String,
    pub cookie: String,
    pub uid: u32,
    pub identity_kind: String,
    pub identity_details: HashMap<String, Value<'static>>,
}

/// 「回话」的那一头。
///
/// 单独起个名字是为了让上层（桥）不必依赖 tokio 的类型：桥只需要知道
/// 「成功/失败怎么回」，不需要知道这是 oneshot。
pub type PolkitResponder = tokio::sync::oneshot::Sender<Result<(), String>>;

pub type PolkitPendingAuth = (PolkitAuthRequest, PolkitResponder);

static POLKIT_EVENTS: tokio::sync::Notify = tokio::sync::Notify::const_new();

static POLKIT_QUEUE: OnceLock<Arc<Mutex<VecDeque<PolkitPendingAuth>>>> = OnceLock::new();
static POLKIT_CANCELLED: OnceLock<Arc<Mutex<VecDeque<String>>>> = OnceLock::new();
static POLKIT_AGENT_CONN: OnceLock<Arc<Mutex<Option<zbus::Connection>>>> = OnceLock::new();

fn polkit_queue() -> &'static Arc<Mutex<VecDeque<PolkitPendingAuth>>> {
    POLKIT_QUEUE.get_or_init(|| Arc::new(Mutex::new(VecDeque::new())))
}

fn cancelled_cookies() -> &'static Arc<Mutex<VecDeque<String>>> {
    POLKIT_CANCELLED.get_or_init(|| Arc::new(Mutex::new(VecDeque::new())))
}

fn polkit_agent_conn() -> &'static Arc<Mutex<Option<zbus::Connection>>> {
    POLKIT_AGENT_CONN.get_or_init(|| Arc::new(Mutex::new(None)))
}

fn set_agent_connection(conn: Option<zbus::Connection>) {
    if let Ok(mut lock) = polkit_agent_conn().lock() {
        *lock = conn;
    }
}

pub fn push_polkit_request(
    req: PolkitAuthRequest,
    responder: tokio::sync::oneshot::Sender<Result<(), String>>,
) {
    if let Ok(mut queue) = polkit_queue().lock() {
        queue.push_back((req, responder));
        POLKIT_EVENTS.notify_one();
    }
}

pub fn pop_polkit_request() -> Option<PolkitPendingAuth> {
    if let Ok(mut queue) = polkit_queue().lock() {
        queue.pop_front()
    } else {
        None
    }
}

pub fn has_polkit_request() -> bool {
    if let Ok(queue) = polkit_queue().lock() {
        !queue.is_empty()
    } else {
        false
    }
}

pub fn push_cancelled_cookie(cookie: &str) {
    if let Ok(mut queue) = cancelled_cookies().lock() {
        queue.push_back(cookie.to_string());
        POLKIT_EVENTS.notify_one();
    }
}

pub fn pop_cancelled_cookie() -> Option<String> {
    if let Ok(mut queue) = cancelled_cookies().lock() {
        queue.pop_front()
    } else {
        None
    }
}

pub fn cancel_polkit_request(cookie: &str) -> bool {
    if let Ok(mut queue) = polkit_queue().lock() {
        if let Some(pos) = queue.iter().position(|(req, _)| req.cookie == cookie) {
            if let Some((_, responder)) = queue.remove(pos) {
                let _ = responder.send(Err("Cancelled by Polkit Authority".to_string()));
                return true;
            }
        }
    }
    false
}

#[derive(Clone, Default)]
pub struct PolkitService;

impl PolkitService {
    pub fn new() -> Self {
        let _guard = crate::tokio_handle().enter();
        start_polkit_agent();
        Self
    }

    pub async fn wait_for_change(&self) {
        POLKIT_EVENTS.notified().await;
    }

    pub fn pop_request(&self) -> Option<PolkitPendingAuth> {
        pop_polkit_request()
    }

    pub fn has_request(&self) -> bool {
        has_polkit_request()
    }

    pub fn pop_cancelled(&self) -> Option<String> {
        pop_cancelled_cookie()
    }

    pub async fn authenticate(&self, user_name: &str, cookie: &str, password: &str) -> bool {
        authenticate_user(user_name, cookie, password).await.is_ok()
    }
}

pub struct PolkitAgentServer;

#[interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl PolkitAgentServer {
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, Value<'_>>)>,
    ) -> zbus::fdo::Result<()> {
        let _ = details;

        let current_uid = unsafe { libc::getuid() as u32 };
        let mut identity_kind = "unix-user".to_string();
        let mut identity_details: HashMap<String, Value<'static>> = HashMap::new();
        identity_details.insert("uid".to_string(), Value::from(current_uid));

        let mut target_user = None;

        if let Some(first_ident) = identities.first() {
            identity_kind = first_ident.0.clone();
            identity_details.clear();
            for (k, v) in &first_ident.1 {
                if let Ok(owned) = OwnedValue::try_from(v.clone()) {
                    identity_details.insert(k.clone(), Value::from(owned));
                }
            }

            if let Some(name_val) = first_ident.1.get("name") {
                if let Value::Str(s) = name_val {
                    target_user = Some(s.as_str().to_string());
                }
            } else if let Some(uid_val) = first_ident.1.get("uid") {
                let uid = match uid_val {
                    Value::U32(u) => Some(*u),
                    Value::U64(u) => Some(*u as u32),
                    Value::I32(i) => Some(*i as u32),
                    _ => None,
                };
                if let Some(uid) = uid {
                    target_user = get_username_from_uid(uid);
                }
            }
        }

        let user_name = target_user.unwrap_or_else(|| {
            get_username_from_uid(current_uid)
                .or_else(|| std::env::var("USER").ok())
                .unwrap_or_else(|| "root".to_string())
        });

        let req = PolkitAuthRequest {
            action_id: action_id.clone(),
            message: message.clone(),
            icon_name,
            user_name,
            cookie: cookie.clone(),
            uid: current_uid,
            identity_kind,
            identity_details,
        };

        crate::log_info!(
            "POLKIT",
            "Polkit auth request received: action='{action_id}', msg='{message}', user='{}', cookie='{cookie}'",
            req.user_name
        );

        let (tx, rx) = tokio::sync::oneshot::channel();
        push_polkit_request(req, tx);

        match tokio::time::timeout(std::time::Duration::from_secs(120), rx).await {
            Ok(Ok(Ok(()))) => {
                crate::log_info!(
                    "POLKIT",
                    "User authentication successfully authorized by helper for cookie='{cookie}'"
                );
                Ok(())
            }
            _ => {
                cancel_polkit_request(&cookie);
                push_cancelled_cookie(&cookie);
                crate::log_warn!(
                    "POLKIT",
                    "Polkit authentication failed, cancelled by user, or timed out for cookie='{cookie}'!"
                );
                Err(zbus::fdo::Error::Failed(
                    "Authentication failed or cancelled".to_string(),
                ))
            }
        }
    }

    async fn cancel_authentication(&self, cookie: String) -> zbus::fdo::Result<()> {
        crate::log_info!(
            "POLKIT",
            "Polkit Authority requested CancelAuthentication for cookie='{cookie}'"
        );
        let was_in_queue = cancel_polkit_request(&cookie);
        if !was_in_queue {
            push_cancelled_cookie(&cookie);
        }
        Ok(())
    }
}

pub fn start_polkit_agent() {
    let _guard = crate::tokio_handle().enter();
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }

    crate::spawn_tokio(async move {
        loop {
            crate::log_info!(
                "POLKIT",
                "Registering Polkit AuthenticationAgent on System Bus..."
            );

            let server = PolkitAgentServer;

            if let Err(err) = register_agent(server).await {
                crate::log_warn!(
                    "POLKIT",
                    "Polkit Agent error: {err:?}. Re-registering in 4s..."
                );
            } else {
                crate::log_warn!(
                    "POLKIT",
                    "Polkit Agent loop exited unexpectedly. Re-registering in 4s..."
                );
            }

            set_agent_connection(None);

            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        }
    });
}

/// `RegisterAuthenticationAgentWithOptions` 的选项：作为「兜底 agent」注册。
///
/// 只有在 polkit 找不到请求方自己会话的 agent 时才会轮到我们；在无 logind 的
/// live 镜像里，`pkexec`/`gparted` 这类外部进程正是走这条路。
fn fallback_agent_options() -> HashMap<String, Value<'static>> {
    let mut options: HashMap<String, Value> = HashMap::new();
    options.insert("fallback".to_string(), Value::from(true));
    options
}

async fn register_agent(server: PolkitAgentServer) -> Result<()> {
    let system_conn = connection::Builder::system()?
        .serve_at("/org/freedesktop/PolicyKit1/AuthenticationAgent", server)?
        .build()
        .await?;

    set_agent_connection(Some(system_conn.clone()));

    // 没有 LANG 时给 en_US：原来兜底写的是 es_ES，会把 polkit 的提示语变成西班牙语。
    let locale = std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".to_string());
    let object_path = "/org/freedesktop/PolicyKit1/AuthenticationAgent";

    let mut session_registered = false;

    if let Some(session_id) = get_current_session_id() {
        let mut session_details: HashMap<String, Value> = HashMap::new();
        session_details.insert("session-id".to_string(), Value::from(session_id.clone()));

        let reg_result = system_conn
            .call_method(
                Some("org.freedesktop.PolicyKit1"),
                "/org/freedesktop/PolicyKit1/Authority",
                Some("org.freedesktop.PolicyKit1.Authority"),
                "RegisterAuthenticationAgent",
                &(
                    ("unix-session", session_details),
                    locale.as_str(),
                    object_path,
                ),
            )
            .await;

        match reg_result {
            Ok(_) => {
                session_registered = true;
                crate::log_info!("POLKIT", "registered for unix-session:{session_id}");
            }
            Err(err) => {
                crate::log_warn!(
                    "POLKIT",
                    "unix-session registration failed ({err:?}), falling back to unix-process..."
                );
            }
        }
    }

    if !session_registered {
        let pid = std::process::id();
        let mut process_details: HashMap<String, Value> = HashMap::new();
        process_details.insert("pid".to_string(), Value::from(pid));
        process_details.insert("start-time".to_string(), Value::from(0u64));

        // 没有 logind 会话时（本项目的 live 镜像就是这种），按 unix-process 注册的
        // agent 只会匹配「同一个 pid」的请求，pkexec 这种外部进程永远轮不到它，
        // polkit 会退回终端里问密码。polkit ≥ 0.114 的
        // RegisterAuthenticationAgentWithOptions 支持 `fallback`：
        // 请求方找不到自己的会话 agent 时才用它——这才是无 logind 桌面的正解。
        let options = fallback_agent_options();

        let fallback = system_conn
            .call_method(
                Some("org.freedesktop.PolicyKit1"),
                "/org/freedesktop/PolicyKit1/Authority",
                Some("org.freedesktop.PolicyKit1.Authority"),
                "RegisterAuthenticationAgentWithOptions",
                &(
                    ("unix-process", process_details.clone()),
                    locale.as_str(),
                    object_path,
                    options,
                ),
            )
            .await;

        match fallback {
            Ok(_) => crate::log_info!("POLKIT", "registered as fallback agent (no session)"),
            Err(err) => {
                crate::log_warn!(
                    "POLKIT",
                    "fallback registration failed ({err:?}), trying plain unix-process..."
                );
                system_conn
                    .call_method(
                        Some("org.freedesktop.PolicyKit1"),
                        "/org/freedesktop/PolicyKit1/Authority",
                        Some("org.freedesktop.PolicyKit1.Authority"),
                        "RegisterAuthenticationAgent",
                        &(
                            ("unix-process", process_details),
                            locale.as_str(),
                            object_path,
                        ),
                    )
                    .await
                    .context("Failed to register Polkit agent with Authority via unix-process")?;
            }
        }
    }

    crate::log_info!(
        "POLKIT",
        "Successfully registered Polkit AuthenticationAgent on System Bus with PolicyKit1.Authority"
    );

    // Keep service active permanently until system connection is closed
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
    loop {
        interval.tick().await;
        if system_conn.is_closed() {
            break;
        }
    }

    Err(anyhow::anyhow!("System D-Bus connection closed"))
}

async fn authenticate_via_socket(
    user_name: &str,
    cookie: &str,
    password: &str,
) -> Result<(), String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let stream = tokio::net::UnixStream::connect(POLKIT_AGENT_HELPER_SOCKET)
        .await
        .map_err(|e| {
            format!("无法连接 Polkit socket（{POLKIT_AGENT_HELPER_SOCKET}）：{e}")
        })?;

    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    // Polkit helper protocol:
    // 1. send user_name\n
    // 2. send cookie\n
    write_half
        .write_all(format!("{user_name}\n").as_bytes())
        .await
        .map_err(|e| format!("向 Polkit socket 发送用户名失败：{e}"))?;

    write_half
        .write_all(format!("{cookie}\n").as_bytes())
        .await
        .map_err(|e| format!("向 Polkit socket 发送 cookie 失败：{e}"))?;

    write_half
        .flush()
        .await
        .map_err(|e| format!("向 Polkit socket 首次 flush 失败：{e}"))?;

    let mut last_error_msg: Option<String> = None;
    let mut line = String::new();

    loop {
        line.clear();
        let bytes_read = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("读取 Polkit socket 响应失败：{e}"))?;

        if bytes_read == 0 {
            return Err(last_error_msg.unwrap_or_else(|| {
                "认证服务在确认授权前关闭了连接。"
                    .to_string()
            }));
        }

        let trimmed = line.trim();
        crate::log_info!("POLKIT", "polkit-agent-helper response: '{trimmed}'");

        if trimmed.starts_with("PAM_PROMPT_ECHO_OFF") || trimmed.starts_with("PAM_PROMPT_ECHO_ON") {
            write_half
                .write_all(format!("{password}\n").as_bytes())
                .await
                .map_err(|e| format!("向 Polkit socket 发送密码失败：{e}"))?;
            write_half
                .flush()
                .await
                .map_err(|e| format!("向 Polkit socket flush 密码失败：{e}"))?;
        } else if trimmed.starts_with("PAM_ERROR_MSG") {
            let msg = trimmed.trim_start_matches("PAM_ERROR_MSG").trim();
            if !msg.is_empty() {
                last_error_msg = Some(msg.to_string());
            }
        } else if trimmed.starts_with("PAM_TEXT_INFO") {
            let info = trimmed.trim_start_matches("PAM_TEXT_INFO").trim();
            crate::log_info!("POLKIT", "PAM info: {info}");
        } else if trimmed == "SUCCESS" {
            crate::log_info!(
                "POLKIT",
                "Polkit authentication SUCCESS via agent-helper.socket"
            );
            return Ok(());
        } else if trimmed == "FAILURE" {
            crate::log_warn!(
                "POLKIT",
                "Polkit authentication FAILURE via agent-helper.socket"
            );
            return Err(last_error_msg
                .unwrap_or_else(|| "密码不正确，请重试。".to_string()));
        } else {
            crate::log_info!("POLKIT", "Unhandled polkit helper line: '{trimmed}'");
        }
    }
}

async fn run_helper_process(
    path: &str,
    args: &[&str],
    stdin_data: &str,
    timeout_secs: u64,
) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(path);
    for arg in args {
        cmd.arg(arg);
    }
    cmd.kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 {path}：{e}"))?;

    let stdin_bytes = stdin_data.as_bytes().to_vec();
    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdin_fut = async move {
        if let Some(mut in_p) = stdin_pipe {
            use tokio::io::AsyncWriteExt;
            let _ = in_p.write_all(&stdin_bytes).await;
            let _ = in_p.flush().await;
        }
    };

    let stdout_fut = async move {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_pipe {
            use tokio::io::AsyncReadExt;
            let _ = out.read_to_end(&mut buf).await;
        }
        buf
    };

    let stderr_fut = async move {
        let mut buf = Vec::new();
        if let Some(mut err) = stderr_pipe {
            use tokio::io::AsyncReadExt;
            let _ = err.read_to_end(&mut buf).await;
        }
        buf
    };

    let status_fut = async { child.wait().await };

    let wait_all = async move {
        let (_, stdout_buf, stderr_buf, status_res) =
            tokio::join!(stdin_fut, stdout_fut, stderr_fut, status_fut);
        match status_res {
            Ok(status) => Ok(std::process::Output {
                status,
                stdout: stdout_buf,
                stderr: stderr_buf,
            }),
            Err(e) => Err(format!("执行失败：{e}")),
        }
    };

    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), wait_all).await {
        Ok(res) => res,
        Err(_) => {
            let _ = child.start_kill();
            Err("认证超时，请重试。".to_string())
        }
    }
}

pub async fn authenticate_user(
    user_name: &str,
    cookie: &str,
    password: &str,
) -> Result<(), String> {
    let user_name = user_name.trim();
    let cookie = cookie.trim();
    let password = password.trim_end_matches(&['\r', '\n'][..]);

    if password.is_empty() {
        return Err("密码不能为空。".to_string());
    }

    // 1. Try modern Polkit socket activation first (/run/polkit/agent-helper.socket)
    let socket_path = std::path::Path::new(POLKIT_AGENT_HELPER_SOCKET);
    if socket_path.exists() {
        crate::log_info!(
            "POLKIT",
            "Authenticating user '{user_name}' via {POLKIT_AGENT_HELPER_SOCKET}..."
        );
        match tokio::time::timeout(
            std::time::Duration::from_secs(20),
            authenticate_via_socket(user_name, cookie, password),
        )
        .await
        {
            Ok(res) => return res,
            Err(_) => {
                return Err(
                    "认证服务响应超时。".to_string()
                );
            }
        }
    }

    // 2. Fallback to setuid helper binary (legacy systems)
    let helper_paths = [
        "/usr/lib/polkit-1/polkit-agent-helper-1",
        "/usr/libexec/polkit-agent-helper-1",
        "/usr/lib/policykit-1/polkit-agent-helper-1",
        "/usr/libexec/polkit-1/polkit-agent-helper-1",
    ];

    let helper = helper_paths
        .iter()
        .find(|path| std::path::Path::new(path).exists())
        .copied();

    if let Some(helper) = helper {
        let helper_path = std::path::Path::new(helper);
        if is_setuid(helper_path) {
            crate::log_info!(
                "POLKIT",
                "Invoking legacy setuid helper {} for user '{}'...",
                helper,
                user_name
            );

            let stdin_content = format!("{cookie}\n{password}\n");
            match run_helper_process(helper, &[user_name], &stdin_content, 15).await {
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let ok = output.status.success();
                    crate::log_info!(
                        "POLKIT",
                        "polkit-agent-helper-1 result: success={ok}, code={:?}, stderr='{}'",
                        output.status.code(),
                        stderr.trim()
                    );
                    if ok {
                        return Ok(());
                    }
                    return Err(extract_stderr_message(&stderr));
                }
                Err(err) => return Err(format!("认证失败：{err}")),
            }
        }
    }

    crate::log_error!(
        "POLKIT",
        "Neither {POLKIT_AGENT_HELPER_SOCKET} nor a setuid polkit-agent-helper-1 is available."
    );
    Err("无法认证：Polkit socket 不可用，且 helper 二进制没有 setuid 权限。".to_string())
}

fn extract_stderr_message(stderr: &str) -> String {
    let clean: Vec<&str> = stderr
        .lines()
        .map(|l| l.trim())
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with("[sudo]")
                && !l.contains("needs to be setuid")
                && !l.starts_with("polkit-agent-helper-1: pam_authenticate failed")
        })
        .collect();

    if clean.is_empty() {
        "密码不正确，请重试。".to_string()
    } else {
        clean.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 无 logind 的镜像里，agent 必须带 `fallback=true` 才能被 pkexec 的请求选中。
    #[test]
    fn fallback_options_carry_fallback_flag() {
        let options = fallback_agent_options();
        assert_eq!(options.len(), 1);
        assert_eq!(options.get("fallback"), Some(&Value::from(true)));
    }

    #[test]
    fn test_get_username_from_uid() {
        let current_uid = unsafe { libc::getuid() as u32 };
        let username = get_username_from_uid(current_uid);
        assert!(username.is_some(), "Expected username for current UID");
    }

    #[test]
    fn test_get_current_session_id() {
        if let Some(id) = get_current_session_id() {
            assert!(!id.is_empty(), "session id must not be blank");
            assert_ne!(id, "4294967295", "kernel placeholder must be rejected");
        }
        // 容器 / CI 里没有会话，返回 None 是正常结果，不该判失败。
    }

    #[test]
    fn session_id_prefers_env_then_cookie_then_procfs() {
        assert_eq!(
            session_id_from([Some(" 7 "), Some("cookie"), Some("9")]).as_deref(),
            Some("7")
        );
        assert_eq!(
            session_id_from([Some("   "), Some("cookie"), Some("9")]).as_deref(),
            Some("cookie")
        );
        assert_eq!(
            session_id_from([None, None, Some("9\n")]).as_deref(),
            Some("9")
        );
    }

    #[test]
    fn session_id_rejects_kernel_placeholder_and_empty_input() {
        assert_eq!(
            session_id_from([None, Some("4294967295"), Some("4294967295")]),
            None
        );
        assert_eq!(session_id_from([None, None, None]), None);
    }

    #[tokio::test]
    async fn helper_preserves_password_bytes_and_reports_failed_authentication() {
        let output = run_helper_process(
            "/bin/sh",
            &["-c", "IFS= read -r cookie; IFS= read -r password; [ \"$cookie\" = test-cookie ] && [ \"$password\" = ' pass ñ ' ] && printf 'SUCCESS\\n'"],
            "test-cookie\n pass ñ \n",
            2,
        ).await.expect("helper response");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"SUCCESS\n");
        let failed = run_helper_process(
            "/bin/sh",
            &[
                "-c",
                "printf 'FAILURE\\n'; printf 'Credentials rejected\\n' >&2; exit 1",
            ],
            "test-cookie\ninvalid-password\n",
            2,
        )
        .await
        .expect("failed helper response");
        assert!(!failed.status.success());
        assert_eq!(
            extract_stderr_message(&String::from_utf8_lossy(&failed.stderr)),
            "Credentials rejected"
        );
    }

    #[tokio::test]
    async fn cancelling_authentication_stops_the_running_helper() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("test timestamp")
            .as_nanos();
        let pid_path = std::path::PathBuf::from(format!(
            "/tmp/aqua-polkit-helper-{}-{nonce}.pid",
            std::process::id()
        ));
        let script = format!(
            "printf '%s' \"$$\" > '{}'; exec /bin/sleep 30",
            pid_path.display()
        );
        let task = tokio::spawn(async move {
            run_helper_process("/bin/sh", &["-c", &script], "test-cookie\n", 30).await
        });
        let pid = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(text) = tokio::fs::read_to_string(&pid_path).await
                    && let Ok(pid) = text.parse::<libc::pid_t>()
                {
                    break pid;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("helper started");
        task.abort();
        assert!(
            task.await
                .expect_err("cancelled helper task")
                .is_cancelled()
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let status = unsafe { libc::kill(pid, 0) };
                if status == -1
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("helper exited after cancellation");
        tokio::fs::remove_file(pid_path)
            .await
            .expect("remove fixture");
    }

    #[tokio::test]
    async fn test_queue_and_cancellation() {
        let service = PolkitService;
        let cookie = "test-cookie-1234";
        push_cancelled_cookie(cookie);
        assert_eq!(pop_cancelled_cookie(), Some(cookie.to_string()));
        assert_eq!(pop_cancelled_cookie(), None);
        tokio::time::timeout(
            std::time::Duration::from_millis(50),
            service.wait_for_change(),
        )
        .await
        .expect("retained cancellation event");
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(10),
                service.wait_for_change()
            )
            .await
            .is_err()
        );
        let request = |cookie: &str| PolkitAuthRequest {
            action_id: "test.action".into(),
            message: "Authenticate".into(),
            icon_name: String::new(),
            user_name: "test-user".into(),
            cookie: cookie.into(),
            uid: 1000,
            identity_kind: "unix-user".into(),
            identity_details: HashMap::new(),
        };
        let (first_sender, first_receiver) = tokio::sync::oneshot::channel();
        let (second_sender, second_receiver) = tokio::sync::oneshot::channel();
        push_polkit_request(request("first"), first_sender);
        push_polkit_request(request("second"), second_sender);
        tokio::time::timeout(
            std::time::Duration::from_millis(50),
            service.wait_for_change(),
        )
        .await
        .expect("retained request event");
        assert!(cancel_polkit_request("second"));
        assert!(second_receiver.await.expect("cancelled responder").is_err());
        let (first, responder) = service
            .pop_request()
            .expect("first request survives cancellation of second");
        assert_eq!(first.cookie, "first");
        responder.send(Ok(())).expect("reply to first request");
        assert!(first_receiver.await.expect("successful responder").is_ok());
        assert!(service.pop_request().is_none());
    }
}
