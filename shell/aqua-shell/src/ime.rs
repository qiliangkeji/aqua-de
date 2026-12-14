//! 输入法状态：优先读 fcitx5，读不到再退回 niri 的 xkb 布局短名。
//!
//! 菜单栏以前直接显示 niri 的布局短名（"US"），切到拼音仍然是 "US"——
//! 那是键盘布局，不是输入法状态（缺口文档 5.7.6）。
//!
//! fcitx5 自带 `fcitx5-remote`：
//! - `-n` 打印当前输入法名（"Pinyin" / "拼音" / "keyboard-us"）
//! - `-t` 在中/英之间切换
//!
//! 这里只做“读名字 + 切中英”两件事；输入法列表仍由 fcitx5 自己维护，
//! 不在外壳里复制一份。进程调用失败（没装 fcitx5、Windows 出图）时静默退回布局名。

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 缓存 2 秒：菜单栏只在需要时重画，不能每秒起一个进程。
/// 切完输入法要立刻看到变化，所以 `toggle()` 会主动清缓存。
static CACHE: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);

/// 菜单栏/设置里「有没有可用的输入法」也只问一次：每帧 `which fcitx5`
/// 会把状态区拖慢，而装没装输入法在一次会话里不会变。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
static AVAILABLE: Mutex<Option<bool>> = Mutex::new(None);

/// 没有 fcitx5 profile 时写的那一份：键盘 US + 拼音，**默认拼音**。
///
/// 以前默认 IM 指向 keyboard-us：镜像装好拼音、用户也能看到「输入法」，
/// 但一启动就是英文，打字只会出字母——「输入法不支持中文」就是这么来的。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const DEFAULT_PROFILE: &str = "\
[Groups/0]
Name=Default
Default Layout=us
DefaultIM=pinyin

[Groups/0/Items/0]
Name=keyboard-us
Layout=

[Groups/0/Items/1]
Name=pinyin
Layout=

[GroupOrder]
0=Default
";

fn clear_cache() {
    if let Ok(mut cache) = CACHE.lock() {
        *cache = None;
    }
}

/// 上一次「报给菜单栏」的输入法状态。
///
/// `Tick` 不再每秒重画菜单栏之后，状态变化得自己举手：`dirty_of` 每个 Tick
/// 调一次 [`take_changed`]，只有真的变了才补画菜单栏，否则「拼 / EN」会停在
/// 旧值上直到别的消息碰巧把菜单栏标脏。
static SEEN: Mutex<Option<Option<String>>> = Mutex::new(None);

/// 输入法状态自上次询问之后变了吗？（供 `shell::dirty_of` 的 Tick 分支使用）
pub fn take_changed() -> bool {
    let now = current();
    let mut seen = SEEN.lock().unwrap_or_else(|poison| poison.into_inner());
    let changed = seen.as_ref() != Some(&now);
    *seen = Some(now);
    changed
}

/// 当前 fcitx5 输入法名；没有 fcitx5 时返回 `None`。
pub fn current() -> Option<String> {
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some((at, value)) = cache.as_ref() {
        if at.elapsed() < Duration::from_secs(2) {
            return value.clone();
        }
    }
    let value = query();
    *cache = Some((Instant::now(), value.clone()));
    value
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn query() -> Option<String> {
    let output = command("fcitx5-remote").arg("-n").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!name.is_empty()).then_some(name)
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn query() -> Option<String> {
    None
}

/// `PATH` 里有这个可执行文件吗？（不真的启动它）
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn binary_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
        .unwrap_or(false)
}

/// 起 fcitx5 的小工具命令：系统路径里有就走绝对路径，避免 systemd /
/// niri `spawn` 给的 PATH 比登录 shell 短。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn command(name: &str) -> std::process::Command {
    let absolute = format!("/usr/bin/{name}");
    if std::path::Path::new(&absolute).is_file() {
        std::process::Command::new(absolute)
    } else {
        std::process::Command::new(name)
    }
}

/// fcitx5 有没有装。菜单栏/设置只在装了的时候显示中文输入入口。
pub fn available() -> bool {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let mut cached = AVAILABLE.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(value) = *cached {
            return value;
        }
        let value = std::path::Path::new("/usr/bin/fcitx5").is_file()
            || binary_exists("fcitx5")
            || binary_exists("fcitx5-remote");
        *cached = Some(value);
        value
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        false
    }
}

/// 拼音引擎在不在这台机器上（fcitx5-chinese-addons）。
pub fn pinyin_installed() -> bool {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        // 常见路径；不同发行版多包一层的用 `/usr/lib/*/fcitx5/...`，这里一并找。
        if std::path::Path::new("/usr/share/fcitx5/addon/pinyin.conf").is_file() {
            return true;
        }
        std::fs::read_dir("/usr/lib")
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| entry.path().join("fcitx5/pinyin.conf").is_file())
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        false
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn profile_path() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|home| std::path::PathBuf::from(home).join(".config"))
        })
        .map(|base| base.join("fcitx5/profile"))
}

/// 没有 profile 时补一份「键盘 US + 拼音，拼音默认」。
///
/// 不覆盖已有文件：用户自己调过输入源顺序，外壳只负责保证「至少有一个
/// 中文入口」，不是每次启动都把配置改回去。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn ensure_profile() {
    let Some(path) = profile_path() else {
        return;
    };
    if path.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, DEFAULT_PROFILE);
}

