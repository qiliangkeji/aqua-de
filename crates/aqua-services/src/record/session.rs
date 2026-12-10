use chrono::Local;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::options::{RecordAudio, RecordBackend, RecordOptions, RecordTarget};

pub async fn recorder_command(
    socket: &Path,
    name: &str,
    data: Option<bool>,
    timeout: Duration,
) -> Result<(), String> {
    let operation = async {
        let mut stream = UnixStream::connect(socket)
            .await
            .map_err(|error| format!("No se pudo conectar con la grabación: {error}"))?;
        let mut request = serde_json::json!({ "id": 1, "name": name });
        if let Some(data) = data {
            request["data"] = data.into();
        }
        let mut bytes = serde_json::to_vec(&request).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        stream
            .write_all(&bytes)
            .await
            .map_err(|error| format!("No se pudo controlar la grabación: {error}"))?;
        let mut reader = BufReader::new(stream).take(65536);
        let mut response = String::new();
        reader
            .read_line(&mut response)
            .await
            .map_err(|error| format!("No se pudo leer la respuesta de grabación: {error}"))?;
        let response: serde_json::Value = serde_json::from_str(&response)
            .map_err(|error| format!("Respuesta de grabación inválida: {error}"))?;
        if response.get("id").and_then(serde_json::Value::as_u64) != Some(1) {
            return Err("La respuesta de grabación no corresponde al comando".into());
        }
        if response.get("result").and_then(serde_json::Value::as_str) == Some("ok") {
            Ok(())
        } else {
            Err(response
                .get("data")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("El grabador rechazó el comando")
                .to_string())
        }
    };
    tokio::time::timeout(timeout, operation)
        .await
        .map_err(|_| "El grabador no respondió a tiempo".to_string())?
}

pub fn recorder_signal(pid: u32, signal: i32) -> Result<(), String> {
    if unsafe { libc::kill(pid as libc::pid_t, signal) } == 0 {
        Ok(())
    } else {
        Err(format!(
            "No se pudo controlar la grabación: {}",
            std::io::Error::last_os_error()
        ))
    }
}

pub struct ActiveSession {
    pub backend: RecordBackend,
    pub output_path: PathBuf,
    pub ipc_socket_path: Option<PathBuf>,
    pub child_pid: u32,
    pub child: Option<tokio::process::Child>,
    pub accumulated_active_duration: Duration,
    pub current_segment_start: Option<Instant>,
    /// 开录时选的目标 / 音频，供状态栏如实显示「现在录的是什么」。
    pub target: RecordTarget,
    pub audio: RecordAudio,
    pub audio_device: Option<String>,
}

impl ActiveSession {
    pub fn current_duration(&self) -> Duration {
        let mut total = self.accumulated_active_duration;
        if let Some(start) = self.current_segment_start {
            total += start.elapsed();
        }
        total
    }

    /// 一行摘要：`wf-recorder · 窗口 #12（800×600） · 桌面声音 · 设备 …`。
    pub fn summary(&self) -> String {
        let mut parts = vec![self.backend.as_str().to_string(), self.target.label()];
        parts.push(self.audio.label());
        if let Some(device) = &self.audio_device {
            parts.push(format!("设备 {device}"));
        }
        parts.join(" · ")
    }
}

/// 一条录屏命令：程序名 + 参数。
///
/// 单独拆出来只有一个目的——**能测**。真正的 `Command` 一 spawn 就要抓屏，
/// 参数对不对只能靠肉眼；这里把「目标 → 参数」的映射做成纯函数，
/// 三个后端的窗口/区域/音频组合在单测里逐个断言。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderCommand {
    pub program: &'static str,
    pub args: Vec<String>,
}

impl RecorderCommand {
    fn new(program: &'static str) -> Self {
        Self {
            program,
            args: Vec::new(),
        }
    }

    fn arg(mut self, value: impl Into<String>) -> Self {
        self.args.push(value.into());
        self
    }

    fn arg2(self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.arg(key).arg(value)
    }
}

