use serde_json::Value;

/// 一块输出。逻辑矩形给菜单栏/表面排版用；`modes` 是设置页能选的真实模式。
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    /// 当前旋转，niri 的 `Transform` 序列化值：`Normal` / `90` / `180` / `270`…
    pub transform: String,
    /// 显示器支持的模式，按 niri 给的顺序。
    pub modes: Vec<OutputMode>,
    /// 当前模式在 `modes` 里的下标。
    pub current_mode: Option<usize>,
}

/// 一个真实输出模式。刷新率用毫赫兹，避免 59.94 这类值被浮点吃掉。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputMode {
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub preferred: bool,
}

impl OutputMode {
    pub fn refresh_hz(&self) -> f64 {
        self.refresh_mhz as f64 / 1000.0
    }
}

impl Output {
    fn from_json(name: &str, v: &Value) -> Option<Self> {
        let logical = v.get("logical")?;
        // 没 `logical` = 这块输出被关了（或还没映射），当作不存在
        let modes = v
            .get("modes")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|mode| {
                        Some(OutputMode {
                            width: mode.get("width")?.as_u64()? as u32,
                            height: mode.get("height")?.as_u64()? as u32,
                            refresh_mhz: mode
                                .get("refresh_rate")
                                .and_then(Value::as_u64)
                                .unwrap_or(0) as u32,
                            preferred: mode
                                .get("is_preferred")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            name: name.to_owned(),
            x: logical.get("x")?.as_i64()? as i32,
            y: logical.get("y")?.as_i64()? as i32,
            width: logical.get("width")?.as_u64()? as u32,
            height: logical.get("height")?.as_u64()? as u32,
            scale: logical.get("scale").and_then(Value::as_f64).unwrap_or(1.0),
            transform: logical
                .get("transform")
                .and_then(Value::as_str)
                .unwrap_or("Normal")
                .to_owned(),
            modes,
            current_mode: v
                .get("current_mode")
                .and_then(Value::as_u64)
                .map(|index| index as usize),
        })
    }
}

/// 键盘布局列表 + 当前下标（输入法指示用）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layouts {
    pub names: Vec<String>,
    pub current: u8,
}

impl Layouts {
    fn from_json(v: &Value) -> Self {
        let names = v
            .get("names")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let current = v
            .get("current_idx")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(u8::MAX as u64) as u8;
        Self { names, current }
    }

    /// 当前布局的短标签：`English (US)` → `US`；中文布局 → `拼`/`中`。
    ///
    /// macOS 菜单栏就是这么显示输入法的：英文一个 "A"/"US"，中文一个「拼」。
    /// 认不出来的名字退回首字母，绝不空着——空着用户以为输入法挂了。
    pub fn short(&self) -> Option<String> {
        let name = self.names.get(self.current as usize)?;
        let lower = name.to_lowercase();
        if lower.contains("chinese") || lower.contains("pinyin") || name.contains('中') {
            return Some("拼".to_owned());
        }
        // "English (US)" / "English (UK)" → 括号里那两位
        if let Some(inner) = name.rsplit('(').next().and_then(|s| s.strip_suffix(')')) {
            let inner = inner.trim();
            if (2..=3).contains(&inner.len()) {
                return Some(inner.to_uppercase());
            }
        }
        name.chars()
            .next()
            .map(|c| c.to_uppercase().collect::<String>())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowLayout {
    /// 工作区视图内的左上角；浮动窗口也有。`None` = 这个窗口根本不在滚动布局里
    pub tile_pos: Option<(f64, f64)>,
    /// 窗内偏移（客户端自己挪的 / 动画中间态）
    pub offset: (f64, f64),
    /// 窗口（含客户端装饰）的尺寸
    pub size: (u32, u32),
    /// niri 的 tile 尺寸（含 niri 自己的边框）。全屏判定要用它：
    /// `window_size` 不含装饰，固定尺寸窗口全屏时还会因为黑边小于输出。
    pub tile_size: (f64, f64),
}

impl WindowLayout {
    fn from_json(v: &Value) -> Self {
        let pair = |key: &str| -> Option<(f64, f64)> {
            let arr = v.get(key)?.as_array()?;
            Some((arr.first()?.as_f64()?, arr.get(1)?.as_f64()?))
        };
        Self {
            tile_pos: pair("tile_pos_in_workspace_view"),
            offset: pair("window_offset_in_tile").unwrap_or((0.0, 0.0)),
            size: v
                .get("window_size")
                .and_then(Value::as_array)
                .and_then(|arr| Some((arr.first()?.as_u64()? as u32, arr.get(1)?.as_u64()? as u32)))
                .unwrap_or((0, 0)),
            tile_size: pair("tile_size")
                .map(|(width, height)| (width.max(0.0), height.max(0.0)))
                .unwrap_or((0.0, 0.0)),
        }
    }
}

/// niri 里的一扇真实窗口（GTK / Qt / foot 这些客户端自己的 toplevel）。
#[derive(Clone, Debug, PartialEq)]
pub struct ForeignWindow {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub pid: Option<i32>,
    pub focused: bool,
    /// 这扇窗在哪个工作区；全屏判定要靠它找到所在输出。
    pub workspace_id: Option<u64>,
    /// niri 明确告知的「已收进 aqua-minimized」状态。
    ///
    /// 旧版 niri 不发这个字段时退回 `workspace_id` + 工作区名的推断。
    pub minimized: bool,
    /// 客户端在要焦点（`is_urgent`）。Dock 的「跳一下」和概览的红点看这个
    pub urgent: bool,
    /// 浮动窗口才有「钉在屏幕某处」的语义；平铺窗口的位置由滚动布局算，
    /// 外壳不挂框（生产配置里 `window-rule .*` 一律浮空，所以实际都是 true）
    pub floating: bool,
    pub layout: WindowLayout,
}

impl ForeignWindow {
    fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            id: v.get("id")?.as_u64()?,
            title: v.get("title").and_then(Value::as_str).unwrap_or_default().to_owned(),
            app_id: v.get("app_id").and_then(Value::as_str).unwrap_or_default().to_owned(),
            pid: v.get("pid").and_then(Value::as_i64).map(|pid| pid as i32),
            focused: v.get("is_focused").and_then(Value::as_bool).unwrap_or(false),
            workspace_id: v.get("workspace_id").and_then(Value::as_u64),
            minimized: v.get("is_minimized").and_then(Value::as_bool).unwrap_or(false),
            urgent: v.get("is_urgent").and_then(Value::as_bool).unwrap_or(false),
            floating: v.get("is_floating").and_then(Value::as_bool).unwrap_or(false),
            layout: v.get("layout").map(WindowLayout::from_json).unwrap_or_default(),
        })
    }
}

