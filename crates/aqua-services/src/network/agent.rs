//! BlueZ 配对代理（`org.bluez.Agent1`）。
//!
//! 没有代理时，BlueZ 一遇到要确认的配对就直接把 `pair` 打回来（`bluetoothctl`
//! 报 `Failed to pair: org.bluez.Error.AuthenticationFailed`），界面上表现为
//! 「点配对没反应」。macOS 上这一步是系统弹一个六位码，用户按下「配对」。
//!
//! 这里补的是那条链路的最小实现：
//! - 以 `KeyboardDisplay` 能力注册成默认代理（能显示六位码、也能要 PIN）；
//! - **只在用户确实发起配对时放行**：开扫描或点「配对」会打开一个 120 秒的窗口
//!   （见 [`open_pairing_window`]），窗口外一律拒绝 —— 否则附近任何人按一下
//!   配对键就能把设备塞进这台机器；
//! - 被问到的六位码/请求写进 `NetworkStatus.bluetooth_pairing`，界面据此说话。
//!
//! 不做「自动接受一切」：那是把配对确认变成摆设。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::interface;
use zbus::zvariant::ObjectPath;

/// 代理对象路径。放在 BlueZ 自己的命名空间外，避免和真代理撞车。
pub const AGENT_PATH: &str = "/org/aqua/bluez/agent";

/// 配对窗口：用户点了扫描/配对之后，这么多秒内允许别的设备配对。
const WINDOW: Duration = Duration::from_secs(120);

/// 窗口状态的共享句柄。`open` 由服务层调用，代理只读。
#[derive(Debug, Default)]
pub struct Window {
    until: Option<Instant>,
    /// 最近一次被问到的六位码，给界面用（"123456" 这种）。
    pub last_passkey: Option<String>,
    pub last_device: Option<String>,
}

impl Window {
    pub fn open(&mut self) {
        self.until = Some(Instant::now() + WINDOW);
    }

    pub fn is_open(&self) -> bool {
        // `/run/aqua/bt-pairing` 是给脚本/验收用的手动开关：touch 一下就算
        // 「用户在场」，删掉就恢复拒绝。
        if std::path::Path::new("/run/aqua/bt-pairing").exists() {
            return true;
        }
        self.until.is_some_and(|until| Instant::now() < until)
    }

    pub fn remaining(&self) -> Option<Duration> {
        let until = self.until?;
        let now = Instant::now();
        (now < until).then(|| until - now)
    }
}

/// 全局窗口。`start()` 可能被多次调用（多次进设置页），用 OnceLock 保证
/// 只有一份状态，否则第二个代理注册会顶掉第一个、窗口也各记各的。
static SHARED: Mutex<Option<Arc<Mutex<Window>>>> = Mutex::new(None);

fn shared_window() -> Arc<Mutex<Window>> {
    let mut slot = SHARED.lock().unwrap_or_else(|error| error.into_inner());
    slot.get_or_insert_with(|| Arc::new(Mutex::new(Window::default())))
        .clone()
}

/// 打开配对窗口。开扫描、点配对、进蓝牙设置都会调。
pub fn open_pairing_window() {
    if let Ok(mut window) = shared_window().lock() {
        window.open();
    }
}

/// 把设备路径缩成 `dev_XX_XX_...` 里最后两段，日志里够认了。
fn short_device(path: &ObjectPath<'_>) -> String {
    path.as_str()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .replace('_', ":")
}

fn rejected(what: &str) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(format!(
        "org.bluez.Error.Rejected: {what} 未获批准（先在本机发起配对/扫描）"
    ))
}

struct Agent1 {
    window: Arc<Mutex<Window>>,
}

#[interface(name = "org.bluez.Agent1")]
impl Agent1 {
    async fn release(&self) {}

    async fn request_pin_code(&self, _device: ObjectPath<'_>) -> zbus::fdo::Result<String> {
        // PIN 码是给老式设备（键盘输 PIN）用的，界面上没有输入框，拒绝比编一个号强。
        Err(rejected("RequestPinCode"))
    }

