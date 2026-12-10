
use serde_json::Value;

/// 一个动作外壳能不能发。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// 外壳可以发（参数形状见 `Action::args`）
    Supported,
    /// 外壳不发，附一条理由
    Unsupported(&'static str),
}

/// 表里的一行。
#[derive(Clone, Copy, Debug)]
pub struct Action {
    /// niri-ipc 的变体名，逐字节一致
    pub name: &'static str,
    /// 载荷形状（抄自 niri-ipc，给人看的）
    pub args: &'static str,
    pub support: Support,
}

/// 154 行，顺序与 niri-ipc 的 `enum Action` 一致。
pub const ACTIONS: &[Action] = &[
    Action { name: "Quit", args: "{ skip_confirmation: bool, }", support: Support::Unsupported("会让整个桌面退出，外壳不主动发") },
    Action { name: "ChangeVt", args: "{ vt: u8, }", support: Support::Unsupported("切虚拟终端，与桌面外壳无关") },
    Action { name: "PowerOffMonitors", args: "{}", support: Support::Supported },
    Action { name: "PowerOnMonitors", args: "{}", support: Support::Supported },
    Action { name: "Spawn", args: "{ command: Vec<String>, }", support: Support::Supported },
    Action { name: "SpawnSh", args: "{ command: String, }", support: Support::Supported },
    Action { name: "DoScreenTransition", args: "{ delay_ms: Option<u16>, }", support: Support::Supported },
    Action { name: "Screenshot", args: "{ show_pointer: bool, path: Option<String>, }", support: Support::Supported },
    Action { name: "ScreenshotScreen", args: "{ write_to_disk: bool, show_pointer: bool, path: Option<String>, }", support: Support::Supported },
    Action { name: "ScreenshotWindow", args: "{ id: Option<u64>, write_to_disk: bool, show_pointer: bool, path: Option<String>, }", support: Support::Supported },
    Action { name: "ToggleKeyboardShortcutsInhibit", args: "{}", support: Support::Supported },
    Action { name: "CloseWindow", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "FullscreenWindow", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "ToggleWindowedFullscreen", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "SetWindowFullscreen", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "UnsetWindowFullscreen", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "SetWindowMaximizedToEdges", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "UnsetWindowMaximizedToEdges", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "SetWindowedFullscreen", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "UnsetWindowedFullscreen", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "FocusWindow", args: "{ id: u64, }", support: Support::Supported },
    Action { name: "FocusWindowInColumn", args: "{ index: u8, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "FocusWindowPrevious", args: "{ scope: Option<RecentWindowsScope>, filter: Option<RecentWindowsFilter>, }", support: Support::Supported },
    Action { name: "FocusColumnLeft", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "FocusColumnRight", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "FocusColumnFirst", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "FocusColumnLast", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "FocusColumnRightOrFirst", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "FocusColumnLeftOrLast", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "FocusColumn", args: "{ index: usize, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "FocusWindowOrMonitorUp", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowOrMonitorDown", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusColumnOrMonitorLeft", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusColumnOrMonitorRight", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowDown", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowUp", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowDownOrColumnLeft", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowDownOrColumnRight", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowUpOrColumnLeft", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowUpOrColumnRight", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowOrWorkspaceDown", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowOrWorkspaceUp", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowTop", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowBottom", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowDownOrTop", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "FocusWindowUpOrBottom", args: "{}", support: Support::Unsupported("方向导航由 niri 自己的按键绑定驱动，外壳不代按") },
    Action { name: "MoveColumnLeft", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnRight", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToFirst", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToLast", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnLeftOrToMonitorLeft", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnRightOrToMonitorRight", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToIndex", args: "{ index: usize, focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveWindowDown", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveWindowUp", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveWindowDownOrToWorkspaceDown", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveWindowUpOrToWorkspaceUp", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "ConsumeOrExpelWindowLeft", args: "{ id: Option<u64>, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "ConsumeOrExpelWindowRight", args: "{ id: Option<u64>, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "ConsumeWindowIntoColumn", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "ExpelWindowFromColumn", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "SwapWindowRight", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "SwapWindowLeft", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "ToggleColumnTabbedDisplay", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "SetColumnDisplay", args: "{ display: ColumnDisplay, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "CenterColumn", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "CenterWindow", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "CenterVisibleColumns", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "FocusWorkspaceDown", args: "{}", support: Support::Supported },
    Action { name: "FocusWorkspaceUp", args: "{}", support: Support::Supported },
    Action { name: "FocusWorkspace", args: "{ reference: WorkspaceReferenceArg, }", support: Support::Supported },
    Action { name: "FocusWorkspacePrevious", args: "{}", support: Support::Supported },
    Action { name: "MoveWindowToWorkspaceDown", args: "{ focus: bool, }", support: Support::Supported },
    Action { name: "MoveWindowToWorkspaceUp", args: "{ focus: bool, }", support: Support::Supported },
    Action { name: "MoveWindowToWorkspace", args: "{ window_id: Option<u64>, reference: WorkspaceReferenceArg, focus: bool, }", support: Support::Supported },
    Action { name: "MoveWindowToNewWorkspaceBelow", args: "{ reference: Option<WorkspaceReferenceArg>, focus: bool, }", support: Support::Supported },
    Action { name: "MoveWindowToNewWorkspaceAbove", args: "{ reference: Option<WorkspaceReferenceArg>, focus: bool, }", support: Support::Supported },
    Action { name: "MoveColumnToNewWorkspaceBelow", args: "{ reference: Option<WorkspaceReferenceArg>, focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToNewWorkspaceAbove", args: "{ reference: Option<WorkspaceReferenceArg>, focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToWorkspaceDown", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToWorkspaceUp", args: "{ focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToWorkspace", args: "{ reference: WorkspaceReferenceArg, focus: bool, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveWorkspaceDown", args: "{}", support: Support::Supported },
    Action { name: "MoveWorkspaceUp", args: "{}", support: Support::Supported },
    Action { name: "MoveWorkspaceToIndex", args: "{ index: usize, reference: Option<WorkspaceReferenceArg>, }", support: Support::Supported },
    Action { name: "SetWorkspaceName", args: "{ name: String, workspace: Option<WorkspaceReferenceArg>, }", support: Support::Supported },
    Action { name: "UnsetWorkspaceName", args: "{ reference: Option<WorkspaceReferenceArg>, }", support: Support::Supported },
    Action { name: "FocusMonitorLeft", args: "{}", support: Support::Supported },
    Action { name: "FocusMonitorRight", args: "{}", support: Support::Supported },
    Action { name: "FocusMonitorDown", args: "{}", support: Support::Supported },
    Action { name: "FocusMonitorUp", args: "{}", support: Support::Supported },
    Action { name: "FocusMonitorPrevious", args: "{}", support: Support::Supported },
    Action { name: "FocusMonitorNext", args: "{}", support: Support::Supported },
    Action { name: "FocusMonitor", args: "{ output: String, }", support: Support::Supported },
    Action { name: "MoveWindowToMonitorLeft", args: "{}", support: Support::Supported },
    Action { name: "MoveWindowToMonitorRight", args: "{}", support: Support::Supported },
    Action { name: "MoveWindowToMonitorDown", args: "{}", support: Support::Supported },
    Action { name: "MoveWindowToMonitorUp", args: "{}", support: Support::Supported },
    Action { name: "MoveWindowToMonitorPrevious", args: "{}", support: Support::Supported },
    Action { name: "MoveWindowToMonitorNext", args: "{}", support: Support::Supported },
    Action { name: "MoveWindowToMonitor", args: "{ id: Option<u64>, output: String, }", support: Support::Supported },
    Action { name: "MoveColumnToMonitorLeft", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToMonitorRight", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToMonitorDown", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToMonitorUp", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToMonitorPrevious", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToMonitorNext", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MoveColumnToMonitor", args: "{ output: String, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "SetWindowWidth", args: "{ id: Option<u64>, change: SizeChange, }", support: Support::Supported },
    Action { name: "SetWindowHeight", args: "{ id: Option<u64>, change: SizeChange, }", support: Support::Supported },
    Action { name: "ResetWindowHeight", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "SwitchPresetColumnWidth", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "SwitchPresetColumnWidthBack", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "SwitchPresetWindowWidth", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "SwitchPresetWindowWidthBack", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "SwitchPresetWindowHeight", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "SwitchPresetWindowHeightBack", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "MaximizeColumn", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "MaximizeWindowToEdges", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "SetColumnWidth", args: "{ change: SizeChange, }", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "ExpandColumnToAvailableWidth", args: "{}", support: Support::Unsupported("滚动列是 niri 的平铺模型，macOS 外壳不暴露列操作") },
    Action { name: "SwitchLayout", args: "{ layout: LayoutSwitchTarget, }", support: Support::Supported },
    Action { name: "ShowHotkeyOverlay", args: "{}", support: Support::Unsupported("niri 自带的快捷键浮层，与 Aqua 的视觉语言不一致") },
    Action { name: "MoveWorkspaceToMonitorLeft", args: "{}", support: Support::Supported },
    Action { name: "MoveWorkspaceToMonitorRight", args: "{}", support: Support::Supported },
    Action { name: "MoveWorkspaceToMonitorDown", args: "{}", support: Support::Supported },
    Action { name: "MoveWorkspaceToMonitorUp", args: "{}", support: Support::Supported },
    Action { name: "MoveWorkspaceToMonitorPrevious", args: "{}", support: Support::Supported },
    Action { name: "MoveWorkspaceToMonitorNext", args: "{}", support: Support::Supported },
    Action { name: "MoveWorkspaceToMonitor", args: "{ output: String, reference: Option<WorkspaceReferenceArg>, }", support: Support::Supported },
    Action { name: "ToggleDebugTint", args: "{}", support: Support::Unsupported("调试开关") },
    Action { name: "DebugToggleOpaqueRegions", args: "{}", support: Support::Unsupported("调试开关") },
    Action { name: "DebugToggleDamage", args: "{}", support: Support::Unsupported("调试开关") },
    Action { name: "ToggleTouchpad", args: "{}", support: Support::Supported },
    Action { name: "ToggleWindowFloating", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "MoveWindowToFloating", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "MoveWindowToTiling", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "FocusFloating", args: "{}", support: Support::Unsupported("外壳不区分浮动/平铺两套焦点栈") },
    Action { name: "FocusTiling", args: "{}", support: Support::Unsupported("外壳不区分浮动/平铺两套焦点栈") },
    Action { name: "SwitchFocusBetweenFloatingAndTiling", args: "{}", support: Support::Unsupported("外壳不区分浮动/平铺两套焦点栈") },
    Action { name: "MoveFloatingWindow", args: "{ id: Option<u64>, x: PositionChange, y: PositionChange, }", support: Support::Supported },
    Action { name: "ToggleWindowRuleOpacity", args: "{ id: Option<u64>, }", support: Support::Unsupported("窗口规则透明度是 niri 配置概念，macOS 没有对应交互") },
    Action { name: "SetDynamicCastWindow", args: "{ id: Option<u64>, }", support: Support::Supported },
    Action { name: "SetDynamicCastLayer", args: "{ namespace: Option<String>, }", support: Support::Supported },
    Action { name: "SetDynamicCastMonitor", args: "{ output: Option<String>, }", support: Support::Supported },
    Action { name: "ClearDynamicCastTarget", args: "{}", support: Support::Supported },
    Action { name: "StopCast", args: "{ session_id: u64, }", support: Support::Supported },
    Action { name: "ToggleOverview", args: "{}", support: Support::Supported },
    Action { name: "OpenOverview", args: "{}", support: Support::Supported },
    Action { name: "CloseOverview", args: "{}", support: Support::Supported },
    Action { name: "ToggleWindowUrgent", args: "{ id: u64, }", support: Support::Unsupported("测试用（让窗口闪紧急标记）") },
    Action { name: "SetWindowUrgent", args: "{ id: u64, }", support: Support::Unsupported("测试用（让窗口闪紧急标记）") },
    Action { name: "UnsetWindowUrgent", args: "{ id: u64, }", support: Support::Unsupported("测试用（让窗口闪紧急标记）") },
    Action { name: "LoadConfigFile", args: "{ path: Option<String>, }", support: Support::Supported },
    Action { name: "ForceSendFrameCallbacks", args: "{}", support: Support::Unsupported("调试/压测用") },
];

impl Action {
    /// 这一行能不能发。
    pub fn is_supported(&self) -> bool {
        matches!(self.support, Support::Supported)
    }
}

/// 按名字查一行（名字逐字节比较，大小写敏感——niri-ipc 就是 PascalCase）。
pub fn find(name: &str) -> Option<&'static Action> {
    ACTIONS.iter().find(|action| action.name == name)
}

/// 查一行并要求它「能发」；不能发就把理由原样带出来。
pub fn check(name: &str) -> Result<&'static Action, String> {
    let Some(action) = find(name) else {
        return Err(format!("{name} 不在 26.04 的 Action 表里"));
    };
    match action.support {
        Support::Supported => Ok(action),
        Support::Unsupported(reason) => Err(format!("{name} 不支持：{reason}")),
    }
}

/// 拼一条 `Request::Action`：`{"Action":{"<name>":<args>}}`。
///
/// 只放行表里 Supported 的动作——这张表就是外壳对合成器的权限边界。
pub fn request(name: &str, args: Value) -> Result<String, String> {
    check(name)?;
    let mut inner = serde_json::Map::new();
    inner.insert(name.to_owned(), args);
    let mut outer = serde_json::Map::new();
    outer.insert("Action".to_owned(), Value::Object(inner));
    Ok(Value::Object(outer).to_string())
}

/// 无参动作的快捷方式（`{}` 载荷）。
pub fn simple(name: &str) -> Result<String, String> {
    request(name, serde_json::json!({}))
}

/// 表里有几行能发、几行不能。
pub fn summary() -> (usize, usize) {
    let supported = ACTIONS.iter().filter(|action| action.is_supported()).count();
    (supported, ACTIONS.len() - supported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_covers_all_155_actions() {
        assert_eq!(ACTIONS.len(), 155);
        assert_eq!(ACTIONS.first().map(|a| a.name), Some("Quit"));
        assert_eq!(ACTIONS.last().map(|a| a.name), Some("ForceSendFrameCallbacks"));
        let mut names: Vec<&str> = ACTIONS.iter().map(|a| a.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ACTIONS.len(), "有重名");
        // 每一行都得有交代：要么 Supported，要么带一条非空理由
        for action in ACTIONS {
            match action.support {
                Support::Supported => {}
                Support::Unsupported(reason) => assert!(
                    !reason.trim().is_empty(),
                    "{} 没写不支持的理由",
                    action.name
                ),
            }
        }
    }

    /// 能发的都能拼出合法 JSON，且形状是 `{"Action":{名字:载荷}}`。
    #[test]
    fn every_supported_action_builds_a_request() {
        let (supported, _) = summary();
        assert!(supported > 50, "支持面太小了：{supported}");
        for action in ACTIONS.iter().filter(|action| action.is_supported()) {
            let name = action.name;
            let line = simple(name).unwrap_or_else(|err| panic!("{name}：{err}"));
            let value: Value = serde_json::from_str(&line).expect("必须是合法 JSON");
            assert!(
                value.get("Action").and_then(|payload| payload.get(name)).is_some(),
                "{name} 拼出来的形状不对：{line}"
            );
        }
    }

    /// 不能发的必须被拒，且理由带回给调用方（打印到串口方便排查）。
    #[test]
    fn unsupported_actions_are_refused_with_a_reason() {
        let (_, unsupported) = summary();
        assert!(unsupported > 0);
        for action in ACTIONS.iter().filter(|action| !action.is_supported()) {
            let err = simple(action.name).expect_err("不支持的动作不该拼出请求");
            assert!(err.contains(action.name), "理由里要点名：{err}");
        }
        // 具体一条：Quit 会把整个桌面带走
        assert!(simple("Quit").unwrap_err().contains("退出"));
        assert!(simple("NoSuchAction").unwrap_err().contains("不在"));
    }

    /// 参数是原样塞进载荷的，不能被改写（`SetFixed` 这类枚举尤其）。
    #[test]
    fn request_keeps_the_payload_verbatim() {
        let line = request(
            "MoveFloatingWindow",
            serde_json::json!({"id": 3, "x": {"SetFixed": 100.0}, "y": {"SetFixed": 200.5}}),
        )
        .expect("应能发");
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            value.pointer("/Action/MoveFloatingWindow/x"),
            Some(&serde_json::json!({"SetFixed": 100.0}))
        );
    }
}