/// `WxH+X+Y`（gpu-screen-recorder 的 `-region`）。
fn region_dash(region: (i32, i32, i32, i32)) -> String {
    let (x, y, width, height) = region;
    format!("{width}x{height}+{x}+{y}")
}

/// `x,y WxH`（wl-screenrec / wf-recorder 的 `-g`）。
fn region_geometry(region: (i32, i32, i32, i32)) -> String {
    let (x, y, width, height) = region;
    format!("{x},{y} {width}x{height}")
}

/// 把选项翻成后端参数。
///
/// 目标映射：
/// - `Screen` → 整屏；
/// - `Monitor(name)` → `-o`/`-w <name>`；
/// - `Region` / `Window` → 都是裁一块：gpu 用 `-w screen -region WxH+X+Y`，
///   wl-screenrec / wf-recorder 用 `-g x,y WxH`。窗口没有真窗口捕获（三个
///   后端在 Wayland 上都不认窗口 id），几何在开录那一刻冻结。
pub fn build_command(
    backend: RecordBackend,
    options: &RecordOptions,
    output_path: &Path,
    ipc_socket: Option<&Path>,
) -> Result<RecorderCommand, String> {
    options.validate()?;

    let region = options.target.region();
    let monitor = match &options.target {
        RecordTarget::Monitor(name) => Some(name.clone()),
        _ => None,
    };

    let command = match backend {
        RecordBackend::GpuScreenRecorder => {
            let mut command = RecorderCommand::new("gpu-screen-recorder")
                .arg2("-w", monitor.clone().unwrap_or_else(|| "screen".into()));
            if let Some(region) = region {
                command = command.arg2("-region", region_dash(region));
            }
            command = command
                .arg2("-f", options.fps.to_string())
                .arg2("-c", options.container.clone())
                .arg2("-cursor", if options.include_cursor { "yes" } else { "no" })
                .arg2("-q", options.quality.clone());
            if options.resolution != "native" && options.resolution.contains('x') {
                command = command.arg2("-s", options.resolution.clone());
            }
            if let Some(audio) = gpu_audio_arg(options) {
                command = command.arg2("-a", audio);
            }
            command = command.arg2("-o", output_path.to_string_lossy());
            if let Some(socket) = ipc_socket {
                command = command.arg2("-ipc", socket.to_string_lossy());
            }
            command
        }
        RecordBackend::WlScreenRec => {
            let mut command = RecorderCommand::new("wl-screenrec")
                .arg2("-f", output_path.to_string_lossy());
            if let Some(monitor) = monitor {
                command = command.arg2("-o", monitor);
            }
            if let Some(region) = region {
                command = command.arg2("-g", region_geometry(region));
            }
            if options.audio.wants_audio() {
                command = command.arg("--audio");
            }
            command
        }
        RecordBackend::WfRecorder => {
            let mut command = RecorderCommand::new("wf-recorder")
                .arg2("-f", output_path.to_string_lossy());
            if let Some(monitor) = monitor {
                command = command.arg2("-o", monitor);
            }
            if let Some(region) = region {
                command = command.arg2("-g", region_geometry(region));
            }
            match &options.audio {
                RecordAudio::None => {}
                RecordAudio::Desktop => {
                    // wf-recorder 的 `--audio` 录的是 PulseAudio **源**；桌面声音要显式
                    // 指到默认输出的 monitor 源，否则录进去的是麦克风。
                    let source = options
                        .audio_device
                        .clone()
                        .or_else(default_monitor_source)
                        .ok_or_else(|| {
                            "wf-recorder 需要 PulseAudio 的默认输出才能录桌面声音（pactl 读不到默认 sink）"
                                .to_string()
                        })?;
                    command = command.arg2("--audio", source);
                }
                RecordAudio::Microphone => {
                    command = match &options.audio_device {
                        Some(device) => command.arg2("--audio", device.clone()),
                        None => command.arg("--audio"),
                    };
                }
                RecordAudio::Both => {
                    return Err(
                        "wf-recorder 只能录一路音频：请在设置里选「桌面声音」或「麦克风」，不要同时选"
                            .to_string(),
                    );
                }
                RecordAudio::Custom(source) => {
                    command = command.arg2("--audio", source.clone());
                }
            }
            if options.container.eq_ignore_ascii_case("gif") {
                command = command.arg2("-c", "gif");
            }
            command
        }
    };

    Ok(command)
}

