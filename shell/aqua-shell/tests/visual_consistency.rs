//! 视觉一致性守卫。
//!
//! 这套界面最容易被"顺手写个新数字"带偏的地方就两处：圆角和字号。同一个输入框
//! 在访达里是 6、在设置里是 7，同一个标题在备忘录里是 15、在计算器里是 18，
//! 单看每个窗口都还行，并排一放就不像一个系统。`aqua-theme` 已经把档位定死了
//! （`TextStyle` 的字阶、`radius` 的圆角档），这里负责拦住绕过令牌的裸数字。
//!
//! 另外守一条跨仓库的线：真实窗口的标题栏是合成器（`compositor/niri`）画的，
//! 内置窗口的标题栏是外壳画的，两边的红绿灯几何必须来自同一套数，否则点一个
//! 红绿灯在内置窗口和真实窗口里会挪位置。

use std::fs;
use std::path::{Path, PathBuf};

const SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
const DECOR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../compositor/niri/src/aqua_decor.rs"
);

/// `aqua_theme::TextStyle` 的全部字号。新增字阶时这里跟着加。
const TYPE_SCALE: [f64; 8] = [10.0, 11.0, 12.0, 13.0, 15.0, 17.0, 22.0, 26.0];

/// 允许出现的裸圆角：档位本身，加上"正圆/胶囊"的半高（6/7/28/64 高）。
const PILL_RADII: [f64; 4] = [3.0, 3.5, 14.0, 32.0];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    rust_files(Path::new(SRC), &mut out);
    out.sort();
    out
}

fn literal_radius(line: &str) -> Option<f64> {
    let rest = line.split_once("radius:")?.1.trim_start();
    // 数字本身允许一个小数点（`5.0`），`5.0.into()` 的第二个点才是方法调用的点。
    let mut end = 0;
    let mut dot = false;
    for (index, ch) in rest.char_indices() {
        if ch.is_ascii_digit() {
            end = index + ch.len_utf8();
        } else if ch == '.' && !dot {
            dot = true;
            end = index + 1;
        } else {
            break;
        }
    }
    let (num, tail) = rest.split_at(end);
    if !tail.trim_start().starts_with(".into()") {
        return None;
    }
    num.parse().ok()
}

fn literal_text_size(line: &str) -> Option<f64> {
    let rest = line.split_once(".size(")?.1;
    let (num, tail) = rest.split_at(rest.find(|c: char| !c.is_ascii_digit() && c != '.')?);
    if !tail.trim_start().starts_with(')') {
        return None;
    }
    num.parse().ok()
}

fn is_on_scale(value: f64) -> bool {
    aqua_theme::radius::SCALE
        .iter()
        .any(|step| (*step as f64 - value).abs() < 0.01)
        || PILL_RADII.iter().any(|step| (*step - value).abs() < 0.01)
}

#[test]
fn radii_stay_on_the_scale() {
    let mut bad = Vec::new();
    for file in files() {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            let Some(value) = literal_radius(line) else {
                continue;
            };
            if !is_on_scale(value) {
                bad.push(format!("{}:{}: radius {value}", file.display(), index + 1));
            }
        }
    }

    assert!(
        bad.is_empty(),
        "圆角只允许 {} 这几档（正圆写 radius::pill(高度)）：\n{}",
        aqua_theme::radius::SCALE
            .iter()
            .map(|step| step.to_string())
            .collect::<Vec<_>>()
            .join(" / "),
        bad.join("\n")
    );
}

#[test]
fn text_sizes_stay_on_the_type_scale() {
    let mut bad = Vec::new();
    for file in files() {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            let Some(value) = literal_text_size(line) else {
                continue;
            };
            if !TYPE_SCALE.iter().any(|step| (*step - value).abs() < 0.01) {
                bad.push(format!("{}:{}: size {value}", file.display(), index + 1));
            }
        }
    }

    assert!(
        bad.is_empty(),
        "字号只允许 {} 这几档（用 TextStyle）：\n{}",
        TYPE_SCALE
            .iter()
            .map(|step| step.to_string())
            .collect::<Vec<_>>()
            .join(" / "),
        bad.join("\n")
    );
}

