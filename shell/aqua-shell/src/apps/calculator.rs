//! 计算器：完整的状态机，键盘和点击共用一套入口。
//!
//! 行为对齐 macOS 计算器：连续按运算符会先算上一步；`=` 之后按数字开新算式，
//! 按运算符则接着上一个结果算。

use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label};
use chrono::{Duration, Local, NaiveDate};
use iced::widget::{column, container, mouse_area, row, scrollable, text, text_input};
use iced::{Alignment, Color, Element, Length, Padding};
use std::path::PathBuf;

use crate::app::{App, Message};
use crate::config;
use crate::i18n::t;

/// 键区几何：显示屏、行高、行距、内边距。视图与默认窗口高度共用同一组数，
/// 以后再加一行科学键就不会重演「窗口按 5 行算、键区有 7 行」的裁切。
const DISPLAY_H: f32 = 72.0;
const DISPLAY_GAP: f32 = 10.0;
/// 显示屏下面的工具条：角度制切换 + 历史开关
const TOOLBAR_H: f32 = 24.0;
const ROWS: usize = 7;
const ROW_H: f32 = 48.0;
const ROW_GAP: f32 = 6.0;
const CONTENT_PAD: f32 = 14.0;

/// 单位换算表。长度 / 重量用「到基准单位」的倍率；温度不是线性的，
/// 单独在 [`convert_temperature`] 里处理。`Custom` 的倍率由用户自己加，
/// 存在配置目录的 `calc_units.json`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvertKind {
    Length,
    Mass,
    Temperature,
    Custom,
}

#[derive(Clone, Copy)]
struct Unit {
    zh: &'static str,
    en: &'static str,
    factor: f64,
}

impl Unit {
    fn name(self) -> &'static str {
        t(self.zh, self.en)
    }
}

/// 换算面板真正用的一行：内置单位把 `'static` 名字摊成 `String`，
/// 自定义单位直接带用户起的名字。倍率语义统一是「1 单位 = factor 基准」。
#[derive(Debug, Clone, PartialEq)]
struct ConvUnit {
    name: String,
    factor: f64,
}

const LENGTH_UNITS: &[Unit] = &[
    Unit {
        zh: "毫米",
        en: "mm",
        factor: 0.001,
    },
    Unit {
        zh: "厘米",
        en: "cm",
        factor: 0.01,
    },
    Unit {
        zh: "米",
        en: "m",
        factor: 1.0,
    },
    Unit {
        zh: "千米",
        en: "km",
        factor: 1000.0,
    },
    Unit {
        zh: "英寸",
        en: "in",
        factor: 0.0254,
    },
];

const MASS_UNITS: &[Unit] = &[
    Unit {
        zh: "克",
        en: "g",
        factor: 0.001,
    },
    Unit {
        zh: "千克",
        en: "kg",
        factor: 1.0,
    },
    Unit {
        zh: "磅",
        en: "lb",
        factor: 0.453_592_37,
    },
    Unit {
        zh: "盎司",
        en: "oz",
        factor: 0.028_349_523,
    },
];

const TEMPERATURE_UNITS: &[Unit] = &[
    Unit {
        zh: "摄氏度",
        en: "°C",
        factor: 0.0,
    },
    Unit {
        zh: "华氏度",
        en: "°F",
        factor: 0.0,
    },
    Unit {
        zh: "开尔文",
        en: "K",
        factor: 0.0,
    },
];

impl ConvertKind {
    fn builtin_units(self) -> Option<&'static [Unit]> {
        match self {
            Self::Length => Some(LENGTH_UNITS),
            Self::Mass => Some(MASS_UNITS),
            Self::Temperature => Some(TEMPERATURE_UNITS),
            Self::Custom => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Length => t("长度", "Length"),
            Self::Mass => t("重量", "Mass"),
            Self::Temperature => t("温度", "Temperature"),
            Self::Custom => t("自定义", "Custom"),
        }
    }

    /// 面板底部那三条常用换算。用单位符号而不是中文单位名，
    /// 中英文界面都能读，也避免再为两套文案各写一份。
    fn reference(self) -> &'static [&'static str] {
        match self {
            Self::Length => &["1 m = 100 cm", "1 in = 2.54 cm", "1 km = 0.621 mi"],
            Self::Mass => &["1 kg = 2.205 lb", "1 lb = 453.6 g", "1 oz = 28.35 g"],
            Self::Temperature => &["0 °C = 32 °F", "100 °C = 212 °F", "0 °C = 273.15 K"],
            Self::Custom => &[],
        }
    }
}

/// 用户自己加的一个单位（`calc_units.json` 里的一条）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CustomUnit {
    pub name: String,
    /// 1 个该单位 = `factor` 个基准单位。
    pub factor: f64,
}

/// 自定义单位缓存：`配置目录/calc_units.json`。
fn custom_units_path() -> PathBuf {
    config::config_dir().join("calc_units.json")
}

// ── 历史记录落盘（第四十五批只在内存里，重启就没了） ──
//
// 放在 `配置目录/calc_history.json`：和自定义单位、汇率缓存同一个目录。
// 历史是低价值数据，读不出来就当空表；写失败只打一行日志，不弹通知。

fn history_path() -> PathBuf {
    config::config_dir().join("calc_history.json")
}

/// 解析历史文件：坏 JSON / 混进空行都当空表 / 丢掉，并只保留最近 [`MAX_HISTORY`] 条。
fn parse_history(text: &str) -> Vec<String> {
    let mut history = serde_json::from_str::<Vec<String>>(text).unwrap_or_default();
    history.retain(|line| !line.trim().is_empty());
    if history.len() > MAX_HISTORY {
        history.drain(0..history.len() - MAX_HISTORY);
    }
    history
}

fn load_history() -> Vec<String> {
    // 单测不读用户真实配置：否则开发机上的历史会把断言带偏。
    if cfg!(test) {
        return Vec::new();
    }
    std::fs::read_to_string(history_path())
        .map(|text| parse_history(&text))
        .unwrap_or_default()
}

fn save_history(history: &[String]) {
    if cfg!(test) {
        return;
    }
    let _ = config::ensure_dir(&config::config_dir());
    match serde_json::to_string_pretty(history) {
        Ok(body) => {
            if let Err(error) = std::fs::write(history_path(), body) {
                eprintln!("[calc] 写入 {} 失败：{error}", history_path().display());
            }
        }
        Err(error) => eprintln!("[calc] 序列化历史失败：{error}"),
    }
}