/// fcitx5 在不在跑；没跑就拉起来（只负责启动，不切输入法）。
///
/// 真机上会话入口会先启动它，但 `aqua-shell` 也可能被单独运行，或 fcitx5
/// 被 `--replace` 重启后没起来。每次点「拼音」都确保一次，失败就返回 false。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn ensure_running() -> bool {
    if current().is_some() {
        return true;
    }
    if !available() {
        return false;
    }
    ensure_profile();
    // 用户数据目录先建好：fcitx5 首次启动时写 pinyin history 失败会报错，
    // 虽然不影响输入，但日志里天天出现同一行会被当成故障。
    if let Some(home) = std::env::var_os("HOME") {
        let _ = std::fs::create_dir_all(
            std::path::PathBuf::from(home).join(".local/share/fcitx5/pinyin"),
        );
    }
    let _ = command("fcitx5")
        .arg("-d")
        .arg("--replace")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    clear_cache();

    // 最多等 300ms：点完菜单就能看到「拼音」打勾。再慢就留给下一次重画，
    // 别为了一个状态把菜单卡住。
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        if current().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
        clear_cache();
    }
    current().is_some()
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub fn ensure_running() -> bool {
    false
}

/// 切到某个 fcitx5 输入源（`pinyin` / `keyboard-us` …），并激活它。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn switch_to(name: &str) -> bool {
    if !ensure_running() {
        return false;
    }
    let switched = command("fcitx5-remote")
        .arg("-s")
        .arg(name)
        .status()
        .is_ok_and(|status| status.success());
    // `-s` 只换当前输入源；如果 fcitx5 处于「英文/未激活」态，再 `-o` 打开。
    let _ = command("fcitx5-remote").arg("-o").status();
    clear_cache();
    switched
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub fn switch_to(_name: &str) -> bool {
    false
}

/// 菜单栏/状态菜单的「拼音」：起输入法并切到拼音。
pub fn use_pinyin() -> bool {
    switch_to("pinyin")
}

/// 菜单栏/状态菜单的「英文键盘」：收起输入法，走 xkb 布局。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn use_english() {
    let _ = command("fcitx5-remote").arg("-c").status();
    clear_cache();
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub fn use_english() {}

/// 按 settings 的 `ime_enabled` 起 / 停 fcitx5。
///
/// fcitx5 只在启动时读 `~/.config/fcitx5/profile`，所以改完输入源必须重启它才
/// 生效。`fcitx5-remote -r` 是官方给的「重载配置」，比重启进程轻；没有这个
/// 子命令时退到 `-e`（退出）再拉起。都没有（没装 fcitx5）就静默返回。
pub fn restart(enabled: bool) {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        if !enabled {
            let _ = command("fcitx5-remote").arg("-e").status();
            return;
        }
        let reloaded = command("fcitx5-remote")
            .arg("-r")
            .output()
            .is_ok_and(|output| output.status.success());
        if !reloaded {
            // `-r` 失败通常是「没在跑」：直接拉起一个新的。
            let _ = command("fcitx5")
                .arg("-d")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = enabled;
    }
    if let Ok(mut cache) = CACHE.lock() {
        *cache = None;
    }
}

/// 中/英切换；没装 fcitx5 时什么也不做。
pub fn toggle() {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let _ = command("fcitx5-remote")
            .arg("-t")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    if let Ok(mut cache) = CACHE.lock() {
        *cache = None;
    }
}

/// 菜单栏/面板里显示的短标签：中文输入法 → 「拼」，英文键盘 → 「EN」。
///
/// `fallback` 是 niri 的布局短名（`Layouts::short()`），在没装 fcitx5 时使用。
pub fn label(fallback: &str) -> String {
    match current() {
        Some(name) => short_name(&name),
        None => fallback.to_string(),
    }
}

/// 输入法名 → 两三个字符的标签。fcitx5 的 `-n` 在不同发行版会返回
/// 显示名（"拼音"）或内部名（"pinyin"），两种都要认。
pub fn short_name(name: &str) -> String {
    let lower = name.to_lowercase();
    if name.contains('拼')
        || lower.contains("pinyin")
        || lower.contains("shuangpin")
        || lower.contains("wubi")
        || lower.contains("cangjie")
        || lower.contains("zhuyin")
        || name.contains('五')
    {
        return crate::i18n::t("拼", "拼").to_string();
    }
    if lower.contains("keyboard") || lower == "us" || lower.ends_with("-us") {
        return "EN".to_string();
    }
    // 其余输入法（日语、韩语、手写…）取首字母，别把长名字塞进菜单栏。
    name.chars()
        .next()
        .map(|ch| ch.to_uppercase().collect::<String>())
        .unwrap_or_else(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinyin_and_keyboard_map_to_two_letter_labels() {
        assert_eq!(short_name("Pinyin"), "拼");
        assert_eq!(short_name("拼音"), "拼");
        assert_eq!(short_name("keyboard-us"), "EN");
        assert_eq!(short_name("US"), "EN");
    }

    #[test]
    fn unknown_input_method_falls_back_to_initial() {
        assert_eq!(short_name("Mozc"), "M");
        assert_eq!(short_name(""), "");
    }
}
