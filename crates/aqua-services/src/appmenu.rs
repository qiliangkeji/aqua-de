//! 第三方应用的全局菜单（`com.canonical.dbusmenu`）发现与拉取。
//!
//! 现实里没有统一的「把菜单交给 Wayland 合成器」协议，桌面只能按应用类型分头猜：
//!
//! - GTK3/GTK4：应用在 `org.gtk.Application` 上挂 `_GTK_MENUBAR_OBJECT_PATH`
//!   或 `_GTK_APP_MENU_OBJECT_PATH`，值就是 dbusmenu 的对象路径；
//! - Qt / 其它：通常把菜单导出在固定的 `/MenuBar`，并另向
//!   `com.canonical.AppMenu.Registrar` 注册（后者按 X11 window id 索引，
//!   Wayland 下拿不到，只能作为兜底）；
//! - 还有一部分应用什么都不导出，外壳必须安静地回退到通用菜单。
//!
//! `app_id` 先直接当 bus name 试（GTK 应用通常就是 `org.gnome.Nautilus`
//! 这类反向域名）；对不上时再用 pid 反查 session bus 上的连接。整个过程
//! 只读，不抢 name、不改应用状态。

use std::time::Duration;

use zbus::Connection;

use crate::dbus_util::get_shared_session_conn;
use crate::tray::dbus_menu::{DBusMenuItem, fetch_dbus_menu, trigger_dbus_menu_item};

/// 一次成功的菜单发现结果。
#[derive(Debug, Clone)]
pub struct LocatedMenu {
    pub bus_name: String,
    pub path: String,
    pub roots: Vec<DBusMenuItem>,
}

const GTK_APP_PATH: &str = "/org/gtk/Application";
const GTK_APP_IFACE: &str = "org.gtk.Application";
/// GTK 的菜单对象路径；不同版本/不同应用落点不完全一样，按命中率排。
const KNOWN_PATHS: [&str; 4] = [
    "/org/gtk/Application/anonymous",
    "/MenuBar",
    "/menubar",
    "/com/canonical/menu",
];
/// 一次发现最多反查这么多 bus name，避免焦点切换时把 session bus 扫穿。
const MAX_PID_PROBES: usize = 48;

/// 找一扇真实窗口导出的菜单。`app_id` 为空时只按 pid 找。
pub async fn fetch(app_id: &str, pid: Option<i32>, window_id: u64) -> Option<LocatedMenu> {
    let conn = get_shared_session_conn().await?;

    if !app_id.is_empty()
        && let Some(menu) = probe(&conn, app_id, window_id).await
    {
        return Some(menu);
    }

    let pid = pid.filter(|pid| *pid > 0)? as u32;
    let names = list_names(&conn).await;
    let mut probes = 0usize;
    for name in names {
        if probes >= MAX_PID_PROBES {
            break;
        }
        if name.starts_with(':') || name == app_id || name == "org.freedesktop.DBus" {
            continue;
        }
        // 先看 owner pid：这一步比拉菜单便宜，能把绝大多数无关连接挡掉。
        if process_id(&conn, &name).await != Some(pid) {
            continue;
        }
        probes += 1;
        if let Some(menu) = probe(&conn, &name, window_id).await {
            return Some(menu);
        }
    }
    None
}

/// 把点击回传给导出方。失败时返回错误，外壳只记日志，不弹窗打断用户。
pub async fn activate(bus_name: &str, path: &str, id: i32) -> anyhow::Result<()> {
    let conn = get_shared_session_conn()
        .await
        .ok_or_else(|| anyhow::anyhow!("session bus 不可用"))?;
    trigger_dbus_menu_item(&conn, bus_name, path, id).await
}

async fn probe(conn: &Connection, bus_name: &str, window_id: u64) -> Option<LocatedMenu> {
    let mut paths: Vec<String> = Vec::new();
    for prop in ["_GTK_MENUBAR_OBJECT_PATH", "_GTK_APP_MENU_OBJECT_PATH"] {
        if let Some(path) = gtk_property(conn, bus_name, prop).await
            && !path.is_empty()
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    for path in KNOWN_PATHS {
        if !paths.iter().any(|known| known == path) {
            paths.push(path.to_string());
        }
    }
    // AppMenu Registrar 的约定路径：拿不到 X11 window id 时，niri 的 id
    // 至少能覆盖「按窗口注册」且 id 恰好一致的应用，失败也无副作用。
    let registrar_path = format!("/com/canonical/menu/{window_id}");
    if !paths.contains(&registrar_path) {
        paths.push(registrar_path);
    }

    for path in paths {
        let roots = fetch_dbus_menu(conn, bus_name, &path).await;
        if !roots.is_empty() {
            return Some(LocatedMenu {
                bus_name: bus_name.to_string(),
                path,
                roots,
            });
        }
    }
    None
}

async fn gtk_property(conn: &Connection, bus_name: &str, property: &str) -> Option<String> {
    let proxy = zbus::Proxy::new(conn, bus_name, GTK_APP_PATH, GTK_APP_IFACE)
        .await
        .ok()?;
    // 属性不存在时 zbus 返回错误，正好当「这个应用没导出」。
    tokio::time::timeout(Duration::from_millis(350), proxy.get_property::<String>(property))
        .await
        .ok()?
        .ok()
}

async fn list_names(conn: &Connection) -> Vec<String> {
    let Ok(reply) = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "ListNames",
            &(),
        )
        .await
    else {
        return Vec::new();
    };
    reply.body().deserialize::<Vec<String>>().unwrap_or_default()
}

async fn process_id(conn: &Connection, name: &str) -> Option<u32> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetConnectionUnixProcessID",
            &(name,),
        )
        .await
        .ok()?;
    reply.body().deserialize::<u32>().ok()
}
