#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use crate::proto::{parse_event, parse_reply, Event, LayerSurface, Reply};
use crate::Command;

const POLL: Duration = Duration::from_secs(3);

/// 读超时：决定「多久检查一次命令队列」。命令是人工频率，200ms 足够跟手。
///
/// 但**拖真实窗口**是例外：每挪一像素都要发一条 `MoveFloatingWindow`，
/// 200ms 的轮询意味着窗口每秒只跳 5 下（实测手感像卡死）。降到 16ms
/// （≈60Hz）就够跟手，代价只是每秒多 60 次空转的 `read_line` 超时。
const TICK: Duration = Duration::from_millis(16);

/// 引用计数式的句柄：外壳拿它收事件、发命令。
pub struct Handle {
    rx: Receiver<Event>,
    tx: Sender<Command>,
}

impl Handle {
    /// 取一个事件；没有就 `None`。不阻塞——主循环每帧调一次。
    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }

    /// 发一条命令。通道断了（线程退出）就当没发，不 panic：
    /// 合成器没了不该把外壳一起带走。
    pub fn command(&self, command: Command) {
        let _ = self.tx.send(command);
    }

    /// 命令通道的克隆，给外壳长期存着（电源菜单/锁屏用）。
    pub fn command_sender(&self) -> Sender<Command> {
        self.tx.clone()
    }
}

/// 找到 niri 的 IPC socket。
///
/// 优先 `NIRI_SOCKET`（niri 自己会给子进程设），否则扫 `XDG_RUNTIME_DIR`。
/// 扫描只认 `niri.<display>.<pid>.sock` 这一种命名，多个实例时取最新的那个。
pub fn socket_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("NIRI_SOCKET") {
        let path = PathBuf::from(path);
        if path.exists() {
            return Some(path);
        }
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(runtime).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("niri.") && name.ends_with(".sock")) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(best, _)| modified > *best) {
            best = Some((modified, entry.path()));
        }
    }
    best.map(|(_, path)| path)
}

/// 起线程。找不到 socket 就直接返回 `None`（非 niri 会话里跑，正常事）。
pub fn spawn() -> Option<Handle> {
    let path = socket_path()?;
    let (tx_event, rx_event) = channel();
    let (tx_command, rx_command) = channel();
    std::thread::Builder::new()
        .name("aqua-niri".into())
        .spawn(move || run(path, tx_event, rx_command))
        .ok()?;
    Some(Handle {
        rx: rx_event,
        tx: tx_command,
    })
}