/// niri 里的一个工作区。
///
/// `idx` 是「在这块输出上排第几个」（`niri msg action focus-workspace 2` 用的就是它），
/// 会随换位变动；`id` 才是不变的身份。两个都要：前者给快捷键/概览条用，后者给状态折叠用。
#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    pub id: u64,
    pub idx: u8,
    pub name: Option<String>,
    pub output: Option<String>,
    /// 这个区里有窗口在要焦点
    pub urgent: bool,
    /// 在它那块输出上可见
    pub active: bool,
    /// 全局唯一的「当前工作区」
    pub focused: bool,
    /// 这个区上最近活跃的窗口（niri 自己维护的那份）
    pub active_window: Option<u64>,
}

impl Workspace {
    fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            id: v.get("id")?.as_u64()?,
            idx: v.get("idx").and_then(Value::as_u64).unwrap_or(0).min(u8::MAX as u64) as u8,
            name: v.get("name").and_then(Value::as_str).map(str::to_owned),
            output: v.get("output").and_then(Value::as_str).map(str::to_owned),
            urgent: v.get("is_urgent").and_then(Value::as_bool).unwrap_or(false),
            active: v.get("is_active").and_then(Value::as_bool).unwrap_or(false),
            focused: v.get("is_focused").and_then(Value::as_bool).unwrap_or(false),
            active_window: v.get("active_window_id").and_then(Value::as_u64),
        })
    }

    /// 显示名：有自定义名就用它，否则按 macOS 的习惯显示序号。
    ///
    /// `idx` 本身就是 niri 的对外序号（`niri msg workspaces` 与
    /// `focus-workspace N` 用的都是它，从 1 起），**不要再 +1**。
    /// 真机：概览条把第一块屏显示成 2/3，就是这里多加了 1。
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| format!("{}", self.idx))
    }

    /// 这块工作区是不是 Aqua 的「最小化」区。
    ///
    /// 名字必须和合成器里的 `AQUA_MINIMIZED_WORKSPACE` 一致：黄灯把真实窗口
    /// 收进这块不占号的工作区，外壳据此判断「这扇窗口现在是最小化状态」。
    pub fn is_aqua_minimized(&self) -> bool {
        self.name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case("aqua-minimized"))
    }
}

/// 一块 layer-shell 表面（菜单栏、Dock、别人的状态栏……）。
///
/// 外壳只要三样：谁（namespace）、在哪块屏、压在哪一层，用来做「谁压着谁」的诊断。
#[derive(Clone, Debug, PartialEq)]
pub struct LayerSurface {
    pub namespace: String,
    pub output: String,
    /// `background` / `bottom` / `top` / `overlay`（serde 名，原样留着不翻译）
    pub layer: String,
    /// `none` / `exclusive` / `on_demand`
    pub keyboard: String,
}

impl LayerSurface {
    fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            namespace: v.get("namespace")?.as_str()?.to_owned(),
            output: v.get("output").and_then(Value::as_str).unwrap_or_default().to_owned(),
            layer: v.get("layer").and_then(Value::as_str).unwrap_or_default().to_owned(),
            keyboard: v
                .get("keyboard_interactivity")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    }
}

/// 一路屏幕共享（niri 的 Cast）。菜单栏那个「正在共享」红点看 `active`。
#[derive(Clone, Debug, PartialEq)]
pub struct Cast {
    pub stream_id: u64,
    /// 会话 id；`StopCast` 用的是它，不是 `stream_id`。
    pub session_id: u64,
    /// `pipe_wire` / `wlr_screencopy` / `ext_image_copy_capture` / `..._cursor`
    pub kind: String,
    /// 采集对象，人话：`输出 Virtual-1` / `窗口 #3` / `未指定`
    pub target: String,
    pub active: bool,
    /// 动态目标（`SetDynamicCastWindow/Monitor` 作用在它上面）
    pub dynamic: bool,
}