/// 从 `Color::from_rgb(0.85, 0.25, 0.22)` / `from_rgba(0.9, 0.22, 0.22, 0.18)`
/// 里取出前三个通道。
fn literal_rgb(line: &str) -> Option<[f64; 3]> {
    let rest = line.split_once("Color::from_rgb")?.1;
    let rest = rest.trim_start_matches('a');
    let rest = rest.trim_start_matches('(');
    let mut parts = rest.split(',');
    let mut out = [0.0; 3];
    for slot in out.iter_mut() {
        let raw = parts.next()?;
        let cleaned: String = raw
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        *slot = cleaned.parse().ok()?;
    }
    Some(out)
}

/// 菜单栏玻璃是全透明的，墨色固定纯白，不按壁纸亮度切黑。
///
/// 以前玻璃档会按壁纸亮度在纯黑/纯白之间切，浅色壁纸下就是黑字；
/// 现在统一白字，这里守住透明底和固定白墨两件事。
#[test]
fn menubar_glass_is_transparent() {
    let path = Path::new(SRC).join("menubar.rs");
    let Ok(text) = fs::read_to_string(&path) else {
        panic!("读不到 {}", path.display());
    };

    for forbidden in [
        "rgba(0x000000, 0.55)",
        "rgba(0x000000, 0.59)",
        "let alpha = if bright { 0.30 }",
        "if bright { 0xFFFFFF } else { 0x000000 }",
        "glass_bright",
    ] {
        assert!(
            !text.contains(forbidden),
            "menubar.rs 里还留着深色玻璃/亮暗切墨 `{forbidden}`"
        );
    }

    for required in [
        "Tone::of(",
        "ToneStyle::Glass => (rgba(0xFFFFFF, 1.0)",
        "(Color::TRANSPARENT, Color::TRANSPARENT)",
        "ToneStyle::Glass => Color::TRANSPARENT",
        "ink_dim",
    ] {
        assert!(
            text.contains(required),
            "menubar.rs 缺少 `{required}`：透明档没有真正铺透明底或没固定白字"
        );
    }
}

/// 状态区必须有宽度预算，不能把左边的应用菜单挤出去。
///
/// `row![leading, gap(Fill), trailing]` 里 `Fill` 被压到 0 之后，多出来的
/// 状态格会直接溢出屏幕，表现为「文件 / 编辑」不见了。现在由
/// `status_budget` 算可用宽度、`keep_ids` 按优先级取舍，`tray_x` 也复用
/// 同一份结果——三者缺一，取舍和定位就会各自漂移。
#[test]
fn menubar_status_area_is_budgeted() {
    let path = Path::new(SRC).join("menubar.rs");
    let Ok(text) = fs::read_to_string(&path) else {
        panic!("读不到 {}", path.display());
    };

    for required in ["status_budget(", "keep_ids(", "cell_width("] {
        assert!(
            text.contains(required),
            "menubar.rs 缺少 `{required}`：状态区没有按宽度取舍"
        );
    }
}

/// 长文本要收在省略号里，不许半截被裁掉。
///
/// 访达列表的文件名列是 `Fill`、通知卡片是固定 344×77：两边以前都直接
/// 把超出的字裁掉，看起来像文件名 / 正文少了一截。现在分别走
/// `label_ellipsis`（单行末尾省略）和 `label_clamped`（限行 + 末行省略）。
#[test]
fn long_text_ends_with_an_ellipsis() {
    let finder = fs::read_to_string(Path::new(SRC).join("apps/finder.rs")).expect("读不到访达视图");
    assert!(
        finder.contains("label_ellipsis("),
        "访达列表的文件名要用 label_ellipsis：长名字不能在列宽处被裁断"
    );

    let notification =
        fs::read_to_string(Path::new(SRC).join("notification.rs")).expect("读不到通知视图");
    assert!(
        notification.contains("label_clamped("),
        "通知正文要用 label_clamped(…, 2.0)：超过两行要在第二行末尾省略"
    );
    assert!(
        notification.contains("label_ellipsis("),
        "通知标题要用 label_ellipsis：一行放不下时末尾补「…」"
    );
}