fn load_custom_units() -> Vec<CustomUnit> {
    // 单测不读用户真实的配置目录：否则开发机上的单位会把断言带偏。
    if cfg!(test) {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(custom_units_path()) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<CustomUnit>>(&text)
        .unwrap_or_default()
        .into_iter()
        .filter(|unit| !unit.name.trim().is_empty() && unit.factor.is_finite() && unit.factor > 0.0)
        .collect()
}

fn save_custom_units(units: &[CustomUnit]) -> Result<(), String> {
    // 单测里加 / 删单位不该写进用户配置。
    if cfg!(test) {
        return Ok(());
    }
    let _ = config::ensure_dir(&config::config_dir());
    let body = serde_json::to_string_pretty(units).map_err(|error| error.to_string())?;
    std::fs::write(custom_units_path(), body).map_err(|error| error.to_string())
}

#[derive(Clone)]
struct Convert {
    kind: ConvertKind,
    from: usize,
    to: usize,
    input: String,
}

impl Default for Convert {
    fn default() -> Self {
        Self {
            kind: ConvertKind::Length,
            from: 0,
            to: 1,
            input: "1".to_string(),
        }
    }
}

impl Convert {
    /// 循环切换单位；`delta` 只取 -1 / 1。
    fn cycle(&mut self, from: bool, delta: i32, len: usize) {
        if len == 0 {
            return;
        }
        let slot = if from { &mut self.from } else { &mut self.to };
        *slot = (*slot as i32 + delta).rem_euclid(len as i32) as usize;
    }

    fn set_kind(&mut self, kind: ConvertKind, len: usize) {
        self.kind = kind;
        self.from = 0;
        self.to = 1.min(len.saturating_sub(1));
    }

    fn result(&self, units: &[ConvUnit]) -> Option<f64> {
        let value: f64 = self.input.trim().parse().ok()?;
        let from = units.get(self.from)?;
        let to = units.get(self.to)?;
        if self.kind == ConvertKind::Temperature {
            return Some(convert_temperature(value, self.from, self.to));
        }
        if !from.factor.is_finite() || !to.factor.is_finite() || to.factor == 0.0 {
            return None;
        }
        let base = value * from.factor;
        Some(base / to.factor)
    }

    fn result_text(&self, units: &[ConvUnit]) -> String {
        match self.result(units) {
            Some(value) if value.is_finite() => format_number(value),
            _ => "—".to_string(),
        }
    }
}

/// 摄氏 / 华氏 / 开尔文的三角换算。
fn convert_temperature(value: f64, from: usize, to: usize) -> f64 {
    let celsius = match from {
        0 => value,
        1 => (value - 32.0) * 5.0 / 9.0,
        _ => value - 273.15,
    };
    match to {
        0 => celsius,
        1 => celsius * 9.0 / 5.0 + 32.0,
        _ => celsius + 273.15,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 进制换算
// ─────────────────────────────────────────────────────────────────────────────

/// 进制换算面板：输入一种进制，四行同时给出 HEX / DEC / OCT / BIN。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    Hex,
    Dec,
    Oct,
    Bin,
}

impl Base {
    const ALL: [Base; 4] = [Base::Hex, Base::Dec, Base::Oct, Base::Bin];

    fn label(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Dec => "DEC",
            Self::Oct => "OCT",
            Self::Bin => "BIN",
        }
    }

    fn radix(self) -> u32 {
        match self {
            Self::Hex => 16,
            Self::Dec => 10,
            Self::Oct => 8,
            Self::Bin => 2,
        }
    }
}

#[derive(Clone)]
struct BaseConv {
    input: String,
    base: Base,
}

impl Default for BaseConv {
    fn default() -> Self {
        Self {
            input: "255".to_string(),
            base: Base::Dec,
        }
    }
}

impl BaseConv {
    fn value(&self) -> Option<u128> {
        parse_in_base(&self.input, self.base)
    }

    /// 另外三种进制的结果（当前进制也列出来，方便对着看）。
    fn rows(&self) -> Vec<(&'static str, String)> {
        let Some(value) = self.value() else {
            return Base::ALL
                .iter()
                .map(|base| (base.label(), "—".to_string()))
                .collect();
        };
        Base::ALL
            .iter()
            .map(|base| (base.label(), format_in_base(value, *base)))
            .collect()
    }
}

/// 按进制解析整数；允许 `0x` / `0o` / `0b` 前缀和 `_` 分隔。
fn parse_in_base(text: &str, base: Base) -> Option<u128> {
    let cleaned: String = text.trim().chars().filter(|ch| *ch != '_').collect();
    let cleaned = match base {
        Base::Hex => cleaned
            .strip_prefix("0x")
            .or_else(|| cleaned.strip_prefix("0X"))
            .unwrap_or(&cleaned),
        Base::Oct => cleaned
            .strip_prefix("0o")
            .or_else(|| cleaned.strip_prefix("0O"))
            .unwrap_or(&cleaned),
        Base::Bin => cleaned
            .strip_prefix("0b")
            .or_else(|| cleaned.strip_prefix("0B"))
            .unwrap_or(&cleaned),
        Base::Dec => &cleaned,
    };
    if cleaned.is_empty() {
        return None;
    }
    u128::from_str_radix(cleaned, base.radix()).ok()
}

fn format_in_base(value: u128, base: Base) -> String {
    let text = match base {
        Base::Hex => format!("{value:X}"),
        Base::Dec => format!("{value}"),
        Base::Oct => format!("{value:o}"),
        Base::Bin => format!("{value:b}"),
    };
    text
}

// ─────────────────────────────────────────────────────────────────────────────
// 汇率
// ─────────────────────────────────────────────────────────────────────────────

struct CurrencyMeta {
    code: &'static str,
    zh: &'static str,
    en: &'static str,
    /// 1 CNY 能换多少；只是离线参考值，联网更新后会被缓存覆盖。
    fallback: f64,
}

const CURRENCIES: &[CurrencyMeta] = &[
    CurrencyMeta {
        code: "CNY",
        zh: "人民币",
        en: "Chinese Yuan",
        fallback: 1.0,
    },
    CurrencyMeta {
        code: "USD",
        zh: "美元",
        en: "US Dollar",
        fallback: 0.14,
    },
    CurrencyMeta {
        code: "EUR",
        zh: "欧元",
        en: "Euro",
        fallback: 0.13,
    },
    CurrencyMeta {
        code: "JPY",
        zh: "日元",
        en: "Japanese Yen",
        fallback: 21.0,
    },
    CurrencyMeta {
        code: "GBP",
        zh: "英镑",
        en: "British Pound",
        fallback: 0.11,
    },
    CurrencyMeta {
        code: "HKD",
        zh: "港元",
        en: "Hong Kong Dollar",
        fallback: 1.09,
    },
];

fn currency_name(index: usize) -> String {
    let meta = &CURRENCIES[index];
    format!("{}  {}", meta.code, t(meta.zh, meta.en))
}

#[derive(Clone)]
struct Currency {
    from: usize,
    to: usize,
    input: String,
    /// 与 [`CURRENCIES`] 对齐的「1 CNY = rates[i]」。
    rates: Vec<f64>,
    /// 上一次成功更新的时间（缓存的 `updated` 字段）。
    updated: Option<String>,
    status: Option<String>,
    fetching: bool,
}

impl Default for Currency {
    fn default() -> Self {
        Self {
            from: 0,
            to: 1,
            input: "100".to_string(),
            rates: CURRENCIES.iter().map(|meta| meta.fallback).collect(),
            updated: None,
            status: None,
            fetching: false,
        }
    }
}

impl Currency {
    fn cycle(&mut self, from: bool, delta: i32) {
        let len = CURRENCIES.len() as i32;
        let slot = if from { &mut self.from } else { &mut self.to };
        *slot = (*slot as i32 + delta).rem_euclid(len) as usize;
    }

    fn result(&self) -> Option<f64> {
        let value: f64 = self.input.trim().replace(',', "").parse().ok()?;
        let from = *self.rates.get(self.from)?;
        let to = *self.rates.get(self.to)?;
        if !from.is_finite() || from <= 0.0 || !to.is_finite() || to <= 0.0 {
            return None;
        }
        Some(value / from * to)
    }

    fn result_text(&self) -> String {
        match self.result() {
            Some(value) if value.is_finite() => format_number(value),
            _ => "—".to_string(),
        }
    }

    fn one_unit_line(&self) -> String {
        match (self.rates.get(self.from), self.rates.get(self.to)) {
            (Some(from), Some(to)) if *from > 0.0 => {
                format!(
                    "1 {} = {} {}",
                    CURRENCIES[self.from].code,
                    format_number(to / from),
                    CURRENCIES[self.to].code
                )
            }
            _ => String::new(),
        }
    }
}

/// 缓存文件：`配置目录/exchange_rates.json`。
fn rates_path() -> PathBuf {
    config::config_dir().join("exchange_rates.json")
}

/// 读缓存；坏文件 / 缺币种都退回内置参考值，不让换算变空白。
fn load_rates() -> (Vec<f64>, Option<String>) {
    let defaults = || {
        CURRENCIES
            .iter()
            .map(|meta| meta.fallback)
            .collect::<Vec<f64>>()
    };
    if cfg!(test) {
        return (defaults(), None);
    }
    let Ok(text) = std::fs::read_to_string(rates_path()) else {
        return (defaults(), None);
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return (defaults(), None);
    };
    let Some(map) = value.get("rates").and_then(|rates| rates.as_object()) else {
        return (defaults(), None);
    };

    let mut rates = Vec::with_capacity(CURRENCIES.len());
    let mut hit = 0;
    for meta in CURRENCIES {
        let rate = map
            .get(meta.code)
            .and_then(|rate| rate.as_f64())
            .filter(|rate| rate.is_finite() && *rate > 0.0);
        if let Some(rate) = rate {
            hit += 1;
            rates.push(rate);
        } else {
            rates.push(meta.fallback);
        }
    }
    let updated = value
        .get("updated")
        .and_then(|updated| updated.as_str())
        .map(str::to_owned);
    // 一个币种都没命中就当没有缓存，避免把半份坏数据当成「已更新」。
    if hit == 0 {
        (defaults(), None)
    } else {
        (rates, updated)
    }
}

/// 解析 `open.er-api.com` 的响应（`{"result":"success","rates":{...}}`）。
///
/// 单独抽成纯函数：Windows 上不联网也能用固定 JSON 测。
fn parse_rates_payload(payload: &str) -> Result<Vec<f64>, String> {
    let value: serde_json::Value = serde_json::from_str(payload).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t(
                "汇率数据不是合法 JSON：",
                "The exchange-rate payload isn't valid JSON: "
            )
        )
    })?;
    if value.get("result").and_then(|result| result.as_str()) == Some("error") {
        return Err(crate::i18n::t(
            "汇率服务返回错误",
            "The exchange-rate service returned an error",
        )
        .to_string());
    }
    let Some(map) = value.get("rates").and_then(|rates| rates.as_object()) else {
        return Err(crate::i18n::t(
            "汇率数据里没有 rates",
            "The exchange-rate payload has no rates",
        )
        .to_string());
    };

    let mut rates = Vec::with_capacity(CURRENCIES.len());
    let mut hit = 0;
    for meta in CURRENCIES {
        let rate = map
            .get(meta.code)
            .and_then(|rate| rate.as_f64())
            .filter(|rate| rate.is_finite() && *rate > 0.0);
        match rate {
            Some(rate) => {
                hit += 1;
                rates.push(rate);
            }
            None => rates.push(meta.fallback),
        }
    }
    if hit == 0 {
        return Err(crate::i18n::t(
            "汇率数据里没有任何已知币种",
            "The exchange-rate payload has none of the known currencies",
        )
        .to_string());
    }
    Ok(rates)
}

/// 把拉到的汇率写进缓存；失败只影响下次启动的离线值，不该打断本次显示。
fn save_rates(rates: &[f64], updated: &str) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let _ = config::ensure_dir(&config::config_dir());
    let map: serde_json::Map<String, serde_json::Value> = CURRENCIES
        .iter()
        .zip(rates.iter())
        .map(|(meta, rate)| (meta.code.to_string(), serde_json::json!(rate)))
        .collect();
    let body = serde_json::json!({ "updated": updated, "rates": map });
    std::fs::write(
        rates_path(),
        serde_json::to_string_pretty(&body).unwrap_or_default(),
    )
    .map_err(|error| error.to_string())
}

/// 内置的更新地址；和解析函数放一起，改地址只改这一行。
pub const RATES_URL: &str = "https://open.er-api.com/v6/latest/CNY";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
}

impl Op {
    fn symbol(self) -> &'static str {
        match self {
            Op::Add => "+",
            Op::Sub => "−",
            Op::Mul => "×",
            Op::Div => "÷",
        }
    }
}

/// 进制面板里的位运算。全部按 64 位无符号整数算，结果再格式化回当前进制。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitOp {
    And,
    Or,
    Xor,
    Not,
    Shl,
    Shr,
}

impl BitOp {
    fn label(self) -> &'static str {
        match self {
            Self::And => "AND",
            Self::Or => "OR",
            Self::Xor => "XOR",
            Self::Not => "NOT",
            Self::Shl => "SHL",
            Self::Shr => "SHR",
        }
    }

    fn needs_operand(self) -> bool {
        !matches!(self, Self::Not)
    }

    /// 64 位掩码内的运算。移位量过大时返回 `None`（不是静默变成 0）。
    fn apply(self, left: u128, right: u64) -> Option<u128> {
        self.apply_width(left, right, 64)
    }

    /// 指定位宽内的运算；超出字长的位在运算前就被截掉。
    fn apply_width(self, left: u128, right: u64, width: u8) -> Option<u128> {
        let bits = u32::from(width.clamp(1, 64));
        let mask = if bits == 64 {
            u64::MAX as u128
        } else {
            (1u128 << bits) - 1
        };
        let left = left & mask;
        let result = match self {
            Self::And => left & u128::from(right),
            Self::Or => left | u128::from(right),
            Self::Xor => left ^ u128::from(right),
            Self::Not => !left & mask,
            Self::Shl => {
                if right >= u64::from(bits) {
                    return None;
                }
                (left << right) & mask
            }
            Self::Shr => {
                if right >= u64::from(bits) {
                    return None;
                }
                left >> right
            }
        };
        Some(result & mask)
    }

    const ALL: [Self; 6] = [
        Self::And,
        Self::Or,
        Self::Xor,
        Self::Not,
        Self::Shl,
        Self::Shr,
    ];
}

/// 显示区里的错误原因。分开存是为了说清楚「为什么算不出来」：
/// 除以零和数字溢出对用户来说是完全不同的两件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    DivideByZero,
    Overflow,
    Invalid,
}

impl ErrorKind {
    fn message(self) -> &'static str {
        match self {
            Self::DivideByZero => crate::i18n::t("不能除以零", "Can't divide by zero"),
            Self::Overflow => crate::i18n::t("数字太大", "Number too large"),
            Self::Invalid => crate::i18n::t("无效输入", "Invalid input"),
        }
    }
}

pub struct Model {
    display: String,
    accumulator: Option<f64>,
    op: Option<Op>,
    /// 正在输入新数字（否则下一次数字键会替换显示）
    entering: bool,
    /// 刚按过 `=`：数字键开新算式
    evaluated: bool,
    error: bool,
    /// 出错的具体原因；`None` 表示只是 `error` 哨兵（旧状态）。
    error_kind: Option<ErrorKind>,
    /// 最近几条 `a + b = c`；最新的在末尾，最多 [`MAX_HISTORY`] 条。
    history: Vec<String>,
    /// 三角函数按角度（true）还是弧度（false）算；默认角度，和 macOS 一致。
    degrees: bool,
    /// 键区 / 历史列表 / 单位换算 / 进制 / 汇率切换
    show_history: bool,
    show_convert: bool,
    show_base: bool,
    show_currency: bool,
    convert: Convert,
    /// 自定义换算单位（`calc_units.json`）。
    custom_units: Vec<CustomUnit>,
    custom_name: String,
    custom_factor: String,
    base: BaseConv,
    currency: Currency,
    /// 日期计算面板
    show_date: bool,
    date_from: String,
    date_to: String,
    date_days: String,
    /// 位运算：当前选中的运算符和第二个操作数（都用当前进制输入）
    bit_op: BitOp,
    bit_operand: String,
    /// 上一次位运算的错误（比如移位量太大）
    bit_error: Option<String>,
    /// 程序员模式的字长：8 / 16 / 32 / 64 位
    word: u8,
    /// 结果是否按有符号补码解释（只影响显示，不改变存储的位）
    signed: bool,
}

/// 历史记录上限：再多也只是占内存，用户真正会回看的就最近几条。
const MAX_HISTORY: usize = 30;