fn run(path: PathBuf, tx: Sender<Event>, commands: Receiver<Command>) {
    let mut backoff = Duration::from_millis(500);
    loop {
        match session(&path, &tx, &commands) {
            Ok(()) => eprintln!("[niri] 事件流结束（合成器退出？）"),
            Err(err) => eprintln!("[niri] 连接断开：{err}"),
        }
        let _ = tx.send(Event::Disconnected);

        // 退避期间也要把命令消化掉，否则截屏键按下去像没反应
        let until = Instant::now() + backoff;
        while Instant::now() < until {
            while let Ok(command) = commands.try_recv() {
                send_command(&path, command, &tx);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        backoff = (backoff * 2).min(Duration::from_secs(5));
    }
}

/// 一次完整的会话：握手（版本/输出/布局）→ 订阅事件 → 读循环。
fn session(path: &Path, tx: &Sender<Event>, commands: &Receiver<Command>) -> std::io::Result<()> {
    let version = match exchange(path, "\"Version\"").and_then(|line| parse_reply(&line)) {
        Ok(Reply::Version(version)) => version,
        Ok(_) => String::new(),
        Err(err) => return Err(std::io::Error::other(format!("Version 失败：{err}"))),
    };
    let outputs = match exchange(path, "\"Outputs\"").and_then(|line| parse_reply(&line)) {
        Ok(Reply::Outputs(outputs)) => outputs,
        _ => Vec::new(),
    };
    let layouts = match exchange(path, "\"KeyboardLayouts\"").and_then(|line| parse_reply(&line)) {
        Ok(Reply::Layouts(layouts)) => layouts,
        _ => Default::default(),
    };
    // 层壳表面既没有事件也没有「全量通知」，握手时先问一份，后面每 3s 对一次
    let layers: Vec<LayerSurface> = match exchange(path, "\"Layers\"").and_then(|line| parse_reply(&line))
    {
        Ok(Reply::Layers(layers)) => layers,
        _ => Vec::new(),
    };

    // 订阅：这条连接从此只收事件
    let mut stream = UnixStream::connect(path)?;
    stream.write_all(b"\"EventStream\"\n")?;
    stream.set_read_timeout(Some(TICK))?;
    let mut reader = BufReader::new(stream.try_clone()?);

    let _ = tx.send(Event::Connected {
        version,
        outputs: outputs.clone(),
        layouts,
    });
    if !layers.is_empty() {
        let _ = tx.send(Event::Layers(layers.clone()));
    }

    let mut polled = outputs;
    let mut polled_layers = layers;
    let mut last_poll = Instant::now();
    let mut buffer = String::new();

    loop {
        // ① 命令（截屏 / 关屏 / 过渡）
        while let Ok(command) = commands.try_recv() {
            send_command(path, command, tx);
        }

        // ② 事件
        match reader.read_line(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(_) => {
                // read_line 会一直往 buffer 追加；只有读到换行才算一条完整报文。
                // 超时中断时半条报文留在 buffer 里，下一轮继续接——不能 clear。
                if buffer.ends_with('\n') {
                    let line = std::mem::take(&mut buffer);
                    if let Some(event) = parse_event(line.trim_end()) {
                        let _ = tx.send(event);
                    }
                }
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(err) => return Err(err),
        }

        // ③ 轮询：输出（改分辨率/插拔）和层壳表面（谁压在哪层）
        if last_poll.elapsed() >= POLL {
            last_poll = Instant::now();
            if let Ok(Reply::Outputs(outputs)) =
                exchange(path, "\"Outputs\"").and_then(|line| parse_reply(&line))
            {
                if outputs != polled {
                    polled = outputs.clone();
                    let _ = tx.send(Event::Outputs(outputs));
                }
            }
            if let Ok(Reply::Layers(layers)) =
                exchange(path, "\"Layers\"").and_then(|line| parse_reply(&line))
            {
                if layers != polled_layers {
                    polled_layers = layers.clone();
                    let _ = tx.send(Event::Layers(layers));
                }
            }
        }
    }
}

/// 开一条连接、发一条请求、读一行回复。
fn exchange(path: &Path, request: &str) -> Result<String, String> {
    exchange_timeout(path, request, Duration::from_secs(2))
}

fn exchange_timeout(path: &Path, request: &str, timeout: Duration) -> Result<String, String> {
    let mut stream = UnixStream::connect(path).map_err(|err| err.to_string())?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| err.to_string())?;
    stream
        .write_all(request.as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .map_err(|err| err.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|err| err.to_string())?;
    Ok(line.trim_end().to_owned())
}

fn request_for(command: Command) -> Result<String, String> {
    use crate::actions::{request, simple};
    match command {
        // ⌘⇧4：打开 niri 的截图 UI（框选区域，截图 UI 自己画遮罩）
        Command::Screenshot => {
            request("Screenshot", serde_json::json!({"show_pointer": false, "path": null}))
        }
        // ⌘⇧3：整屏，落盘由 niri 决定位置
        Command::ScreenshotScreen => request(
            "ScreenshotScreen",
            serde_json::json!({"write_to_disk": true, "show_pointer": false, "path": null}),
        ),
        Command::PowerOffMonitors => simple("PowerOffMonitors"),
        Command::PowerOnMonitors => simple("PowerOnMonitors"),
        // 锁屏前的「先冻一帧」：delay 0 就是立刻过渡
        Command::DoScreenTransition => {
            request("DoScreenTransition", serde_json::json!({"delay_ms": 0}))
        }
        Command::FocusWindow(id) => request("FocusWindow", serde_json::json!({ "id": id })),
        Command::FocusWorkspace(index) => request(
            "FocusWorkspace",
            serde_json::json!({ "reference": { "Index": index } }),
        ),
        // 输入源菜单：`LayoutSwitchTarget::Index` 的 serde 形状也是 `{"Index":n}`。
        Command::SwitchLayout(index) => request(
            "SwitchLayout",
            serde_json::json!({ "layout": { "Index": index } }),
        ),
        // 输出配置不是 Action，直接走 `Request::Output`；`ScaleToSet::Specific`
        // 的 serde 形状是 `{"Specific": 1.5}`。
        Command::SetOutputScale { output, scale } => Ok(serde_json::json!({
            "Output": {
                "output": output,
                "action": { "Scale": { "scale": { "Specific": scale } } },
            }
        })
        .to_string()),
        Command::SetOutputMode {
            output,
            width,
            height,
            refresh_mhz,
        } => Ok(serde_json::json!({
            "Output": {
                "output": output,
                "action": { "Mode": { "mode": { "Specific": {
                    "width": width,
                    "height": height,
                    "refresh": refresh_mhz as f64 / 1000.0,
                } } } },
            }
        })
        .to_string()),
        Command::SetOutputPosition { output, x, y } => Ok(serde_json::json!({
            "Output": {
                "output": output,
                "action": { "Position": { "position": { "Specific": { "x": x, "y": y } } } },
            }
        })
        .to_string()),
        Command::SetOutputTransform { output, transform } => Ok(serde_json::json!({
            "Output": {
                "output": output,
                "action": { "Transform": { "transform": transform } },
            }
        })
        .to_string()),
        Command::StopCast(session_id) => request(
            "StopCast",
            serde_json::json!({ "session_id": session_id }),
        ),
        // 按窗口 / 显示器发起共享：niri 的「动态 Cast 目标」。
        // 这两条是结构体变体，参数形状和 `niri msg action set-dynamic-cast-window` 一致。
        Command::SetDynamicCastWindow(id) => request(
            "SetDynamicCastWindow",
            serde_json::json!({ "id": id }),
        ),
        Command::SetDynamicCastLayer(namespace) => request(
            "SetDynamicCastLayer",
            serde_json::json!({ "namespace": namespace }),
        ),
        Command::SetDynamicCastMonitor(output) => request(
            "SetDynamicCastMonitor",
            serde_json::json!({ "output": output }),
        ),
        Command::ClearDynamicCastTarget => simple("ClearDynamicCastTarget"),
        // 这两个是 `Request` 而不是 `Action`；抓取会一直等到用户点一下，
        // 所以真正发送放在单独线程里（见 `send_command`）。
        Command::PickColor => Ok("\"PickColor\"".to_string()),
        Command::PickWindow => Ok("\"PickWindow\"".to_string()),
        Command::CloseWindow(id) => request("CloseWindow", serde_json::json!({ "id": id })),
        Command::MoveWindow { id, x, y } => request(
            "MoveFloatingWindow",
            serde_json::json!({
                "id": id,
                "x": {"SetFixed": x},
                "y": {"SetFixed": y},
            }),
        ),
        // 窗口摆放：floating → `MoveWindowToFloating`，tiling → `MoveWindowToTiling`。
        Command::SetWindowFloating { id, floating: true } => {
            request("MoveWindowToFloating", serde_json::json!({ "id": id }))
        }
        Command::SetWindowFloating { id, floating: false } => {
            request("MoveWindowToTiling", serde_json::json!({ "id": id }))
        }
        // 绿灯：最大化到边缘 / 收回。niri 这两条是分开的两个动作，
        // 所以由外壳记住「现在是最大化吗」再选一条
        Command::ZoomWindow { id, maximize: true } => {
            request("SetWindowMaximizedToEdges", serde_json::json!({ "id": id }))
        }
        Command::ZoomWindow { id, maximize: false } => {
            request("UnsetWindowMaximizedToEdges", serde_json::json!({ "id": id }))
        }
        // 还原最小化：`MoveWindowToWorkspace` 带 `window_id` 时，niri 会把它
        // 转成 `MoveWindowToWorkspaceById`；索引按可见工作区算（最小化区不占号）。
        Command::RestoreWindow { id, workspace } => request(
            "MoveWindowToWorkspace",
            serde_json::json!({
                "window_id": id,
                "reference": { "Index": workspace },
                "focus": true,
            }),
        ),
        // 再点 Dock 收起：目标名固定 `aqua-minimized`，niri 会走黄灯同一条
        // `aqua_minimize_window`（最小化区不存在时按需创建），焦点留在桌面。
        Command::MinimizeWindow(id) => request(
            "MoveWindowToWorkspace",
            serde_json::json!({
                "window_id": id,
                "reference": { "Name": "aqua-minimized" },
                "focus": false,
            }),
        ),
        Command::Spawn { command } => request("Spawn", serde_json::json!({ "command": command })),
        Command::SpawnSh(command) => {
            request("SpawnSh", serde_json::json!({ "command": command }))
        }
        // 唯一的显式 Quit 出口：跳过 niri 的「按回车确认」，立刻退出。
        // 不经过 `actions` 表，因为表里 Quit 是 Unsupported（普通动作不能带桌面走）。
        Command::QuitSession => {
            Ok(r#"{"Action":{"Quit":{"skip_confirmation":true}}}"#.to_string())
        }
        Command::Action(name) => simple(name),
    }
}

fn send_command(path: &Path, command: Command, tx: &Sender<Event>) {
    // 取色/拾取窗口要等用户点一下，niri 的回包可能隔很久。事件线程还在
    // 读窗口布局和输出轮询，不能在这里同步等；开一条一次性线程发请求。
    let pick = match command {
        Command::PickColor => Some(("\"PickColor\"", true)),
        Command::PickWindow => Some(("\"PickWindow\"", false)),
        _ => None,
    };
    if let Some((request, color)) = pick {
        spawn_pick(path, request, color, tx);
        return;
    }

    match request_for(command) {
        Ok(line) => {
            if let Err(err) = exchange(path, &line) {
                eprintln!("[niri] 命令发送失败：{err}");
            }
        }
        Err(err) => eprintln!("[niri] 命令被拦下：{err}"),
    }
}

/// 一次性 picker 请求：成功/取消都回一条事件。
fn spawn_pick(path: &Path, request: &'static str, color: bool, tx: &Sender<Event>) {
    let path = path.to_path_buf();
    let tx = tx.clone();
    let spawn = std::thread::Builder::new()
        .name("aqua-niri-pick".into())
        .spawn(move || {
            let reply = exchange_timeout(&path, request, Duration::from_secs(120))
                .and_then(|line| parse_reply(&line));
            let event = match (color, reply) {
                (true, Ok(Reply::PickedColor(Some(rgb)))) => {
                    Event::ColorPicked(Some(picked_color_hex(rgb)))
                }
                (true, Ok(Reply::PickedColor(None))) => Event::ColorPicked(None),
                (false, Ok(Reply::PickedWindow(id))) => Event::WindowPicked(id),
                (_, Err(err)) => {
                    eprintln!("[niri] picker 失败：{err}");
                    if color {
                        Event::ColorPicked(None)
                    } else {
                        Event::WindowPicked(None)
                    }
                }
                (_, Ok(_)) => {
                    if color {
                        Event::ColorPicked(None)
                    } else {
                        Event::WindowPicked(None)
                    }
                }
            };
            let _ = tx.send(event);
        });
    if let Err(err) = spawn {
        eprintln!("[niri] picker 线程起不来：{err}");
    }
}

fn picked_color_hex(rgb: [f64; 3]) -> String {
    let channel = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02X}{:02X}{:02X}",
        channel(rgb[0]),
        channel(rgb[1]),
        channel(rgb[2])
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_well_formed_json() {
        for command in [
            Command::Screenshot,
            Command::ScreenshotScreen,
            Command::PowerOffMonitors,
            Command::PowerOnMonitors,
            Command::DoScreenTransition,
            Command::FocusWindow(3),
            Command::FocusWorkspace(2),
            Command::SwitchLayout(1),
            Command::CloseWindow(3),
            Command::MoveWindow { id: 3, x: 120.0, y: 64.5 },
            Command::SetWindowFloating { id: 3, floating: true },
            Command::SetWindowFloating { id: 3, floating: false },
            Command::ZoomWindow { id: 3, maximize: true },
            Command::ZoomWindow { id: 3, maximize: false },
            Command::RestoreWindow { id: 3, workspace: 2 },
            Command::StopCast(9),
            Command::SetDynamicCastWindow(3),
            Command::SetDynamicCastLayer("aqua-window:3".into()),
            Command::SetDynamicCastMonitor("Virtual-1".into()),
            Command::ClearDynamicCastTarget,
            Command::Spawn { command: vec!["foot".into()] },
            Command::SpawnSh("foot --title x".into()),
            Command::Action("ToggleOverview"),
        ] {
            let line = request_for(command).expect("这些动作表里都该是 Supported");
            let value: serde_json::Value =
                serde_json::from_str(&line).expect("命令必须是合法 JSON");
            assert!(value.get("Action").is_some(), "niri 只认 Request::Action");
        }
    }

    /// 工作区引用是 `WorkspaceReferenceArg::Index(u8)`，形状必须和 niri-ipc 一致：
    /// `{"reference":{"Index":2}}`，不能写成裸数字。
    #[test]
    fn focus_workspace_uses_index_reference() {
        let line = request_for(Command::FocusWorkspace(2)).expect("FocusWorkspace 是 Supported");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["Action"]["FocusWorkspace"]["reference"]["Index"], 2);
    }

    /// 输入源菜单：`LayoutSwitchTarget` 是外部标签枚举，形状为
    /// `{"layout":{"Index":1}}`；写成裸数字 niri 会当反序列化失败丢掉。
    #[test]
    fn switch_layout_uses_layout_index() {
        let line = request_for(Command::SwitchLayout(1)).expect("SwitchLayout 是 Supported");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["Action"]["SwitchLayout"]["layout"]["Index"], 1);
    }

    /// 「窗口摆放」开关：floating 走 `MoveWindowToFloating`，tiling 走
    /// `MoveWindowToTiling`，两条都要带窗口 id（无参 `Action` 走不了）。
    #[test]
    fn window_placement_switches_between_floating_and_tiling() {
        let line = request_for(Command::SetWindowFloating { id: 5, floating: true })
            .expect("MoveWindowToFloating 是 Supported");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["Action"]["MoveWindowToFloating"]["id"], 5);

        let line = request_for(Command::SetWindowFloating { id: 5, floating: false })
            .expect("MoveWindowToTiling 是 Supported");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["Action"]["MoveWindowToTiling"]["id"], 5);
    }

    /// 还原最小化走 `MoveWindowToWorkspace` + `window_id`：niri 只在这个形状下
    /// 才会转成 `MoveWindowToWorkspaceById`，裸的 `MoveWindowToWorkspace` 只会挪**焦点窗口**。
    #[test]
    fn restore_window_targets_the_window_and_a_visible_workspace() {
        let line = request_for(Command::RestoreWindow { id: 7, workspace: 2 })
            .expect("RestoreWindow 是 Supported");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        let action = &value["Action"]["MoveWindowToWorkspace"];
        assert_eq!(action["window_id"], 7);
        assert_eq!(action["reference"]["Index"], 2);
        assert_eq!(action["focus"], true);
    }

    /// 按窗口 / 显示器共享走 `SetDynamicCastWindow/Monitor`，参数是
    /// `{"id": 3}` / `{"output": "Virtual-1"}`（结构体变体，不能写成裸值）。
    #[test]
    fn dynamic_cast_targets_use_the_expected_arguments() {
        let line = request_for(Command::SetDynamicCastWindow(3)).expect("SetDynamicCastWindow");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["Action"]["SetDynamicCastWindow"]["id"], 3);

        let line = request_for(Command::SetDynamicCastLayer("aqua-window:3".into()))
            .expect("SetDynamicCastLayer");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            value["Action"]["SetDynamicCastLayer"]["namespace"],
            "aqua-window:3"
        );

        let line =
            request_for(Command::SetDynamicCastMonitor("Virtual-1".into())).expect("Monitor");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            value["Action"]["SetDynamicCastMonitor"]["output"],
            "Virtual-1"
        );
    }

    /// 输出缩放走 `Request::Output`，`ScaleToSet::Specific` 必须是
    /// `{"Specific":1.5}`；写成裸数字 niri 会拒绝。
    #[test]
    fn output_scale_request_uses_specific_scale() {
        let line = request_for(Command::SetOutputScale {
            output: "eDP-1".into(),
            scale: 1.5,
        })
        .expect("输出缩放应能发");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["Output"]["output"], "eDP-1");
        assert_eq!(
            value["Output"]["action"]["Scale"]["scale"]["Specific"],
            1.5
        );
    }

    /// 模式用 `ModeToSet::Specific(ConfiguredMode)`；刷新率从毫赫兹换回 Hz，
    /// 否则 niri 会把 60000 当成 60kHz。
    #[test]
    fn output_mode_uses_configured_mode_in_hz() {
        let line = request_for(Command::SetOutputMode {
            output: "eDP-1".into(),
            width: 1920,
            height: 1200,
            refresh_mhz: 59_940,
        })
        .expect("输出模式应能发");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        let mode = &value["Output"]["action"]["Mode"]["mode"]["Specific"];
        assert_eq!(mode["width"], 1920);
        assert_eq!(mode["height"], 1200);
        assert_eq!(mode["refresh"], 59.94);
    }

    #[test]
    fn output_position_and_transform_use_upstream_enums() {
        let value: serde_json::Value = serde_json::from_str(
            &request_for(Command::SetOutputPosition {
                output: "DP-1".into(),
                x: 1920,
                y: 0,
            })
            .expect("排列应能发"),
        )
        .unwrap();
        assert_eq!(
            value["Output"]["action"]["Position"]["position"]["Specific"],
            serde_json::json!({"x": 1920, "y": 0})
        );

        let value: serde_json::Value = serde_json::from_str(
            &request_for(Command::SetOutputTransform {
                output: "DP-1".into(),
                transform: "90".into(),
            })
            .expect("旋转应能发"),
        )
        .unwrap();
        assert_eq!(value["Output"]["action"]["Transform"]["transform"], "90");
    }

    #[test]
    fn pick_requests_use_protocol_strings_and_color_is_uppercase_hex() {
        // PickColor/PickWindow 是 Request 的单元变体，序列化成裸字符串，
        // 不是 `{"Action":...}`。
        assert_eq!(request_for(Command::PickColor).unwrap(), "\"PickColor\"");
        assert_eq!(request_for(Command::PickWindow).unwrap(), "\"PickWindow\"");
        assert_eq!(picked_color_hex([1.0, 0.5, 0.0]), "#FF8000");
        assert_eq!(picked_color_hex([0.0, 0.0, 0.0]), "#000000");
        assert_eq!(picked_color_hex([0.2, 0.4, 0.6]), "#336699");
    }

    /// 表里标了 Unsupported 的动作发不出去——比如 `Quit` 会把整个桌面带走。
    #[test]
    fn unsupported_actions_never_reach_the_compositor() {
        let err = request_for(Command::Action("Quit")).expect_err("Quit 必须被拦下");
        assert!(err.contains("退出"), "{err}");
        let err = request_for(Command::Action("NoSuchThing")).expect_err("不认识的名字要拒");
        assert!(err.contains("不在"), "{err}");
    }

    /// 退出登录是唯一的显式 Quit 出口，JSON 必须是 niri 认识的
    /// `{"Action":{"Quit":{"skip_confirmation":true}}}`。
    #[test]
    fn quit_session_is_an_explicit_escape_hatch() {
        let line = request_for(Command::QuitSession).expect("退出登录应能发");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"Action": {"Quit": {"skip_confirmation": true}}})
        );
    }

    #[test]
    fn power_off_monitors_is_a_struct_variant() {
        let value: serde_json::Value =
            serde_json::from_str(&request_for(Command::PowerOffMonitors).expect("应能发"))
                .expect("合法 JSON");
        assert_eq!(
            value.get("Action").and_then(|a| a.get("PowerOffMonitors")),
            Some(&serde_json::json!({}))
        );
    }

    #[test]
    fn moving_a_floating_window_uses_position_change() {
        let value: serde_json::Value = serde_json::from_str(
            &request_for(Command::MoveWindow { id: 7, x: 100.0, y: 200.5 }).expect("应能发"),
        )
        .expect("合法 JSON");
        let action = value.get("Action").and_then(|a| a.get("MoveFloatingWindow")).expect("动作名");
        assert_eq!(action.get("id"), Some(&serde_json::json!(7)));
        assert_eq!(action.get("x"), Some(&serde_json::json!({"SetFixed": 100.0})));
        assert_eq!(action.get("y"), Some(&serde_json::json!({"SetFixed": 200.5})));
    }
}
