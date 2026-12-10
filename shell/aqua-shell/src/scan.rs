//! 扫描（SANE 的 `scanimage`）。
//!
//! 和打印对称：外壳不实现图像采集，只把「扫什么、怎么扫」拼成 `scanimage`
//! 的参数，再把多页结果合成一个 PDF。
//!
//! 为什么自己拼 PDF：镜像里装了 `sane-utils`，但没见过 `img2pdf` / `convert`
//! 一定在；而 `scanimage --format=tiff` 的多页 TIFF 又要解 TIFF 才能转。JPEG
//! 是最省事的一档——`scanimage --format=jpeg` 直接吐 JPEG，PDF 允许把整段
//! JPEG 原样塞进 `/DCTDecode` 流，不用解码重编码，也就不会掉画质。
//!
//! 页序、纸张尺寸都按像素算：300dpi 的 A4 是 2480×3508，PDF 里的 `/MediaBox`
//! 用像素即可（阅读器按 72dpi 解释，尺寸偏大但内容清晰，且不依赖 PPI 元数据）。

use std::path::{Path, PathBuf};
use std::process::Command;

use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row, scrollable, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::i18n::t;

/// 一台扫描仪（`scanimage -L` 的一行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// `epson2:libusb:001:004` 这样的设备名，原样交给 `-d`。
    pub name: String,
    /// 人能读的描述（`Epson PID 08B5 flatbed scanner`）。
    pub detail: String,
    /// 描述里带 `flatbed` / `sheetfed` 时用来预选进纸方式。
    pub adf: bool,
}

/// 解析 `scanimage -L`：
///
/// ```text
/// device `epson2:libusb:001:004' is a Epson PID 08B5 flatbed scanner
/// device `fujitsu:ScanSnap iX500:1234' is a FUJITSU ScanSnap iX500 sheetfed scanner
/// ```
pub fn parse_devices(output: &str) -> Vec<Device> {
    let mut devices: Vec<Device> = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("device ") else {
            continue;
        };
        let Some((name, tail)) = rest.split_once('`') else {
            continue;
        };
        let _ = name;
        // 反引号里是设备名，后面跟 " ' is a "。
        let Some((device, description)) = tail.split_once('\'') else {
            continue;
        };
        let device = device.trim();
        if device.is_empty() || devices.iter().any(|item| item.name == device) {
            continue;
        }
        let description = description
            .trim()
            .trim_start_matches("is a ")
            .trim_start_matches("is an ")
            .trim()
            .to_string();
        let lower = description.to_ascii_lowercase();
        devices.push(Device {
            name: device.to_string(),
            adf: lower.contains("sheetfed") || lower.contains("adf"),
            detail: description,
        });
    }
    devices
}

/// 扫出来的颜色模式（SANE 的 `--mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanMode {
    Color,
    Gray,
    Lineart,
}

impl ScanMode {
    pub const ALL: [ScanMode; 3] = [ScanMode::Color, ScanMode::Gray, ScanMode::Lineart];

    pub fn key(self) -> &'static str {
        match self {
            ScanMode::Color => "Color",
            ScanMode::Gray => "Gray",
            ScanMode::Lineart => "Lineart",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "gray" | "grey" => ScanMode::Gray,
            "lineart" | "binary" | "black" => ScanMode::Lineart,
            _ => ScanMode::Color,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ScanMode::Color => t("彩色", "Color"),
            ScanMode::Gray => t("灰度", "Grayscale"),
            ScanMode::Lineart => t("黑白", "Black & white"),
        }
    }
}

/// 进纸方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanSource {
    Flatbed,
    /// 自动进纸器（多页）
    Adf,
}

impl ScanSource {
    pub const ALL: [ScanSource; 2] = [ScanSource::Flatbed, ScanSource::Adf];

    /// `--source` 的取值；不同后端的写法不一样，这里用 SANE 的标准名。
    pub fn key(self) -> &'static str {
        match self {
            ScanSource::Flatbed => "Flatbed",
            ScanSource::Adf => "Automatic Document Feeder",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ScanSource::Flatbed => t("平板", "Flatbed"),
            ScanSource::Adf => t("送稿器（多页）", "Document feeder"),
        }
    }
}

/// 一次扫描的参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub device: String,
    pub mode: ScanMode,
    /// 150 / 300 / 600
    pub resolution: u32,
    pub source: ScanSource,
    /// 多页：ADF 一路扫到没有纸为止。
    pub pages: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            device: String::new(),
            mode: ScanMode::Color,
            resolution: 300,
            source: ScanSource::Flatbed,
            pages: false,
        }
    }
}

