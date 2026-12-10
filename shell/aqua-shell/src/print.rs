//! 打印（CUPS）。
//!
//! 外壳不实现 IPP，也不自己排版：把「要打印的文件」交给系统的 `lp`，
//! 打印机列表来自 `lpstat`。这样 PDF / 图片由 CUPS 自己的过滤器处理，
//! 纯文本由 `texttopdf` 之类的过滤器处理，和从终端 `lp` 打出来的结果一致。
//!
//! 打印面板是一块 `Modal` 表面（和确认框同档）：编辑器把当前缓冲区写成
//! 临时文件（未保存的改动也能打），预览直接把当前文件交给 `lp`。
//! `lp` 成功返回时 CUPS 已经把内容收进队列，临时文件可以立刻删。

use std::path::{Path, PathBuf};
use std::process::Command;

use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row, scrollable, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::i18n::t;

/// 一台 CUPS 打印机。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printer {
    pub name: String,
    /// `lpstat -d` 报的默认目标
    pub default: bool,
    /// `lpstat -p` 里的状态尾巴（`is idle.` / `disabled since …`）
    pub status: String,
}

impl Printer {
    /// 给面板用的一行说明：默认打印机 + 状态。
    pub fn detail(&self) -> String {
        let state = self.status.trim();
        if self.default {
            if state.is_empty() {
                t("默认打印机", "Default printer").to_string()
            } else {
                format!("{} · {state}", t("默认", "Default"))
            }
        } else {
            state.to_string()
        }
    }
}

/// 打印面板的状态。
pub struct Sheet {
    pub title: String,
    pub path: PathBuf,
    /// 临时文件（编辑器缓冲区）：面板关掉 / 打印成功后删除
    pub temporary: bool,
    pub printers: Vec<Printer>,
    pub selected: Option<String>,
    pub copies: u32,
    /// 页码范围 / 双面 / 纸张 / 方向。
    pub options: PrintOptions,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub done: Option<String>,
    /// 列打印机 / 提交任务各领一个号：旧任务回来时不能覆盖新面板。
    pub list_token: u64,
    pub submit_token: u64,
}

impl Sheet {
    pub fn new(title: String, path: PathBuf, temporary: bool) -> Self {
        Self {
            title,
            path,
            temporary,
            printers: Vec::new(),
            selected: None,
            copies: 1,
            options: PrintOptions::default(),
            loading: true,
            busy: false,
            error: None,
            done: None,
            list_token: 0,
            submit_token: 0,
        }
    }

    /// 打印机列表回来了。
    pub fn apply_printers(&mut self, token: u64, result: Result<Vec<Printer>, String>) {
        if token != self.list_token {
            return;
        }
        self.loading = false;
        match result {
            Ok(printers) => {
                self.printers = printers;
                let still_there = self
                    .selected
                    .as_ref()
                    .is_some_and(|name| self.printers.iter().any(|printer| &printer.name == name));
                if !still_there {
                    self.selected = self
                        .printers
                        .iter()
                        .find(|printer| printer.default)
                        .or_else(|| self.printers.first())
                        .map(|printer| printer.name.clone());
                }
                if self.printers.is_empty() {
                    self.error = Some(
                        t(
                            "没有找到打印机。先在系统里添加一台 CUPS 打印机。",
                            "No printers found. Add a CUPS printer first.",
                        )
                        .to_string(),
                    );
                }
            }
            Err(error) => {
                self.printers.clear();
                self.selected = None;
                self.error = Some(error);
            }
        }
    }