/// 状态色（红 / 琥珀）只许从 `aqua_theme::status` 或 `palette.red` 取。
///
/// 这类颜色最容易"顺手挑一个看着像的红"：以前电量低是 `#D94038`、录制是
/// `#EB3A38`、废纸篓是 `#F23D33`、强制退出是 `#E63838`，四个并排放在菜单栏
/// 和 Dock 上就是四种红。
///
/// `apps/preview.rs` 是例外：那里的橙是**文档内容色**（PDF 搜索命中高亮），
/// 跟系统状态无关，不该套状态令牌。
#[test]
fn status_colors_come_from_the_token() {
    let mut bad = Vec::new();
    for file in files() {
        if file.ends_with("apps/preview.rs") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            let Some([r, g, b]) = literal_rgb(line) else {
                continue;
            };
            let red = r >= 0.72 && g <= 0.40 && b <= 0.40;
            let amber = r >= 0.85 && (0.45..=0.75).contains(&g) && b <= 0.20;
            if red || amber {
                bad.push(format!(
                    "{}:{}: {}（红/琥珀请用 aqua_theme::status::DANGER / AMBER）",
                    file.display(),
                    index + 1,
                    line.trim()
                ));
            }
        }
    }

    assert!(bad.is_empty(), "状态色写死了：\n{}", bad.join("\n"));
}

/// 状态点（录制红点、采集琥珀点）必须同一个直径，且来自 `metrics::STATUS_DOT`。
#[test]
fn status_dots_share_one_size() {
    let path = Path::new(SRC).join("menubar.rs");
    let Ok(text) = fs::read_to_string(&path) else {
        eprintln!("跳过：没有 {}", path.display());
        return;
    };

    for needle in ["Fixed(7.0)", "Fixed(8.0)"] {
        assert!(
            !text.contains(needle),
            "menubar.rs 里还有写死的状态点直径 `{needle}`；两个点用同一个 \
             metrics::STATUS_DOT（现在 {}）",
            aqua_theme::metrics::STATUS_DOT
        );
    }
}

/// 菜单选中行必须是强调色铺底 + 白字（macOS 菜单，不是一层几乎看不见的灰）。
#[test]
fn menu_selection_uses_the_accent_pair() {
    let path = Path::new(SRC).join("menu.rs");
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };

    assert!(
        text.contains("Some(aqua.palette.selection)"),
        "菜单选中行要用 palette.selection 铺满整行"
    );
    assert!(
        text.contains("aqua.palette.label_on_accent"),
        "菜单选中行的文字要翻成 label_on_accent，否则蓝底黑字读不清"
    );
    assert!(
        !text.contains("Some(aqua.palette.fill_primary)"),
        "菜单行不要再退回 fill_primary：选中态和普通态会分不出来"
    );
}

/// 三块自绘外壳（菜单栏 / Dock / 状态区）与三个自绘列表都要有键盘焦点环。
#[test]
fn keyboard_focus_ring_covers_shell_regions_and_lists() {
    let app = fs::read_to_string(Path::new(SRC).join("app.rs")).unwrap_or_default();
    for shortcut in ["Named::F2", "Named::F3", "Named::F8"] {
        assert!(
            app.contains(shortcut),
            "全键盘控制缺了 {shortcut}：菜单栏 / Dock / 状态区进不去"
        );
    }
    for area in ["FocusArea::MenuBar", "FocusArea::Dock", "FocusArea::Status"] {
        assert!(app.contains(area), "FocusArea 没有覆盖 {area}");
    }

    let menubar = fs::read_to_string(Path::new(SRC).join("menubar.rs")).unwrap_or_default();
    for helper in ["bar_focused(", "status_focused("] {
        assert!(
            menubar.contains(helper),
            "菜单栏/状态格没有接焦点环（缺 {helper}）"
        );
    }

    let dock = fs::read_to_string(Path::new(SRC).join("dock.rs")).unwrap_or_default();
    assert!(
        dock.contains("focus_color") && dock.contains("focus:"),
        "Dock 图标层没有画键盘焦点环"
    );

    for (file, token) in [
        ("spotlight.rs", "spot_keyboard"),
        ("launchpad.rs", "focused"),
        ("apps/finder.rs", "focus_ring"),
        ("control_center.rs", "KEYBOARD_TARGETS"),
    ] {
        let text = fs::read_to_string(Path::new(SRC).join(file)).unwrap_or_default();
        assert!(
            text.contains(token) && text.contains("FOCUS_RING"),
            "{file} 的键盘选中项没有 2px 焦点环（缺 {token} / FOCUS_RING）"
        );
    }
    assert!(
        aqua_theme::metrics::FOCUS_RING >= 2.0,
        "焦点环至少 2px，1px 在玻璃上看不见"
    );
}

