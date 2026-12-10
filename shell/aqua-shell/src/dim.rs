//! 软件调光：没有可控背光时，用一层黑纱把屏幕"调暗"。
//!
//! 台式机、虚拟机没有 `/sys/class/backlight`，`brightnessctl --class=backlight`
//! 必然失败。以前亮度键在这种情况下只是往 `/tmp/aqua-brightness` 写一个数字，
//! 屏幕上什么都不会变——按了跟没按一样，这是最容易被当成"坏了"的一条。
//!
//! 这里给出的折中：外壳在最上面铺一块全屏、**不吃输入**的透明黑表面
//! （[`crate::surfaces::Kind::Dim`]），透明度由亮度值算出来。进程一退它就没了，
//! 不会像写坏 sysfs 那样把屏幕留在半黑里（见 `surfaces.rs` 里 `Dim` 的注释）。
//!
//! 边界要说清楚：
//! - 这是**画出来的**暗，不是背光；对比度会一起降，深色画面比真背光更"糊"。
//! - 截图（niri screencopy）会把黑纱一起拍进去；macOS 的截图不受亮度影响。
//! - 有真背光的机器永远走硬件，这条路径不参与。

/// 黑纱最多盖到多黑。留一点可见度：0.94 时大约还剩 6% 的亮度，
/// 和笔记本最低背光的手感接近，又不至于让人以为屏幕关机了。
pub const MAX_VEIL: f32 = 0.94;

/// 低于这个透明度就不铺表面：省掉一张全屏表面的合成开销。
const MIN_VEIL: f32 = 0.005;

/// 有没有可控背光。
///
/// 只看 `/sys/class/backlight` 下有没有设备——和 `osd.rs` 以前那段判断同源，
/// 现在收敛到一处，避免"OSD 说不支持、scene 却在调光"这种两套口径。
pub fn backlight_present() -> bool {
    // 调试 / 出图钩子：`AQUA_SOFT_DIM=1` 假装没有背光，用来在开发机的
    // 截图里看软件调光，也让"背光在但写不进去"的机器能手动画暗。
    if std::env::var("AQUA_SOFT_DIM").is_ok_and(|value| value == "1") {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        static PRESENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *PRESENT.get_or_init(|| {
            std::fs::read_dir("/sys/class/backlight")
                .map(|mut dir| dir.next().is_some())
                .unwrap_or(false)
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Windows / 出图模式没有 sysfs：当作有背光，不要凭空把界面压暗。
        true
    }
}

/// 亮度值（0..1）对应的黑纱透明度（0..[`MAX_VEIL`]）。
///
/// 曲线取 `1 - b^0.65`：人眼对暗部更敏感，线性映射会让"50% 亮度"看着还太亮。
/// 指数小于 1 让中段掉得更快一些，接近 macOS 亮度滑块的手感。
pub fn veil(brightness: f32) -> f32 {
    // 服务层回读失败时可能塞进来 NaN / inf：宁可亮着，也不要黑屏。
    if !brightness.is_finite() {
        return 0.0;
    }
    let value = brightness.clamp(0.0, 1.0);
    if value >= 1.0 {
        return 0.0;
    }
    (1.0 - value.powf(0.65)).clamp(0.0, MAX_VEIL)
}

/// 这一档亮度要不要真的铺一张黑纱（`backlight` 由调用方给，便于单测）。
pub fn active_with(brightness: f32, backlight: bool) -> bool {
    !backlight && veil(brightness) > MIN_VEIL
}

/// 这一档亮度要不要真的铺一张黑纱。
pub fn active(brightness: f32) -> bool {
    active_with(brightness, backlight_present())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_brightness_never_dims() {
        assert_eq!(veil(1.0), 0.0);
        // 滑杆推到头再往上拖也还是 0，不该出现负透明度。
        assert_eq!(veil(1.4), 0.0);
    }

    #[test]
    fn veil_grows_as_brightness_drops() {
        let values: Vec<f32> = [1.0, 0.8, 0.6, 0.4, 0.2, 0.05]
            .iter()
            .map(|value| veil(*value))
            .collect();
        for pair in values.windows(2) {
            assert!(
                pair[1] > pair[0],
                "亮度越低黑纱该越重：{:?} 不是单调的",
                values
            );
        }
        assert!(values[0] < 0.005, "满亮度不该有黑纱");
        assert!(values[5] > 0.7, "5% 亮度要明显变暗");
    }

    #[test]
    fn veil_is_capped_so_the_screen_stays_visible() {
        assert!(veil(0.0) <= MAX_VEIL);
        assert_eq!(veil(0.0), MAX_VEIL);
        assert!(MAX_VEIL < 1.0, "全黑等于把屏幕关掉，用户看不到自己在调");
    }

    #[test]
    fn mid_brightness_is_not_linear() {
        // 线性映射会给 0.5；曲线要让中段更暗一点（但不至于一半黑）。
        let mid = veil(0.5);
        assert!((0.3..0.5).contains(&mid), "0.5 亮度的黑纱实际是 {mid}");
    }

    #[test]
    fn nan_is_treated_as_full_brightness() {
        // 服务层回读失败时可能塞进来一个坏值：宁可亮着，也不要黑屏。
        assert_eq!(veil(f32::NAN), 0.0);
    }

    #[test]
    fn only_machines_without_backlight_take_the_veil_path() {
        assert!(active_with(0.5, false), "没背光时 50% 该铺黑纱");
        assert!(!active_with(0.5, true), "有背光就走硬件，不要叠一层");
        assert!(!active_with(1.0, false), "满亮度不铺");
        assert!(!active_with(f32::NAN, false), "坏值不铺");
    }
}
