//! `aqua-uinject`：用 `/dev/uinput` 造一块**内核输入设备**，往里面写按键。
//!
//! 为什么需要：VM 里能用的 `wtype` 走的是
//! `zwp_virtual_keyboard_v1`——它从合成器内部直接喂键盘，绕过了 libinput。
//! 物理键盘走的是「内核 evdev → libinput → niri」，两条路在 niri 之前并不相同；
//! 所以 `wtype` 证明不了「插上真键盘也能按」。uinput 造出来的设备会被内核
//! 当成一块真的 USB 键盘注册到 `/dev/input/event*`，libinput / niri 认不出
//! 它和物理键盘的区别，只差最后那一下硬件扫描码。
//!
//! 只用于验收与排障，不参与桌面日常路径。设备名带 `aqua-verify` 前缀，
//! `libinput list-devices` 里一眼能看出来是测试设备。

/// 一块虚拟设备要声明哪些能力。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 键盘：只按键
    Keyboard,
    /// 鼠标：相对位移 + 左右键
    Pointer,
}

/// 支持的按键（`/usr/include/linux/input-event-codes.h` 里的数值）。
///
/// 名字同时认 `XF86*` 别名与短名：niri 的 `binds` 里写的是 XF86 键名，
/// 验收脚本照抄配置更不容易写错。
pub fn key_code(name: &str) -> Option<u16> {
    let normalized = name.trim();
    let upper = normalized.to_ascii_uppercase();
    match upper.as_str() {
        "XF86AUDIORAISEVOLUME" | "XF86AUDIOVOLUMEUP" | "VOLUMEUP" => Some(115),
        "XF86AUDIOLOWERVOLUME" | "XF86AUDIOVOLUMEDOWN" | "VOLUMEDOWN" => Some(114),
        "XF86AUDIOMUTE" | "MUTE" => Some(113),
        "XF86MONBRIGHTNESSUP" | "BRIGHTNESSUP" => Some(225),
        "XF86MONBRIGHTNESSDOWN" | "BRIGHTNESSDOWN" => Some(224),
        "ENTER" | "RETURN" => Some(28),
        "ESC" | "ESCAPE" => Some(1),
        "SPACE" => Some(57),
        "TAB" => Some(15),
        _ => {
            // 也接受 `code:115` 这种直写扫描码，方便临时排障。
            upper
                .strip_prefix("CODE:")
                .and_then(|digits| digits.parse::<u16>().ok())
        }
    }
}

/// 一条命令行。返回值里的 `String` 是给日志/用量提示用的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Key(u16),
    Move(i32, i32),
    Click { right: bool },
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    let Some(first) = args.first() else {
        return Err(usage());
    };
    match first.as_str() {
        "key" => {
            let Some(name) = args.get(1) else {
                return Err("用法：aqua-uinject key <键名|code:数字>".to_string());
            };
            key_code(name)
                .map(Command::Key)
                .ok_or_else(|| format!("不认识的键名：{name}（可用 XF86AudioRaiseVolume 等）"))
        }
        "move" => {
            let dx = args.get(1).and_then(|text| text.parse::<i32>().ok());
            let dy = args.get(2).and_then(|text| text.parse::<i32>().ok());
            match (dx, dy) {
                (Some(dx), Some(dy)) => Ok(Command::Move(dx, dy)),
                _ => Err("用法：aqua-uinject move <dx> <dy>".to_string()),
            }
        }
        "click" => {
            let right = matches!(args.get(1).map(String::as_str), Some("right"));
            Ok(Command::Click { right })
        }
        _ => Err(usage()),
    }
}

pub fn usage() -> String {
    "用法：aqua-uinject key <键名|code:数字> | move <dx> <dy> | click [left|right]".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn media_keys_match_the_kernel_codes_niri_binds() {
        assert_eq!(key_code("XF86AudioRaiseVolume"), Some(115));
        assert_eq!(key_code("XF86AudioMute"), Some(113));
        assert_eq!(key_code("XF86MonBrightnessUp"), Some(225));
        assert_eq!(key_code("XF86MonBrightnessDown"), Some(224));
    }

    #[test]
    fn raw_codes_are_accepted_for_debugging() {
        assert_eq!(key_code("code:115"), Some(115));
        assert_eq!(key_code("code:999"), Some(999));
        assert_eq!(key_code("code:abc"), None);
    }

    #[test]
    fn parses_the_three_commands() {
        assert_eq!(
            parse(&args(&["key", "XF86AudioMute"])),
            Ok(Command::Key(113))
        );
        assert_eq!(parse(&args(&["move", "-12", "8"])), Ok(Command::Move(-12, 8)));
        assert_eq!(
            parse(&args(&["click", "right"])),
            Ok(Command::Click { right: true })
        );
        assert_eq!(
            parse(&args(&["click"])),
            Ok(Command::Click { right: false })
        );
    }

    #[test]
    fn rejects_bad_usage() {
        assert!(parse(&[]).is_err());
        assert!(parse(&args(&["key"])).is_err());
        assert!(parse(&args(&["key", "nope"])).is_err());
        assert!(parse(&args(&["move", "1"])).is_err());
    }
}