impl Cast {
    fn from_json(v: &Value) -> Option<Self> {
        let kind = v
            .get("kind")
            .and_then(Value::as_str)
            .map(|kind| match kind {
                "PipeWire" => "pipe_wire",
                "WlrScreencopy" => "wlr_screencopy",
                "ExtImageCopyCapture" => "ext_image_copy_capture",
                "ExtImageCopyCaptureCursor" => "ext_image_copy_capture_cursor",
                other => other,
            })
            .unwrap_or_default()
            .to_owned();
        Some(Self {
            stream_id: v.get("stream_id")?.as_u64()?,
            session_id: v.get("session_id").and_then(Value::as_u64).unwrap_or(0),
            kind,
            target: cast_target(v.get("target")?),
            active: v.get("is_active").and_then(Value::as_bool).unwrap_or(false),
            dynamic: v.get("is_dynamic_target").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

/// `Cast` 的动态目标：窗口 id 或输出名。
///
/// `Cast.target` 是给人看的字符串（`窗口 #3` / `输出 Virtual-1`），而
/// 「暂停共享」要靠**结构化**目标恢复（`SetDynamicCastWindow/Monitor`）。
/// 这份枚举只从我们自己格式化出来的字符串反解，不猜 niri 的措辞。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareTarget {
    Window(u64),
    Output(String),
    /// Aqua 内置窗口（layer namespace，`aqua-window:<id>`）。
    Layer(String),
}

impl ShareTarget {
    /// `target` 字符串 → 结构。认不出（`未指定` / 别的措辞）就是 `None`。
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(rest) = text.strip_prefix("窗口 #") {
            return rest.trim().parse().ok().map(ShareTarget::Window);
        }
        if let Some(name) = text.strip_prefix("输出 ") {
            let name = name.trim();
            if !name.is_empty() {
                return Some(ShareTarget::Output(name.to_string()));
            }
        }
        if let Some(namespace) = text.strip_prefix("内置窗口 ") {
            let namespace = namespace.trim();
            if !namespace.is_empty() {
                return Some(ShareTarget::Layer(namespace.to_string()));
            }
        }
        None
    }

    /// 人话，和 [`cast_target`] 的输出保持一致
    pub fn label(&self) -> String {
        match self {
            ShareTarget::Window(id) => format!("窗口 #{id}"),
            ShareTarget::Output(name) => format!("输出 {name}"),
            ShareTarget::Layer(namespace) => format!("内置窗口 {namespace}"),
        }
    }
}

impl Cast {
    /// 这一路共享当前采的是哪扇窗 / 哪块屏；动态目标被清空时是 `None`。
    pub fn target_ref(&self) -> Option<ShareTarget> {
        ShareTarget::parse(&self.target)
    }
}

#[cfg(test)]
mod cast_target_tests {
    use super::*;

    #[test]
    fn share_target_round_trips_through_the_label() {
        for target in [
            ShareTarget::Window(3),
            ShareTarget::Output("Virtual-1".into()),
            ShareTarget::Layer("aqua-window:3".into()),
        ] {
            assert_eq!(ShareTarget::parse(&target.label()), Some(target));
        }
    }

    #[test]
    fn an_empty_target_is_not_resumable() {
        assert_eq!(ShareTarget::parse("未指定"), None);
        assert_eq!(ShareTarget::parse("窗口"), None, "没有 id 不能瞎猜");
        assert_eq!(ShareTarget::parse("输出 "), None);
        assert_eq!(ShareTarget::parse("Whatever"), None);
    }
}

/// `CastTarget` 是带载荷的枚举：`{"Output":{"name":"Virtual-1"}}` / `{"Window":{"id":3}}`。
fn cast_target(v: &Value) -> String {
    let Some(object) = v.as_object() else {
        return "未指定".to_owned();
    };
    let Some((tag, payload)) = object.iter().next() else {
        return "未指定".to_owned();
    };
    match tag.as_str() {
        "Output" => match payload.get("name").and_then(Value::as_str) {
            Some(name) => format!("输出 {name}"),
            None => "输出".to_owned(),
        },
        "Window" => match payload.get("id").and_then(Value::as_u64) {
            Some(id) => format!("窗口 #{id}"),
            None => "窗口".to_owned(),
        },
        "Layer" => match payload.get("namespace").and_then(Value::as_str) {
            Some(namespace) => format!("内置窗口 {namespace}"),
            None => "内置窗口".to_owned(),
        },
        _ => "未指定".to_owned(),
    }
}

/// 从一行 JSON 里认出我们要的事件。
///
/// 返回 `None` 表示「不是我们关心的事件」——**不是错误**。niri 每开一个窗口
/// 都会推一堆 `WindowOpenedOrChanged`，当成错误处理会把连接误判成断了。
pub fn parse_event(line: &str) -> Option<Event> {
    let value: Value = serde_json::from_str(line).ok()?;
    let object = value.as_object()?;
    let (tag, payload) = object.iter().next()?;

    Some(match tag.as_str() {
        "OutputsChanged" => {
            let outputs = payload.get("outputs")?.as_object()?;
            Event::Outputs(outputs.iter().filter_map(|(name, v)| Output::from_json(name, v)).collect())
        }
        "OverviewOpenedOrClosed" => Event::Overview(payload.get("is_open")?.as_bool()?),
        "KeyboardLayoutsChanged" => {
            Event::Layouts(Layouts::from_json(payload.get("keyboard_layouts")?))
        }
        "KeyboardLayoutSwitched" => {
            Event::LayoutSwitched(payload.get("idx")?.as_u64()? as u8)
        }
        // 全量替换。连上 EventStream 的第一条就是它，所以外壳不用另发 `Windows` 请求。
        "WindowsChanged" => Event::Windows(
            payload
                .get("windows")?
                .as_array()?
                .iter()
                .filter_map(ForeignWindow::from_json)
                .collect(),
        ),
        "WindowOpenedOrChanged" => {
            Event::WindowChanged(ForeignWindow::from_json(payload.get("window")?)?)
        }
        "WindowClosed" => Event::WindowClosed(payload.get("id")?.as_u64()?),
        "WindowFocusChanged" => Event::WindowFocus(payload.get("id").and_then(Value::as_u64)),
        // Aqua 扩展：指针真的按在了这扇真实窗口上。
        // 和 `WindowFocusChanged` 的区别是「浮层关掉、焦点落回客户端」不发这条。
        "AquaWindowClicked" => Event::AquaWindowClicked(payload.get("id")?.as_u64()?),
        "AquaBuiltinWindowClicked" => {
            Event::AquaBuiltinWindowClicked(payload.get("id")?.as_u64()?)
        }
        "AquaBuiltinWindowMoved" => Event::AquaBuiltinWindowMoved {
            id: payload.get("id")?.as_u64()?,
            workspace: payload.get("workspace")?.as_u64()?,
        },
        "WindowLayoutsChanged" => Event::WindowLayouts(
            payload
                .get("changes")?
                .as_array()?
                .iter()
                .filter_map(|pair| {
                    let pair = pair.as_array()?;
                    Some((pair.first()?.as_u64()?, WindowLayout::from_json(pair.get(1)?)))
                })
                .collect(),
        ),

        // ── 工作区（全量 / 激活 / 紧急 / 活跃窗口）──────────────────────────
        // 和 `WindowsChanged` 一样，连上事件流时先来一条全量的 `WorkspacesChanged`。
        "WorkspacesChanged" => Event::Workspaces(
            payload
                .get("workspaces")?
                .as_array()?
                .iter()
                .filter_map(Workspace::from_json)
                .collect(),
        ),
        "WorkspaceActivated" => Event::WorkspaceActivated {
            id: payload.get("id")?.as_u64()?,
            focused: payload.get("focused")?.as_bool()?,
        },
        "WorkspaceUrgencyChanged" => Event::WorkspaceUrgency {
            id: payload.get("id")?.as_u64()?,
            urgent: payload.get("urgent")?.as_bool()?,
        },
        "WorkspaceActiveWindowChanged" => Event::WorkspaceActiveWindow {
            workspace: payload.get("workspace_id")?.as_u64()?,
            window: payload.get("active_window_id").and_then(Value::as_u64),
        },

        // ── 窗口的「紧急 / 最近聚焦」两条补丁 ──────────────────────────────
        "WindowUrgencyChanged" => Event::WindowUrgency {
            id: payload.get("id")?.as_u64()?,
            urgent: payload.get("urgent")?.as_bool()?,
        },
        // 时间戳本身（秒+纳秒）不用，只要「谁刚刚变成最近使用」这个顺序
        "WindowFocusTimestampChanged" => {
            Event::WindowFocusedRecently(payload.get("id")?.as_u64()?)
        }

        // ── 配置 / 截图 / 屏幕共享 / 触摸板 ────────────────────────────────
        // 连上事件流时也会来一条 `ConfigLoaded`，报告上一次加载的结果
        "ConfigLoaded" => Event::ConfigLoaded {
            failed: payload.get("failed")?.as_bool()?,
        },
        "ScreenshotCaptured" => Event::Screenshot(
            payload.get("path").and_then(Value::as_str).map(str::to_owned),
        ),
        "CastsChanged" => Event::Casts(
            payload
                .get("casts")?
                .as_array()?
                .iter()
                .filter_map(Cast::from_json)
                .collect(),
        ),
        "CastStartedOrChanged" => Event::CastChanged(Cast::from_json(payload.get("cast")?)?),
        "CastStopped" => Event::CastStopped(payload.get("stream_id")?.as_u64()?),
        "TouchpadToggled" => Event::Touchpad(payload.get("on")?.as_bool()?),

        _ => return None,
    })
}

/// 解析一条 `Reply`：`{"Ok":...}` 里取载荷，`{"Err":"..."}` 当失败。
pub fn parse_reply(line: &str) -> Result<Reply, String> {
    let value: Value = serde_json::from_str(line).map_err(|err| err.to_string())?;
    let object = value.as_object().ok_or("reply 不是对象")?;
    if let Some(err) = object.get("Err") {
        return Err(err.as_str().unwrap_or("未知错误").to_owned());
    }
    let ok = object.get("Ok").ok_or("reply 既没有 Ok 也没有 Err")?;
    Ok(match ok {
        // 枚举里带载荷的变体序列化成 {"Version": "..."} 这种单键对象
        Value::Object(map) if map.len() == 1 => {
            let (tag, payload) = map.iter().next().expect("刚判过 len == 1");
            match tag.as_str() {
                "Version" => Reply::Version(payload.as_str().unwrap_or_default().to_owned()),
                "Outputs" => {
                    let outputs = payload
                        .as_object()
                        .map(|map| {
                            map.iter()
                                .filter_map(|(name, v)| Output::from_json(name, v))
                                .collect()
                        })
                        .unwrap_or_default();
                    Reply::Outputs(outputs)
                }
                "KeyboardLayouts" => Reply::Layouts(Layouts::from_json(payload)),
                "Layers" => Reply::Layers(
                    payload
                        .as_array()
                        .map(|items| items.iter().filter_map(LayerSurface::from_json).collect())
                        .unwrap_or_default(),
                ),
                // `{"Ok":{"PickedColor":{"rgb":[0.1,0.2,0.3]}}}`；取消时载荷是 null。
                "PickedColor" => Reply::PickedColor(payload.get("rgb").and_then(|rgb| {
                    let channels: Vec<f64> = rgb
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_f64)
                        .collect();
                    (channels.len() == 3).then(|| [channels[0], channels[1], channels[2]])
                })),
                // `{"Ok":{"PickedWindow":{"id":7,...}}}`；取消时载荷是 null。
                "PickedWindow" => {
                    Reply::PickedWindow(payload.get("id").and_then(Value::as_u64))
                }
                _ => Reply::Other,
            }
        }
        // 单元变体：{"Ok":"Handled"}
        _ => Reply::Other,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Version(String),
    Outputs(Vec<Output>),
    Layouts(Layouts),
    Layers(Vec<LayerSurface>),
    /// 取色抓取成功；`rgb` 已归一化到 0..=1
    PickedColor(Option<[f64; 3]>),
    /// 窗口拾取成功；`None` 表示用户取消或抓取被抢走
    PickedWindow(Option<u64>),
    Other,
}

/// 外壳关心的状态变化。`Connected` 带首帧快照，避免起屏先闪一下空菜单栏。
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Connected {
        version: String,
        outputs: Vec<Output>,
        layouts: Layouts,
    },
    Outputs(Vec<Output>),
    Overview(bool),
    Layouts(Layouts),
    LayoutSwitched(u8),
    /// 全量窗口表（连上事件流时必有一条）
    Windows(Vec<ForeignWindow>),
    /// 一扇窗口新开或属性变了
    WindowChanged(ForeignWindow),
    WindowClosed(u64),
    /// 焦点换了（`None` = 现在谁都不在前台）
    WindowFocus(Option<u64>),
    /// 指针真的按在了这扇真实窗口上（Aqua 扩展）。
    ///
    /// 和 `WindowFocus` 分开：菜单 / Spotlight 关掉时 niri 会把焦点还给客户端，
    /// 那时也会发 `WindowFocus(Some(..))`，但**不是**用户点了客户端。
    AquaWindowClicked(u64),
    /// 概览缩略图里点中了一扇内置窗口；niri 已把概览关到该工作区。
    AquaBuiltinWindowClicked(u64),
    /// 概览里把内置窗口拖到了另一个工作区；niri 已切过去并关掉概览。
    AquaBuiltinWindowMoved { id: u64, workspace: u64 },
    /// 若干窗口的几何变了（拖动、缩放、合成器重排）
    WindowLayouts(Vec<(u64, WindowLayout)>),
    /// 这扇窗口「刚刚被用过」（niri 去抖后才会发；给 Dock 的最近使用排序）
    WindowFocusedRecently(u64),
    /// 一扇窗口在要焦点
    WindowUrgency { id: u64, urgent: bool },

    /// 全量工作区表（连上事件流时必有一条）
    Workspaces(Vec<Workspace>),
    /// 某块输出上换了个区；`focused` 表示它同时也是全局焦点
    WorkspaceActivated { id: u64, focused: bool },
    WorkspaceUrgency { id: u64, urgent: bool },
    WorkspaceActiveWindow { workspace: u64, window: Option<u64> },

    Layers(Vec<LayerSurface>),

    /// 屏幕共享（全量 / 增量）
    Casts(Vec<Cast>),
    CastChanged(Cast),
    CastStopped(u64),

    /// 配置加载结果（`failed` = 那次加载是坏的，niri 会退回上一份好配置）
    ConfigLoaded { failed: bool },
    /// 截图落盘（`None` = 只进了剪贴板、或路径不是 UTF-8）
    Screenshot(Option<String>),
    /// 取色结果：`#RRGGBB`；`None` = 用户取消/抓取被别的输入抢走
    ColorPicked(Option<String>),
    /// 窗口拾取结果；`None` = 用户取消
    WindowPicked(Option<u64>),
    /// 触摸板开关（`ToggleTouchpad` 动作的回执状态，不是硬件状态）
    Touchpad(bool),

    Disconnected,
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUTS: &str = r#"{"Ok":{"Outputs":{"Virtual-1":{"name":"Virtual-1","make":"VMware","model":"SVGA II","serial":null,"physical_size":null,"modes":[{"width":1600,"height":900,"refresh_rate":60000,"is_preferred":true}],"current_mode":0,"is_custom_mode":false,"vrr_supported":false,"vrr_enabled":false,"logical":{"x":0,"y":0,"width":1600,"height":900,"scale":1.0,"transform":"Normal"},"max_bpc":null}}}}"#;

    #[test]
    fn reply_outputs_reads_logical_rect() {
        let Reply::Outputs(outputs) = parse_reply(OUTPUTS).expect("应能解析") else {
            panic!("应解析成 Outputs");
        };
        assert_eq!(outputs.len(), 1);
        let output = &outputs[0];
        assert_eq!(output.name, "Virtual-1");
        assert_eq!((output.x, output.y, output.width, output.height), (0, 0, 1600, 900));
        assert_eq!(output.scale, 1.0);
    }

    #[test]
    fn minimized_workspace_is_recognised_by_name_only() {
        let mut workspace = Workspace {
            id: 9,
            idx: 3,
            name: Some("aqua-minimized".into()),
            output: None,
            urgent: false,
            active: false,
            focused: false,
            active_window: None,
        };
        assert!(workspace.is_aqua_minimized());
        workspace.name = Some("Aqua-Minimized".into());
        assert!(workspace.is_aqua_minimized(), "大小写不该影响判定");
        workspace.name = Some("工作".into());
        assert!(!workspace.is_aqua_minimized());
        workspace.name = None;
        assert!(!workspace.is_aqua_minimized(), "未命名工作区永远不是最小化区");
    }

    #[test]
    fn reply_version_and_handled() {
        assert_eq!(
            parse_reply(r#"{"Ok":{"Version":"26.04 (unknown commit)"}}"#).unwrap(),
            Reply::Version("26.04 (unknown commit)".into())
        );
        assert_eq!(parse_reply(r#"{"Ok":"Handled"}"#).unwrap(), Reply::Other);
        assert!(parse_reply(r#"{"Err":"nope"}"#).is_err());
    }

    #[test]
    fn reply_pickers_read_payload_and_cancel() {
        assert_eq!(
            parse_reply(r#"{"Ok":{"PickedColor":{"rgb":[1.0,0.5,0.0]}}}"#).unwrap(),
            Reply::PickedColor(Some([1.0, 0.5, 0.0]))
        );
        assert_eq!(
            parse_reply(r#"{"Ok":{"PickedColor":null}}"#).unwrap(),
            Reply::PickedColor(None)
        );
        assert_eq!(
            parse_reply(r#"{"Ok":{"PickedWindow":{"id":17,"title":"x"}}}"#).unwrap(),
            Reply::PickedWindow(Some(17))
        );
        assert_eq!(
            parse_reply(r#"{"Ok":{"PickedWindow":null}}"#).unwrap(),
            Reply::PickedWindow(None)
        );
    }

    #[test]
    fn events_from_real_stream() {
        assert_eq!(
            parse_event(r#"{"OverviewOpenedOrClosed":{"is_open":true}}"#),
            Some(Event::Overview(true))
        );
        assert_eq!(
            parse_event(r#"{"KeyboardLayoutSwitched":{"idx":1}}"#),
            Some(Event::LayoutSwitched(1))
        );
        let layouts = parse_event(
            r#"{"KeyboardLayoutsChanged":{"keyboard_layouts":{"names":["English (US)","Chinese (Pinyin)"],"current_idx":1}}}"#,
        );
        assert_eq!(
            layouts,
            Some(Event::Layouts(Layouts {
                names: vec!["English (US)".into(), "Chinese (Pinyin)".into()],
                current: 1,
            }))
        );
    }

    #[test]
    fn unrelated_events_are_ignored() {
        // 认不出的标签、半截报文都不能当成「断线」
        assert_eq!(parse_event(r#"{"SomeFutureEvent":{"x":1}}"#), None);
        assert_eq!(parse_event("not json"), None);
        // 载荷不完整（窗口对象连 id 都没有）也当没有，不能把空壳塞进状态里
        assert_eq!(parse_event(r#"{"WindowOpenedOrChanged":{"window":{}}}"#), None);
    }

    const WIRE_EVENTS: &[&str] = &[
        r#"{"WorkspacesChanged":{"workspaces":[]}}"#,
        r#"{"WorkspaceUrgencyChanged":{"id":1,"urgent":true}}"#,
        r#"{"WorkspaceActivated":{"id":1,"focused":true}}"#,
        r#"{"WorkspaceActiveWindowChanged":{"workspace_id":1,"active_window_id":3}}"#,
        r#"{"WindowsChanged":{"windows":[]}}"#,
        r#"{"WindowOpenedOrChanged":{"window":{"id":1,"title":"hello","app_id":"foot","pid":null,"workspace_id":1,"is_focused":true,"is_floating":true,"is_urgent":false,"layout":{"tile_pos_in_workspace_view":null,"window_size":[696,494],"window_offset_in_tile":[0.0,0.0]}}}}"#,
        r#"{"WindowClosed":{"id":1}}"#,
        r#"{"WindowFocusChanged":{"id":1}}"#,
        r#"{"WindowFocusTimestampChanged":{"id":1,"focus_timestamp":{"secs":123,"nanos":0}}}"#,
        r#"{"WindowUrgencyChanged":{"id":1,"urgent":true}}"#,
        r#"{"WindowLayoutsChanged":{"changes":[[1,{"tile_pos_in_workspace_view":null,"window_size":[696,494],"window_offset_in_tile":[0.0,0.0]}]]}}"#,
        r#"{"KeyboardLayoutsChanged":{"keyboard_layouts":{"names":["English (US)"],"current_idx":0}}}"#,
        r#"{"KeyboardLayoutSwitched":{"idx":0}}"#,
        r#"{"OverviewOpenedOrClosed":{"is_open":false}}"#,
        r#"{"ConfigLoaded":{"failed":false}}"#,
        r#"{"ScreenshotCaptured":{"path":"/home/aqua/shot.png"}}"#,
        r#"{"CastsChanged":{"casts":[]}}"#,
        r#"{"CastStartedOrChanged":{"cast":{"stream_id":9,"session_id":1,"kind":"PipeWire","target":{"Output":{"name":"Virtual-1"}},"is_dynamic_target":false,"is_active":true,"pid":null,"pw_node_id":42}}}"#,
        r#"{"CastStopped":{"stream_id":9}}"#,
        r#"{"TouchpadToggled":{"on":true}}"#,
    ];

    #[test]
    fn every_wire_event_is_recognised() {
        let mut names = std::collections::BTreeSet::new();
        for line in WIRE_EVENTS {
            let event = parse_event(line).unwrap_or_else(|| panic!("应能解析：{line}"));
            let debug = format!("{event:?}");
            let name = debug
                .split(['(', ' ', '{'])
                .next()
                .expect("Debug 至少有个名字")
                .to_owned();
            names.insert(name);
        }
        assert_eq!(names.len(), WIRE_EVENTS.len(), "有事件被折叠成了同一种：{names:?}");
        assert_eq!(WIRE_EVENTS.len(), 20, "niri 是 20 种事件");
    }

    #[test]
    fn workspace_fields_come_from_the_real_shape() {
        let line = r#"{"WorkspacesChanged":{"workspaces":[{"id":2,"idx":1,"name":null,"output":"Virtual-1","is_urgent":false,"is_active":true,"is_focused":true,"active_window_id":null},{"id":5,"idx":2,"name":"browser","output":"Virtual-1","is_urgent":true,"is_active":false,"is_focused":false,"active_window_id":3}]}}"#;
        let Some(Event::Workspaces(workspaces)) = parse_event(line) else {
            panic!("应解析成 Workspaces");
        };
        assert_eq!(workspaces.len(), 2);
        assert_eq!((workspaces[0].id, workspaces[0].idx), (2, 1));
        assert!(workspaces[0].active && workspaces[0].focused);
        assert_eq!(workspaces[0].label(), "1", "没有名字就按 niri 的序号显示");
        assert_eq!(workspaces[1].name.as_deref(), Some("browser"));
        assert_eq!(workspaces[1].label(), "browser");
        assert!(workspaces[1].urgent);
        assert_eq!(workspaces[1].active_window, Some(3));
    }

    /// `CastTarget` 是带载荷的枚举，`kind` 是 PascalCase；外壳这边都翻成人话/蛇形。
    #[test]
    fn cast_target_and_kind_are_readable() {
        let line = r#"{"CastsChanged":{"casts":[{"stream_id":9,"session_id":1,"kind":"ExtImageCopyCapture","target":{"Window":{"id":3}},"is_dynamic_target":true,"is_active":false,"pid":null,"pw_node_id":null},{"stream_id":10,"session_id":2,"kind":"WlrScreencopy","target":{"Output":{"name":"Virtual-1"}},"is_dynamic_target":false,"is_active":true,"pid":55,"pw_node_id":null}]}}"#;
        let Some(Event::Casts(casts)) = parse_event(line) else {
            panic!("应解析成 Casts");
        };
        assert_eq!(casts[0].kind, "ext_image_copy_capture");
        assert_eq!(casts[0].target, "窗口 #3");
        assert!(casts[0].dynamic);
        assert!(!casts[0].active);
        assert_eq!(casts[1].kind, "wlr_screencopy");
        assert_eq!(casts[1].target, "输出 Virtual-1");
        assert!(casts[1].active);
    }

    #[test]
    fn layers_reply_is_read() {
        let reply = parse_reply(
            r#"{"Ok":{"Layers":[{"namespace":"aqua-dock","output":"Virtual-1","layer":"Top","keyboard_interactivity":"None"}]}}"#,
        )
        .expect("应能解析");
        let Reply::Layers(layers) = reply else {
            panic!("应解析成 Layers");
        };
        assert_eq!(
            layers,
            vec![LayerSurface {
                namespace: "aqua-dock".into(),
                output: "Virtual-1".into(),
                layer: "Top".into(),
                keyboard: "None".into(),
            }]
        );
    }

    /// 截图可能只进剪贴板（`path: null`），不能当解析失败。
    #[test]
    fn screenshot_without_a_path_is_still_an_event() {
        assert_eq!(
            parse_event(r#"{"ScreenshotCaptured":{"path":null}}"#),
            Some(Event::Screenshot(None))
        );
    }

    const FOOT: &str = r#"{"id":1,"title":"hello","app_id":"foot","pid":31461,"workspace_id":1,"is_focused":true,"is_floating":true,"is_urgent":false,"layout":{"pos_in_scrolling_layout":null,"tile_size":[696.0,494.0],"window_size":[696,494],"tile_pos_in_workspace_view":[292.0,170.0],"window_offset_in_tile":[0.0,0.0]},"focus_timestamp":null}"#;

    #[test]
    fn window_geometry_comes_from_the_real_capture() {
        let line = format!(r#"{{"WindowsChanged":{{"windows":[{FOOT}]}}}}"#);
        let Some(Event::Windows(windows)) = parse_event(&line) else {
            panic!("应解析成 Windows");
        };
        assert_eq!(windows.len(), 1);
        let window = &windows[0];
        assert_eq!(window.id, 1);
        assert_eq!(window.app_id, "foot");
        assert_eq!(window.title, "hello");
        assert_eq!(window.pid, Some(31461));
        assert_eq!(window.workspace_id, Some(1));
        assert!(!window.minimized, "旧 niri 没有 is_minimized 时默认 false");
        assert!(window.focused && window.floating);
        assert_eq!(window.layout.tile_pos, Some((292.0, 170.0)));
        assert_eq!(window.layout.offset, (0.0, 0.0));
        assert_eq!(window.layout.size, (696, 494));
        assert_eq!(window.layout.tile_size, (696.0, 494.0));
    }

    #[test]
    fn window_minimized_flag_is_read_from_niri() {
        let json = FOOT.replace(
            r#""workspace_id":1"#,
            r#""workspace_id":9,"is_minimized":true"#,
        );
        let Some(Event::WindowChanged(window)) = parse_event(&format!(
            r#"{{"WindowOpenedOrChanged":{{"window":{json}}}}}"#
        )) else {
            panic!("应解析成 WindowChanged");
        };
        assert!(window.minimized);
        assert_eq!(window.workspace_id, Some(9));
    }

    #[test]
    fn window_events_are_recognised() {
        assert_eq!(
            parse_event(r#"{"WindowClosed":{"id":7}}"#),
            Some(Event::WindowClosed(7))
        );
        assert_eq!(
            parse_event(r#"{"WindowFocusChanged":{"id":null}}"#),
            Some(Event::WindowFocus(None))
        );
        assert_eq!(
            parse_event(r#"{"WindowFocusChanged":{"id":3}}"#),
            Some(Event::WindowFocus(Some(3)))
        );
        // Aqua 扩展：指针真的点了客户端（浮层关闭时的焦点归还不发这条）。
        assert_eq!(
            parse_event(r#"{"AquaWindowClicked":{"id":9}}"#),
            Some(Event::AquaWindowClicked(9))
        );
        assert_eq!(
            parse_event(r#"{"AquaBuiltinWindowClicked":{"id":42}}"#),
            Some(Event::AquaBuiltinWindowClicked(42))
        );
        assert_eq!(
            parse_event(r#"{"AquaBuiltinWindowMoved":{"id":42,"workspace":9001}}"#),
            Some(Event::AquaBuiltinWindowMoved {
                id: 42,
                workspace: 9001
            })
        );
        assert_eq!(
            parse_event(
                r#"{"WindowLayoutsChanged":{"changes":[[3,{"tile_pos_in_workspace_view":[10.5,-2.0],"window_size":[800,600],"window_offset_in_tile":[0.0,0.0]}]]}}"#
            ),
            Some(Event::WindowLayouts(vec![(
                3,
                WindowLayout {
                    tile_pos: Some((10.5, -2.0)),
                    offset: (0.0, 0.0),
                    size: (800, 600),
                    tile_size: (0.0, 0.0),
                }
            )]))
        );
    }

    #[test]
    fn layout_short_label() {
        let us = Layouts { names: vec!["English (US)".into()], current: 0 };
        assert_eq!(us.short().as_deref(), Some("US"));
        let cn = Layouts { names: vec!["English (US)".into(), "Chinese (Pinyin)".into()], current: 1 };
        assert_eq!(cn.short().as_deref(), Some("拼"));
        let odd = Layouts { names: vec!["ru".into()], current: 0 };
        assert_eq!(odd.short().as_deref(), Some("R"));
        assert_eq!(Layouts::default().short(), None);
    }

    #[test]
    fn workspace_label_uses_the_niri_index_as_is() {
        let workspace = Workspace {
            id: 7,
            idx: 1,
            name: None,
            output: Some("Virtual-1".into()),
            urgent: false,
            active: true,
            focused: true,
            active_window: None,
        };
        assert_eq!(workspace.label(), "1");

        let named = Workspace {
            name: Some("工作".into()),
            ..workspace
        };
        assert_eq!(named.label(), "工作");
    }
}