    /// `lp` 回来了。成功就把临时文件收掉，失败留着让用户重试。
    pub fn apply_submitted(&mut self, token: u64, result: Result<String, String>) {
        if token != self.submit_token {
            return;
        }
        self.busy = false;
        match result {
            Ok(message) => {
                self.done = Some(if message.is_empty() {
                    t("已提交打印任务。", "Print job submitted.").to_string()
                } else {
                    message
                });
                self.error = None;
                self.discard_temp();
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// 改份数（夹在 1..=99，和 `lp -n` 的取值范围一致）。
    pub fn add_copies(&mut self, delta: i32) {
        let next = self.copies as i32 + delta;
        self.copies = next.clamp(1, 99) as u32;
    }

    /// 面板关闭时清掉临时文件。
    ///
    /// 正在提交时不能删：`lp` 可能还没读完。这种极端情况下留一个几百 KB 的
    /// 临时文件在 `/tmp`，比让打印任务读到半个文件好。
    pub fn cleanup(&self) {
        if self.temporary && !self.busy {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn discard_temp(&mut self) {
        if self.temporary {
            let _ = std::fs::remove_file(&self.path);
            self.temporary = false;
        }
    }
}

/// 把编辑器缓冲区写成临时文件；打印的是「眼前这份」，不是磁盘上的旧版本。
pub fn write_temp(text: &str) -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);

    let path = std::env::temp_dir().join(format!(
        "aqua-print-{}-{}.txt",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, text.as_bytes())
        .map_err(|error| format!("{}：{error}", t("写临时文件失败", "Cannot write temp file")))?;
    Ok(path)
}

/// `lpstat -p` + `lpstat -d` 的输出 → 打印机列表。
pub fn parse_printers(list: &str, default: Option<&str>) -> Vec<Printer> {
    let mut printers: Vec<Printer> = Vec::new();
    for line in list.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("printer ") else {
            continue;
        };
        let mut parts = rest.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("").trim();
        if name.is_empty() || printers.iter().any(|printer| printer.name == name) {
            continue;
        }
        printers.push(Printer {
            name: name.to_string(),
            default: default == Some(name),
            status: parts.next().unwrap_or("").trim().to_string(),
        });
    }
    printers
}

/// `lpstat -d` 的输出 → 默认打印机名。
pub fn parse_default(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        line.trim()
            .strip_prefix("system default destination:")
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
    })
}

/// 双面打印的三档（CUPS 的 `sides=`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Duplex {
    #[default]
    OneSided,
    /// 长边翻转：像书一样左右翻
    LongEdge,
    /// 短边翻转：像便签本一样上下翻
    ShortEdge,
}

impl Duplex {
    pub const ALL: [Duplex; 3] = [Duplex::OneSided, Duplex::LongEdge, Duplex::ShortEdge];

    pub fn key(self) -> &'static str {
        match self {
            Duplex::OneSided => "one-sided",
            Duplex::LongEdge => "two-sided-long-edge",
            Duplex::ShortEdge => "two-sided-short-edge",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "two-sided-long-edge" => Duplex::LongEdge,
            "two-sided-short-edge" => Duplex::ShortEdge,
            _ => Duplex::OneSided,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Duplex::OneSided => t("单面", "One-sided"),
            Duplex::LongEdge => t("双面（长边）", "Double-sided (long edge)"),
            Duplex::ShortEdge => t("双面（短边）", "Double-sided (short edge)"),
        }
    }
}

/// 一次打印的选项（份数以外的部分）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrintOptions {
    /// 页码范围原文（`1-3, 5`）；空 = 全部。
    pub page_ranges: String,
    pub duplex: Duplex,
    /// 纸张（`A4` / `Letter` / 空 = 打印机默认）。
    pub media: String,
    pub landscape: bool,
}

/// 常用纸张（CUPS 的 PPD 名字）。
pub const MEDIA_CHOICES: [(&str, &str); 4] = [
    ("A4", "A4"),
    ("Letter", "Letter"),
    ("A3", "A3"),
    ("Legal", "Legal"),
];