/// 允许的分辨率（太高会让 A4 彩色扫描慢到像死机）。
pub const RESOLUTIONS: [u32; 3] = [150, 300, 600];

/// `scanimage` 的参数。
///
/// 单页直接输出到 `target`；多页用 `--batch` 加 `%03d` 模板，扫完再由
/// [`write_pdf`] 合成一个 PDF。
pub fn scan_args(options: &Options, target: &Path) -> Vec<String> {
    let mut args: Vec<String> = vec!["--format=jpeg".into()];
    if !options.device.trim().is_empty() {
        args.push("-d".into());
        args.push(options.device.trim().into());
    }
    args.push("--mode".into());
    args.push(options.mode.key().into());
    args.push("--resolution".into());
    args.push(options.resolution.to_string());
    if options.source == ScanSource::Adf {
        args.push("--source".into());
        args.push(ScanSource::Adf.key().into());
    }
    if options.pages {
        // `--batch` 的模板里必须带 `%03d`，否则 scanimage 拒绝多页。
        args.push("--batch".into());
        args.push(target.display().to_string());
    } else {
        args.push("--output-file".into());
        args.push(target.display().to_string());
    }
    args
}

/// 多页模板的落地路径：`.../scan-<时间戳>-%03d.jpg`。
pub fn batch_path(directory: &Path, stamp: &str) -> PathBuf {
    directory.join(format!("scan-{stamp}-%03d.jpg"))
}

/// 扫描输出目录（`~/Pictures/Scans`）。
pub fn scan_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join("Pictures").join("Scans")
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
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
                        "找不到扫描命令（需要 sane-utils）",
                        "Scan command not found (sane-utils required)"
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

/// 列扫描仪。
pub fn list_devices() -> Result<Vec<Device>, String> {
    let text = run("scanimage", &["-L"])?;
    Ok(parse_devices(&text))
}

/// 校验选项：设备要选，分辨率要在白名单里。
pub fn validate(options: &Options) -> Result<(), String> {
    if options.device.trim().is_empty() {
        return Err(t("先选一台扫描仪。", "Select a scanner first.").to_string());
    }
    if !RESOLUTIONS.contains(&options.resolution) {
        return Err(t(
            "分辨率只支持 150 / 300 / 600",
            "Resolution must be 150, 300 or 600",
        )
        .to_string());
    }
    Ok(())
}

/// 跑一次扫描，返回生成的文件（多页时按页序）。
///
/// `stamp` 由调用方给（`YYYYmmdd-HHMMSS`），一次扫描共用同一个时间戳，
/// 这样多页文件的排序天然有序，也不用在这里引入 chrono。
pub fn scan(options: &Options, stamp: &str) -> Result<Vec<PathBuf>, String> {
    validate(options)?;
    let directory = scan_dir();
    std::fs::create_dir_all(&directory).map_err(|error| {
        format!(
            "{}：{error}",
            t("建不了扫描目录", "Cannot create scan folder")
        )
    })?;

    if options.pages {
        let template = batch_path(&directory, stamp);
        let args = scan_args(options, &template);
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        run("scanimage", &borrowed)?;
        let prefix = format!("scan-{stamp}-");
        let mut pages: Vec<PathBuf> = std::fs::read_dir(&directory)
            .map_err(|error| error.to_string())?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".jpg"))
            })
            .collect();
        pages.sort();
        if pages.is_empty() {
            return Err(t(
                "送稿器里没有纸，或扫描被取消。",
                "The feeder was empty or the scan was cancelled.",
            )
            .to_string());
        }
        Ok(pages)
    } else {
        let target = directory.join(format!("scan-{stamp}.jpg"));
        let args = scan_args(options, &target);
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        run("scanimage", &borrowed)?;
        if !target.exists() {
            return Err(t("扫描没有产出文件。", "The scan produced no file.").to_string());
        }
        Ok(vec![target])
    }
}