/// 控制中心连接行：行体不再是开关，只有右侧 switch 改射频状态（文档 5.7.9）。
#[test]
fn control_center_rows_are_not_switches() {
    let path = Path::new(SRC).join("control_center.rs");
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let (row, switch) = text
        .split_once("/// 26×16 的独立开关")
        .expect("找不到 toggle_row / switch 的分界");
    let Some((_, row)) = row.rsplit_once("fn toggle_row") else {
        panic!("找不到 toggle_row");
    };

    assert!(
        !row.contains("ControlCenterToggle(toggle)"),
        "toggle_row 行体还绑着开关：点正文会直接关 Wi-Fi/蓝牙"
    );
    assert!(
        switch.contains("ControlCenterToggle(toggle)"),
        "独立 switch 必须自己发 ControlCenterToggle"
    );
}

/// 菜单栏 Wi-Fi 至少要按真实链路换图，不能永远画同一格。
#[test]
fn wifi_status_follows_the_link_state() {
    let text = fs::read_to_string(Path::new(SRC).join("menubar.rs")).unwrap_or_default();
    assert!(
        text.contains("fn wifi_glyph") && text.contains("glyph_kind()"),
        "Wi-Fi 状态格要按 NetworkState::glyph_kind() 换图（有线/强/弱/关闭）"
    );
    for glyph in ["Glyph::WifiWeak", "Glyph::WifiOff", "Glyph::Network"] {
        assert!(text.contains(glyph), "Wi-Fi 缺少 {glyph} 分支");
    }
}

/// 从 `const DOT: f64 = 14.;`（或带 `pub` 的写法）里取数字。
fn decor_const(text: &str, name: &str) -> Option<f64> {
    let needle = format!("const {name}:");
    let line = text.lines().find(|line| {
        let line = line.trim_start();
        line.starts_with(&needle)
            || line
                .strip_prefix("pub ")
                .is_some_and(|l| l.starts_with(&needle))
    })?;
    let value = line.split_once('=')?.1;
    let value = value.trim().trim_end_matches(';').trim();
    // `40.0` / `40.` / `40f64` 都认：把尾部类型后缀去掉再解析，不是数字就当没找到。
    let cleaned: String = value
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    cleaned.parse().ok()
}

/// Dock 的气泡、移除提示与表面高度必须共用一套数。
///
/// 气泡现在是单行应用名（窗口缩略图卡已经删掉），不允许再偷偷长回
/// `DOCK_CARD_*` 那套 96×62 的小窗；表面高度只能来自 `dock::content_height`
/// （玻璃条 + 放大区 + 气泡区），否则气泡会画出表面。
#[test]
fn dock_bubble_uses_surface_metrics_and_traffic_palette() {
    let dock = fs::read_to_string(Path::new(SRC).join("dock.rs")).expect("读不到 dock.rs");
    assert!(
        dock.contains("content_height("),
        "Dock 表面高度必须走 `content_height`"
    );
    assert!(
        !dock.contains("DOCK_CARD_"),
        "Dock 不该再画窗口缩略图卡（`DOCK_CARD_*`）"
    );

    let remove = dock
        .split("fn remove_bubble")
        .nth(1)
        .and_then(|rest| rest.split("\nfn ").next())
        .expect("找不到 remove_bubble");
    assert!(
        remove.contains("status::DANGER"),
        "「移出程序坞」必须是系统红 status::DANGER，不能再写一个 from_rgba 的红"
    );

    let surfaces =
        fs::read_to_string(Path::new(SRC).join("surfaces.rs")).expect("读不到 surfaces.rs");
    assert!(
        surfaces.contains("content_height("),
        "Dock 表面高度要按 content_height 算，否则气泡会画出表面"
    );
}