#[derive(Debug, Clone)]
pub enum Msg {
    Press(char),
    ToggleAngle,
    ToggleHistory,
    ClearHistory,
    ToggleConvert,
    SetConvertKind(ConvertKind),
    CycleFrom(i32),
    CycleTo(i32),
    ConvertInput(String),
    ToggleBase,
    SetBase(Base),
    BaseInput(String),
    ToggleCurrency,
    CycleCurrencyFrom(i32),
    CycleCurrencyTo(i32),
    CurrencyInput(String),
    /// 把当前换算 / 汇率结果记进主历史。
    RememberConversion,
    RememberCurrency,
    /// 拉一次在线汇率（走 `jobs` 的后台线程 + curl）。
    RefreshRates,
    /// 回到键区（工具条上的「计算」）。
    ShowKeys,
    AddCustomUnit,
    CustomNameChanged(String),
    CustomFactorChanged(String),
    RemoveCustomUnit(usize),
    /// 日期计算面板
    ToggleDate,
    DateFrom(String),
    DateTo(String),
    DateDays(String),
    /// 位运算：选运算符 / 改操作数 / 应用
    SetBitOp(BitOp),
    BitOperand(String),
    ApplyBitOp,
    /// 8 → 16 → 32 → 64 位循环
    CycleWord,
    ToggleSigned,
}

impl Model {
    pub fn new() -> Self {
        let (currency_rates, currency_updated) = load_rates();
        Self {
            display: "0".to_string(),
            accumulator: None,
            op: None,
            entering: false,
            evaluated: false,
            error: false,
            error_kind: None,
            history: load_history(),
            degrees: true,
            show_history: false,
            show_convert: false,
            show_base: false,
            show_currency: false,
            convert: Convert::default(),
            custom_units: load_custom_units(),
            custom_name: String::new(),
            custom_factor: String::new(),
            base: BaseConv::default(),
            currency: Currency {
                rates: currency_rates,
                updated: currency_updated,
                ..Currency::default()
            },
            show_date: false,
            date_from: Local::now().date_naive().format("%Y-%m-%d").to_string(),
            date_to: Local::now().date_naive().format("%Y-%m-%d").to_string(),
            date_days: "0".to_string(),
            bit_op: BitOp::And,
            bit_operand: String::new(),
            bit_error: None,
            word: 64,
            signed: false,
        }
    }

    pub fn display(&self) -> &str {
        // `self.display` 里的「错误」是内部哨兵，比较逻辑都靠它；
        // 露给用户时按当前语言换词。具体原因（除零 / 溢出 / 无效输入）
        // 比一个笼统的「错误」有用：macOS 会直接说“不能除以零”。
        if let Some(kind) = self.error_kind {
            kind.message()
        } else if self.error {
            crate::i18n::t("错误", "Error")
        } else {
            &self.display
        }
    }

    /// 当前是否角度制（工具条要显示 DEG / RAD）。
    pub fn degrees(&self) -> bool {
        self.degrees
    }

    /// 历史记录（旧 → 新）。
    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn show_history(&self) -> bool {
        self.show_history
    }

    pub fn show_convert(&self) -> bool {
        self.show_convert
    }

    pub fn show_base(&self) -> bool {
        self.show_base
    }

    pub fn show_currency(&self) -> bool {
        self.show_currency
    }

    pub fn show_date(&self) -> bool {
        self.show_date
    }

    pub fn date_from(&self) -> &str {
        &self.date_from
    }

    pub fn date_to(&self) -> &str {
        &self.date_to
    }

    pub fn date_days(&self) -> &str {
        &self.date_days
    }

    /// 两个日期相差多少天；输入坏了就说明坏了，不假装 0。
    pub fn date_diff_text(&self) -> String {
        match (parse_date(&self.date_from), parse_date(&self.date_to)) {
            (Some(from), Some(to)) => {
                let days = (to - from).num_days();
                crate::i18n::t_fmt("相差 {} 天", "{} days apart", &[days.to_string()])
            }
            _ => t("日期格式应为 2026-12-08", "Use a date like 2026-12-08").to_string(),
        }
    }

    /// 起始日期 + 天数 = 结果日期；天数为负就往前推。
    pub fn date_offset_text(&self) -> String {
        let Some(from) = parse_date(&self.date_from) else {
            return t("日期格式应为 2026-12-08", "Use a date like 2026-12-08").to_string();
        };
        let Ok(days) = self.date_days.trim().parse::<i64>() else {
            return t("天数要填整数", "Enter a whole number of days").to_string();
        };
        let target = from + Duration::days(days);
        target.format("%Y-%m-%d %A").to_string()
    }

    pub fn bit_op(&self) -> BitOp {
        self.bit_op
    }

    pub fn bit_operand(&self) -> &str {
        &self.bit_operand
    }

    pub fn bit_error(&self) -> Option<&str> {
        self.bit_error.as_deref()
    }

    pub fn word(&self) -> u8 {
        self.word
    }

    pub fn signed(&self) -> bool {
        self.signed
    }

    pub fn cycle_word(&mut self) {
        self.word = match self.word {
            8 => 16,
            16 => 32,
            32 => 64,
            _ => 8,
        };
        self.bit_error = None;
    }

    pub fn toggle_signed(&mut self) {
        self.signed = !self.signed;
    }

    /// 当前输入按字长截断后，按有符号补码解释的十进制值。
    pub fn signed_value(&self) -> Option<i64> {
        let raw = parse_in_base(&self.base.input, self.base.base)?;
        let bits = u32::from(self.word.clamp(1, 64));
        let mask = if bits == 64 {
            u64::MAX as u128
        } else {
            (1u128 << bits) - 1
        };
        let value = (raw & mask) as u64;
        if bits == 64 {
            Some(value as i64)
        } else {
            let sign = 1u64 << (bits - 1);
            if value & sign != 0 {
                Some((value as i128 - (1i128 << bits)) as i64)
            } else {
                Some(value as i64)
            }
        }
    }

    /// 除了键区以外的面板是否打开（工具条据此把 DEG/RAD 换成「计算」）。
    pub fn showing_panel(&self) -> bool {
        self.show_history
            || self.show_convert
            || self.show_base
            || self.show_currency
            || self.show_date
    }

    pub fn convert_kind(&self) -> ConvertKind {
        self.convert.kind
    }

    /// 当前面板里真正可选的单位（内置表 / 自定义表）。
    fn conv_units(&self) -> Vec<ConvUnit> {
        if let Some(units) = self.convert.kind.builtin_units() {
            return units
                .iter()
                .map(|unit| ConvUnit {
                    name: unit.name().to_string(),
                    factor: unit.factor,
                })
                .collect();
        }
        self.custom_units
            .iter()
            .map(|unit| ConvUnit {
                name: unit.name.clone(),
                factor: unit.factor,
            })
            .collect()
    }

    pub fn convert_from(&self) -> String {
        self.conv_units()
            .get(self.convert.from)
            .map(|unit| unit.name.clone())
            .unwrap_or_default()
    }

    pub fn convert_to(&self) -> String {
        self.conv_units()
            .get(self.convert.to)
            .map(|unit| unit.name.clone())
            .unwrap_or_default()
    }

    pub fn convert_input(&self) -> &str {
        &self.convert.input
    }

    pub fn convert_result(&self) -> String {
        let units = self.conv_units();
        self.convert.result_text(&units)
    }

    pub fn custom_units(&self) -> &[CustomUnit] {
        &self.custom_units
    }

    pub fn custom_name(&self) -> &str {
        &self.custom_name
    }

    pub fn custom_factor(&self) -> &str {
        &self.custom_factor
    }

    pub fn toggle_convert(&mut self) {
        self.show_convert = !self.show_convert;
        self.show_history = false;
        self.show_base = false;
        self.show_currency = false;
        self.show_date = false;
    }

    pub fn toggle_base(&mut self) {
        self.show_base = !self.show_base;
        self.show_history = false;
        self.show_convert = false;
        self.show_currency = false;
        self.show_date = false;
    }

    pub fn toggle_currency(&mut self) {
        self.show_currency = !self.show_currency;
        self.show_history = false;
        self.show_convert = false;
        self.show_base = false;
        self.show_date = false;
    }

    pub fn toggle_date(&mut self) {
        self.show_date = !self.show_date;
        self.show_history = false;
        self.show_convert = false;
        self.show_base = false;
        self.show_currency = false;
    }

    pub fn set_date_from(&mut self, text: String) {
        self.date_from = text;
    }

    pub fn set_date_to(&mut self, text: String) {
        self.date_to = text;
    }

    pub fn set_date_days(&mut self, text: String) {
        self.date_days = text;
    }

    pub fn set_bit_op(&mut self, op: BitOp) {
        self.bit_op = op;
        self.bit_error = None;
    }

    pub fn set_bit_operand(&mut self, text: String) {
        self.bit_operand = text;
        self.bit_error = None;
    }

    /// 对当前输入做一次位运算，结果写回同一个输入框（当前进制）。
    pub fn apply_bit_op(&mut self) {
        let Some(left) = parse_in_base(&self.base.input, self.base.base).or_else(|| {
            // 输入框可以是空的：空格子按 0 算，和 macOS 程序员模式一致。
            self.base.input.trim().is_empty().then_some(0)
        }) else {
            self.bit_error =
                Some(t("输入不是有效的整数", "That isn't a valid integer").to_string());
            return;
        };
        let right = if self.bit_op.needs_operand() {
            let text = self.bit_operand.trim();
            if text.is_empty() {
                self.bit_error =
                    Some(t("先填第二个操作数", "Enter the second operand").to_string());
                return;
            }
            match parse_in_base(text, self.base.base) {
                Some(value) if value <= u128::from(u64::MAX) => value as u64,
                _ => {
                    self.bit_error =
                        Some(t("第二个操作数无效", "The second operand is invalid").to_string());
                    return;
                }
            }
        } else {
            0
        };

        match self.bit_op.apply_width(left, right, self.word) {
            Some(result) => {
                self.base.input = format_in_base(result, self.base.base);
                self.bit_error = None;
            }
            None => {
                self.bit_error = Some(crate::i18n::t_fmt(
                    "移位量必须在 0–{} 之间",
                    "Shift must be between 0 and {}",
                    &[(self.word - 1).to_string()],
                ));
            }
        }
    }

    /// 回到键区：所有面板都收起来。
    pub fn show_keys(&mut self) {
        self.show_history = false;
        self.show_convert = false;
        self.show_base = false;
        self.show_currency = false;
        self.show_date = false;
    }

    pub fn set_convert_kind(&mut self, kind: ConvertKind) {
        let len = if kind == ConvertKind::Custom {
            self.custom_units.len()
        } else {
            kind.builtin_units().map(|units| units.len()).unwrap_or(0)
        };
        self.convert.set_kind(kind, len);
    }

    pub fn cycle_convert_unit(&mut self, from: bool, delta: i32) {
        let len = self.conv_units().len();
        self.convert.cycle(from, delta, len);
    }

    pub fn set_convert_input(&mut self, input: String) {
        self.convert.input = input;
    }

    pub fn base(&self) -> Base {
        self.base.base
    }

    pub fn base_input(&self) -> &str {
        &self.base.input
    }

    pub fn base_rows(&self) -> Vec<(&'static str, String)> {
        self.base.rows()
    }

    pub fn set_base(&mut self, base: Base) {
        self.base.base = base;
    }

    pub fn set_base_input(&mut self, input: String) {
        self.base.input = input;
    }

    pub fn currency_from(&self) -> String {
        currency_name(self.currency.from)
    }

    pub fn currency_to(&self) -> String {
        currency_name(self.currency.to)
    }

    pub fn currency_input(&self) -> &str {
        &self.currency.input
    }

    pub fn currency_result(&self) -> String {
        self.currency.result_text()
    }

    pub fn currency_rate_line(&self) -> String {
        self.currency.one_unit_line()
    }

    pub fn currency_updated(&self) -> Option<&str> {
        self.currency.updated.as_deref()
    }

    pub fn currency_status(&self) -> Option<&str> {
        self.currency.status.as_deref()
    }

    pub fn currency_fetching(&self) -> bool {
        self.currency.fetching
    }

    pub fn cycle_currency(&mut self, from: bool, delta: i32) {
        self.currency.cycle(from, delta);
    }