/// 把多页 JPEG 合成一个 PDF，写到 `directory`，返回 PDF 路径。
///
/// 一页一张 JPEG，直接 `/DCTDecode` 嵌入；不重编码、不丢画质。
pub fn write_pdf(pages: &[PathBuf], directory: &Path, name: &str) -> Result<PathBuf, String> {
    if pages.is_empty() {
        return Err(t("没有可合成的页。", "No pages to combine.").to_string());
    }
    let mut images: Vec<(Vec<u8>, u32, u32)> = Vec::with_capacity(pages.len());
    for page in pages {
        let bytes = std::fs::read(page).map_err(|error| {
            format!(
                "{}：{error}",
                t("读不了扫描页", "Cannot read a scanned page")
            )
        })?;
        let (width, height) = jpeg_size(&bytes).ok_or_else(|| {
            t(
                "扫描页不是有效的 JPEG",
                "A scanned page is not a valid JPEG",
            )
            .to_string()
        })?;
        images.push((bytes, width, height));
    }
    let pdf = build_pdf(&images);
    let path = directory.join(format!("{name}.pdf"));
    std::fs::write(&path, pdf)
        .map_err(|error| format!("{}：{error}", t("写不了 PDF", "Cannot write the PDF")))?;
    Ok(path)
}

/// 从 JPEG 的 SOF 段读宽高（不解码像素）。
pub fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut index = 2usize;
    while index + 9 < data.len() {
        if data[index] != 0xFF {
            index += 1;
            continue;
        }
        let marker = data[index + 1];
        // 独立标记（无长度字段）
        if matches!(marker, 0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7) {
            index += 2;
            continue;
        }
        let length = u16::from_be_bytes([data[index + 2], data[index + 3]]) as usize;
        // SOF0..SOF15，排除 DHT(C4) / JPG(C8) / DAC(CC)
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let height = u16::from_be_bytes([data[index + 5], data[index + 6]]) as u32;
            let width = u16::from_be_bytes([data[index + 7], data[index + 8]]) as u32;
            if width > 0 && height > 0 {
                return Some((width, height));
            }
            return None;
        }
        index += 2 + length;
    }
    None
}

/// 拼一份最小可用的多页 PDF（每页一张 DCTDecode 图，铺满整页）。
pub fn build_pdf(images: &[(Vec<u8>, u32, u32)]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = Vec::new();
    // 1 = Catalog, 2 = Pages，之后每页 3 个对象（Page / Contents / Image）。
    let page_count = images.len();
    let mut kids: Vec<String> = Vec::with_capacity(page_count);
    for index in 0..page_count {
        let page_id = 3 + index * 3;
        kids.push(format!("{page_id} 0 R"));
    }
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.push(
        format!(
            "<< /Type /Pages /Count {page_count} /Kids [{}] >>",
            kids.join(" ")
        )
        .into_bytes(),
    );

    for (index, (data, width, height)) in images.iter().enumerate() {
        let page_id = 3 + index * 3;
        let content_id = page_id + 1;
        let image_id = page_id + 2;
        let content = format!("q {width} 0 0 {height} 0 0 cm /Im0 Do Q");
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] \
                 /Resources << /XObject << /Im0 {image_id} 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .into_bytes(),
        );
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            )
            .into_bytes(),
        );
        let mut image = format!(
            "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            data.len()
        )
        .into_bytes();
        image.extend_from_slice(data);
        image.extend_from_slice(b"\nendstream");
        objects.push(image);
    }

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    // 二进制注释行：告诉工具这文件里有非文本内容。
    out.extend_from_slice(&[b'%', 0xE2, 0xE3, 0xCF, 0xD3, b'\n']);
    let mut offsets: Vec<usize> = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref_at = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// 扫描面板的状态。
pub struct Sheet {
    pub devices: Vec<Device>,
    pub options: Options,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub done: Option<String>,
    pub list_token: u64,
    pub scan_token: u64,
}

impl Default for Sheet {
    fn default() -> Self {
        Self {
            devices: Vec::new(),
            options: Options::default(),
            loading: true,
            busy: false,
            error: None,
            done: None,
            list_token: 0,
            scan_token: 0,
        }
    }
}

impl Sheet {
    /// 列设备：先起后台线程，线程起不来就同步跑一次。
    pub fn refresh_devices(&mut self) {
        let token = crate::jobs::next_token();
        self.list_token = token;
        self.loading = true;
        self.error = None;
        if !crate::jobs::spawn_scan_devices(token) {
            let result = list_devices();
            self.apply_devices(token, result);
        }
    }

    /// 取消这次扫描：换 token，后台线程回来时 `apply_scanned` 会丢弃结果。
    pub fn cancel(&mut self) {
        self.scan_token = crate::jobs::next_token();
        self.busy = false;
    }

