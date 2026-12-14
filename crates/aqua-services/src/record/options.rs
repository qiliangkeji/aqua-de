use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordStatus {
    Recording,
    Paused,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordBackend {
    GpuScreenRecorder,
    WlScreenRec,
    /// Debian 官方仓库里真有包的后端（bookworm 没有 wl-screenrec，
    /// 也没有 gpu-screen-recorder；再装不上，新镜像就完全不能录屏）。
    WfRecorder,
}

impl RecordBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            RecordBackend::GpuScreenRecorder => "gpu-screen-recorder",
            RecordBackend::WlScreenRec => "wl-screenrec",
            RecordBackend::WfRecorder => "wf-recorder",
        }
    }

    /// 这个后端能不能暂停。
    ///
    /// wf-recorder 没有 IPC，唯一能「暂停」的办法是 SIGSTOP，会把整个进程
    /// 冻住（帧时间戳错乱、停止时还可能留下半截文件），所以干脆说不能。
    pub fn supports_pause(&self) -> bool {
        !matches!(self, RecordBackend::WfRecorder)
    }

    /// 这个后端能不能同时录桌面声音和麦克风。
    ///
    /// wf-recorder 的 `--audio` 只接受一个 PulseAudio 源；混两路要自己起
    /// null-sink + loopback，失败面比功能大。界面据此提示「二选一」。
    pub fn supports_both_audio(&self) -> bool {
        !matches!(self, RecordBackend::WfRecorder)
    }

    /// 这个后端能不能录「窗口」。
    ///
    /// 三个后端在 Wayland 上都没有窗口目标：gpu-screen-recorder 只在
    /// X11/NVIDIA 下认窗口 id，wl-screenrec 与 wf-recorder 只有输出/区域。
    /// 所以 [`RecordTarget::Window`] 一律按窗口当时的屏幕矩形裁一块区域，
    /// 三个后端都能录——窗口之后挪动不会跟着走，这一点在界面上写明。
    pub fn supports_window_capture(&self) -> bool {
        false
    }

    /// 这个后端能不能把音频指到某个具体设备（而不是系统默认）。
    ///
    /// wl-screenrec 只有一个 `--audio` 开关，选不了源；硬塞会静默录默认设备，
    /// 所以它这里如实返回 false，界面把设备下拉置灰。
    pub fn supports_audio_device(&self) -> bool {
        !matches!(self, RecordBackend::WlScreenRec)
    }

    pub fn is_available(&self) -> bool {
        std::process::Command::new("which")
            .arg(self.as_str())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    pub fn detect_preferred() -> Option<Self> {
        // 画质/性能优先级：GPU 编码 > wl-screenrec > wf-recorder（CPU 软件编码）。
        [
            RecordBackend::GpuScreenRecorder,
            RecordBackend::WlScreenRec,
            RecordBackend::WfRecorder,
        ]
        .into_iter()
        .find(RecordBackend::is_available)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    /// PulseAudio 源名（`pactl` 里的 Name），直接喂给 `-a` / `--audio`。
    pub id: String,
    /// 界面上的名字。
    pub label: String,
    /// `<sink>.monitor` = 桌面声音；其余是输入设备。
    pub is_monitor: bool,
}

impl AudioDevice {
    /// 从 `pactl list short sources` 的一行解析；表头/空行返回 `None`。
    ///
    /// 格式：`index<TAB>name<TAB>driver<TAB>sample_spec<TAB>state`。
    pub fn from_pactl_source_line(line: &str) -> Option<Self> {
        let mut columns = line.split('\t');
        let index = columns.next()?.trim();
        // 表头行 `index<TAB>name<TAB>…` 也会被当成一行：index 列不是数字就跳过。
        if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let name = columns.next()?.trim();
        if name.is_empty() {
            return None;
        }
        let is_monitor = name.ends_with(".monitor");
        let label = if is_monitor {
            format!(
                "桌面声音（{}）",
                name.trim_end_matches(".monitor").rsplit('.').next().unwrap_or(name)
            )
        } else {
            name.to_string()
        };
        Some(Self {
            id: name.to_string(),
            label,
            is_monitor,
        })
    }
}

/// 录什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordTarget {
    Screen,
    Monitor(String),
    Region {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    /// 一扇真实窗口：`id` 只用于状态栏显示，真正录的是开始那一刻的屏幕矩形。
    ///
    /// 三个后端在 Wayland 上都不认窗口 id（见
    /// [`RecordBackend::supports_window_capture`]），所以这里老老实实存几何，
    /// 由 [`Self::region`] 统一换算成裁剪参数。
    Window {
        id: u64,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    Portal,
}

impl RecordTarget {
    /// 这个目标最终要裁的区域；整屏/显示器由后端自己解析。
    pub fn region(&self) -> Option<(i32, i32, i32, i32)> {
        match self {
            RecordTarget::Region {
                x,
                y,
                width,
                height,
            }
            | RecordTarget::Window {
                x,
                y,
                width,
                height,
                ..
            } => Some((*x, *y, *width, *height)),
            _ => None,
        }
    }

    /// 给界面/状态栏的一行说明。
    pub fn label(&self) -> String {
        match self {
            RecordTarget::Screen => "整屏".to_string(),
            RecordTarget::Monitor(name) => format!("显示器 {name}"),
            RecordTarget::Region {
                x,
                y,
                width,
                height,
            } => format!("区域 {width}×{height}+{x}+{y}"),
            RecordTarget::Window {
                id,
                width,
                height,
                ..
            } => format!("窗口 #{id}（{width}×{height}）"),
            RecordTarget::Portal => "门户选择".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordAudio {
    None,
    Desktop,
    Microphone,
    Both,
    Custom(String),
}

impl RecordAudio {
    pub fn label(&self) -> String {
        match self {
            RecordAudio::None => "无声".to_string(),
            RecordAudio::Desktop => "桌面声音".to_string(),
            RecordAudio::Microphone => "麦克风".to_string(),
            RecordAudio::Both => "桌面 + 麦克风".to_string(),
            RecordAudio::Custom(source) => format!("设备 {source}"),
        }
    }

    pub fn wants_audio(&self) -> bool {
        !matches!(self, RecordAudio::None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordOptions {
    pub backend: RecordBackend,
    pub target: RecordTarget,
    pub audio: RecordAudio,
    /// 音频源（PulseAudio source 名）。`None` = 用后端默认的那一路。
    ///
    /// 桌面声音要的是 `<sink>.monitor` 源，麦克风是普通 source 名；
    /// 由外壳从 `pactl` 列出来的设备里选，服务层只负责拼参数。
    #[serde(default)]
    pub audio_device: Option<String>,
    pub fps: u32,
    pub resolution: String,
    pub quality: String,
    pub container: String,
    pub output_path: Option<PathBuf>,
    pub include_cursor: bool,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            backend: RecordBackend::GpuScreenRecorder,
            target: RecordTarget::Screen,
            audio: RecordAudio::Desktop,
            audio_device: None,
            fps: 60,
            resolution: "native".to_string(),
            quality: "very_high".to_string(),
            container: "mp4".to_string(),
            output_path: None,
            include_cursor: true,
        }
    }
}

impl RecordOptions {
    pub fn from_config(config: &crate::config::RecordConfig) -> Self {
        let audio = match config.audio.as_str() {
            "mic" | "microphone" => RecordAudio::Microphone,
            "both" => RecordAudio::Both,
            "none" | "off" => RecordAudio::None,
            _ => RecordAudio::Desktop,
        };

        let target = if config.output == "screen" || config.output.is_empty() {
            RecordTarget::Screen
        } else {
            RecordTarget::Monitor(config.output.clone())
        };

        Self {
            backend: RecordBackend::detect_preferred().unwrap_or(RecordBackend::GpuScreenRecorder),
            target,
            audio,
            audio_device: None,
            fps: config.fps,
            resolution: config.resolution.clone(),
            quality: config.quality.clone(),
            container: config.container.clone(),
            output_path: None,
            include_cursor: config.include_cursor,
        }
    }

    /// 开录之前把「后端做不到的事」拦下来，别等进程起来再报一句 ffmpeg 的错。
    pub fn validate(&self) -> Result<(), String> {
        if let Some((_, _, width, height)) = self.target.region() {
            if width <= 0 || height <= 0 {
                return Err("录制区域为空：目标窗口可能已经关掉或还没上屏".to_string());
            }
        }

        if self.audio == RecordAudio::Both && !self.backend.supports_both_audio() {
            return Err(format!(
                "{} 不能同时录桌面声音和麦克风，请二选一",
                self.backend.as_str()
            ));
        }

        if self.audio_device.is_some() && !self.backend.supports_audio_device() {
            return Err(format!(
                "{} 不能指定音频设备（只录系统默认输出）",
                self.backend.as_str()
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RecordConfig;

    #[test]
    fn test_record_options_default() {
        let opts = RecordOptions::default();
        assert_eq!(opts.backend, RecordBackend::GpuScreenRecorder);
        assert_eq!(opts.target, RecordTarget::Screen);
        assert_eq!(opts.fps, 60);
        assert_eq!(opts.container, "mp4");
        assert_eq!(opts.quality, "very_high");
        assert!(opts.include_cursor);
        assert!(opts.audio_device.is_none());
    }

    #[test]
    fn test_record_options_from_config() {
        let config = RecordConfig {
            output: "screen".to_string(),
            fps: 30,
            resolution: "1920x1080".to_string(),
            quality: "high".to_string(),
            container: "mkv".to_string(),
            audio: "mic".to_string(),
            include_cursor: false,
        };

        let opts = RecordOptions::from_config(&config);
        assert_eq!(opts.target, RecordTarget::Screen);
        assert_eq!(opts.fps, 30);
        assert_eq!(opts.resolution, "1920x1080");
        assert_eq!(opts.quality, "high");
        assert_eq!(opts.container, "mkv");
        assert_eq!(opts.audio, RecordAudio::Microphone);
        assert!(!opts.include_cursor);
    }

    #[test]
    fn test_backend_as_str() {
        assert_eq!(
            RecordBackend::GpuScreenRecorder.as_str(),
            "gpu-screen-recorder"
        );
        assert_eq!(RecordBackend::WlScreenRec.as_str(), "wl-screenrec");
        assert_eq!(RecordBackend::WfRecorder.as_str(), "wf-recorder");
    }

    /// wf-recorder 没有 IPC：暂停/双路音频都得先问能力，别让它杀了进程。
    #[test]
    fn wf_recorder_capabilities_are_honest() {
        assert!(!RecordBackend::WfRecorder.supports_pause());
        assert!(!RecordBackend::WfRecorder.supports_both_audio());
        assert!(RecordBackend::WlScreenRec.supports_pause());
        assert!(RecordBackend::GpuScreenRecorder.supports_both_audio());
    }

    /// 三个后端在 Wayland 上都不认窗口 id，界面不能假装能真窗口录制。
    #[test]
    fn no_backend_claims_real_window_capture() {
        for backend in [
            RecordBackend::GpuScreenRecorder,
            RecordBackend::WlScreenRec,
            RecordBackend::WfRecorder,
        ] {
            assert!(!backend.supports_window_capture());
        }
        // 但窗口目标本身是能录的：换算成区域。
        let target = RecordTarget::Window {
            id: 7,
            x: 100,
            y: 60,
            width: 640,
            height: 480,
        };
        assert_eq!(target.region(), Some((100, 60, 640, 480)));
        assert!(target.label().contains("窗口 #7"));
    }

    #[test]
    fn validate_rejects_empty_window_and_wrong_audio_device() {
        let mut options = RecordOptions::default();
        options.target = RecordTarget::Window {
            id: 3,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        assert!(options.validate().is_err());

        options.target = RecordTarget::Screen;
        options.audio_device = Some("alsa_output.usb.monitor".to_string());
        assert!(options.validate().is_ok());

        options.backend = RecordBackend::WlScreenRec;
        let error = options.validate().expect_err("wl-screenrec 选不了设备");
        assert!(error.contains("wl-screenrec"));

        options.backend = RecordBackend::WfRecorder;
        options.audio = RecordAudio::Both;
        assert!(options.validate().is_err());
    }
}