    pub fn set_currency_input(&mut self, input: String) {
        self.currency.input = input;
    }

    /// 开始更新：先立个「正在更新」，结果由 `apply_rates_result` 回填。
    pub fn begin_rate_refresh(&mut self) {
        self.currency.fetching = true;
        self.currency.status = Some(t("正在更新汇率…", "Updating rates…").to_string());
    }

    /// 后台线程没起来 / 没有 curl：直接在面板里说明白。
    pub fn rate_refresh_unavailable(&mut self) {
        self.currency.fetching = false;
        self.currency.status = Some(
            t(
                "这个平台没有 curl，汇率保持离线参考值",
                "No curl on this platform; keeping offline rates",
            )
            .to_string(),
        );
    }

    /// 后台结果回主线程：成功就换表并写缓存，失败保留旧值 + 一句原因。
    pub fn apply_rates_result(&mut self, result: Result<String, String>) {
        self.currency.fetching = false;
        match result {
            Ok(payload) => match parse_rates_payload(&payload) {
                Ok(rates) => {
                    let updated = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
                    if let Err(error) = save_rates(&rates, &updated) {
                        eprintln!("[calc] 汇率缓存写入失败：{error}");
                    }
                    self.currency.rates = rates;
                    self.currency.updated = Some(updated.clone());
                    self.currency.status =
                        Some(crate::i18n::t_fmt("已更新 {}", "Updated {}", &[updated]));
                }
                Err(error) => {
                    self.currency.status = Some(error);
                }
            },
            Err(error) => {
                self.currency.status = Some(error);
            }
        }
    }

    /// 把当前单位换算写进主历史：`1 m = 100 cm`。
    pub fn remember_conversion(&mut self) {
        let from = self.convert_from();
        let to = self.convert_to();
        if from.is_empty() || to.is_empty() {
            return;
        }
        let line = format!(
            "{} {} = {} {}",
            self.convert.input.trim(),
            from,
            self.convert_result(),
            to
        );
        self.push_history(line);
    }

    /// 把当前汇率换算写进主历史：`100 CNY = 14 USD`。
    pub fn remember_currency(&mut self) {
        let line = format!(
            "{} {} = {} {}",
            self.currency.input.trim(),
            CURRENCIES[self.currency.from].code,
            self.currency.result_text(),
            CURRENCIES[self.currency.to].code
        );
        self.push_history(line);
    }

    /// 加一个自定义单位（名字不能空、倍率必须 > 0）。
    pub fn add_custom_unit(&mut self) {
        let name = self.custom_name.trim().to_string();
        let Ok(factor) = self.custom_factor.trim().parse::<f64>() else {
            self.currency.status = None;
            return;
        };
        if name.is_empty() || !factor.is_finite() || factor <= 0.0 {
            return;
        }
        if self
            .custom_units
            .iter()
            .any(|unit| unit.name.eq_ignore_ascii_case(&name))
        {
            return;
        }
        self.custom_units.push(CustomUnit { name, factor });
        self.custom_name.clear();
        self.custom_factor.clear();
        let _ = save_custom_units(&self.custom_units);
        self.convert
            .set_kind(ConvertKind::Custom, self.custom_units.len());
    }

    pub fn remove_custom_unit(&mut self, index: usize) {
        if index >= self.custom_units.len() {
            return;
        }
        self.custom_units.remove(index);
        let _ = save_custom_units(&self.custom_units);
        let len = self.custom_units.len();
        self.convert.set_kind(ConvertKind::Custom, len);
        if len == 0 {
            self.convert.input = String::new();
        }
    }

    pub fn set_custom_name(&mut self, name: String) {
        self.custom_name = name;
    }

    pub fn set_custom_factor(&mut self, factor: String) {
        self.custom_factor = factor;
    }

    pub fn toggle_angle(&mut self) {
        self.degrees = !self.degrees;
    }

    pub fn toggle_history(&mut self) {
        self.show_history = !self.show_history;
        if self.show_history {
            self.show_convert = false;
            self.show_base = false;
            self.show_currency = false;
        }
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        save_history(&self.history);
    }

    fn push_history(&mut self, entry: String) {
        if self.history.last() == Some(&entry) {
            return;
        }
        self.history.push(entry);
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
        save_history(&self.history);
    }

    /// 语言切换后把显示区里的错误文案换成新语言。
    pub fn relocalize(&mut self) {
        if let Some(kind) = self.error_kind {
            self.display = kind.message().to_string();
        } else if self.error {
            self.display = crate::i18n::t("错误", "Error").to_string();
        }
    }

    fn value(&self) -> f64 {
        self.display.parse().unwrap_or(0.0)
    }

    /// 进入错误状态：显示原因、清掉待算的算子，下一次输入从零开始。
    fn fail(&mut self, kind: ErrorKind) {
        self.display = kind.message().to_string();
        self.error = true;
        self.error_kind = Some(kind);
        self.accumulator = None;
        self.op = None;
        self.entering = false;
    }

    fn show(&mut self, value: f64) {
        if value.is_nan() {
            // NaN 只会来自「负数开方」「0/0」这类定义域错误
            self.fail(ErrorKind::Invalid);
            return;
        }
        if value.is_infinite() {
            // 加法/乘法越界：IEEE 给的是 ±inf，不能当成一个可继续运算的数
            self.fail(ErrorKind::Overflow);
            return;
        }

        self.display = format_number(value);
    }

    fn apply(&mut self, left: f64, right: f64, op: Op) -> Result<f64, ErrorKind> {
        let value = match op {
            Op::Add => left + right,
            Op::Sub => left - right,
            Op::Mul => left * right,
            Op::Div => {
                if right == 0.0 {
                    return Err(ErrorKind::DivideByZero);
                }
                left / right
            }
        };
        if value.is_infinite() {
            Err(ErrorKind::Overflow)
        } else if value.is_nan() {
            Err(ErrorKind::Invalid)
        } else {
            Ok(value)
        }
    }

    /// 一个字符进来：数字、运算符、等号、退格、清空。
    pub fn key(&mut self, ch: char) {
        if self.error {
            // 出错后直接敲数字 = 从零开始新算式（macOS 的行为）。
            // 以前只有 C 能离开错误态，用户会以为计算器卡死了。
            if matches!(ch, 'c' | 'C') {
                self.clear();
                return;
            }
            if ch.is_ascii_digit() || ch == '.' {
                self.clear();
            } else {
                return;
            }
        }

        match ch {
            '0'..='9' => self.digit(ch),
            '.' => self.dot(),
            '+' => self.operator(Op::Add),
            '-' => self.operator(Op::Sub),
            '*' | 'x' | 'X' => self.operator(Op::Mul),
            '/' => self.operator(Op::Div),
            '=' | '\r' | '\n' => self.equals(),
            'c' | 'C' => self.clear(),
            '%' => self.percent(),
            'n' | 'N' => self.negate(),
            'r' | 'R' => self.unary(f64::sqrt),
            's' | 'S' => self.trig(f64::sin),
            'o' | 'O' => self.trig(f64::cos),
            't' | 'T' => self.trig(f64::tan),
            'g' | 'G' => self.unary(f64::log10),
            'q' | 'Q' => self.unary(|value| value * value),
            'i' | 'I' => self.reciprocal(),
            'd' | 'D' => self.toggle_angle(),
            'h' | 'H' => self.toggle_history(),
            'u' | 'U' => self.toggle_convert(),
            // `b`：进制换算；`m`：汇率（money）。
            'b' | 'B' => self.toggle_base(),
            'm' | 'M' => self.toggle_currency(),
            'p' | 'P' => {
                self.display = format_number(std::f64::consts::PI);
                self.entering = false;
                self.evaluated = true;
            }
            '\u{8}' => self.backspace(),
            _ => {}
        }
    }

    /// 直接算一条完整算式（Spotlight 用）。不经过按键状态机，所以支持括号和
    /// 真正的运算优先级；算不出来（除零、语法错、非有限值）就返回 `None`。
    pub fn evaluate(expression: &str) -> Option<f64> {
        // 空格只是排版：`1 + 2` 可以算，`1 2` 不行——中间缺运算符时不能把
        // 两段数字拼成一个数，否则 Spotlight 会把随手输入的日期算成乘法。
        let raw: Vec<char> = expression.chars().collect();
        for (index, ch) in raw.iter().enumerate() {
            if ch.is_ascii_digit() {
                let mut before = index;
                while before > 0 && raw[before - 1].is_whitespace() {
                    before -= 1;
                }
                if before < index && before > 0 && raw[before - 1].is_ascii_digit() {
                    return None;
                }
            }
        }

        let mut parser = Parser {
            chars: expression
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .map(|ch| match ch {
                    '×' | 'x' | 'X' => '*',
                    '÷' => '/',
                    other => other,
                })
                .collect(),
            at: 0,
        };
        let value = parser.expression()?;
        (parser.at == parser.chars.len() && value.is_finite()).then_some(value)
    }

    /// 把一条算式的结果放进计算器显示（Spotlight 回车后落到计算器窗口）。
    pub fn set_result(&mut self, value: f64) {
        *self = Self::new();
        self.show(value);
    }

    fn digit(&mut self, ch: char) {
        if self.evaluated {
            self.display.clear();
            self.accumulator = None;
            self.op = None;
            self.evaluated = false;
            self.entering = true;
        } else if !self.entering {
            // 刚按过运算符：显示的还是上一个数，新数字要另起一个
            self.display.clear();
            self.entering = true;
        }

        if self.display == "0" && !self.entering {
            self.display.clear();
        }

        if self.display.len() >= 12 {
            return;
        }

        self.display.push(ch);
        self.entering = true;
    }

    fn dot(&mut self) {
        if self.evaluated {
            self.display.clear();
            self.evaluated = false;
        }

        if !self.entering {
            self.display = "0".to_string();
            self.entering = true;
        }

        if !self.display.contains('.') {
            self.display.push('.');
        }
    }

    fn operator(&mut self, op: Op) {
        if self.error {
            return;
        }

        let current = self.value();

        let acc = match (self.accumulator, self.op) {
            (Some(left), Some(previous)) if self.entering => {
                match self.apply(left, current, previous) {
                    Ok(result) => {
                        self.show(result);
                        result
                    }
                    Err(kind) => {
                        self.fail(kind);
                        return;
                    }
                }
            }
            (Some(left), Some(_)) => left,
            _ => current,
        };

        if self.error {
            return;
        }

        self.accumulator = Some(acc);
        self.op = Some(op);
        self.entering = false;
        self.evaluated = false;
    }

    fn equals(&mut self) {
        if self.error {
            return;
        }

        let (Some(left), Some(op)) = (self.accumulator, self.op) else {
            self.entering = false;
            self.evaluated = true;
            return;
        };

        let right = self.value();
        match self.apply(left, right, op) {
            Ok(result) => {
                self.show(result);
                if !self.error {
                    self.push_history(format!(
                        "{} {} {} = {}",
                        format_number(left),
                        op.symbol(),
                        format_number(right),
                        self.display
                    ));
                }
            }
            Err(kind) => self.fail(kind),
        }
        self.accumulator = None;
        self.op = None;
        self.entering = false;
        self.evaluated = true;
    }

    fn clear(&mut self) {
        self.display = "0".to_string();
        self.accumulator = None;
        self.op = None;
        self.entering = false;
        self.evaluated = false;
        self.error = false;
        self.error_kind = None;
    }

    fn percent(&mut self) {
        let value = self.value() / 100.0;
        self.show(value);
        self.entering = false;
    }

    /// 科学计算的一元函数：直接吃当前显示值，结果留在显示区等下一步。
    fn unary(&mut self, function: impl Fn(f64) -> f64) {
        let value = function(self.value());
        self.show(value);
        self.entering = false;
        self.evaluated = true;
    }

