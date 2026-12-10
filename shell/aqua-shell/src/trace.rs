//! 运行期诊断开关。
//!
//! 这些 trace 平常一条都不打（点一次鼠标就打三行，日志会翻得看不清），但真出
//! 「点不动 / 点错窗口」这种只有对着现场才看得见的毛病时，光靠读源码定不了位。
//!
//! 以前唯一的开关是环境变量 `AQUA_TRACE_PTR=1`，可就为了这一行 stderr 要把外壳
//! 重启一遍——重启恰恰把现场（开了哪几扇窗、谁有焦点、刚才按在哪块表面）全丢
//! 掉。排查时试过这条路：通过 VNC 停掉 guard、杀掉 shell、带变量
//! 前台重起，命令还没敲完焦点就跑了，trace 一行没拿到。
//!
//! 所以这里再加一个**运行期标记文件**：`touch /tmp/aqua-trace-ptr` 立刻开始打，
//! `rm` 掉立刻停。环境变量仍然优先（开机就带 trace 的场合）。

use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 运行期开关文件。放 `/tmp` 是因为 ISO 里 `/run` 在启动早期才建，而 `/tmp` 一直
/// 可写；外壳以 aqua 身份跑，没有 root 也能 touch。
pub const FLAG: &str = "/tmp/aqua-trace-ptr";

/// 指针路由 trace 开着没有。
///
/// 拖动时一秒上百条事件都要问一次，每次都 stat 有点浪费；缓存 200ms，`touch`
/// 之后最多迟 0.2 秒生效，对排查完全够用（人眼反应比这慢）。
pub fn ptr() -> bool {
    static ENV: OnceLock<bool> = OnceLock::new();
    if *ENV.get_or_init(|| std::env::var_os("AQUA_TRACE_PTR").is_some()) {
        return true;
    }
    static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((at, on)) = *cache {
        if at.elapsed() < Duration::from_millis(200) {
            return on;
        }
    }
    let on = std::path::Path::new(FLAG).exists();
    *cache = Some((Instant::now(), on));
    on
}
