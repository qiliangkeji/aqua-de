use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DBusMenuItem {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub visible: bool,
    pub is_separator: bool,
    /// `toggle-type` 是 `checkmark` / `radio` 时的选中态（`toggle-state`）。
    /// 普通菜单项是 `None`——外壳据此决定画不画勾。
    pub checked: Option<bool>,
    /// dbusmenu 的 `icon-name`：主题图标名，外壳去 XDG 图标目录里找。
    pub icon_name: Option<String>,
    /// dbusmenu 的 `shortcut`（`aai`，keysym 数组）翻成可读的 `Ctrl+S`。
    pub shortcut: Option<String>,
    pub children: Vec<DBusMenuItem>,
}

/// 把一个 keysym 翻成菜单里显示的短名；不认识的返回 `None`。
///
/// dbusmenu 的 `shortcut` 是 X11 keysym（`aai`），不是字符串。这里只覆盖
/// 菜单里真正常见的键：字母数字、功能键、方向键和四个修饰键。
fn keysym_label(keysym: u32) -> Option<String> {
    let name = match keysym {
        0xffe1 | 0xffe2 => "Shift",
        0xffe3 | 0xffe4 => "Ctrl",
        0xffe9 | 0xffea => "Alt",
        0xffeb | 0xffec => "Super",
        0xff0d => "Return",
        0xff1b => "Esc",
        0xff09 => "Tab",
        0xff08 => "Backspace",
        0xffff => "Delete",
        0xff50 => "Home",
        0xff57 => "End",
        0xff55 => "PageUp",
        0xff56 => "PageDown",
        0xff51 => "Left",
        0xff52 => "Up",
        0xff53 => "Right",
        0xff54 => "Down",
        0x20 => "Space",
        0xffbe..=0xffc9 => return Some(format!("F{}", keysym - 0xffbe + 1)),
        _ => {
            let ch = char::from_u32(keysym)?;
            if ch.is_ascii_graphic() {
                return Some(ch.to_ascii_uppercase().to_string());
            }
            return None;
        }
    };
    Some(name.to_string())
}

/// `aai` → `["Ctrl", "Shift", "S"]` 的显示串。多个候选组合只取第一组，
/// 修饰键排在前面（和 macOS 菜单的写法一致）。
fn shortcut_label(value: &zbus::zvariant::Value) -> Option<String> {
    let zbus::zvariant::Value::Array(alternatives) = unwrap_val(value) else {
        return None;
    };
    let first = alternatives.iter().next()?;
    let zbus::zvariant::Value::Array(keys) = unwrap_val(first) else {
        return None;
    };
    let mut modifiers = Vec::new();
    let mut key = None;
    for keysym in keys.iter() {
        let code = match unwrap_val(keysym) {
            zbus::zvariant::Value::I32(code) => *code as u32,
            zbus::zvariant::Value::U32(code) => *code,
            _ => continue,
        };
        let Some(label) = keysym_label(code) else {
            continue;
        };
        if matches!(label.as_str(), "Shift" | "Ctrl" | "Alt" | "Super") {
            if !modifiers.contains(&label) {
                modifiers.push(label);
            }
        } else {
            key = Some(label);
        }
    }
    let key = key?;
    modifiers.push(key);
    Some(modifiers.join("+"))
}

fn unwrap_val<'a, 'b>(val: &'a zbus::zvariant::Value<'b>) -> &'a zbus::zvariant::Value<'b> {
    let mut curr = val;
    while let zbus::zvariant::Value::Value(inner) = curr {
        curr = inner;
    }
    curr
}

pub async fn fetch_dbus_menu(
    conn: &zbus::Connection,
    bus_name: &str,
    menu_path: &str,
) -> Vec<DBusMenuItem> {
    let interfaces = ["com.canonical.dbusmenu", "org.ayatana.dbusmenu"];

    for iface in interfaces {
        // 先 AboutToShow(0)：动态菜单（Wi-Fi 列表、最近文件）就是靠这一步
        // 才把内容填进 dbusmenu；不调的话 GetLayout 拿到的永远是上一次的快照。
        // 应用可以不实现 / 返回错误，所以这里只尽力而为。
        let _ = conn
            .call_method(
                Some(bus_name),
                menu_path,
                Some(iface),
                "AboutToShow",
                &(0i32,),
            )
            .await;

        if let Ok(msg) = conn
            .call_method(
                Some(bus_name),
                menu_path,
                Some(iface),
                "GetLayout",
                &(0i32, 10i32, Vec::<String>::new()),
            )
            .await
        {
            let body = msg.body();
            type MenuLayout<'a> = (
                i32,
                HashMap<String, zbus::zvariant::Value<'a>>,
                Vec<zbus::zvariant::Value<'a>>,
            );
            if let Ok((_rev, (_root_id, _props, children))) =
                body.deserialize::<(u32, MenuLayout<'_>)>()
            {
                let mut items = Vec::new();
                for child in children {
                    if let Some(item) = parse_single_item(&child) {
                        items.push(item);
                    }
                }
                if !items.is_empty() {
                    return items;
                }
            } else if let Ok((_rev, root_val)) = body.deserialize::<(u32, zbus::zvariant::Value)>()
            {
                let items = parse_menu_node(&root_val);
                if !items.is_empty() {
                    return items;
                }
            }
        }
    }

    vec![]
}

pub async fn trigger_dbus_menu_item(
    conn: &zbus::Connection,
    bus_name: &str,
    menu_path: &str,
    item_id: i32,
) -> anyhow::Result<()> {
    let interfaces = ["com.canonical.dbusmenu", "org.ayatana.dbusmenu"];
    for iface in interfaces {
        let res = conn
            .call_method(
                Some(bus_name),
                menu_path,
                Some(iface),
                "Event",
                &(item_id, "clicked", zbus::zvariant::Value::U32(0), 0u32),
            )
            .await;
        if res.is_ok() {
            return Ok(());
        }
    }
    Ok(())
}