    /// 1/x 是除法，单独走：0 的倒数是「不能除以零」，不是「数字太大」。
    fn reciprocal(&mut self) {
        let value = self.value();
        if value == 0.0 {
            self.fail(ErrorKind::DivideByZero);
            return;
        }
        self.unary(|value| 1.0 / value);
    }

    /// 三角函数：按当前 DEG / RAD 先把显示值换成弧度，再算。
    fn trig(&mut self, function: impl Fn(f64) -> f64) {
        let value = self.value();
        let radians = if self.degrees {
            value.to_radians()
        } else {
            value
        };
        self.unary(|_| function(radians));
    }

    fn negate(&mut self) {
        if self.error || self.display == "0" {
            return;
        }
        if let Some(stripped) = self.display.strip_prefix('-') {
            self.display = stripped.to_string();
        } else {
            self.display.insert(0, '-');
        }
    }

    fn backspace(&mut self) {
        if !self.entering || self.error {
            return;
        }
        self.display.pop();
        if self.display.is_empty() || self.display == "-" {
            self.display = "0".to_string();
            self.entering = false;
        }
    }
}

/// 递归下降：expression → term ((+|-) term)*；term → factor ((*|/) factor)*；
/// factor → 一元正负 / 数字 / 括号。只给 Spotlight 的 `evaluate` 用。
struct Parser {
    chars: Vec<char>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn eat(&mut self, ch: char) -> bool {
        if self.peek() == Some(ch) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn expression(&mut self) -> Option<f64> {
        let mut value = self.term()?;
        loop {
            if self.eat('+') {
                value += self.term()?;
            } else if self.eat('-') {
                value -= self.term()?;
            } else {
                return Some(value);
            }
        }
    }

    fn term(&mut self) -> Option<f64> {
        let mut value = self.factor()?;
        loop {
            if self.eat('*') {
                value *= self.factor()?;
            } else if self.eat('/') {
                let divisor = self.factor()?;
                if divisor == 0.0 {
                    return None;
                }
                value /= divisor;
            } else {
                return Some(value);
            }
        }
    }

    fn factor(&mut self) -> Option<f64> {
        if self.eat('+') {
            return self.factor();
        }
        if self.eat('-') {
            return Some(-self.factor()?);
        }
        if self.eat('(') {
            let value = self.expression()?;
            return self.eat(')').then_some(value);
        }

        let start = self.at;
        while matches!(self.peek(), Some('0'..='9' | '.')) {
            self.at += 1;
        }
        if self.at == start {
            return None;
        }
        self.chars[start..self.at]
            .iter()
            .collect::<String>()
            .parse()
            .ok()
    }
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    let normalized = text.trim().replace(['/', '.'], "-");
    NaiveDate::parse_from_str(&normalized, "%Y-%m-%d").ok()
}

fn format_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return "inf".to_string();
    }

    let magnitude = value.abs();
    if magnitude >= 1e15 || magnitude < 1e-9 {
        let mut text = format!("{value:.6e}");
        if let Some((mantissa, exponent)) = text.split_once('e') {
            let mut mantissa = mantissa
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_string();
            if mantissa.is_empty() || mantissa == "-" {
                mantissa.push('0');
            }
            // `1.000000e60` → `1e60`，`-2.500000e-12` → `-2.5e-12`
            let exponent = exponent.trim_start_matches('+');
            text = format!("{mantissa}e{exponent}");
        }
        return text;
    }

    let rounded = (value * 1e10).round() / 1e10;
    let mut text = format!("{rounded:.10}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" {
        text = "0".to_string();
    }
    text
}

// ─────────────────────────────────────────────────────────────────────────────
// 视图
// ─────────────────────────────────────────────────────────────────────────────

/// 显示区字号：长算式自动缩小，而不是被容器静默裁掉。
///
/// macOS 的计算器会长到一定宽度后整体缩小字号；以前这里固定 Title1，
/// 1/3 之后的数字直接看不见（用户只能猜自己输了什么）。
fn display_size(text: &str) -> f32 {
    let (base, _, _) = TextStyle::Title1.spec();
    let chars = text.chars().count() as f32;
    // 数字和符号的平均字宽大约 0.6em；显示区扣掉左右各 16 的内边距。
    let natural = chars * base * 0.6;
    let available = 300.0;
    if natural <= available {
        base
    } else {
        (base * available / natural).clamp(15.0, base)
    }
}

pub fn view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let shown = model.display();
    let display = container(
        text(shown)
            .size(display_size(shown))
            .line_height(1.1)
            .font(TextStyle::Title1.font())
            // 不换行：换行会把一条算式折成两行、把下面几行键区顶出窗口。
            // 超出部分靠容器右对齐裁掉左边，看到的永远是最后一个数字。
            .wrapping(iced::widget::text::Wrapping::None)
            .color(aqua.palette.label),
    )
    .width(Length::Fill)
    .height(Length::Fixed(DISPLAY_H))
    .padding(Padding {
        top: 0.0,
        right: 16.0,
        bottom: 0.0,
        left: 16.0,
    })
    .align_x(Alignment::End)
    .align_y(Alignment::Center)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        border: iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    });

    let rows: [[(&str, char, Kind); 4]; ROWS] = [
        [
            ("√", 'r', Kind::Function),
            ("sin", 's', Kind::Function),
            ("cos", 'o', Kind::Function),
            ("tan", 't', Kind::Function),
        ],
        [
            ("log", 'g', Kind::Function),
            ("π", 'p', Kind::Function),
            ("x²", 'q', Kind::Function),
            ("1/x", 'i', Kind::Function),
        ],
        [
            ("AC", 'c', Kind::Function),
            ("±", 'n', Kind::Function),
            ("%", '%', Kind::Function),
            ("÷", '/', Kind::Operator),
        ],
        [
            ("7", '7', Kind::Digit),
            ("8", '8', Kind::Digit),
            ("9", '9', Kind::Digit),
            ("×", '*', Kind::Operator),
        ],
        [
            ("4", '4', Kind::Digit),
            ("5", '5', Kind::Digit),
            ("6", '6', Kind::Digit),
            ("−", '-', Kind::Operator),
        ],
        [
            ("1", '1', Kind::Digit),
            ("2", '2', Kind::Digit),
            ("3", '3', Kind::Digit),
            ("+", '+', Kind::Operator),
        ],
        [
            ("0", '0', Kind::Digit),
            (".", '.', Kind::Digit),
            ("=", '=', Kind::Operator),
            ("", ' ', Kind::Ghost),
        ],
    ];

    let mut grid: Vec<Element<'a, Message>> = Vec::with_capacity(7);
    for row_def in rows {
        let mut cells: Vec<Element<'a, Message>> = Vec::with_capacity(4);
        for (text, key, kind) in row_def {
            if kind == Kind::Ghost {
                continue;
            }

            let width = if key == '0' {
                Length::Fill
            } else {
                Length::Fill
            };

            cells.push(button(app, id, text, key, kind, width));
        }

        grid.push(
            row(cells)
                .spacing(ROW_GAP)
                .height(Length::Fixed(ROW_H))
                .width(Length::Fill)
                .el(),
        );
    }

    let angle = if model.showing_panel() {
        toolbar_button(app, id, t("计算", "Calculator"), Msg::ShowKeys, true)
    } else {
        toolbar_button(
            app,
            id,
            if model.degrees() { "DEG" } else { "RAD" },
            Msg::ToggleAngle,
            true,
        )
    };
    let toggle = toolbar_button(
        app,
        id,
        if model.show_history() {
            t("键盘", "Keypad")
        } else {
            t("历史", "History")
        },
        Msg::ToggleHistory,
        model.show_history(),
    );
    let convert = Some(toolbar_button(
        app,
        id,
        t("换算", "Units"),
        Msg::ToggleConvert,
        model.show_convert(),
    ));
    let base = Some(toolbar_button(
        app,
        id,
        t("进制", "Base"),
        Msg::ToggleBase,
        model.show_base(),
    ));
    let currency = Some(toolbar_button(
        app,
        id,
        t("汇率", "Rates"),
        Msg::ToggleCurrency,
        model.show_currency(),
    ));
    let date = Some(toolbar_button(
        app,
        id,
        t("日期", "Date"),
        Msg::ToggleDate,
        model.show_date(),
    ));
    let clear = if model.show_history() {
        Some(toolbar_button(
            app,
            id,
            t("清空", "Clear"),
            Msg::ClearHistory,
            false,
        ))
    } else {
        None
    };

    let mut toolbar = row![angle, aqua_ui::gap(Length::Fill, Length::Shrink), toggle]
        .align_y(Alignment::Center)
        .height(Length::Fixed(TOOLBAR_H))
        .width(Length::Fill);
    if let Some(convert) = convert {
        toolbar = toolbar.push(convert);
    }
    if let Some(base) = base {
        toolbar = toolbar.push(base);
    }
    if let Some(currency) = currency {
        toolbar = toolbar.push(currency);
    }
    if let Some(date) = date {
        toolbar = toolbar.push(date);
    }
    if let Some(clear) = clear {
        toolbar = toolbar.push(clear);
    }

    let body: Element<'a, Message> = if model.show_convert() {
        convert_view(app, model, id)
    } else if model.show_base() {
        base_view(app, model, id)
    } else if model.show_currency() {
        currency_view(app, model, id)
    } else if model.show_date() {
        date_view(app, model, id)
    } else if model.show_history() {
        history_view(app, model)
    } else {
        column(grid).spacing(ROW_GAP).el()
    };

    column![
        display,
        aqua_ui::gap(0.0, DISPLAY_GAP),
        toolbar,
        aqua_ui::gap(0.0, DISPLAY_GAP),
        body
    ]
    .padding(CONTENT_PAD)
    .width(Length::Fill)
    .height(Length::Fill)
    .spacing(0.0)
    .el()
}

/// 工具栏上的小胶囊按钮：DEG/RAD、历史/键盘、清空。
fn toolbar_button<'a>(
    app: &App,
    id: u64,
    text: &'a str,
    msg: Msg,
    active: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(
        container(label(
            text,
            TextStyle::Footnote,
            if active {
                aqua.palette.label
            } else {
                aqua.palette.label_secondary
            },
        ))
        .padding(Padding {
            top: 4.0,
            right: 10.0,
            bottom: 4.0,
            left: 10.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if active {
                aqua.palette.fill_secondary
            } else {
                Color::TRANSPARENT
            })),
            border: iced::Border {
                color: if active {
                    aqua.palette.separator
                } else {
                    Color::TRANSPARENT
                },
                width: 1.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Calc(id, msg))
    .el()
}