    /// 开始扫描：校验 → 后台采集（多页再合成 PDF）→ 线程起不来就同步跑。
    pub fn start(&mut self) {
        if self.busy {
            return;
        }
        if let Err(error) = validate(&self.options) {
            self.error = Some(error);
            self.done = None;
            return;
        }
        let token = crate::jobs::next_token();
        self.scan_token = token;
        self.busy = true;
        self.error = None;
        self.done = None;
        let options = self.options.clone();
        if !crate::jobs::spawn_scan(token, options.clone()) {
            let stamp = stamp();
            let result = scan(&options, &stamp).and_then(|pages| {
                if pages.len() > 1 {
                    write_pdf(&pages, &scan_dir(), &format!("scan-{stamp}"))
                } else {
                    pages.into_iter().next().ok_or_else(|| {
                        t("扫描没有产出文件。", "The scan produced no file.").to_string()
                    })
                }
            });
            self.apply_scanned(token, result);
        }
    }

    pub fn apply_devices(&mut self, token: u64, result: Result<Vec<Device>, String>) {
        if token != self.list_token {
            return;
        }
        self.loading = false;
        match result {
            Ok(devices) => {
                if self.options.device.is_empty() {
                    self.options.device = devices
                        .first()
                        .map(|device| device.name.clone())
                        .unwrap_or_default();
                    if devices.first().is_some_and(|device| device.adf) {
                        self.options.source = ScanSource::Adf;
                        self.options.pages = true;
                    }
                }
                if devices.is_empty() {
                    self.error = Some(
                        t(
                            "没有找到扫描仪。检查 USB 连接和 `scanimage -L`。",
                            "No scanner found. Check the USB cable and `scanimage -L`.",
                        )
                        .to_string(),
                    );
                }
                self.devices = devices;
            }
            Err(error) => {
                self.devices.clear();
                self.error = Some(error);
            }
        }
    }

    pub fn apply_scanned(&mut self, token: u64, result: Result<PathBuf, String>) {
        if token != self.scan_token {
            return;
        }
        self.busy = false;
        match result {
            Ok(path) => {
                self.error = None;
                self.done = Some(path.display().to_string());
            }
            Err(error) => self.error = Some(error),
        }
    }
}