/// 桌面改名框、图标尺寸、标签色和显示选项都必须是共享令牌，不是一次性样式。
#[test]
fn desktop_rename_and_grid_options_use_the_shared_tokens() {
    let text = fs::read_to_string(Path::new(SRC).join("desktop_icons.rs"))
        .expect("读不到 desktop_icons.rs");
    for token in [
        "rename_input_id(",
        "text_input(",
        "DesktopIconSize",
        "TagColor",
        "wide_gap",
        "label_right",
    ] {
        assert!(
            text.contains(token),
            "桌面缺 `{token}`：改名框 / 图标大小 / 标签 / 显示选项没有接上共享模型"
        );
    }
}

/// 访达的四向键、Home/End/Page、回车改名、图标框选都要有落点。
#[test]
fn finder_keyboard_has_four_way_edges_and_rubber_band() {
    let finder = fs::read_to_string(Path::new(SRC).join("apps/finder.rs")).expect("读不到访达");
    for token in [
        "fn step_vertical(",
        "fn step_horizontal(",
        "fn select_edge(",
        "fn select_page(",
        "RubberPressed",
        "fn rubber_move(",
    ] {
        assert!(finder.contains(token), "访达缺 `{token}`");
    }

    let app = fs::read_to_string(Path::new(SRC).join("app.rs")).expect("读不到 app.rs");
    for token in [
        "Named::Home",
        "Named::End",
        "Named::PageUp",
        "Named::PageDown",
    ] {
        assert!(app.contains(token), "键盘映射缺 {token}");
    }
    assert!(
        app.contains("finder::Msg::RenameStart"),
        "回车在访达里要进重命名，而不是直接打开文件"
    );
}

#[test]
fn ssd_titlebar_matches_shell_geometry() {
    let Ok(text) = fs::read_to_string(DECOR) else {
        // 只装外壳、没带合成器的检出（比如只看 shell 的 CI）不拦。
        eprintln!("跳过：没有找到 {DECOR}");
        return;
    };

    let pairs = [
        ("DOT", aqua_theme::metrics::TRAFFIC_DOT),
        ("DOT_GAP", aqua_theme::metrics::TRAFFIC_GAP),
        ("DOT_LEFT", aqua_theme::metrics::TRAFFIC_LEFT),
        ("BAR_HEIGHT", aqua_theme::metrics::TITLEBAR_COMPACT),
        ("CORNER_RADIUS", aqua_theme::metrics::WINDOW_RADIUS),
    ];

    for (name, expected) in pairs {
        let Some(actual) = decor_const(&text, name) else {
            panic!("aqua_decor.rs 里找不到 {name}");
        };
        assert!(
            (actual - expected as f64).abs() < 0.01,
            "合成器标题栏的 {name} = {actual}，外壳是 {expected}；两边必须用同一套几何，\
             否则真实窗口和内置窗口的红绿灯点起来不在一个位置"
        );
    }
}

/// 状态区不再重复 Wi-Fi/蓝牙/声音三格；控制中心的声音卡必须有滑杆；
/// 设置侧栏必须能滚。
#[test]
fn status_area_and_settings_surfaces_keep_their_single_entry_points() {
    let menubar = fs::read_to_string(Path::new(SRC).join("menubar.rs")).unwrap_or_default();
    for cell in [
        "ids.push(CellId::Wifi)",
        "ids.push(CellId::Volume)",
        "ids.push(CellId::Bluetooth)",
    ] {
        assert!(
            !menubar.contains(cell),
            "状态区还留着 {cell}：Wi-Fi/蓝牙/声音应只在控制中心出现"
        );
    }
    assert!(
        menubar.contains("ids.push(CellId::ControlCenter)"),
        "删掉三格之后必须保留控制中心入口"
    );

    let control = fs::read_to_string(Path::new(SRC).join("control_center.rs")).unwrap_or_default();
    assert!(
        control.contains("status_menu::volume_slider(app)"),
        "控制中心声音卡没有总音量滑杆"
    );

    let settings = fs::read_to_string(Path::new(SRC).join("apps/settings.rs")).unwrap_or_default();
    assert!(
        settings.contains("scrollable(column(rows)"),
        "设置侧栏没有包 scrollable，窗口矮时滚不动"
    );
}