/// 单位换算面板：类别 + 两个可循环的单位 + 数值输入 + 结果。
///
/// 高度固定成键区的高度，切模式时窗口不跳；输入用 `text_input`，键盘 /
/// 触屏都能用，不再依赖小键盘。
fn convert_view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut kinds: Vec<Element<'a, Message>> = Vec::with_capacity(4);
    for kind in [
        ConvertKind::Length,
        ConvertKind::Mass,
        ConvertKind::Temperature,
        ConvertKind::Custom,
    ] {
        kinds.push(toolbar_button(
            app,
            id,
            kind.label(),
            Msg::SetConvertKind(kind),
            model.convert_kind() == kind,
        ));
    }

    let input = container(
        text_input(t("输入数值", "Enter a value"), model.convert_input())
            .id(format!("calc-convert-{id}"))
            .on_input(move |text| Message::Calc(id, Msg::ConvertInput(text)))
            .size(17.0)
            .padding(Padding {
                top: 8.0,
                right: 12.0,
                bottom: 8.0,
                left: 12.0,
            })
            .style(move |_theme, _status| text_input::Style {
                background: aqua_ui::glass::solid(aqua.palette.fill_tertiary),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 10.0.into(),
                },
                placeholder: aqua.palette.label_tertiary,
                value: aqua.palette.label,
                selection: aqua.palette.accent,
            }),
    )
    .height(Length::Fixed(46.0));

    let to_name = model.convert_to();
    let result_text = if to_name.is_empty() {
        format!("= {}", model.convert_result())
    } else {
        format!("= {} {}", model.convert_result(), to_name)
    };
    let result = container(label(result_text, TextStyle::Title2, aqua.palette.accent))
        .width(Length::Fill)
        .height(Length::Fixed(46.0))
        .align_x(Alignment::End)
        .align_y(Alignment::Center);

    let reference: Element<'a, Message> = if model.convert_kind() == ConvertKind::Custom {
        custom_units_panel(app, model, id)
    } else {
        container(
            column![
                label(
                    t("常用换算", "Common conversions"),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ),
                aqua_ui::gap(0.0, 4.0),
                column(
                    model
                        .convert_kind()
                        .reference()
                        .iter()
                        .map(|line| {
                            label(*line, TextStyle::Footnote, aqua.palette.label_secondary).into()
                        })
                        .collect::<Vec<Element<'_, Message>>>(),
                )
                .spacing(3.0),
            ]
            .spacing(0.0),
        )
        .width(Length::Fill)
        .padding(Padding {
            top: 10.0,
            right: 12.0,
            bottom: 10.0,
            left: 12.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .el()
    };

    let from_name = model.convert_from();
    column![
        row(kinds).spacing(4.0).width(Length::Fill),
        aqua_ui::gap(0.0, 10.0),
        unit_row(
            app,
            id,
            t("从", "From"),
            from_name,
            Msg::CycleFrom(-1),
            Msg::CycleFrom(1),
        ),
        aqua_ui::gap(0.0, 8.0),
        unit_row(
            app,
            id,
            t("到", "To"),
            to_name,
            Msg::CycleTo(-1),
            Msg::CycleTo(1),
        ),
        aqua_ui::gap(0.0, 12.0),
        input,
        aqua_ui::gap(0.0, 6.0),
        row![
            result,
            toolbar_button(
                app,
                id,
                t("记入历史", "Save"),
                Msg::RememberConversion,
                false
            ),
        ]
        .spacing(8.0)
        .align_y(Alignment::Center)
        .width(Length::Fill),
        aqua_ui::gap(0.0, 12.0),
        reference,
    ]
    .spacing(0.0)
    .el()
}

/// 自定义单位面板：已有单位（可删）+ 新单位表单。
///
/// 倍率语义和内置表一致：`1 单位 = factor 基准`。用户拿同一个类别里的
/// 基准单位换算，例如「1 杯 = 0.25 米」这种自洽的换算关系。
fn custom_units_panel<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(model.custom_units().len() + 3);

    rows.push(label(
        t("我的单位（1 单位 = ? 基准）", "My units (1 unit = ? base)"),
        TextStyle::Footnote,
        aqua.palette.label_secondary,
    ));

    if model.custom_units().is_empty() {
        rows.push(label(
            t(
                "还没有自定义单位，先加一个吧。",
                "No custom units yet — add one below.",
            ),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
    }

    for (index, unit) in model.custom_units().iter().enumerate() {
        let text = format!("{} × {}", unit.name, format_number(unit.factor));
        rows.push(
            row![
                container(label(text, TextStyle::Footnote, aqua.palette.label)).width(Length::Fill),
                mouse_area(label("×", TextStyle::Footnote, aqua.palette.red))
                    .on_press(Message::Calc(id, Msg::RemoveCustomUnit(index)))
                    .el(),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .el(),
        );
    }

    let name_input = text_input(
        t("单位名，如「杯」", "Name, e.g. “cup”"),
        model.custom_name(),
    )
    .id(format!("calc-unit-name-{id}"))
    .on_input(move |text| Message::Calc(id, Msg::CustomNameChanged(text)))
    .size(12.0)
    .padding(Padding {
        top: 6.0,
        right: 8.0,
        bottom: 6.0,
        left: 8.0,
    })
    .style(move |_theme, _status| text_input::Style {
        background: aqua_ui::glass::solid(aqua.palette.card_bg),
        border: iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_tertiary,
        value: aqua.palette.label,
        selection: aqua.palette.accent,
    });

    let factor_input = text_input(
        t("倍率，如 0.25", "Factor, e.g. 0.25"),
        model.custom_factor(),
    )
    .id(format!("calc-unit-factor-{id}"))
    .on_input(move |text| Message::Calc(id, Msg::CustomFactorChanged(text)))
    .size(12.0)
    .padding(Padding {
        top: 6.0,
        right: 8.0,
        bottom: 6.0,
        left: 8.0,
    })
    .style(move |_theme, _status| text_input::Style {
        background: aqua_ui::glass::solid(aqua.palette.card_bg),
        border: iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_tertiary,
        value: aqua.palette.label,
        selection: aqua.palette.accent,
    });

    rows.push(
        row![
            name_input,
            factor_input,
            toolbar_button(app, id, t("添加", "Add"), Msg::AddCustomUnit, false),
        ]
        .spacing(6.0)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .el(),
    );

    container(column(rows).spacing(6.0))
        .width(Length::Fill)
        .padding(Padding {
            top: 10.0,
            right: 12.0,
            bottom: 10.0,
            left: 12.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

/// 进制换算面板：四个进制按钮 + 输入 + 四行结果。
fn base_view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut bases: Vec<Element<'a, Message>> = Vec::with_capacity(4);
    for base in Base::ALL {
        bases.push(toolbar_button(
            app,
            id,
            base.label(),
            Msg::SetBase(base),
            model.base() == base,
        ));
    }

    let input = text_input(
        t(
            "输入整数（支持 0x / 0o / 0b）",
            "Enter an integer (0x / 0o / 0b ok)",
        ),
        model.base_input(),
    )
    .id(format!("calc-base-{id}"))
    .on_input(move |text| Message::Calc(id, Msg::BaseInput(text)))
    .size(15.0)
    .padding(Padding {
        top: 8.0,
        right: 12.0,
        bottom: 8.0,
        left: 12.0,
    })
    .style(move |_theme, _status| text_input::Style {
        background: aqua_ui::glass::solid(aqua.palette.fill_tertiary),
        border: iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 10.0.into(),
        },
        placeholder: aqua.palette.label_tertiary,
        value: aqua.palette.label,
        selection: aqua.palette.accent,
    });

    let mut ops: Vec<Element<'a, Message>> = Vec::with_capacity(BitOp::ALL.len());
    for op in BitOp::ALL {
        ops.push(toolbar_button(
            app,
            id,
            op.label(),
            Msg::SetBitOp(op),
            model.bit_op() == op,
        ));
    }

    let operand = text_input(t("操作数", "Operand"), model.bit_operand())
        .id(format!("calc-bit-{id}"))
        .on_input(move |text| Message::Calc(id, Msg::BitOperand(text)))
        .on_submit(Message::Calc(id, Msg::ApplyBitOp))
        .size(13.0)
        .padding(Padding {
            top: 6.0,
            right: 10.0,
            bottom: 6.0,
            left: 10.0,
        })
        .width(Length::Fill);

    let bit_row = row![
        operand,
        toolbar_button(app, id, t("应用", "Apply"), Msg::ApplyBitOp, true),
    ]
    .spacing(6.0)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(4);
    for (label_text, value) in model.base_rows() {
        rows.push(
            row![
                container(label(
                    label_text,
                    TextStyle::Footnote,
                    aqua.palette.label_secondary
                ))
                .width(Length::Fixed(44.0)),
                container(label(value, TextStyle::Body, aqua.palette.label))
                    .width(Length::Fill)
                    .align_x(Alignment::End),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .padding(Padding {
                top: 4.0,
                right: 10.0,
                bottom: 4.0,
                left: 10.0,
            })
            .el(),
        );
    }

    if model.signed() {
        let value = model
            .signed_value()
            .map(|value| value.to_string())
            .unwrap_or_else(|| "—".to_string());
        rows.push(
            row![
                container(label(
                    t("有符号", "Signed"),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary
                ))
                .width(Length::Fixed(44.0)),
                container(label(value, TextStyle::Body, aqua.palette.label))
                    .width(Length::Fill)
                    .align_x(Alignment::End),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .padding(Padding {
                top: 4.0,
                right: 10.0,
                bottom: 4.0,
                left: 10.0,
            })
            .el(),
        );
    }

    let word_label = match model.word() {
        8 => t("8 位", "8-bit"),
        16 => t("16 位", "16-bit"),
        32 => t("32 位", "32-bit"),
        _ => t("64 位", "64-bit"),
    };
    let signed_label = if model.signed() {
        t("有符号", "Signed")
    } else {
        t("无符号", "Unsigned")
    };

    column![
        row(bases).spacing(4.0).width(Length::Fill),
        aqua_ui::gap(0.0, 12.0),
        container(input).height(Length::Fixed(44.0)),
        aqua_ui::gap(0.0, 10.0),
        row(ops).spacing(4.0).width(Length::Fill),
        aqua_ui::gap(0.0, 6.0),
        row![
            toolbar_button(app, id, word_label, Msg::CycleWord, false),
            toolbar_button(app, id, signed_label, Msg::ToggleSigned, model.signed()),
        ]
        .spacing(4.0),
        aqua_ui::gap(0.0, 6.0),
        bit_row,
        if let Some(error) = model.bit_error() {
            label(error, TextStyle::Footnote, aqua.palette.red)
        } else {
            label("", TextStyle::Footnote, aqua.palette.label_tertiary)
        },
        aqua_ui::gap(0.0, 10.0),
        container(column(rows).spacing(2.0))
            .width(Length::Fill)
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 8.0.into(),
                },
                ..container::Style::default()
            }),
        aqua_ui::gap(0.0, 10.0),
        label(
            t(
                "转换在本机完成，不联网。",
                "Conversion runs locally, no network.",
            ),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ),
    ]
    .spacing(0.0)
    .el()
}

/// 日期面板：两日期相差多少天，以及某天往前/往后 N 天是哪天。
///
/// 全部本地算（chrono），不联网；输入格式宽松（`-` `/` `.` 都认）。
fn date_view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let field = |caption: &'a str, value: &'a str, placeholder: &'a str, msg: fn(String) -> Msg| {
        let input = text_input(placeholder, value)
            .on_input(move |text| Message::Calc(id, msg(text)))
            .size(13.0)
            .padding(Padding {
                top: 7.0,
                right: 10.0,
                bottom: 7.0,
                left: 10.0,
            })
            .width(Length::Fill);
        row![
            container(label(
                caption,
                TextStyle::Footnote,
                aqua.palette.label_secondary
            ))
            .width(Length::Fixed(64.0)),
            input,
        ]
        .spacing(6.0)
        .align_y(Alignment::Center)
        .width(Length::Fill)
    };

    let result_box = |text: String| -> Element<'a, Message> {
        container(label(text, TextStyle::Body, aqua.palette.label))
            .width(Length::Fill)
            .padding(Padding {
                top: 8.0,
                right: 10.0,
                bottom: 8.0,
                left: 10.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 8.0.into(),
                },
                ..container::Style::default()
            })
            .el()
    };

    column![
        field(
            t("起始", "From"),
            model.date_from(),
            "2026-12-08",
            Msg::DateFrom
        ),
        aqua_ui::gap(0.0, 8.0),
        field(t("结束", "To"), model.date_to(), "2026-12-31", Msg::DateTo),
        aqua_ui::gap(0.0, 6.0),
        result_box(model.date_diff_text()),
        aqua_ui::gap(0.0, 14.0),
        field(t("天数", "Days"), model.date_days(), "30", Msg::DateDays),
        aqua_ui::gap(0.0, 6.0),
        result_box(model.date_offset_text()),
        aqua_ui::gap(0.0, 10.0),
        label(
            t(
                "正数往后推，负数往前推；结果按本机日期格式显示。",
                "Positive days go forward, negative go back; shown in local date format.",
            ),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ),
    ]
    .spacing(0.0)
    .el()
}