fn parse_menu_node(val: &zbus::zvariant::Value) -> Vec<DBusMenuItem> {
    let mut items = Vec::new();
    let unwrapped = unwrap_val(val);
    let root_struct = match unwrapped {
        zbus::zvariant::Value::Structure(s) => s,
        _ => {
            return items;
        }
    };

    let fields = root_struct.fields();
    if fields.len() < 3 {
        return items;
    }

    // Children array is field index 2
    let children_val = unwrap_val(&fields[2]);
    let children_arr = match children_val {
        zbus::zvariant::Value::Array(a) => a,
        _ => {
            return items;
        }
    };

    for child in children_arr.iter() {
        if let Some(item) = parse_single_item(child) {
            items.push(item);
        }
    }

    items
}

fn parse_single_item(val: &zbus::zvariant::Value) -> Option<DBusMenuItem> {
    let unwrapped = unwrap_val(val);
    let s = match unwrapped {
        zbus::zvariant::Value::Structure(s) => s,
        _ => {
            return None;
        }
    };

    let fields = s.fields();
    if fields.len() < 2 {
        return None;
    }

    let id = match unwrap_val(&fields[0]) {
        zbus::zvariant::Value::I32(i) => *i,
        zbus::zvariant::Value::U32(u) => *u as i32,
        _ => {
            return None;
        }
    };

    let mut label = String::new();
    let mut enabled = true;
    let mut visible = true;
    let mut is_separator = false;
    let mut toggle_type = String::new();
    let mut toggle_state = false;
    let mut icon_name = None;
    let mut shortcut = None;

    let dict_val = unwrap_val(&fields[1]);
    if let zbus::zvariant::Value::Dict(d) = dict_val {
        let mut map: HashMap<String, &zbus::zvariant::Value> = HashMap::new();
        for (k, v) in d.iter() {
            let k_unwrapped = unwrap_val(k);
            if let zbus::zvariant::Value::Str(ks) = k_unwrapped {
                map.insert(ks.to_string(), unwrap_val(v));
            }
        }

        if let Some(val) = map.get("label") {
            if let zbus::zvariant::Value::Str(l) = unwrap_val(val) {
                label = l.replace('_', "");
            }
        }
        if let Some(val) = map.get("enabled") {
            if let zbus::zvariant::Value::Bool(b) = unwrap_val(val) {
                enabled = *b;
            }
        }
        if let Some(val) = map.get("visible") {
            if let zbus::zvariant::Value::Bool(b) = unwrap_val(val) {
                visible = *b;
            }
        }
        if let Some(val) = map.get("type") {
            if let zbus::zvariant::Value::Str(t) = unwrap_val(val) {
                if t == "separator" {
                    is_separator = true;
                }
            }
        }
        // dbusmenu 的勾选态：`toggle-type` 说明是勾选/单选，`toggle-state`
        // 是 0/1（规范里是 i32，少数实现给 bool）。没有 toggle-type 的项
        // 不该画勾——`checked` 保持 None，和「未勾选」区分开。
        if let Some(val) = map.get("toggle-type") {
            if let zbus::zvariant::Value::Str(t) = unwrap_val(val) {
                toggle_type = t.to_string();
            }
        }
        if let Some(val) = map.get("toggle-state") {
            match unwrap_val(val) {
                zbus::zvariant::Value::I32(state) => toggle_state = *state != 0,
                zbus::zvariant::Value::U32(state) => toggle_state = *state != 0,
                zbus::zvariant::Value::Bool(state) => toggle_state = *state,
                _ => {}
            }
        }
        if let Some(val) = map.get("shortcut") {
            shortcut = shortcut_label(val);
        }
        // icon-name 只接受普通名字（不带路径），外壳会去主题目录里找；
        // 带 `/` 或 `..` 的直接丢掉，别让 dbus 决定文件路径。
        if let Some(val) = map.get("icon-name") {
            if let zbus::zvariant::Value::Str(name) = unwrap_val(val) {
                let name = name.trim();
                if !name.is_empty()
                    && !name.contains('/')
                    && !name.contains('\\')
                    && !name.contains("..")
                {
                    icon_name = Some(name.to_string());
                }
            }
        }
    }

    if !visible {
        return None;
    }

    let checked = matches!(toggle_type.as_str(), "checkmark" | "radio").then_some(toggle_state);

    let mut children = Vec::new();
    if fields.len() >= 3 {
        let children_val = unwrap_val(&fields[2]);
        if let zbus::zvariant::Value::Array(arr) = children_val {
            for c in arr.iter() {
                if let Some(child_item) = parse_single_item(c) {
                    children.push(child_item);
                }
            }
        }
    }

    Some(DBusMenuItem {
        id,
        label,
        enabled,
        visible,
        is_separator,
        checked,
        icon_name,
        shortcut,
        children,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysyms_become_readable_menu_labels() {
        assert_eq!(keysym_label(0xffe3).as_deref(), Some("Ctrl"));
        assert_eq!(keysym_label(0xffe1).as_deref(), Some("Shift"));
        assert_eq!(keysym_label(0xff0d).as_deref(), Some("Return"));
        assert_eq!(keysym_label(u32::from(b's')).as_deref(), Some("S"));
        assert_eq!(keysym_label(0xffbe).as_deref(), Some("F1"));
        assert_eq!(keysym_label(0), None);
    }
}