/// 扫描卡片：设备列表 + 选项 + 开始。挂在设置页「打印机与扫描仪」底部。
pub fn view<'a>(app: &App, sheet: &'a Sheet) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut devices = column![].spacing(2.0);
    if sheet.loading {
        devices = devices.push(label(
            t("正在查找扫描仪…", "Looking for scanners…"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ));
    } else if sheet.devices.is_empty() {
        devices = devices.push(label(
            t("没有可用的扫描仪。", "No scanner available."),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ));
    } else {
        for device in &sheet.devices {
            let selected = sheet.options.device == device.name;
            let mark = if selected { "●" } else { "○" };
            let color = if selected {
                aqua.palette.label
            } else {
                aqua.palette.label_secondary
            };
            let line = row![
                container(label(
                    format!("{mark}  {}", device.detail),
                    TextStyle::Body,
                    color
                ))
                .width(Length::Fill),
                label(device.name.as_str(), TextStyle::Caption, color),
            ]
            .align_y(Alignment::Center)
            .spacing(8.0);
            devices = devices.push(
                mouse_area(
                    container(line)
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
                .on_press(Message::ScanSelect(device.name.clone()))
                .el(),
            );
        }
    }

    let mut modes = row![].spacing(6.0).align_y(Alignment::Center);
    for mode in ScanMode::ALL {
        let selected = sheet.options.mode == mode;
        modes = modes.push(option_chip(
            app,
            mode.label(),
            selected,
            Message::ScanMode(mode.key().to_string()),
        ));
    }
    let mut resolutions = row![].spacing(6.0).align_y(Alignment::Center);
    const RESOLUTION_LABELS: [&str; 3] = ["150 dpi", "300 dpi", "600 dpi"];
    for (resolution, caption) in RESOLUTIONS.iter().zip(RESOLUTION_LABELS) {
        let selected = sheet.options.resolution == *resolution;
        resolutions = resolutions.push(option_chip(
            app,
            caption,
            selected,
            Message::ScanResolution(resolution.to_string()),
        ));
    }
    for source in ScanSource::ALL {
        let selected = sheet.options.source == source;
        resolutions = resolutions.push(option_chip(
            app,
            source.label(),
            selected,
            Message::ScanSource(
                match source {
                    ScanSource::Flatbed => "flatbed",
                    ScanSource::Adf => "adf",
                }
                .to_string(),
            ),
        ));
    }
    resolutions = resolutions.push(option_chip(
        app,
        t("多页合成 PDF", "Multi-page PDF"),
        sheet.options.pages,
        Message::ScanPages(!sheet.options.pages),
    ));

    let status: Element<'_, Message> = if let Some(error) = &sheet.error {
        label(error.as_str(), TextStyle::Caption, aqua.palette.red).el()
    } else if let Some(done) = &sheet.done {
        label(
            i18n_fmt("已保存：{}", "Saved: {}", done),
            TextStyle::Caption,
            aqua.palette.accent,
        )
        .el()
    } else if sheet.busy {
        label(
            t("正在扫描…", "Scanning…"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        )
        .el()
    } else {
        aqua_ui::gap(0.0, 0.0)
    };

    let buttons = row![
        action_button(app, t("刷新设备", "Refresh Devices"), Message::ScanRefresh),
        aqua_ui::gap(8.0, 0.0),
        action_button(
            app,
            if sheet.busy {
                t("扫描中…", "Scanning…")
            } else {
                t("开始扫描", "Scan")
            },
            Message::ScanStart,
        ),
    ]
    .align_y(Alignment::Center);

    container(
        column![
            label(t("扫描", "Scan"), TextStyle::Title3, aqua.palette.label),
            aqua_ui::gap(0.0, 4.0),
            label(
                t(
                    "输出到 ~/Pictures/Scans；多页会合成一个 PDF。",
                    "Saves to ~/Pictures/Scans; multiple pages become one PDF.",
                ),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ),
            aqua_ui::gap(0.0, 12.0),
            scrollable(devices).height(Length::Fixed(150.0)),
            aqua_ui::gap(0.0, 10.0),
            modes,
            aqua_ui::gap(0.0, 8.0),
            resolutions,
            aqua_ui::gap(0.0, 12.0),
            status,
            aqua_ui::gap(0.0, 10.0),
            buttons,
        ]
        .width(Length::Fill),
    )
    .padding(18.0)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
        border: aqua_ui::glass::rounded_corners(14.0, false),
        ..container::Style::default()
    })
    .el()
}

fn i18n_fmt(zh: &'static str, en: &'static str, value: &str) -> String {
    crate::i18n::t_fmt(zh, en, &[value.to_string()])
}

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
                    color: Color::TRANSPARENT,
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