/// 页码范围：只接受 `1-3,5,7-9` 这种写法，逗号 / 空格 / 中文逗号都认。
///
/// 返回规范化后的字符串（`1-3,5,7-9`）；`None` = 用户没填（等于全部页）。
/// CUPS 自己对范围的要求不严，但把垃圾传进去会整单失败，所以在界面这一层挡住。
pub fn parse_page_ranges(text: &str) -> Result<Option<String>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let mut parts: Vec<String> = Vec::new();
    for chunk in text.split([',', '，', ' ', '\t', ';', '；']) {
        let chunk = chunk.trim();
        if chunk.is_empty() {
            continue;
        }
        let (start, end) = match chunk.split_once('-') {
            Some((start, end)) => (start.trim(), Some(end.trim())),
            None => (chunk, None),
        };
        let start: u32 = start
            .parse()
            .map_err(|_| t("页码范围要写成 1-3,5", "Page ranges look like 1-3,5").to_string())?;
        if start == 0 {
            return Err(t("页码从 1 开始", "Page numbers start at 1").to_string());
        }
        match end {
            None => parts.push(start.to_string()),
            Some(end) => {
                let end: u32 = end.parse().map_err(|_| {
                    t("页码范围要写成 1-3,5", "Page ranges look like 1-3,5").to_string()
                })?;
                if end < start {
                    return Err(t("页码范围的前后写反了", "The page range is reversed").to_string());
                }
                parts.push(format!("{start}-{end}"));
            }
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    Ok(Some(parts.join(",")))
}

/// `lp` 的参数。`copies` 在这里再夹一次：面板以外调用也不会传出 `-n 0`。
pub fn lp_args(printer: &str, copies: u32, title: &str, path: &Path) -> Vec<String> {
    lp_args_with(printer, copies, title, path, &PrintOptions::default())
}

/// 带页面范围 / 双面 / 纸张 / 方向的 `lp` 参数。
///
/// 选项走 `-o key=value`；CUPS 不认识的选项会直接让任务失败，所以只在用户
/// 真的填了 / 选了的时候才传，默认值一律不下发。
pub fn lp_args_with(
    printer: &str,
    copies: u32,
    title: &str,
    path: &Path,
    options: &PrintOptions,
) -> Vec<String> {
    let copies = copies.clamp(1, 99);
    let mut args = vec!["-d".to_string(), printer.to_string()];
    if copies > 1 {
        args.push("-n".to_string());
        args.push(copies.to_string());
    }
    args.push("-t".to_string());
    args.push(sanitize_title(title));

    if let Ok(Some(ranges)) = parse_page_ranges(&options.page_ranges) {
        args.push("-o".to_string());
        args.push(format!("page-ranges={ranges}"));
    }
    if options.duplex != Duplex::OneSided {
        args.push("-o".to_string());
        args.push(format!("sides={}", options.duplex.key()));
    }
    let media = options.media.trim();
    if !media.is_empty() {
        args.push("-o".to_string());
        args.push(format!("media={media}"));
    }
    if options.landscape {
        args.push("-o".to_string());
        args.push("landscape".to_string());
    }

    args.push(path.display().to_string());
    args
}

/// `lp -t` 是一行任务名：换行/制表符会让 `lpstat` 的输出乱掉。
fn sanitize_title(title: &str) -> String {
    let clean: String = title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        t("未命名", "Untitled").to_string()
    } else {
        clean.chars().take(120).collect()
    }
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    // 固定 C 语言环境：`lpstat` 的 "printer " 前缀和 "request id is" 都被
    // 本地化过，跟着用户语言走会把解析（和给用户看的回执）弄乱。
    let output = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .output()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "{}：{program}",
                    t(
                        "找不到打印命令（需要 CUPS 客户端 lp/lpstat）",
                        "Print command not found (CUPS lp/lpstat required)"
                    )
                )
            } else {
                format!("{program}：{error}")
            }
        })?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

/// 列打印机。`lpstat -d` 失败不算致命：没有默认打印机照样能手动选。
pub fn list_printers() -> Result<Vec<Printer>, String> {
    let list = run("lpstat", &["-p"])?;
    let default = run("lpstat", &["-d"])
        .ok()
        .and_then(|text| parse_default(&text));
    Ok(parse_printers(&list, default.as_deref()))
}

/// 提交一个打印任务。
pub fn submit(path: &Path, printer: &str, copies: u32, title: &str) -> Result<String, String> {
    submit_with(path, printer, copies, title, &PrintOptions::default())
}

/// 提交带选项的打印任务。
pub fn submit_with(
    path: &Path,
    printer: &str,
    copies: u32,
    title: &str,
    options: &PrintOptions,
) -> Result<String, String> {
    if printer.trim().is_empty() {
        return Err(t("没有选择打印机。", "No printer selected.").to_string());
    }
    // 页码范围写错时在这里就停：让 CUPS 整单失败的信息比人话难懂。
    parse_page_ranges(&options.page_ranges)?;
    let args = lp_args_with(printer, copies, title, path, options);
    let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
    run("lp", &borrowed)
}