/// gpu-screen-recorder 的 `-a` 取值。
///
/// `default_output` / `default_input` 是它自己的别名；选了具体设备就直接给
/// PulseAudio 的源名，`Both` 用 `输出|输入` 一对。
fn gpu_audio_arg(options: &RecordOptions) -> Option<String> {
    match &options.audio {
        RecordAudio::None => None,
        RecordAudio::Desktop => Some(
            options
                .audio_device
                .clone()
                .unwrap_or_else(|| "default_output".to_string()),
        ),
        RecordAudio::Microphone => Some(
            options
                .audio_device
                .clone()
                .unwrap_or_else(|| "default_input".to_string()),
        ),
        RecordAudio::Both => Some(
            options
                .audio_device
                .clone()
                .unwrap_or_else(|| "default_output|default_input".to_string()),
        ),
        RecordAudio::Custom(source) => Some(source.clone()),
    }
}

/// 起一个录屏进程，共用一套日志/存活探测。
///
/// 200ms 的 `thread::sleep` 是**故意**的：进程一起来就退出时（缺依赖、Wayland
/// 连不上）要在这里抓住 stderr，否则界面上只会看到一个「正在录制」的假状态。
fn spawn_recorder(
    command: RecorderCommand,
    log_name: &str,
    backend: RecordBackend,
    options: &RecordOptions,
    output_path: &Path,
    ipc_socket_path: Option<PathBuf>,
    settle: Duration,
) -> Result<ActiveSession, String> {    let mut cmd = tokio::process::Command::new(command.program);
    cmd.args(&command.args);

    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let log_path = PathBuf::from(format!("{runtime_dir}/{log_name}"));
    let log_file =
        std::fs::File::create(&log_path).map_err(|e| format!("Fallo al crear archivo de log: {e}"))?;
    let err_file = log_file
        .try_clone()
        .map_err(|e| format!("Fallo al duplicar archivo de log: {e}"))?;

    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::from(log_file));
    cmd.stderr(Stdio::from(err_file));

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Fallo al iniciar {}: {e}", command.program))?;

    let child_pid = child
        .id()
        .ok_or_else(|| "No se pudo obtener el PID del proceso de grabación".to_string())?;

    std::thread::sleep(settle);
    if let Ok(Some(status)) = child.try_wait() {
        let err_msg = std::fs::read_to_string(&log_path).unwrap_or_default();
        return Err(format!(
            "{} terminó inesperadamente ({status}): {err_msg}",
            command.program
        ));
    }

    Ok(ActiveSession {
        backend,
        output_path: output_path.to_path_buf(),
        ipc_socket_path,
        child_pid,
        child: Some(child),
        accumulated_active_duration: Duration::ZERO,
        current_segment_start: Some(Instant::now()),
        target: options.target.clone(),
        audio: options.audio.clone(),
        audio_device: options.audio_device.clone(),
    })
}

pub async fn spawn_gpu_screen_recorder(
    options: &RecordOptions,
    output_path: &Path,
) -> Result<ActiveSession, String> {
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let socket_path = PathBuf::from(format!(
        "{}/aqua_gsr_{}_{}.sock",
        runtime_dir,
        std::process::id(),
        Local::now().timestamp_millis()
    ));
    let _ = std::fs::remove_file(&socket_path);

    let command = build_command(
        RecordBackend::GpuScreenRecorder,
        options,
        output_path,
        Some(&socket_path),
    )?;
    spawn_recorder(
        command,
        "aqua_record.log",
        RecordBackend::GpuScreenRecorder,
        options,
        output_path,
        Some(socket_path),
        Duration::from_millis(200),
    )
}