/// 汇率面板：两个币种 + 输入 + 结果 + 更新按钮。
fn currency_view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let from_name = model.currency_from();
    let to_name = model.currency_to();

    let input = text_input(t("输入金额", "Enter an amount"), model.currency_input())
        .id(format!("calc-currency-{id}"))
        .on_input(move |text| Message::Calc(id, Msg::CurrencyInput(text)))
        .size(17.0)
        .padding(Padding {
            top: 8.0,
            right: 12.0,
            bottom: 8.0,
            left: 12.0,
        })
        .style(move |_theme, _status| text_input::Style {
            background: aqua_ui::glass::solid(aqua.palette.fill_tertiary),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 10.0.into(),
            },
            placeholder: aqua.palette.label_tertiary,
            value: aqua.palette.label,
            selection: aqua.palette.accent,
        });

    let result = container(label(
        format!("= {} {}", model.currency_result(), to_name),
        TextStyle::Title2,
        aqua.palette.accent,
    ))
    .width(Length::Fill)
    .height(Length::Fixed(44.0))
    .align_x(Alignment::End)
    .align_y(Alignment::Center);

    let status = model.currency_status().unwrap_or("");
    let updated = model
        .currency_updated()
        .map(|value| crate::i18n::t_fmt("上次更新 {}", "Updated {}", &[value.to_string()]))
        .unwrap_or_else(|| t("离线参考汇率", "Offline reference rates").to_string());

    let refresh = if model.currency_fetching() {
        label(
            t("正在更新…", "Updating…"),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        )
        .el()
    } else {
        toolbar_button(app, id, t("更新汇率", "Update"), Msg::RefreshRates, false)
    };

    let footer = container(
        column![
            label(
                model.currency_rate_line(),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ),
            label(updated, TextStyle::Footnote, aqua.palette.label_tertiary),
            if status.is_empty() {
                aqua_ui::gap(0.0, 0.0)
            } else {
                label(status, TextStyle::Footnote, aqua.palette.label_secondary).el()
            },
        ]
        .spacing(3.0),
    )
    .width(Length::Fill)
    .padding(Padding {
        top: 8.0,
        right: 12.0,
        bottom: 8.0,
        left: 12.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        border: iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    });

    column![
        currency_row(
            app,
            id,
            t("从", "From"),
            from_name,
            Msg::CycleCurrencyFrom(-1),
            Msg::CycleCurrencyFrom(1),
        ),
        aqua_ui::gap(0.0, 8.0),
        currency_row(
            app,
            id,
            t("到", "To"),
            to_name,
            Msg::CycleCurrencyTo(-1),
            Msg::CycleCurrencyTo(1),
        ),
        aqua_ui::gap(0.0, 12.0),
        container(input).height(Length::Fixed(46.0)),
        aqua_ui::gap(0.0, 4.0),
        result,
        aqua_ui::gap(0.0, 8.0),
        footer,
        aqua_ui::gap(0.0, 8.0),
        row![
            toolbar_button(app, id, t("记入历史", "Save"), Msg::RememberCurrency, false),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            refresh,
        ]
        .spacing(6.0)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    ]
    .spacing(0.0)
    .el()
}

/// 一行「从 / 到」币种：`< 币种 >`，两边按钮循环候选。
fn currency_row<'a>(
    app: &App,
    id: u64,
    label_text: &'a str,
    name: String,
    prev: Msg,
    next: Msg,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    row![
        container(label(
            label_text,
            TextStyle::Footnote,
            aqua.palette.label_secondary
        ))
        .width(Length::Fixed(36.0)),
        toolbar_button(app, id, "‹", prev, false),
        container(label(name, TextStyle::Body, aqua.palette.label))
            .width(Length::Fill)
            .align_x(Alignment::Center),
        toolbar_button(app, id, "›", next, false),
    ]
    .spacing(4.0)
    .height(Length::Fixed(32.0))
    .align_y(Alignment::Center)
    .el()
}

/// 一行「从 / 到」单位：`< 单位 >`，两边按钮循环候选。
fn unit_row<'a>(
    app: &App,
    id: u64,
    label_text: &'a str,
    unit: String,
    prev: Msg,
    next: Msg,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    row![
        container(label(
            label_text,
            TextStyle::Footnote,
            aqua.palette.label_secondary
        ))
        .width(Length::Fixed(36.0)),
        toolbar_button(app, id, "‹", prev, false),
        container(label(unit, TextStyle::Body, aqua.palette.label))
            .width(Length::Fill)
            .align_x(Alignment::Center),
        toolbar_button(app, id, "›", next, false),
    ]
    .spacing(4.0)
    .height(Length::Fixed(32.0))
    .align_y(Alignment::Center)
    .el()
}

/// 历史列表：最新的在最上面；没有记录时给一句说明，不画空白。
fn history_view<'a>(app: &App, model: &'a Model) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(model.history().len());
    for entry in model.history().iter().rev() {
        rows.push(
            container(label(
                entry.as_str(),
                TextStyle::Footnote,
                aqua.palette.label,
            ))
            .width(Length::Fill)
            .padding(Padding {
                top: 6.0,
                right: 10.0,
                bottom: 6.0,
                left: 10.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            })
            .el(),
        );
    }

    if rows.is_empty() {
        rows.push(
            label(
                t("还没有历史记录", "No history yet"),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            )
            .el(),
        );
    }

    scrollable(column(rows).spacing(6.0))
        .height(Length::Fill)
        .width(Length::Fill)
        .el()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Digit,
    Operator,
    Function,
    Ghost,
}

fn button<'a>(
    app: &App,
    id: u64,
    text: &'a str,
    key: char,
    kind: Kind,
    width: Length,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let (background, color) = match kind {
        Kind::Operator => (aqua.palette.accent, aqua.palette.label_on_accent),
        Kind::Function => (aqua.palette.fill_secondary, aqua.palette.label),
        _ => (aqua.palette.card_bg, aqua.palette.label),
    };

    mouse_area(
        container(label(text, TextStyle::Title3, color))
            .width(width)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(background)),
                border: iced::Border {
                    color: if kind == Kind::Digit {
                        aqua.palette.separator
                    } else {
                        Color::TRANSPARENT
                    },
                    width: if kind == Kind::Digit { 1.0 } else { 0.0 },
                    radius: 8.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(Message::Calc(id, Msg::Press(key)))
    .el()
}