    async fn display_pin_code(&self, device: ObjectPath<'_>, pincode: &str) {
        self.record(&device, pincode);
    }

    async fn request_passkey(&self, _device: ObjectPath<'_>) -> zbus::fdo::Result<u32> {
        Err(rejected("RequestPasskey"))
    }

    async fn display_passkey(&self, device: ObjectPath<'_>, passkey: u32, _entered: u16) {
        self.record(&device, &format!("{passkey:06}"));
    }

    async fn request_confirmation(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
    ) -> zbus::fdo::Result<()> {
        self.record(&device, &format!("{passkey:06}"));
        self.allow("RequestConfirmation")
    }

    async fn request_authorization(&self, device: ObjectPath<'_>) -> zbus::fdo::Result<()> {
        self.record(&device, "");
        self.allow("RequestAuthorization")
    }

    async fn authorize_service(
        &self,
        device: ObjectPath<'_>,
        _uuid: &str,
    ) -> zbus::fdo::Result<()> {
        self.record(&device, "");
        self.allow("AuthorizeService")
    }

    async fn cancel(&self) {}
}

impl Agent1 {
    fn record(&self, device: &ObjectPath<'_>, passkey: &str) {
        if let Ok(mut window) = self.window.lock() {
            window.last_device = Some(short_device(device));
            window.last_passkey = (!passkey.is_empty()).then(|| passkey.to_string());
        }
    }

    fn allow(&self, what: &str) -> zbus::fdo::Result<()> {
        let open = self
            .window
            .lock()
            .map(|window| window.is_open())
            .unwrap_or(false);
        if open {
            Ok(())
        } else {
            Err(rejected(what))
        }
    }
}

#[zbus::proxy(
    interface = "org.bluez.AgentManager1",
    default_service = "org.bluez",
    default_path = "/org/bluez"
)]
trait AgentManager1 {
    fn register_agent(&self, agent: ObjectPath<'_>, capability: &str) -> zbus::Result<()>;
    fn request_default_agent(&self, agent: ObjectPath<'_>) -> zbus::Result<()>;
    fn unregister_agent(&self, agent: ObjectPath<'_>) -> zbus::Result<()>;
}

/// 在系统总线上注册代理。BlueZ 不在、或已经注册过，都只是安静地返回：
/// 蓝牙是可选能力，不该让整个网络服务起不来。
pub fn start() {
    let window = shared_window();
    crate::spawn_tokio(async move {
        let conn = match zbus::Connection::system().await {
            Ok(conn) => conn,
            Err(_) => return,
        };
        let agent = Agent1 { window };
        if conn
            .object_server()
            .at(AGENT_PATH, agent)
            .await
            .is_err()
        {
            return;
        }
        let Ok(manager) = AgentManager1Proxy::new(&conn).await else {
            return;
        };
        let path = match ObjectPath::try_from(AGENT_PATH) {
            Ok(path) => path,
            Err(_) => return,
        };
        if manager.register_agent(path.clone(), "KeyboardDisplay").await.is_ok() {
            let _ = manager.request_default_agent(path).await;
            eprintln!("[bluez] 配对代理已注册（{AGENT_PATH}, KeyboardDisplay）");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_is_closed_until_opened() {
        let mut window = Window::default();
        // `/run/aqua/bt-pairing` 在开发机上通常不存在；存在时这条断言跳过。
        if std::path::Path::new("/run/aqua/bt-pairing").exists() {
            return;
        }
        assert!(!window.is_open());
        window.open();
        assert!(window.is_open());
        assert!(window.remaining().is_some());
    }

    #[test]
    fn device_path_becomes_a_readable_mac() {
        let path = ObjectPath::try_from("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF").unwrap();
        assert_eq!(short_device(&path), "dev:AA:BB:CC:DD:EE:FF");
    }

    #[test]
    fn rejected_error_names_the_bluez_error() {
        let text = format!("{}", rejected("RequestConfirmation"));
        assert!(text.contains("org.bluez.Error.Rejected"));
    }
}