/// 打印选项里的单选胶囊（双面档位、纸张）。
fn option_chip<'a>(
    app: &App,
    caption: &'a str,
    selected: bool,
    message: Message,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let (bg, fg) = if selected {
        (aqua.palette.accent, aqua.palette.label_on_accent)
    } else {
        (aqua.palette.fill_secondary, aqua.palette.label)
    };
    mouse_area(
        container(label(caption, TextStyle::Caption, fg))
            .padding(Padding {
                top: 5.0,
                right: 10.0,
                bottom: 5.0,
                left: 10.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(bg)),
                border: iced::Border {
                    color: iced::Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(message)
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

/// 打印面板。
pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let Some(sheet) = &app.print else {
        return aqua_ui::gap(Length::Fill, Length::Fill);
    };

    let mut printers = column![].spacing(2.0);
    if sheet.loading {
        printers = printers.push(label(
            t("正在查找打印机…", "Looking for printers…"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ));
    } else if sheet.printers.is_empty() {
        printers = printers.push(label(
            t("没有可用的打印机。", "No printers available."),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ));
    } else {
        for printer in &sheet.printers {
            let selected = sheet.selected.as_deref() == Some(printer.name.as_str());
            let mark = if selected { "●" } else { "○" };
            let color = if selected {
                aqua.palette.label
            } else {
                aqua.palette.label_secondary
            };
            let row = row![
                container(label(
                    format!("{mark}  {}", printer.name),
                    TextStyle::Body,
                    color
                ))
                .width(Length::Fill),
                label(printer.detail(), TextStyle::Caption, color),
            ]
            .align_y(Alignment::Center)
            .spacing(8.0);

            printers = printers.push(
                mouse_area(
                    container(row)
                        .width(Length::Fill)
                        .padding(Padding {
                            top: 7.0,
                            right: 10.0,
                            bottom: 7.0,
                            left: 10.0,
                        })
                        .style(move |_theme| container::Style {
                            background: selected
                                .then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                            border: aqua_ui::glass::rounded_corners(7.0, false),
                            ..container::Style::default()
                        }),
                )
                .on_press(Message::PrintSelect(printer.name.clone()))
                .el(),
            );
        }
    }

    let minus = mouse_area(
        container(label("−", TextStyle::Body, aqua.palette.label)).padding(Padding {
            top: 2.0,
            right: 12.0,
            bottom: 2.0,
            left: 12.0,
        }),
    )
    .on_press(Message::PrintCopies(-1));

    let plus = mouse_area(
        container(label("+", TextStyle::Body, aqua.palette.label)).padding(Padding {
            top: 2.0,
            right: 12.0,
            bottom: 2.0,
            left: 12.0,
        }),
    )
    .on_press(Message::PrintCopies(1));

    let copies = row![
        label(t("份数", "Copies"), TextStyle::Body, aqua.palette.label),
        aqua_ui::gap(Length::Fixed(8.0), Length::Shrink),
        mouse_area(container(minus).style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: aqua_ui::glass::rounded_corners(6.0, false),
            ..container::Style::default()
        }))
        .el(),
        container(label(
            sheet.copies.to_string(),
            TextStyle::Body,
            aqua.palette.label
        ))
        .padding(Padding {
            top: 2.0,
            right: 10.0,
            bottom: 2.0,
            left: 10.0,
        }),
        mouse_area(container(plus).style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: aqua_ui::glass::rounded_corners(6.0, false),
            ..container::Style::default()
        }))
        .el(),
    ]
    .align_y(Alignment::Center)
    .spacing(6.0);

    // ── 打印选项：页码范围 / 双面 / 纸张 / 方向（缺口 1.6）──────────────
    let pages = text_input(
        t("页码范围（例如 1-3,5）", "Pages (e.g. 1-3,5)"),
        &sheet.options.page_ranges,
    )
    .on_input(Message::PrintPageRanges)
    .padding(7.0)
    .width(Length::Fill);

    let mut duplex_chips = row![].spacing(6.0).align_y(Alignment::Center);
    for duplex in Duplex::ALL {
        duplex_chips = duplex_chips.push(option_chip(
            app,
            duplex.label(),
            sheet.options.duplex == duplex,
            Message::PrintDuplex(duplex),
        ));
    }

    let mut media_chips = row![].spacing(6.0).align_y(Alignment::Center);
    for (value, caption) in MEDIA_CHOICES {
        let selected = sheet.options.media.eq_ignore_ascii_case(value);
        media_chips = media_chips.push(option_chip(
            app,
            caption,
            selected,
            // 再点一次同一个纸张 = 回到打印机默认。
            Message::PrintMedia(if selected {
                String::new()
            } else {
                value.to_string()
            }),
        ));
    }
    media_chips = media_chips.push(option_chip(
        app,
        t("横向", "Landscape"),
        sheet.options.landscape,
        Message::PrintLandscape(!sheet.options.landscape),
    ));

    let options_block = column![
        label(
            t("页面与纸张", "Pages & Paper"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ),
        pages,
        duplex_chips,
        media_chips,
    ]
    .spacing(6.0);

    let status: Element<'_, Message> = if let Some(error) = &sheet.error {
        label(error.as_str(), TextStyle::Caption, aqua.palette.red).el()
    } else if let Some(done) = &sheet.done {
        label(done.as_str(), TextStyle::Caption, aqua.palette.accent).el()
    } else if sheet.busy {
        label(
            t("正在提交打印任务…", "Submitting print job…"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        )
        .el()
    } else {
        aqua_ui::gap(0.0, 0.0)
    };

    let cancel = mouse_area(
        container(label(
            if sheet.done.is_some() {
                t("完成", "Done")
            } else {
                t("取消", "Cancel")
            },
            TextStyle::Body,
            aqua.palette.label,
        ))
        .padding(Padding {
            top: 7.0,
            right: 18.0,
            bottom: 7.0,
            left: 18.0,
        }),
    )
    .on_press(Message::PrintCancel);

    let printable =
        !sheet.loading && !sheet.busy && sheet.done.is_none() && sheet.selected.is_some();
    let submit_color = if printable {
        aqua.palette.accent
    } else {
        aqua.palette.fill_secondary
    };
    let submit_text = if printable {
        Color::WHITE
    } else {
        aqua.palette.label_secondary
    };
    let submit = mouse_area(
        container(label(t("打印", "Print"), TextStyle::Body, submit_text)).padding(Padding {
            top: 7.0,
            right: 20.0,
            bottom: 7.0,
            left: 20.0,
        }),
    )
    .on_press(Message::PrintSubmit);

    let buttons = row![
        aqua_ui::gap(Length::Fill, Length::Shrink),
        mouse_area(container(cancel).style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        }))
        .el(),
        mouse_area(container(submit).style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(submit_color)),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        }))
        .el(),
    ]
    .spacing(10.0)
    .align_y(Alignment::Center);

    let card = container(
        column![
            label(t("打印", "Print"), TextStyle::Title3, aqua.palette.label),
            aqua_ui::gap(0.0, 4.0),
            label(
                sheet.title.as_str(),
                TextStyle::Caption,
                aqua.palette.label_secondary
            ),
            aqua_ui::gap(0.0, 14.0),
            scrollable(printers).height(Length::Fixed(210.0)),
            aqua_ui::gap(0.0, 12.0),
            copies,
            aqua_ui::gap(0.0, 12.0),
            options_block,
            aqua_ui::gap(0.0, 10.0),
            status,
            aqua_ui::gap(0.0, 18.0),
            buttons,
        ]
        .width(Length::Fixed(460.0)),
    )
    .padding(24.0)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
        border: aqua_ui::glass::rounded_corners(14.0, false),
        ..container::Style::default()
    });

    mouse_area(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(Color::from_rgba(
                    0.0, 0.0, 0.0, 0.30,
                ))),
                ..container::Style::default()
            }),
    )
    .on_press(Message::Nothing)
    .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_printers_and_the_default_target() {
        let list = "printer Office is idle.  enabled since Mon 08:00\n\
                    printer Lab disabled since Mon 09:00 -\n\
                    printer Office is idle.  enabled since Mon 08:00\n";
        let printers = parse_printers(list, Some("Lab"));
        assert_eq!(printers.len(), 2, "重复同名打印机只留一条");
        assert_eq!(printers[0].name, "Office");
        assert!(!printers[0].default);
        assert!(printers[0].status.starts_with("is idle."));
        assert_eq!(printers[1].name, "Lab");
        assert!(printers[1].default);
    }

    #[test]
    fn no_default_destination_is_not_an_empty_name() {
        assert_eq!(
            parse_default("system default destination: Office"),
            Some("Office".into())
        );
        assert_eq!(parse_default("no system default destination\n"), None);
        assert_eq!(parse_default(""), None);
    }

    #[test]
    fn copies_are_clamped_and_single_copy_omits_n() {
        let path = Path::new("/tmp/a.txt");
        let one = lp_args("Office", 1, "文稿", path);
        assert!(!one.iter().any(|arg| arg == "-n"));
        assert_eq!(one[0], "-d");
        assert_eq!(one[1], "Office");

        let many = lp_args("Office", 200, "文稿", path);
        let index = many.iter().position(|arg| arg == "-n").unwrap();
        assert_eq!(many[index + 1], "99");

        let zero = lp_args("Office", 0, "文稿", path);
        assert!(
            !zero.iter().any(|arg| arg == "-n"),
            "0 份要回到 1 份，不传 -n"
        );
    }

    #[test]
    fn job_titles_stay_on_one_line() {
        let args = lp_args("Office", 1, "a\nb\tc", Path::new("/tmp/a.txt"));
        let index = args.iter().position(|arg| arg == "-t").unwrap();
        assert_eq!(args[index + 1], "a b c");
    }

    #[test]
    fn a_temp_file_holds_the_unsaved_buffer_and_can_be_removed() {
        let path = write_temp("未保存的内容\nsecond line").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "未保存的内容\nsecond line"
        );
        let sheet = Sheet::new("未命名".into(), path.clone(), true);
        sheet.cleanup();
        assert!(!path.exists());
    }

    #[test]
    fn stale_results_do_not_overwrite_a_newer_sheet() {
        let mut sheet = Sheet::new("文稿".into(), PathBuf::from("/tmp/a.txt"), false);
        sheet.list_token = 7;
        sheet.apply_printers(
            6,
            Ok(vec![Printer {
                name: "Old".into(),
                default: true,
                status: String::new(),
            }]),
        );
        assert!(sheet.loading, "旧列表回来不能结束新面板的加载态");
        assert!(sheet.printers.is_empty());

        sheet.apply_printers(
            7,
            Ok(vec![
                Printer {
                    name: "Office".into(),
                    default: true,
                    status: "is idle.".into(),
                },
                Printer {
                    name: "Lab".into(),
                    default: false,
                    status: String::new(),
                },
            ]),
        );
        assert!(!sheet.loading);
        assert_eq!(sheet.selected.as_deref(), Some("Office"));

        sheet.busy = true;
        sheet.submit_token = 9;
        sheet.apply_submitted(8, Ok("旧回执".into()));
        assert!(sheet.busy && sheet.done.is_none(), "旧回执要丢掉");

        sheet.apply_submitted(9, Ok("request id is Office-3".into()));
        assert!(!sheet.busy);
        assert_eq!(sheet.done.as_deref(), Some("request id is Office-3"));
    }

    #[test]
    fn copies_stay_within_the_range_lp_accepts() {
        let mut sheet = Sheet::new("文稿".into(), PathBuf::from("/tmp/a.txt"), false);
        sheet.add_copies(-1);
        assert_eq!(sheet.copies, 1);
        for _ in 0..200 {
            sheet.add_copies(1);
        }
        assert_eq!(sheet.copies, 99);
    }

    #[test]
    fn the_sheet_renders_in_every_state() {
        let mut app = App::new(false, false, false);
        app.print = Some(Sheet::new(
            "文稿".into(),
            PathBuf::from("/tmp/a.txt"),
            false,
        ));

        {
            let _ = view(&app);
        }

        let sheet = app.print.as_mut().unwrap();
        sheet.apply_printers(
            0,
            Ok(vec![
                Printer {
                    name: "Office".into(),
                    default: true,
                    status: "is idle.".into(),
                },
                Printer {
                    name: "Lab".into(),
                    default: false,
                    status: "disabled since Mon".into(),
                },
            ]),
        );
        {
            let _ = view(&app);
        }

        app.print.as_mut().unwrap().printers.clear();
        app.print.as_mut().unwrap().selected = None;
        {
            let _ = view(&app);
        }
    }
}