/// 计算器窗口默认尺寸。
///
/// 高度必须容得下 [`ROWS`] 行键区：显示屏 + 行距 + 行高 + 上下内边距，
/// 再加窗口自己的标题栏和 1px 分隔线。此前加科学键区时只改了视图、
/// 没改这里，真机上「1 2 3 +」「0 . =」两行被窗口底边裁掉。
pub fn default_size() -> (f32, f32) {
    let rows = ROWS as f32;
    let content = CONTENT_PAD * 2.0
        + DISPLAY_H
        + DISPLAY_GAP
        + TOOLBAR_H
        + DISPLAY_GAP
        + rows * ROW_H
        + (rows - 1.0) * ROW_GAP;
    let chrome = aqua_theme::metrics::TITLEBAR + 1.0;
    // 工具条现在有 6 个胶囊（DEG/历史/换算/进制/汇率/日期），
    // 320 宽会把最后两个挤掉。
    (380.0, content + chrome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(model: &mut Model, keys: &str) {
        for ch in keys.chars() {
            model.key(ch);
        }
    }

    #[test]
    fn unit_conversion_covers_length_mass_and_temperature() {
        let mut model = Model::new();
        model.set_convert_kind(ConvertKind::Length);
        model.convert.from = 2; // 米
        model.convert.to = 1; // 厘米
        model.set_convert_input("1".to_string());
        let units = model.conv_units();
        assert!((model.convert.result(&units).unwrap() - 100.0).abs() < 1e-9);

        model.set_convert_kind(ConvertKind::Mass);
        model.convert.from = 1; // 千克
        model.convert.to = 2; // 磅
        model.set_convert_input("1".to_string());
        let units = model.conv_units();
        assert!((model.convert.result(&units).unwrap() - 2.204_622_62).abs() < 1e-6);

        model.set_convert_kind(ConvertKind::Temperature);
        model.convert.from = 0; // 摄氏度
        model.convert.to = 1; // 华氏度
        model.set_convert_input("100".to_string());
        let units = model.conv_units();
        assert!((model.convert.result(&units).unwrap() - 212.0).abs() < 1e-9);

        model.convert.to = 2; // 开尔文
        model.set_convert_input("0".to_string());
        let units = model.conv_units();
        assert!((model.convert.result(&units).unwrap() - 273.15).abs() < 1e-9);
    }

    #[test]
    fn conversion_units_wrap_and_bad_input_is_dash() {
        let mut model = Model::new();
        model.set_convert_kind(ConvertKind::Length);
        model.convert.from = 0;
        model.cycle_convert_unit(true, -1);
        assert_eq!(model.convert.from, LENGTH_UNITS.len() - 1);

        model.set_convert_input("not a number".to_string());
        assert_eq!(model.convert_result(), "—");
        model.toggle_convert();
        assert!(model.show_convert());
        model.toggle_history();
        assert!(model.show_history());
        assert!(!model.show_convert(), "历史和换算不能同时占着键区");
        model.toggle_base();
        assert!(model.show_base());
        assert!(!model.show_history(), "进制和历史也不能同时占着键区");
        model.show_keys();
        assert!(!model.showing_panel());
    }

    #[test]
    fn adds_two_numbers() {
        let mut model = Model::new();
        press(&mut model, "12+30=");
        assert_eq!(model.display(), "42");
    }

    #[test]
    fn chains_operators() {
        let mut model = Model::new();
        press(&mut model, "2+3*4=");
        assert_eq!(model.display(), "20", "按顺序算：2+3=5，5×4=20");
    }

    #[test]
    fn division_by_zero_says_why_then_a_digit_starts_fresh() {
        let mut model = Model::new();
        press(&mut model, "5/0=");
        assert_eq!(
            model.display(),
            "不能除以零",
            "要说清原因，不是笼统的「错误」"
        );
        assert!(model.display() != "0");
        // 出错后直接敲数字 = 新算式（macOS 的行为），不是卡死
        model.key('7');
        assert_eq!(model.display(), "7");
    }

    #[test]
    fn overflow_is_reported_and_recovers() {
        let mut model = Model::new();
        press(&mut model, "999999999999");
        // 1e12 连乘必然越过 f64 上限；一旦提示出现就停手（再按数字会开新算式，
        // 那是设计好的恢复路径，不是继续算）。
        for _ in 0..40 {
            press(&mut model, "*999999999999=");
            if model.display() == "数字太大" {
                break;
            }
        }
        assert_eq!(model.display(), "数字太大");
        model.key('5');
        assert_eq!(model.display(), "5", "出错后数字键要能开新算式");
    }

    #[test]
    fn long_expressions_shrink_instead_of_clipping() {
        let (base, _, _) = TextStyle::Title1.spec();
        assert_eq!(display_size("12"), base);
        assert_eq!(display_size("999999999999"), base);
        // 位数越多字号越小，是连续缩的
        let short = display_size(&"9".repeat(30));
        let long = display_size(&"9".repeat(80));
        assert!(short < base, "{short}");
        assert!(long < short, "{long} / {short}");
        // 再长也不会缩到看不见
        assert_eq!(display_size(&"9".repeat(400)), 15.0);
    }

    #[test]
    fn decimal_and_percent() {
        let mut model = Model::new();
        press(&mut model, "1.5*2=");
        assert_eq!(model.display(), "3");
        model.key('c');
        press(&mut model, "50%");
        assert_eq!(model.display(), "0.5");
    }

    #[test]
    fn equals_then_digit_starts_fresh() {
        let mut model = Model::new();
        press(&mut model, "1+1=");
        assert_eq!(model.display(), "2");
        model.key('9');
        assert_eq!(model.display(), "9");
    }

    #[test]
    fn scientific_functions_work_on_the_display() {
        let mut model = Model::new();
        press(&mut model, "9r");
        assert_eq!(model.display(), "3");
        model.key('c');
        press(&mut model, "2q");
        assert_eq!(model.display(), "4");
        model.key('c');
        press(&mut model, "100g");
        assert_eq!(model.display(), "2");
        model.key('c');
        press(&mut model, "2i");
        assert_eq!(model.display(), "0.5");
        model.key('c');
        press(&mut model, "0i");
        assert_eq!(model.display(), "不能除以零");
    }

    #[test]
    fn pi_replaces_the_display() {
        let mut model = Model::new();
        model.key('p');
        assert!(model.display().starts_with("3.14159"));
        press(&mut model, "+1=");
        assert!(model.display().starts_with("4.14159"));
    }

    /// 默认窗口必须装得下每一行键：视图有 7 行，窗口高度不能再按 5 行算。
    #[test]
    fn the_default_window_fits_every_keypad_row() {
        let (_, height) = default_size();
        let rows = ROWS as f32;
        let content = CONTENT_PAD * 2.0
            + DISPLAY_H
            + DISPLAY_GAP
            + TOOLBAR_H
            + DISPLAY_GAP
            + rows * ROW_H
            + (rows - 1.0) * ROW_GAP;
        assert!(
            height >= content + aqua_theme::metrics::TITLEBAR + 1.0,
            "默认高度 {height} 装不下 {rows} 行键区（需要 {content} + 标题栏）"
        );
        assert_eq!(ROWS, 7, "键区行数改了就要重新算窗口高度");
    }

    /// 三角函数默认按角度制；`d` 切到弧度后同一个输入不能还是角度结果。
    #[test]
    fn trigonometry_respects_degrees_and_radians() {
        let mut model = Model::new();
        press(&mut model, "30s");
        assert_eq!(model.display(), "0.5", "sin 30° = 0.5");
        assert!(model.degrees());

        model.key('d');
        assert!(!model.degrees());
        model.key('c');
        press(&mut model, "30s");
        assert!(
            (model.display().parse::<f64>().unwrap() + 0.988_031_561).abs() < 0.001,
            "sin 30 rad ≈ -0.988，实际 {}",
            model.display()
        );
    }

    /// 每次 `=` 记一条历史；重复条目去重，清空后列表为空。
    #[test]
    fn history_records_equations_and_clears() {
        let mut model = Model::new();
        press(&mut model, "2+3=");
        assert_eq!(model.history().len(), 1);
        assert_eq!(model.history()[0], "2 + 3 = 5");

        // 同样的算式再算一次不重复堆同一条
        press(&mut model, "2+3=");
        assert_eq!(model.history().len(), 1);

        model.toggle_history();
        assert!(model.show_history());
        model.clear_history();
        assert!(model.history().is_empty());
    }

    /// 进制换算：四种进制互转，非法输入给「—」。
    #[test]
    fn base_conversion_covers_all_four_radixes() {
        let mut model = Model::new();
        model.set_base(Base::Dec);
        model.set_base_input("255".to_string());
        let rows = model.base_rows();
        assert_eq!(rows[0], ("HEX", "FF".to_string()));
        assert_eq!(rows[1], ("DEC", "255".to_string()));
        assert_eq!(rows[2], ("OCT", "377".to_string()));
        assert_eq!(rows[3], ("BIN", "11111111".to_string()));

        model.set_base(Base::Hex);
        model.set_base_input("0xFF".to_string());
        assert_eq!(model.base_rows()[1].1, "255");

        model.set_base(Base::Bin);
        model.set_base_input("0b1010_1010".to_string());
        assert_eq!(model.base_rows()[1].1, "170");

        model.set_base_input("102".to_string());
        assert_eq!(model.base_rows()[1].1, "—", "二进制里的 2 非法");
    }

    /// 历史落盘：坏文件当空表，空行丢掉，超过上限只留最近 30 条。
    #[test]
    fn history_file_parsing_is_forgiving_and_capped() {
        assert!(parse_history("not json").is_empty());
        assert!(parse_history(r#"["1 + 1 = 2", "  ", ""]"#) == vec!["1 + 1 = 2"]);

        let many: Vec<String> = (0..40)
            .map(|index| format!("{index} + 0 = {index}"))
            .collect();
        let text = serde_json::to_string(&many).expect("序列化");
        let parsed = parse_history(&text);
        assert_eq!(parsed.len(), MAX_HISTORY);
        assert_eq!(parsed.first().map(String::as_str), Some("10 + 0 = 10"));
        assert_eq!(parsed.last().map(String::as_str), Some("39 + 0 = 39"));
    }

    /// 自定义单位：加一个「杯 = 0.25 米」，2 杯 = 0.5 米。
    #[test]
    fn custom_units_convert_and_remove() {
        let mut model = Model::new();
        model.custom_units.clear();
        model.set_custom_name("杯".to_string());
        model.set_custom_factor("0.25".to_string());
        model.add_custom_unit();
        assert_eq!(model.custom_units().len(), 1);
        assert_eq!(model.convert_kind(), ConvertKind::Custom);

        model.convert.from = 0; // 杯
        model.convert.to = 0; // 杯
        model.set_convert_input("2".to_string());
        assert_eq!(model.convert_result(), "2");

        model.remove_custom_unit(0);
        assert!(model.custom_units().is_empty());
        assert_eq!(model.convert_result(), "—");
    }

    /// 汇率解析：正常响应取到表；错误响应 / 垃圾 JSON 给错误。
    #[test]
    fn rate_payload_parses_and_rejects_garbage() {
        let payload = r#"{"result":"success","rates":{"USD":0.14,"EUR":0.13,"JPY":21.0,"GBP":0.11,"HKD":1.09,"CNY":1.0}}"#;
        let rates = parse_rates_payload(payload).expect("合法响应应能解析");
        assert_eq!(rates.len(), CURRENCIES.len());
        assert!((rates[1] - 0.14).abs() < 1e-9, "USD 在下标 1");

        assert!(parse_rates_payload("not json").is_err());
        assert!(parse_rates_payload(r#"{"result":"error"}"#).is_err());
        assert!(parse_rates_payload(r#"{"rates":{}}"#).is_err());
    }

    /// 汇率换算：1 CNY 换 USD，再换回 CNY 应该回到原值。
    #[test]
    fn currency_round_trips_through_cny() {
        let mut currency = Currency::default();
        currency.input = "100".to_string();
        currency.from = 0; // CNY
        currency.to = 1; // USD
        let usd = currency.result().unwrap();
        assert!(usd > 0.0);

        currency.from = 1;
        currency.to = 0;
        currency.input = format_number(usd);
        let cny = currency.result().unwrap();
        assert!((cny - 100.0).abs() < 0.01, "来回换应回到 100，实际 {cny}");
    }

    /// 工具条 5 个胶囊要放得下：窗口宽度不能再按 250 给。
    #[test]
    fn default_width_fits_six_toolbar_chips() {
        let (width, _) = default_size();
        assert!(
            width >= 360.0,
            "6 个工具条胶囊至少需要 360 宽，实际 {width}"
        );
    }

    /// 日期面板：跨月/跨年差天数和加减天数都要对。
    #[test]
    fn date_panel_computes_differences_and_offsets() {
        let mut model = Model::new();
        model.set_date_from("2026-12-08".to_string());
        model.set_date_to("2027-01-01".to_string());
        assert!(
            model.date_diff_text().contains("24"),
            "12-08 到 2027-01-01 是 24 天，实际：{}",
            model.date_diff_text()
        );

        model.set_date_days("30".to_string());
        assert!(
            model.date_offset_text().starts_with("2027-01-07"),
            "12-08 加 30 天是 2027-01-07，实际：{}",
            model.date_offset_text()
        );

        model.set_date_days("-8".to_string());
        assert!(
            model.date_offset_text().starts_with("2026-11-30"),
            "往前 8 天是 11-30，实际：{}",
            model.date_offset_text()
        );

        model.set_date_from("2026/12/08".to_string());
        model.set_date_days("1".to_string());
        assert!(
            model.date_offset_text().starts_with("2026-12-09"),
            "斜杠日期也认"
        );

        model.set_date_from("不是日期".to_string());
        assert!(
            model.date_offset_text().contains("2026-12-08"),
            "坏输入要提示格式"
        );
    }

    /// 位运算：按当前进制读，结果写回同一个进制；移位越界要报错。
    #[test]
    fn bitwise_operations_work_in_the_current_base() {
        let mut model = Model::new();
        model.set_base(Base::Hex);
        model.set_base_input("FF".to_string());
        model.set_bit_op(BitOp::And);
        model.set_bit_operand("0F".to_string());
        model.apply_bit_op();
        assert_eq!(model.base_input(), "F", "FF AND 0F = 0F");

        model.set_base_input("F0".to_string());
        model.set_bit_op(BitOp::Or);
        model.set_bit_operand("0F".to_string());
        model.apply_bit_op();
        assert_eq!(model.base_input(), "FF", "F0 OR 0F = FF");

        model.set_base_input("AA".to_string());
        model.set_bit_op(BitOp::Xor);
        model.set_bit_operand("FF".to_string());
        model.apply_bit_op();
        assert_eq!(model.base_input(), "55", "AA XOR FF = 55");

        model.set_base_input("1".to_string());
        model.set_bit_op(BitOp::Not);
        model.apply_bit_op();
        assert_eq!(model.base_input(), "FFFFFFFFFFFFFFFE", "64 位取反");

        model.set_base_input("1".to_string());
        model.set_bit_op(BitOp::Shl);
        model.set_bit_operand("4".to_string());
        model.apply_bit_op();
        assert_eq!(model.base_input(), "10", "1 << 4 = 0x10");

        model.set_bit_op(BitOp::Shr);
        model.set_bit_operand("1".to_string());
        model.apply_bit_op();
        assert_eq!(model.base_input(), "8");

        model.set_base_input("1".to_string());
        model.set_bit_op(BitOp::Shl);
        model.set_bit_operand("64".to_string());
        model.apply_bit_op();
        assert!(
            model.bit_error().is_some(),
            "移位 64 位要报错，不能静默变 0"
        );
    }

    #[test]
    fn conversions_can_be_saved_to_history() {
        let mut model = Model::new();
        model.set_convert_kind(ConvertKind::Length);
        model.convert.from = 2; // 米
        model.convert.to = 1; // 厘米
        model.set_convert_input("1".to_string());
        model.remember_conversion();
        let expected = format!("1 {} = 100 {}", model.convert_from(), model.convert_to());
        assert_eq!(model.history().last(), Some(&expected));

        model.currency.input = "100".to_string();
        model.currency.from = 0; // CNY
        model.currency.to = 1; // USD
        model.remember_currency();
        assert_eq!(
            model.history().last().map(String::as_str),
            Some("100 CNY = 14 USD")
        );
    }

    #[test]
    fn word_size_truncates_results_and_signed_view_sign_extends() {
        let mut model = Model::new();
        model.set_base(Base::Hex);
        model.set_base_input("FF".to_string());
        model.set_bit_op(BitOp::Not);

        model.cycle_word();
        assert_eq!(model.word(), 8, "64 → 8");
        model.apply_bit_op();
        assert_eq!(model.base_input(), "0", "8 位下 NOT FF = 00");

        model.set_base_input("FF".to_string());
        model.toggle_signed();
        assert_eq!(model.signed_value(), Some(-1), "8 位 FF 是有符号 -1");

        model.set_base_input("80".to_string());
        assert_eq!(model.signed_value(), Some(-128));
        model.set_base_input("7F".to_string());
        assert_eq!(model.signed_value(), Some(127));
    }
}