pub async fn spawn_wl_screenrec(
    options: &RecordOptions,
    output_path: &Path,
) -> Result<ActiveSession, String> {
    let command = build_command(RecordBackend::WlScreenRec, options, output_path, None)?;
    spawn_recorder(
        command,
        "aqua_wl_record.log",
        RecordBackend::WlScreenRec,
        options,
        output_path,
        None,
        Duration::from_millis(200),
    )
}

/// wf-recorder（Debian 官方仓库里的兜底后端）。
///
/// 能力边界（界面要提示，不能假装和 gpu-screen-recorder 一样）：
/// - 不支持暂停（没有 IPC，SIGSTOP 会把帧时间戳冻坏）；
/// - `--audio` 只收一路源：桌面声音和麦克风二选一；
/// - fps / quality / cursor 选项没有对应参数，按默认值录。
pub async fn spawn_wf_recorder(
    options: &RecordOptions,
    output_path: &Path,
) -> Result<ActiveSession, String> {
    let command = build_command(RecordBackend::WfRecorder, options, output_path, None)?;
    spawn_recorder(
        command,
        "aqua_wf_record.log",
        RecordBackend::WfRecorder,
        options,
        output_path,
        None,
        Duration::from_millis(250),
    )
}

/// 默认输出的 monitor 源名（`pactl get-default-sink` + `.monitor`）。
fn default_monitor_source() -> Option<String> {
    let output = std::process::Command::new("pactl")
        .args(["get-default-sink"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sink = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!sink.is_empty()).then(|| format!("{sink}.monitor"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(target: RecordTarget, audio: RecordAudio) -> RecordOptions {
        RecordOptions {
            backend: RecordBackend::WfRecorder,
            target,
            audio,
            audio_device: None,
            ..RecordOptions::default()
        }
    }

    fn args(command: &RecorderCommand) -> Vec<&str> {
        command.args.iter().map(String::as_str).collect()
    }

    #[test]
    fn window_target_becomes_a_region_on_every_backend() {
        let window = RecordTarget::Window {
            id: 42,
            x: 120,
            y: 80,
            width: 800,
            height: 600,
        };

        let gpu = build_command(
            RecordBackend::GpuScreenRecorder,
            &RecordOptions {
                audio: RecordAudio::None,
                ..options(window.clone(), RecordAudio::None)
            },
            Path::new("/tmp/out.mp4"),
            Some(Path::new("/tmp/ipc.sock")),
        )
        .expect("gpu command");
        assert_eq!(gpu.program, "gpu-screen-recorder");
        assert!(args(&gpu).windows(2).any(|w| w == ["-w", "screen"]));
        assert!(
            args(&gpu)
                .windows(2)
                .any(|w| w == ["-region", "800x600+120+80"])
        );
        assert!(args(&gpu).windows(2).any(|w| w == ["-ipc", "/tmp/ipc.sock"]));

        let wl = build_command(
            RecordBackend::WlScreenRec,
            &options(window.clone(), RecordAudio::None),
            Path::new("/tmp/out.mp4"),
            None,
        )
        .expect("wl-screenrec command");
        assert!(
            args(&wl)
                .windows(2)
                .any(|w| w == ["-g", "120,80 800x600"])
        );

        let wf = build_command(
            RecordBackend::WfRecorder,
            &options(window, RecordAudio::None),
            Path::new("/tmp/out.mp4"),
            None,
        )
        .expect("wf-recorder command");
        assert!(
            args(&wf)
                .windows(2)
                .any(|w| w == ["-g", "120,80 800x600"])
        );
    }

    #[test]
    fn monitor_target_uses_output_flag() {
        let options = options(RecordTarget::Monitor("DP-1".into()), RecordAudio::None);
        let command = build_command(
            RecordBackend::WfRecorder,
            &options,
            Path::new("/tmp/out.mkv"),
            None,
        )
        .expect("command");
        assert!(args(&command).windows(2).any(|w| w == ["-o", "DP-1"]));
    }

    #[test]
    fn chosen_device_reaches_the_backend() {
        let mut gpu = options(RecordTarget::Screen, RecordAudio::Desktop);
        gpu.backend = RecordBackend::GpuScreenRecorder;
        gpu.audio_device = Some("alsa_output.pci.monitor".into());
        let command = build_command(
            RecordBackend::GpuScreenRecorder,
            &gpu,
            Path::new("/tmp/out.mp4"),
            None,
        )
        .expect("command");
        assert!(
            args(&command)
                .windows(2)
                .any(|w| w == ["-a", "alsa_output.pci.monitor"])
        );

        let mut wf = options(RecordTarget::Screen, RecordAudio::Microphone);
        wf.audio_device = Some("alsa_input.usb.mic".into());
        let command =
            build_command(RecordBackend::WfRecorder, &wf, Path::new("/tmp/out.mp4"), None)
                .expect("command");
        assert!(
            args(&command)
                .windows(2)
                .any(|w| w == ["--audio", "alsa_input.usb.mic"])
        );
    }

    #[test]
    fn empty_window_is_rejected_before_spawning() {
        let options = options(
            RecordTarget::Window {
                id: 9,
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
            RecordAudio::None,
        );
        assert!(
            build_command(
                RecordBackend::WfRecorder,
                &options,
                Path::new("/tmp/out.mp4"),
                None
            )
            .is_err()
        );
    }

    #[test]
    fn recorder_ipc_rejects_errors_and_times_out_without_a_reply() {
        crate::tokio_handle().block_on(async {
            use tokio::net::UnixListener;
            let root = std::env::temp_dir()
                .join(format!("aqua-record-ipc-test-{}", std::process::id()));
            std::fs::create_dir_all(&root).expect("fixture directory");
            let rejected = root.join("rejected.sock");
            let listener = UnixListener::bind(&rejected).expect("mock recorder");
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("connection");
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                reader.read_line(&mut request).await.expect("request");
                let request: serde_json::Value =
                    serde_json::from_str(&request).expect("request JSON");
                assert_eq!(request["name"], "set-paused");
                assert_eq!(request["data"], true);
                reader
                    .get_mut()
                    .write_all(b"{\"id\":1,\"result\":\"error\",\"data\":\"Rejected pause\"}\n")
                    .await
                    .expect("reply");
            });
            assert_eq!(
                recorder_command(&rejected, "set-paused", Some(true), Duration::from_secs(1)).await,
                Err("Rejected pause".into())
            );
            server.await.expect("server");
            let stalled = root.join("stalled.sock");
            let listener = UnixListener::bind(&stalled).expect("silent recorder");
            let server = tokio::spawn(async move {
                let (_stream, _) = listener.accept().await.expect("connection");
                std::future::pending::<()>().await;
            });
            let started = Instant::now();
            assert!(
                recorder_command(&stalled, "stop", None, Duration::from_millis(30))
                    .await
                    .is_err()
            );
            assert!(started.elapsed() < Duration::from_secs(1));
            server.abort();
            std::fs::remove_dir_all(root).expect("remove fixtures");
        });
    }

    #[test]
    fn test_active_session_duration_math() {
        let mut session = ActiveSession {
            backend: RecordBackend::GpuScreenRecorder,
            output_path: PathBuf::from("/tmp/dummy.mp4"),
            ipc_socket_path: None,
            child_pid: 1234,
            child: None,
            accumulated_active_duration: Duration::from_secs(5),
            current_segment_start: None,
            target: RecordTarget::Screen,
            audio: RecordAudio::Desktop,
            audio_device: None,
        };

        assert_eq!(session.current_duration().as_secs(), 5);
        assert!(session.summary().contains("gpu-screen-recorder"));

        session.current_segment_start = Some(Instant::now());
        std::thread::sleep(Duration::from_millis(50));
        assert!(session.current_duration() >= Duration::from_millis(5050));

        let start = session
            .current_segment_start
            .take()
            .unwrap_or_else(Instant::now);
        session.accumulated_active_duration += start.elapsed();
        assert!(session.current_duration().as_secs() >= 5);
        assert!(session.current_segment_start.is_none());
    }
}