fn action_button<'a>(app: &App, text: &'a str, message: Message) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(
        container(label(text, TextStyle::Body, aqua.palette.label))
            .padding(Padding {
                top: 6.0,
                right: 14.0,
                bottom: 6.0,
                left: 14.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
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

/// 时间戳：`YYYYMMDD-HHMMSS`（扫描文件名用）。
pub fn stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    stamp_from_unix(now)
}

/// Unix 秒 → `YYYYmmdd-HHMMSS`（UTC）。
///
/// 只用来给文件起名，不参与显示；UTC 与本地时间差几个小时不影响唯一性。
pub fn stamp_from_unix(seconds: u64) -> String {
    let mut days = (seconds / 86_400) as i64;
    let mut remainder = seconds % 86_400;
    let hour = remainder / 3600;
    remainder %= 3600;
    let minute = remainder / 60;
    let second = remainder % 60;
    // 1970-01-01 起算的民用历换算（Howard Hinnant 的算法）。
    days += 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scanimage_device_list() {
        let text = "device `epson2:libusb:001:004' is a Epson PID 08B5 flatbed scanner\n\
                    device `fujitsu:ScanSnap iX500:1234' is a FUJITSU ScanSnap iX500 sheetfed scanner\n";
        let devices = parse_devices(text);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].name, "epson2:libusb:001:004");
        assert_eq!(devices[0].detail, "Epson PID 08B5 flatbed scanner");
        assert!(!devices[0].adf);
        assert!(devices[1].adf, "sheetfed 要预选送稿器");
        assert_eq!(parse_devices("").len(), 0);
        assert_eq!(parse_devices("no scanners were identified").len(), 0);
    }

    #[test]
    fn single_page_scan_writes_one_file_multi_page_uses_batch() {
        let single = Options {
            device: "epson2:libusb:001:004".into(),
            mode: ScanMode::Gray,
            resolution: 300,
            source: ScanSource::Flatbed,
            pages: false,
        };
        let args = scan_args(&single, Path::new("/tmp/a.jpg"));
        assert!(args.contains(&"--format=jpeg".to_string()));
        assert!(args.contains(&"--mode".to_string()));
        assert!(args.contains(&"Gray".to_string()));
        assert!(args.contains(&"--output-file".to_string()));
        assert!(!args.contains(&"--batch".to_string()));
        assert!(!args.contains(&"--source".to_string()));

        let multi = Options {
            source: ScanSource::Adf,
            pages: true,
            ..single
        };
        let args = scan_args(&multi, Path::new("/tmp/scan-%03d.jpg"));
        assert!(args.contains(&"--batch".to_string()));
        assert!(args.contains(&"Automatic Document Feeder".to_string()));
        assert!(!args.contains(&"--output-file".to_string()));

        assert!(validate(&Options::default()).is_err(), "没选设备要挡住");
        let bad = Options {
            device: "x".into(),
            resolution: 200,
            ..Options::default()
        };
        assert!(validate(&bad).is_err());
    }

    #[test]
    fn jpeg_size_reads_sof_dimensions() {
        // 最小 JPEG 头：SOI + SOF0(宽 16 高 8)
        let mut data: Vec<u8> = vec![0xFF, 0xD8];
        data.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00]); // APP0 空段
        data.extend_from_slice(&[
            0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x08, 0x00, 0x10, 0x03, 0x01, 0x11, 0x00, 0x02,
            0x11, 0x01, 0x03, 0x11, 0x01,
        ]);
        data.extend_from_slice(&[0xFF, 0xD9]);
        assert_eq!(jpeg_size(&data), Some((16, 8)));
        assert_eq!(jpeg_size(b"not a jpeg"), None);
    }

    #[test]
    fn pdf_has_one_page_per_image_and_a_valid_xref() {
        let images = vec![
            (vec![0xFF, 0xD8, 0xFF, 0xD9], 800u32, 600u32),
            (vec![0xFF, 0xD8, 0xFF, 0xD9], 600u32, 800u32),
        ];
        let pdf = build_pdf(&images);
        let text = String::from_utf8_lossy(&pdf).to_string();
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Count 2"));
        assert!(text.contains("/MediaBox [0 0 800 600]"));
        assert!(text.contains("/MediaBox [0 0 600 800]"));
        assert!(text.contains("/Filter /DCTDecode"));
        assert!(text.ends_with("%%EOF\n"));

        // xref 的偏移必须真的指向 "xref"。
        //
        // 注意：这里只能在**字节**上算偏移。文件头那行二进制注释
        // （`%` + 4 个非 UTF-8 字节）经 `from_utf8_lossy` 会变成 4 个
        // U+FFFD（每个 3 字节），文本偏移从那里起就和文件偏移对不上了。
        let marker = b"startxref\n";
        let start = pdf
            .windows(marker.len())
            .rposition(|window| window == marker)
            .expect("要有 startxref")
            + marker.len();
        let end = start
            + pdf[start..]
                .iter()
                .position(|byte| *byte == b'\n')
                .expect("startxref 后面要有换行");
        let xref_at: usize = std::str::from_utf8(&pdf[start..end])
            .expect("偏移是 ASCII")
            .trim()
            .parse()
            .expect("偏移是数字");
        assert!(pdf[xref_at..].starts_with(b"xref"));

        let needle = b"0000000000 65535 f \n";
        let start = pdf
            .windows(needle.len())
            .position(|window| window == needle)
            .expect("xref 里要有空闲项")
            + needle.len();
        let end = start
            + pdf[start..]
                .iter()
                .position(|byte| *byte == b'\n')
                .expect("xref 项以换行结尾");
        let first: usize = std::str::from_utf8(&pdf[start..end]).expect("xref 项是 ASCII")[..10]
            .parse()
            .expect("前 10 位是偏移");
        assert!(pdf[first..].starts_with(b"1 0 obj"));
    }

    #[test]
    fn stamps_are_sortable_and_fixed_width() {
        assert_eq!(stamp_from_unix(0), "19700101-000000");
        assert_eq!(stamp_from_unix(1_700_000_000), "20231114-221320");
        assert_eq!(stamp_from_unix(1_700_000_000).len(), 15);
    }
}
