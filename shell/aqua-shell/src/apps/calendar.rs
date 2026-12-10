//! 日历：一个月一屏的本地月历。
//!
//! 不联网、不读系统日历账户——只把本机日期按 macOS 的月视图画出来。
//! 所有“今天/上个月/下个月”都从 `chrono::Local` 来，用户切到别的月份后
//! 仍能一键回到今天。

use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label};
use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime};
use iced::widget::{column, container, mouse_area, row, scrollable, text_input};
use iced::{Alignment, Color, Element, Length, Padding};
use serde::{Deserialize, Serialize};

use crate::app::{App, Message};
use crate::apps::sheet;
use crate::config;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    /// 只在这一天发生。
    #[default]
    None,
    /// 从起始日往后每天一次。
    Daily,
    /// 每周同一个星期几。
    Weekly,
    /// 周一到周五；周末跳过。
    Weekdays,
    /// 每月同一个日号；没有这一天的月份直接跳过（1 月 31 日不会跑到 2 月 28 日）。
    Monthly,
    /// 每年同一个月、同一天；2 月 29 日只在闰年出现。
    Yearly,
}

impl Repeat {
    pub fn label(self) -> String {
        match self {
            Repeat::None => crate::i18n::t("不重复", "Never").to_string(),
            Repeat::Daily => crate::i18n::t("每天", "Daily").to_string(),
            Repeat::Weekly => crate::i18n::t("每周", "Weekly").to_string(),
            Repeat::Weekdays => crate::i18n::t("工作日", "Weekdays").to_string(),
            Repeat::Monthly => crate::i18n::t("每月", "Monthly").to_string(),
            Repeat::Yearly => crate::i18n::t("每年", "Yearly").to_string(),
        }
    }

    /// 表单里只放一个按钮：点一下轮到下一种，省得四个按钮挤在 236 宽的侧栏里。
    pub fn next(self) -> Self {
        match self {
            Repeat::None => Repeat::Daily,
            Repeat::Daily => Repeat::Weekly,
            Repeat::Weekly => Repeat::Weekdays,
            Repeat::Weekdays => Repeat::Monthly,
            Repeat::Monthly => Repeat::Yearly,
            Repeat::Yearly => Repeat::None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    /// `YYYY-MM-DD`；保持字符串是为了让 calendar.json 可直接手改。
    pub date: String,
    pub title: String,
    /// 开始时间；空表示这一天没有具体时段。
    #[serde(default)]
    pub time: String,
    /// 结束时间；空表示没有结束（单点日程，或全天日程）。
    #[serde(default)]
    pub end_time: String,
    /// 显式全天：不占用具体时段，也不参与到点提醒。
    /// 旧版 `calendar.json` 没有这个字段，反序列化时按 false 处理。
    #[serde(default)]
    pub all_day: bool,
    /// 重复规则；旧版日历没有这个字段，按「不重复」处理。
    #[serde(default)]
    pub repeat: Repeat,
    /// 提前多少分钟提醒；0 表示准点。旧版没有这个字段，按准点处理。
    #[serde(default)]
    pub remind_minutes: u32,
    /// IANA 时区名（`Asia/Shanghai`）；空 = 本地时区。
    /// 这里只保存墙上时间 + 时区标签，跨时区换算交给导出的 ICS，
    /// 日历视图仍按本地墙上时间排（macOS 的「时区支持」也是可关的）。
    #[serde(default)]
    pub timezone: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub url: String,
    /// 参与者邮箱；导入时接受 `mailto:` 前缀，导出写回 `ATTENDEE:mailto:`。
    #[serde(default)]
    pub attendees: Vec<String>,
    /// 重复截止日（含当天），`YYYY-MM-DD`；空 = 不按日期收尾。
    #[serde(default)]
    pub repeat_until: Option<String>,
    /// 重复次数（含第一次）；空 = 不按次数收尾。与 `repeat_until` 同时给时取更早的那个。
    #[serde(default)]
    pub repeat_count: Option<u32>,
    /// 重复间隔：每 N 天 / 周 / 月 / 年一次；1 = 每个周期都发生。
    /// 旧版 `calendar.json` 没有这个字段，按 1 处理。
    #[serde(default = "default_repeat_interval")]
    pub repeat_interval: u32,
}

fn default_repeat_interval() -> u32 {
    1
}

impl Event {
    /// 测试/导入用的空壳；新字段都留默认值。
    #[cfg(test)]
    fn blank() -> Self {
        Self {
            date: String::new(),
            title: String::new(),
            time: String::new(),
            end_time: String::new(),
            all_day: false,
            repeat: Repeat::None,
            remind_minutes: 0,
            timezone: String::new(),
            location: String::new(),
            notes: String::new(),
            url: String::new(),
            attendees: Vec::new(),
            repeat_until: None,
            repeat_count: None,
            repeat_interval: 1,
        }
    }

    fn interval(&self) -> i64 {
        i64::from(self.repeat_interval.max(1))
    }

    /// 这条日程从起始日算起是第几次（0 基）；不重复返回 0。
    fn occurrence_index(&self, date: NaiveDate, start: NaiveDate) -> i64 {
        let interval = self.interval();
        match self.repeat {
            Repeat::None => 0,
            Repeat::Daily => (date - start).num_days() / interval,
            Repeat::Weekly => ((date - start).num_days() / 7) / interval,
            Repeat::Monthly => {
                let months = (date.year() - start.year()) as i64 * 12
                    + (date.month() as i64 - start.month() as i64);
                months.max(0) / interval
            }
            Repeat::Yearly => ((date.year() - start.year()) as i64) / interval,
            Repeat::Weekdays => {
                // 起点算第 0 次；数 [start, date) 之间有几个工作日，再按间隔折算。
                let mut count = 0i64;
                let mut day = start;
                while day < date {
                    if !matches!(day.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun) {
                        count += 1;
                    }
                    day += Duration::days(1);
                }
                count / interval
            }
        }
    }

    /// 议程里的一行时间：`全天` / `09:00` / `09:00–10:30`。
    pub fn time_label(&self) -> String {
        if self.all_day || self.time.trim().is_empty() {
            return crate::i18n::t("全天", "All day").to_string();
        }
        if self.end_time.trim().is_empty() {
            self.time.clone()
        } else {
            format!("{}–{}", self.time, self.end_time)
        }
    }

    /// 这一天是否有这场日程（把重复规则展开后判断）。
    pub fn occurs_on(&self, date: NaiveDate) -> bool {
        let Ok(start) = NaiveDate::parse_from_str(&self.date, "%Y-%m-%d") else {
            return false;
        };
        if date < start {
            return false;
        }
        if self.repeat == Repeat::None {
            return date == start;
        }
        if let Some(until) = self
            .repeat_until
            .as_deref()
            .and_then(|text| NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok())
            && date > until
        {
            return false;
        }
        if let Some(count) = self.repeat_count {
            if count == 0 {
                return false;
            }
            if self.occurrence_index(date, start) >= i64::from(count) {
                return false;
            }
        }
        let interval = self.interval();
        match self.repeat {
            Repeat::None => date == start,
            Repeat::Daily => (date - start).num_days() % interval == 0,
            Repeat::Weekly => {
                date.weekday() == start.weekday() && ((date - start).num_days() / 7) % interval == 0
            }
            Repeat::Weekdays => {
                if matches!(date.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun) {
                    return false;
                }
                // occurrence_index 已经按间隔折算过，这里要用原始工作日数判断是否落在间隔上。
                let mut workdays = 0i64;
                let mut day = start;
                while day < date {
                    if !matches!(day.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun) {
                        workdays += 1;
                    }
                    day += Duration::days(1);
                }
                workdays % interval == 0
            }
            Repeat::Monthly => {
                let months = (date.year() - start.year()) as i64 * 12
                    + (date.month() as i64 - start.month() as i64);
                date.day() == start.day() && months % interval == 0
            }
            Repeat::Yearly => {
                date.month() == start.month()
                    && date.day() == start.day()
                    && (date.year() - start.year()) as i64 % interval == 0
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Day,
    Week,
    Month,
    Year,
}

impl View {
    pub fn label(self) -> &'static str {
        match self {
            Self::Day => crate::i18n::t("日", "Day"),
            Self::Week => crate::i18n::t("周", "Week"),
            Self::Month => crate::i18n::t("月", "Month"),
            Self::Year => crate::i18n::t("年", "Year"),
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Day => Self::Week,
            Self::Week => Self::Month,
            Self::Month => Self::Year,
            Self::Year => Self::Day,
        }
    }
}

pub struct Model {
    /// 当前显示月份的第一天
    pub month: NaiveDate,
    pub selected: Option<NaiveDate>,
    pub events: Vec<Event>,
    pub editing: bool,
    pub draft_title: String,
    pub draft_time: String,
    pub draft_end_time: String,
    pub draft_all_day: bool,
    pub draft_repeat: Repeat,
    /// 正在改第几条；`None` 表示新建。以前只能删除重加，改一个字也得重来。
    pub editing_index: Option<usize>,
    /// 单测里关掉，避免把测试事件写进用户真实 calendar.json。
    pub persist: bool,
    /// 写 calendar.json 失败时显示在标题下方；成功一次就清掉。
    pub error: Option<String>,
    /// 导出 ICS 之类的成功提示；下一次操作或出错时清掉。
    pub status: Option<String>,
    /// 已经弹过提醒的键（`日期|时间|标题`）。Tick 每秒一次，同一分钟里
    /// 不能重复弹；多个日历窗口各有各的表，App 侧还会再按同一个键去重。
    pub fired: std::collections::HashSet<String>,
    /// 日程搜索词；非空时右侧列表显示跨日期命中项。
    pub query: String,
    /// 月视图 / 周视图
    pub view: View,
    /// 周起始日：`true` 从周日开始，`false`（默认）从周一开始。
    pub week_start_sunday: bool,
    /// 单测里关掉，避免改到用户真实的偏好文件。
    pub persist_prefs: bool,
    /// 新建 / 编辑时选择的提前提醒分钟数
    pub draft_remind: u32,
    /// 以下都是「高级字段」的草稿：时区、地点、备注、URL、参与者（逗号分隔）、
    /// 重复截止日与次数（字符串，保存时再校验，避免每敲一个字就报错）。
    pub draft_timezone: String,
    pub draft_location: String,
    pub draft_notes: String,
    pub draft_url: String,
    pub draft_attendees: String,
    pub draft_repeat_until: String,
    pub draft_repeat_count: String,
    /// 重复间隔草稿：每 N 天/周/月/年；空 = 1。
    pub draft_repeat_interval: String,
    /// 导入 / 导出 ICS 的文件面板（不再直接往文稿里写固定文件名）
    pub sheet: Option<sheet::Sheet>,
}

impl Model {
    /// 侧栏表单正开着、且已经填了东西：关窗 / 切走之前要问一句。
    ///
    /// 只看「表单开着」会连点开「新建」又没输入也弹确认，太吵；所以逐项
    /// 跟默认值比，改过才算草稿。编辑已有条目本身不算草稿（原条目在盘上）。
    pub fn has_draft(&self) -> bool {
        self.editing
            && self.editing_index.is_none()
            && (!self.draft_title.trim().is_empty()
                || !self.draft_notes.trim().is_empty()
                || !self.draft_location.trim().is_empty()
                || !self.draft_url.trim().is_empty()
                || !self.draft_attendees.trim().is_empty()
                || !self.draft_timezone.trim().is_empty()
                || !self.draft_repeat_until.trim().is_empty()
                || !self.draft_repeat_count.trim().is_empty()
                || self.draft_repeat != Repeat::None
                || self.draft_remind != 0
                || self.draft_all_day
                || self.draft_time != "09:00"
                || self.draft_end_time != "10:00")
    }

    /// 丢弃草稿：关掉表单并清空所有输入。
    pub fn discard_draft(&mut self) {
        self.editing = false;
        self.editing_index = None;
        self.draft_title.clear();
        self.draft_notes.clear();
        self.draft_location.clear();
        self.draft_url.clear();
        self.draft_attendees.clear();
        self.draft_timezone.clear();
        self.draft_repeat_until.clear();
        self.draft_repeat_count.clear();
        self.draft_repeat_interval = "1".to_string();
        self.draft_repeat = Repeat::None;
        self.draft_remind = 0;
        self.draft_all_day = false;
        self.draft_time = "09:00".to_string();
        self.draft_end_time = "10:00".to_string();
    }
}

/// 日历自己的偏好（不塞进全局设置，免得为了一个周起始日动整个 Settings）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Prefs {
    #[serde(default)]
    week_start_sunday: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Previous,
    Next,
    Today,
    Select(NaiveDate),
    Add,
    EditEvent(usize),
    TitleChanged(String),
    TimeChanged(String),
    EndTimeChanged(String),
    ToggleAllDay,
    SetRepeat(Repeat),
    TimezoneChanged(String),
    LocationChanged(String),
    NotesChanged(String),
    UrlChanged(String),
    AttendeesChanged(String),
    RepeatUntilChanged(String),
    RepeatCountChanged(String),
    RepeatIntervalChanged(String),
    SaveEvent,
    CancelEvent,
    DeleteEvent(usize),
    ExportIcs,
    /// 从 Documents / Downloads 里所有 `.ics` 导入（按内容去重）
    ImportIcs,
    /// 搜索日程标题 / 时间 / 日期
    SearchChanged(String),
    /// 切月视图 / 周视图
    SetView(View),
    /// 周起始日：周一 ⇄ 周日
    ToggleWeekStart,
    /// 提前提醒：在 0 / 5 / 10 / 15 / 30 / 60 分钟之间轮换
    CycleRemind,
    /// 日视图里点某个整点：新建一条从这一点开始的日程
    AddAt(String),
    /// 年视图里点某一天：直接进日视图
    OpenDay(NaiveDate),
    /// 文件面板里的一条消息
    Sheet(sheet::Msg),
}

impl Model {
    pub fn new() -> Self {
        let today = Local::now().date_naive();
        let prefs = Self::load_prefs();
        Self {
            month: first_of_month(today),
            selected: Some(today),
            events: Self::load_events(),
            editing: false,
            draft_title: String::new(),
            draft_time: "09:00".to_string(),
            draft_end_time: "10:00".to_string(),
            draft_all_day: false,
            draft_repeat: Repeat::None,
            editing_index: None,
            persist: true,
            error: None,
            status: None,
            fired: std::collections::HashSet::new(),
            query: String::new(),
            view: View::Month,
            week_start_sunday: prefs.week_start_sunday,
            persist_prefs: true,
            draft_remind: 0,
            draft_timezone: String::new(),
            draft_location: String::new(),
            draft_notes: String::new(),
            draft_url: String::new(),
            draft_attendees: String::new(),
            draft_repeat_until: String::new(),
            draft_repeat_count: String::new(),
            draft_repeat_interval: "1".to_string(),
            sheet: None,
        }
    }

    fn prefs_path() -> std::path::PathBuf {
        config::config_dir().join("calendar-prefs.json")
    }

    fn load_prefs() -> Prefs {
        std::fs::read_to_string(Self::prefs_path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Prefs {
                week_start_sunday: false,
            })
    }

    fn save_prefs(&mut self) {
        if !self.persist_prefs {
            return;
        }
        let file = Self::prefs_path();
        if let Some(parent) = file.parent() {
            let _ = config::ensure_dir(parent);
        }
        let prefs = Prefs {
            week_start_sunday: self.week_start_sunday,
        };
        if let Ok(text) = serde_json::to_string_pretty(&prefs) {
            if let Err(error) = crate::atomic::write_with_backup(&file, text.as_bytes()) {
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t(
                        "日历偏好没有保存：",
                        "Couldn't save the calendar preference: "
                    )
                ));
            }
        }
    }

    fn events_path() -> std::path::PathBuf {
        config::config_dir().join("calendar.json")
    }

    /// 跨日期搜索；匹配标题、时间与日期，最多 80 条。
    pub fn matching_events(&self) -> Vec<(usize, &Event)> {
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        self.events
            .iter()
            .enumerate()
            .filter(|(_, event)| {
                event.title.to_lowercase().contains(&query)
                    || event.time.to_lowercase().contains(&query)
                    || event.end_time.to_lowercase().contains(&query)
                    || event.date.to_lowercase().contains(&query)
                    || event.title.to_lowercase().contains(&query)
            })
            .take(80)
            .collect()
    }

    fn load_events() -> Vec<Event> {
        crate::atomic::read_text_recovering(&Self::events_path())
            .and_then(|(text, _)| serde_json::from_str::<Vec<Event>>(&text).ok())
            .unwrap_or_default()
    }

    fn save_events(&mut self) {
        if !self.persist {
            return;
        }
        let path = Self::events_path();
        let result = (|| -> Result<(), String> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    crate::i18n::t_fmt(
                        "无法创建日历目录：{}",
                        "Could not create the calendar folder: {}",
                        &[error.to_string()],
                    )
                })?;
            }
            let text = serde_json::to_string_pretty(&self.events).map_err(|error| {
                crate::i18n::t_fmt(
                    "无法序列化日程：{}",
                    "Could not serialize the events: {}",
                    &[error.to_string()],
                )
            })?;
            crate::atomic::write_with_backup(&path, text.as_bytes()).map_err(|error| {
                crate::i18n::t_fmt(
                    "日程没有保存：{}",
                    "The events were not saved: {}",
                    &[error.to_string()],
                )
            })
        })();

        match result {
            Ok(()) => self.error = None,
            Err(error) => self.error = Some(error),
        }
    }

    /// 导出成 iCalendar（.ics）。
    /// 导出走文件面板：自己挑目录和文件名，不再闷头往「文稿」里写。
    fn open_export_sheet(&mut self) {
        let dir = config::home()
            .map(|home| home.join("Documents"))
            .filter(|dir| dir.is_dir())
            .unwrap_or_else(config::config_dir);
        let panel = sheet::Sheet::save(dir, "aqua-calendar.ics".to_string());
        self.sheet = Some(panel);
    }

    fn open_import_sheet(&mut self) {
        let dir = config::home()
            .map(|home| home.join("Downloads"))
            .filter(|dir| dir.is_dir())
            .unwrap_or_else(config::config_dir);
        self.sheet = Some(sheet::Sheet::open_matching(dir, &["ics"]));
    }

    /// 文件面板消息：返回 true 表示已处理。
    pub fn sheet_message(&mut self, msg: &Msg) -> bool {
        let Msg::Sheet(msg) = msg else {
            return false;
        };
        let Some(panel) = self.sheet.as_mut() else {
            return false;
        };
        if panel.common(msg) {
            return true;
        }
        match msg {
            sheet::Msg::Confirm => {
                let mode = panel.mode;
                let target = panel.target();
                self.sheet = None;
                if let Some(target) = target {
                    match mode {
                        sheet::Mode::Save => self.export_ics_to(&target),
                        sheet::Mode::Open => self.import_ics_from(&target),
                    }
                }
            }
            sheet::Msg::Cancel => self.sheet = None,
            _ => {}
        }
        true
    }

    fn export_ics_to(&mut self, path: &std::path::Path) {
        let result = (|| -> Result<(), String> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            crate::atomic::write_with_backup(path, ics_text(&self.events).as_bytes())
                .map_err(|error| error.to_string())
        })();

        match result {
            Ok(()) => {
                self.error = None;
                self.status = Some(crate::i18n::t_fmt(
                    "已导出到 {}",
                    "Exported to {}",
                    &[path.display().to_string()],
                ));
            }
            Err(error) => {
                self.status = None;
                self.error = Some(crate::i18n::t_fmt(
                    "导出 ICS 失败：{}",
                    "Couldn't export the ICS: {}",
                    &[error],
                ));
            }
        }
    }

    /// 从选中的那个文件导入；按 `(日期, 标题, 开始, 结束)` 去重，反复导不会长副本。
    pub(crate) fn import_ics_from(&mut self, path: &std::path::Path) {
        let Ok(text) = std::fs::read_to_string(path) else {
            self.status = None;
            self.error = Some(crate::i18n::t_fmt(
                "读不了这个文件：{}",
                "Couldn't read that file: {}",
                &[path.display().to_string()],
            ));
            return;
        };
        let parsed = parse_ics(&text);
        if parsed.is_empty() {
            self.status = None;
            self.error = Some(crate::i18n::t_fmt(
                "这个文件里没有日程：{}",
                "No events found in {}",
                &[path.display().to_string()],
            ));
            return;
        }

        let mut imported = 0usize;
        let mut skipped = 0usize;
        for event in parsed {
            if self
                .events
                .iter()
                .any(|existing| same_event(existing, &event))
            {
                skipped += 1;
            } else {
                self.events.push(event);
                imported += 1;
            }
        }
        if imported > 0 {
            self.events
                .sort_by(|a, b| (&a.date, &a.time, &a.title).cmp(&(&b.date, &b.time, &b.title)));
            self.save_events();
        }

        self.error = None;
        self.status = Some(crate::i18n::t_fmt(
            "从 {} 导入 {} 条日程（跳过 {} 条重复）",
            "Imported {} events from {} ({} duplicates skipped)",
            &[
                imported.to_string(),
                path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string()),
                skipped.to_string(),
            ],
        ));
    }

    fn events_on(&self, date: NaiveDate) -> Vec<(usize, &Event)> {
        self.events
            .iter()
            .enumerate()
            .filter(|(_, event)| event.occurs_on(date))
            .collect()
    }

    /// 到点的日程：返回 `(时间, 标题)`，同一分钟只返回一次。
    ///
    /// 判据是「现在落在日程时间之后的 60 秒内」而不是「时:分完全相等」：
    /// Tick 每秒一次，秒数总会漂；只认整分相等会经常漏掉。提前不响，
    /// 过了这一分钟也不补响——本地日历没有系统级守护进程，App 没开着就收不到。
    pub fn due_reminders(&mut self, now: NaiveDateTime) -> Vec<(String, String)> {
        let today = now.date();
        let key_date = today.format("%Y-%m-%d").to_string();
        // 键里带“今天”：同一个每日日程在第二天还要再响一次，不能沿用昨天的键。
        // 同时把前几天的键丢掉，免得常年开着越攒越多。
        self.fired.retain(|key| key.starts_with(&key_date));
        let mut due = Vec::new();

        for event in &self.events {
            if !event.occurs_on(today) || event.title.trim().is_empty() {
                continue;
            }
            // 全天日程没有具体时刻，不参与到点提醒。
            if event.all_day {
                continue;
            }
            let Ok(time) = parse_time(&event.time) else {
                continue;
            };
            // 提前提醒：把窗口整体往前挪 `remind_minutes`。
            let lead = i64::from(event.remind_minutes) * 60;
            let elapsed = now
                .signed_duration_since(today.and_time(time))
                .num_seconds()
                + lead;
            if !(0..60).contains(&elapsed) {
                continue;
            }

            let key = format!(
                "{}|{}|{}|{}",
                key_date, event.time, event.title, event.remind_minutes
            );
            if self.fired.insert(key) {
                due.push((event.time.clone(), event.title.clone()));
            }
        }

        due
    }

    pub fn apply(&mut self, msg: Msg) {
        match msg {
            Msg::Previous => self.shift(-1),
            Msg::Next => self.shift(1),
            Msg::Today => {
                let today = Local::now().date_naive();
                self.month = first_of_month(today);
                self.selected = Some(today);
                self.editing = false;
            }
            Msg::Select(date) => {
                self.selected = Some(date);
                self.editing = false;
                // 点到上/下个月的灰字：顺手翻到那个月
                if date.month() != self.month.month() || date.year() != self.month.year() {
                    self.month = first_of_month(date);
                }
            }
            Msg::Add => {
                self.editing = true;
                self.editing_index = None;
                self.draft_title.clear();
                self.draft_time = "09:00".to_string();
                self.draft_end_time = "10:00".to_string();
                self.draft_all_day = false;
                self.draft_repeat = Repeat::None;
                self.draft_remind = 0;
                self.draft_timezone.clear();
                self.draft_location.clear();
                self.draft_notes.clear();
                self.draft_url.clear();
                self.draft_attendees.clear();
                self.draft_repeat_until.clear();
                self.draft_repeat_count.clear();
                self.draft_repeat_interval = "1".to_string();
            }
            Msg::EditEvent(index) => {
                if let Some(event) = self.events.get(index) {
                    self.editing = true;
                    self.editing_index = Some(index);
                    self.draft_title = event.title.clone();
                    self.draft_time = event.time.clone();
                    self.draft_end_time = event.end_time.clone();
                    self.draft_all_day = event.all_day || event.time.trim().is_empty();
                    self.draft_repeat = event.repeat;
                    self.draft_remind = event.remind_minutes;
                    self.draft_timezone = event.timezone.clone();
                    self.draft_location = event.location.clone();
                    self.draft_notes = event.notes.clone();
                    self.draft_url = event.url.clone();
                    self.draft_attendees = event.attendees.join(", ");
                    self.draft_repeat_until = event.repeat_until.clone().unwrap_or_default();
                    self.draft_repeat_count = event
                        .repeat_count
                        .map(|count| count.to_string())
                        .unwrap_or_default();
                    self.draft_repeat_interval = event.repeat_interval.max(1).to_string();
                }
            }
            Msg::TitleChanged(value) => self.draft_title = value,
            Msg::TimeChanged(value) => self.draft_time = value,
            Msg::EndTimeChanged(value) => self.draft_end_time = value,
            Msg::SetRepeat(repeat) => self.draft_repeat = repeat,
            Msg::TimezoneChanged(value) => self.draft_timezone = value,
            Msg::LocationChanged(value) => self.draft_location = value,
            Msg::NotesChanged(value) => self.draft_notes = value,
            Msg::UrlChanged(value) => self.draft_url = value,
            Msg::AttendeesChanged(value) => self.draft_attendees = value,
            Msg::RepeatUntilChanged(value) => self.draft_repeat_until = value,
            Msg::RepeatCountChanged(value) => self.draft_repeat_count = value,
            Msg::RepeatIntervalChanged(value) => self.draft_repeat_interval = value,
            Msg::ToggleAllDay => {
                self.draft_all_day = !self.draft_all_day;
                if !self.draft_all_day {
                    // 从「全天」切回定时：给一对可用的默认时间，别留空让用户猜。
                    if self.draft_time.trim().is_empty() {
                        self.draft_time = "09:00".to_string();
                    }
                    if self.draft_end_time.trim().is_empty() {
                        self.draft_end_time = "10:00".to_string();
                    }
                }
            }
            Msg::SaveEvent => {
                let title = self.draft_title.trim();
                if !title.is_empty() {
                    // 改一条已有日程时沿用它的起始日；否则在重复日程的某一次上点开，
                    // 一保存就会把整条系列的起点挪到这一次。
                    let date = self
                        .editing_index
                        .and_then(|index| self.events.get(index))
                        .map(|event| event.date.clone())
                        .unwrap_or_else(|| {
                            self.selected
                                .unwrap_or_else(|| Local::now().date_naive())
                                .format("%Y-%m-%d")
                                .to_string()
                        });
                    let mut time = self.draft_time.trim().to_string();
                    let mut end_time = self.draft_end_time.trim().to_string();
                    let all_day = self.draft_all_day || time.is_empty();
                    if all_day {
                        time.clear();
                        end_time.clear();
                    } else if !end_time.is_empty() {
                        // 结束时间必须晚于开始时间；写反了留在编辑态，别存进日历。
                        let valid = match (parse_time(&time), parse_time(&end_time)) {
                            (Ok(start), Ok(end)) => end > start,
                            _ => false,
                        };
                        if !valid {
                            self.editing = true;
                            self.error = Some(
                                crate::i18n::t(
                                    "结束时间要晚于开始时间，请检查后再存。",
                                    "The end time must be after the start time.",
                                )
                                .to_string(),
                            );
                            return;
                        }
                    }

                    let repeat_until = self.draft_repeat_until.trim().to_string();
                    let repeat_until =
                        if repeat_until.is_empty() || self.draft_repeat == Repeat::None {
                            None
                        } else {
                            match NaiveDate::parse_from_str(&repeat_until, "%Y-%m-%d") {
                                Ok(until) => {
                                    // 截止日早于第一次，等于整条系列一次都不出现，直接拦下。
                                    let start = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
                                        .unwrap_or_else(|_| Local::now().date_naive());
                                    if until < start {
                                        self.editing = true;
                                        self.error = Some(
                                        crate::i18n::t(
                                            "重复截止日不能早于日程当天。",
                                            "The repeat end date can't be before the event date.",
                                        )
                                        .to_string(),
                                    );
                                        return;
                                    }
                                    Some(until.format("%Y-%m-%d").to_string())
                                }
                                Err(_) => {
                                    self.editing = true;
                                    self.error = Some(
                                        crate::i18n::t(
                                            "重复截止日要写成 2026-12-31。",
                                            "The repeat end date must look like 2026-12-31.",
                                        )
                                        .to_string(),
                                    );
                                    return;
                                }
                            }
                        };
                    let repeat_count = self.draft_repeat_count.trim().to_string();
                    let repeat_count =
                        if repeat_count.is_empty() || self.draft_repeat == Repeat::None {
                            None
                        } else {
                            match repeat_count.parse::<u32>() {
                                Ok(count) if count > 0 => Some(count),
                                _ => {
                                    self.editing = true;
                                    self.error = Some(
                                        crate::i18n::t(
                                            "重复次数要是大于 0 的整数。",
                                            "Repeat count must be a whole number above zero.",
                                        )
                                        .to_string(),
                                    );
                                    return;
                                }
                            }
                        };
                    let repeat_interval = self.draft_repeat_interval.trim().to_string();
                    let repeat_interval = if self.draft_repeat == Repeat::None {
                        1
                    } else if repeat_interval.is_empty() {
                        1
                    } else {
                        match repeat_interval.parse::<u32>() {
                            Ok(interval) if (1..=999).contains(&interval) => interval,
                            _ => {
                                self.editing = true;
                                self.error = Some(
                                    crate::i18n::t(
                                        "重复间隔要是 1–999 的整数（1 = 每个周期）。",
                                        "Repeat interval must be a whole number from 1 to 999 (1 = every period).",
                                    )
                                    .to_string(),
                                );
                                return;
                            }
                        }
                    };
                    let attendees: Vec<String> = self
                        .draft_attendees
                        .split([',', '，', ';', '；'])
                        .map(|name| name.trim().to_string())
                        .filter(|name| !name.is_empty())
                        .collect();

                    let event = Event {
                        date,
                        title: title.to_string(),
                        time,
                        end_time,
                        all_day,
                        repeat: self.draft_repeat,
                        remind_minutes: if all_day { 0 } else { self.draft_remind },
                        timezone: self.draft_timezone.trim().to_string(),
                        location: self.draft_location.trim().to_string(),
                        notes: self.draft_notes.trim().to_string(),
                        url: self.draft_url.trim().to_string(),
                        attendees,
                        repeat_until,
                        repeat_count,
                        repeat_interval,
                    };
                    // 上一次的校验错误在这里清掉；写盘失败时 `save_events` 会重新填。
                    self.error = None;
                    match self.editing_index {
                        Some(index) if index < self.events.len() => {
                            self.events[index] = event;
                        }
                        _ => self.events.push(event),
                    }
                    self.events.sort_by(|a, b| {
                        (&a.date, &a.time, &a.title).cmp(&(&b.date, &b.time, &b.title))
                    });
                    self.save_events();
                }
                self.editing = false;
                self.editing_index = None;
            }
            Msg::CancelEvent => {
                self.editing = false;
                self.editing_index = None;
            }
            Msg::DeleteEvent(index) => {
                if index < self.events.len() {
                    self.events.remove(index);
                    self.save_events();
                }
            }
            Msg::ExportIcs => self.open_export_sheet(),
            Msg::ImportIcs => self.open_import_sheet(),
            Msg::SearchChanged(query) => {
                self.query = query;
                self.editing = false;
            }
            Msg::SetView(view) => {
                self.view = view;
                self.editing = false;
            }
            Msg::ToggleWeekStart => {
                self.week_start_sunday = !self.week_start_sunday;
                self.save_prefs();
                self.status = Some(if self.week_start_sunday {
                    crate::i18n::t("每周从周日开始", "Weeks start on Sunday").to_string()
                } else {
                    crate::i18n::t("每周从周一开始", "Weeks start on Monday").to_string()
                });
            }
            Msg::CycleRemind => {
                const STEPS: [u32; 6] = [0, 5, 10, 15, 30, 60];
                let index = STEPS
                    .iter()
                    .position(|step| *step == self.draft_remind)
                    .unwrap_or(0);
                self.draft_remind = STEPS[(index + 1) % STEPS.len()];
            }
            Msg::AddAt(time) => {
                self.editing = true;
                self.editing_index = None;
                self.draft_title.clear();
                self.draft_all_day = false;
                self.draft_repeat = Repeat::None;
                self.draft_remind = 0;
                self.draft_timezone.clear();
                self.draft_location.clear();
                self.draft_notes.clear();
                self.draft_url.clear();
                self.draft_attendees.clear();
                self.draft_repeat_until.clear();
                self.draft_repeat_count.clear();
                self.draft_repeat_interval = "1".to_string();
                self.draft_time = time.clone();
                // 结束时间给一小时，用户可以直接改。
                self.draft_end_time = parse_time(&time)
                    .map(|start| {
                        (start + chrono::Duration::hours(1))
                            .format("%H:%M")
                            .to_string()
                    })
                    .unwrap_or_default();
            }
            Msg::OpenDay(date) => {
                self.selected = Some(date);
                self.month = first_of_month(date);
                self.view = View::Day;
                self.editing = false;
            }
            // 面板消息由 app 侧先交给 `sheet_message`，这里只在窗口没面板时兜底。
            Msg::Sheet(_) => {}
        }
    }

    fn shift(&mut self, delta: i32) {
        match self.view {
            View::Day => {
                let base = self.selected.unwrap_or_else(|| Local::now().date_naive());
                let target = base + Duration::days(i64::from(delta));
                self.selected = Some(target);
                self.month = first_of_month(target);
                return;
            }
            View::Week => {
                let base = self.selected.unwrap_or_else(|| Local::now().date_naive());
                let target = base + Duration::days(7 * i64::from(delta));
                self.selected = Some(target);
                self.month = first_of_month(target);
                return;
            }
            View::Year => {
                let year = self.month.year() + delta;
                if let Some(first) = NaiveDate::from_ymd_opt(year, 1, 1) {
                    self.month = first;
                    self.selected = None;
                }
                return;
            }
            View::Month => {}
        }
        let total = self.month.year() * 12 + self.month.month0() as i32 + delta;
        let year = total.div_euclid(12);
        let month = total.rem_euclid(12) as u32 + 1;
        if let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) {
            self.month = first;
            self.selected = None;
        }
    }

    /// 周视图的第一天。以选中日为准；没选就落在当前月第一天所在周。
    /// 默认周一起始，可在标题栏切到周日起始。
    pub fn week_start(&self) -> NaiveDate {
        let base = self.selected.unwrap_or(self.month);
        let offset = if self.week_start_sunday {
            base.weekday().num_days_from_sunday() as i64
        } else {
            base.weekday().num_days_from_monday() as i64
        };
        base - Duration::days(offset)
    }

    pub fn week_days(&self) -> Vec<NaiveDate> {
        let start = self.week_start();
        (0..7).map(|day| start + Duration::days(day)).collect()
    }

    pub fn week_title(&self) -> String {
        let start = self.week_start();
        let end = start + Duration::days(6);
        if crate::i18n::english() {
            if start.month() == end.month() {
                format!(
                    "{} – {}, {}",
                    start.format("%b %d"),
                    end.format("%d"),
                    start.year()
                )
            } else {
                format!("{} – {}", start.format("%b %d"), end.format("%b %d, %Y"))
            }
        } else if start.month() == end.month() {
            format!("{}月{}日 – {}日", start.month(), start.day(), end.day())
        } else {
            format!(
                "{}月{}日 – {}月{}日",
                start.month(),
                start.day(),
                end.month(),
                end.day()
            )
        }
    }

    /// 6×7 的格子，从显示月份第一天所在周的第一天（周一或周日）开始。
    fn weeks(&self) -> Vec<Vec<NaiveDate>> {
        let offset = if self.week_start_sunday {
            self.month.weekday().num_days_from_sunday() as i64
        } else {
            self.month.weekday().num_days_from_monday() as i64
        };
        let start = self.month - Duration::days(offset);
        (0..6)
            .map(|week| {
                (0..7)
                    .map(|day| start + Duration::days((week * 7 + day) as i64))
                    .collect()
            })
            .collect()
    }

    pub fn title(&self) -> String {
        crate::i18n::t("日历", "Calendar").to_string()
    }

    /// 月网格上方的月份标题（窗口标题只用应用名，避免两处重复）。
    pub fn month_title(&self) -> String {
        if crate::i18n::english() {
            self.month.format("%B %Y").to_string()
        } else {
            format!("{}年{}月", self.month.year(), self.month.month())
        }
    }

    /// 当前视图的标题：日 → 「12月8日 周二」，年 → 「2026年」。
    pub fn view_title(&self) -> String {
        match self.view {
            View::Day => self
                .selected
                .unwrap_or(self.month)
                .format(if crate::i18n::english() {
                    "%A, %b %d"
                } else {
                    "%Y年%m月%d日"
                })
                .to_string(),
            View::Week => self.week_title(),
            View::Month => self.month_title(),
            View::Year => {
                if crate::i18n::english() {
                    format!("{}", self.month.year())
                } else {
                    format!("{}年", self.month.year())
                }
            }
        }
    }
}

fn selected_label(date: NaiveDate) -> String {
    if crate::i18n::english() {
        format!("{} selected", date.format("%b %d"))
    } else {
        format!("已选 {}月{}日", date.month(), date.day())
    }
}

fn first_of_month(date: NaiveDate) -> NaiveDate {
    NaiveDate::from_ymd_opt(date.year(), date.month(), 1).unwrap_or(date)
}

/// `09:30` 或 `09:30:00`；手写的 `9:30` 也认。
fn parse_time(text: &str) -> Result<NaiveTime, chrono::ParseError> {
    let text = text.trim();
    NaiveTime::parse_from_str(text, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(text, "%H:%M:%S"))
        .or_else(|_| NaiveTime::parse_from_str(text, "%k:%M"))
}

/// iCalendar 的 TEXT 转义：反斜杠、分号、逗号、换行都有含义，必须转义。
fn ics_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// 把本地日程写成一份最小可用的 iCalendar。
///
/// 重复日程用 RRULE 表达，而不是把未来几十次都展开：别的日历收到后
/// 仍能按自己的规则继续往后排，也不会因为导出时的“今天”把范围写死。
fn ics_text(events: &[Event]) -> String {
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let mut out = String::from(
        "BEGIN:VCALENDAR\r\n\
         VERSION:2.0\r\n\
         PRODID:-//Aqua DE//Calendar//EN\r\n\
         CALSCALE:GREGORIAN\r\n",
    );

    for (index, event) in events.iter().enumerate() {
        let Ok(start) = NaiveDate::parse_from_str(&event.date, "%Y-%m-%d") else {
            continue;
        };

        let mut lines: Vec<String> = Vec::new();
        if event.all_day || event.time.trim().is_empty() {
            lines.push(format!("DTSTART;VALUE=DATE:{}", start.format("%Y%m%d")));
            lines.push(format!(
                "DTEND;VALUE=DATE:{}",
                (start + Duration::days(1)).format("%Y%m%d")
            ));
        } else {
            let Ok(time) = parse_time(&event.time) else {
                continue;
            };
            // 有 TZID 就写墙上时间 + 时区名；没有就维持原来的浮动时间。
            let zone = if event.timezone.trim().is_empty() {
                String::new()
            } else {
                format!(";TZID={}", ics_escape(event.timezone.trim()))
            };
            lines.push(format!(
                "DTSTART{zone}:{}T{}",
                start.format("%Y%m%d"),
                time.format("%H%M%S")
            ));
            if !event.end_time.trim().is_empty() {
                if let Ok(end) = parse_time(&event.end_time) {
                    lines.push(format!(
                        "DTEND{zone}:{}T{}",
                        start.format("%Y%m%d"),
                        end.format("%H%M%S")
                    ));
                }
            }
        }

        out.push_str("BEGIN:VEVENT\r\n");
        out.push_str(&format!(
            "UID:aqua-{}-{}@aqua-de\r\n",
            start.format("%Y%m%d"),
            index
        ));
        out.push_str(&format!("DTSTAMP:{stamp}\r\n"));
        for line in lines {
            out.push_str(&line);
            out.push_str("\r\n");
        }
        out.push_str(&format!("SUMMARY:{}\r\n", ics_escape(&event.title)));
        if !event.location.trim().is_empty() {
            out.push_str(&format!("LOCATION:{}\r\n", ics_escape(&event.location)));
        }
        if !event.notes.trim().is_empty() {
            out.push_str(&format!("DESCRIPTION:{}\r\n", ics_escape(&event.notes)));
        }
        if !event.url.trim().is_empty() {
            out.push_str(&format!("URL:{}\r\n", ics_escape(&event.url)));
        }
        for attendee in &event.attendees {
            out.push_str(&format!(
                "ATTENDEE;CN={}:mailto:{}\r\n",
                ics_escape(attendee),
                attendee.trim_start_matches("mailto:")
            ));
        }
        if event.repeat != Repeat::None {
            let mut rule = match event.repeat {
                Repeat::None => String::new(),
                Repeat::Daily => "FREQ=DAILY".to_string(),
                Repeat::Weekly => "FREQ=WEEKLY".to_string(),
                Repeat::Weekdays => "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR".to_string(),
                Repeat::Monthly => "FREQ=MONTHLY".to_string(),
                Repeat::Yearly => "FREQ=YEARLY".to_string(),
            };
            if event.repeat_interval > 1 {
                rule.push_str(&format!(";INTERVAL={}", event.repeat_interval));
            }
            if let Some(until) = event
                .repeat_until
                .as_deref()
                .and_then(|text| NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok())
            {
                rule.push_str(&format!(";UNTIL={}T235959Z", until.format("%Y%m%d")));
            } else if let Some(count) = event.repeat_count {
                rule.push_str(&format!(";COUNT={count}"));
            }
            out.push_str(&format!("RRULE:{rule}\r\n"));
        }
        out.push_str("END:VEVENT\r\n");
    }

    out.push_str("END:VCALENDAR\r\n");
    out
}

/// 导入 ICS 时用的最小解析器：认 VEVENT 的 DTSTART / DTEND / SUMMARY /
/// RRULE / DURATION / LOCATION / DESCRIPTION / URL / ATTENDEE / TZID。
fn parse_ics(text: &str) -> Vec<Event> {
    let unfolded = unfold_ics(text);
    let mut events = Vec::new();
    let mut current: Option<Vec<(String, String, String)>> = None;
    let mut in_alarm = false;

    for line in unfolded.lines() {
        let line = line.trim_end_matches('\r');
        let upper = line.trim().to_ascii_uppercase();
        if upper == "BEGIN:VEVENT" {
            current = Some(Vec::new());
            in_alarm = false;
            continue;
        }
        if upper == "END:VEVENT" {
            if let Some(props) = current.take() {
                if let Some(event) = event_from_props(&props) {
                    events.push(event);
                }
            }
            in_alarm = false;
            continue;
        }
        if upper.starts_with("BEGIN:VALARM") {
            in_alarm = true;
            continue;
        }
        if upper.starts_with("END:VALARM") {
            in_alarm = false;
            continue;
        }
        if in_alarm {
            continue;
        }
        if let Some(props) = current.as_mut() {
            if let Some(property) = split_ics_property(line) {
                props.push(property);
            }
        }
    }

    events
}

/// RFC 5545 折行：以空格/制表符开头的行接在上一行后面。
fn unfold_ics(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            out.push_str(rest);
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        }
    }
    out
}

/// `DTSTART;TZID=Asia/Shanghai:20261208T090000` →
/// (`DTSTART`, `TZID=Asia/Shanghai`, 值)。
fn split_ics_property(line: &str) -> Option<(String, String, String)> {
    let (head, value) = line.split_once(':')?;
    let mut parts = head.split(';');
    let name = parts.next()?.trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let params = parts.collect::<Vec<_>>().join(";");
    Some((name, params, value.trim().to_string()))
}

fn event_from_props(props: &[(String, String, String)]) -> Option<Event> {
    let get = |name: &str| {
        props
            .iter()
            .rev()
            .find(|(key, _, _)| key == name)
            .map(|(_, _, value)| value.as_str())
    };
    let param = |name: &str, param_name: &str| {
        props
            .iter()
            .rev()
            .find(|(key, _, _)| key == name)
            .and_then(|(_, params, _)| {
                params
                    .split(';')
                    .find_map(|pair| pair.strip_prefix(param_name))
                    .map(|value| value.trim_start_matches('=').trim_matches('"').to_string())
            })
    };

    let start = get("DTSTART")?;
    let (date, start_time, all_day) = parse_ics_start(start)?;
    let end_time = get("DTEND")
        .and_then(|value| parse_ics_end(value, date))
        .or_else(|| {
            get("DURATION")
                .and_then(|value| duration_minutes(value))
                .and_then(|minutes| start_time.map(|time| time + Duration::minutes(minutes)))
                .map(|time| time.format("%H:%M").to_string())
        });

    let title = get("SUMMARY")
        .map(ics_unescape)
        .unwrap_or_default()
        .trim()
        .to_string();
    if title.is_empty() {
        return None;
    }

    let (repeat, repeat_until, repeat_count, repeat_interval) = get("RRULE")
        .map(parse_rrule_parts)
        .unwrap_or((Repeat::None, None, None, 1));
    let mut attendees: Vec<String> = props
        .iter()
        .filter(|(key, _, _)| key == "ATTENDEE")
        .map(|(_, _, value)| {
            value
                .trim()
                .trim_start_matches("mailto:")
                .trim_start_matches("MAILTO:")
                .to_string()
        })
        .filter(|value| !value.is_empty())
        .collect();
    attendees.dedup();

    Some(Event {
        date: date.format("%Y-%m-%d").to_string(),
        title,
        time: start_time
            .map(|time| time.format("%H:%M").to_string())
            .unwrap_or_default(),
        end_time: end_time.unwrap_or_default(),
        all_day,
        repeat,
        remind_minutes: 0,
        timezone: param("DTSTART", "TZID").unwrap_or_default(),
        location: get("LOCATION").map(ics_unescape).unwrap_or_default(),
        notes: get("DESCRIPTION").map(ics_unescape).unwrap_or_default(),
        url: get("URL").unwrap_or_default().to_string(),
        attendees,
        repeat_until,
        repeat_count,
        repeat_interval,
    })
}

fn parse_ics_start(value: &str) -> Option<(NaiveDate, Option<NaiveTime>, bool)> {
    let value = value.trim();
    if value.len() == 8 {
        let date = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        return Some((date, None, true));
    }

    let utc = value.ends_with('Z');
    let core = value.trim_end_matches('Z');
    let stamp = NaiveDateTime::parse_from_str(core, "%Y%m%dT%H%M%S").ok()?;
    let stamp = if utc {
        chrono::TimeZone::from_utc_datetime(&Local, &stamp).naive_local()
    } else {
        stamp
    };
    Some((stamp.date(), Some(stamp.time()), false))
}

fn parse_ics_end(value: &str, start: NaiveDate) -> Option<String> {
    let value = value.trim();
    if value.len() == 8 {
        // 全天日程的 DTEND 是“次日”，对本地模型没有意义。
        return None;
    }
    let core = value.trim_end_matches('Z');
    let stamp = NaiveDateTime::parse_from_str(core, "%Y%m%dT%H%M%S").ok()?;
    // 跨天日程没法用单日模型表达，结束时间留空。
    if stamp.date() != start {
        return None;
    }
    Some(stamp.time().format("%H:%M").to_string())
}

fn duration_minutes(value: &str) -> Option<i64> {
    let value = value.trim().to_ascii_uppercase();
    let rest = value.strip_prefix("PT")?;
    let mut minutes = 0i64;
    let mut number = String::new();
    for ch in rest.chars() {
        if ch.is_ascii_digit() {
            number.push(ch);
            continue;
        }
        let amount: i64 = number.parse().ok()?;
        number.clear();
        match ch {
            'H' => minutes += amount * 60,
            'M' => minutes += amount,
            _ => return None,
        }
    }
    if minutes == 0 { None } else { Some(minutes) }
}

fn parse_rrule_parts(value: &str) -> (Repeat, Option<String>, Option<u32>, u32) {
    let value = value.to_ascii_uppercase();
    let mut repeat = Repeat::None;
    let mut until = None;
    let mut count = None;
    let mut interval = 1u32;
    for part in value.split(';') {
        if let Some(freq) = part.strip_prefix("FREQ=") {
            repeat = match freq {
                "DAILY" => Repeat::Daily,
                "WEEKLY" => Repeat::Weekly,
                "MONTHLY" => Repeat::Monthly,
                "YEARLY" => Repeat::Yearly,
                _ => Repeat::None,
            };
        } else if let Some(stamp) = part.strip_prefix("UNTIL=") {
            // `20261231T235959Z` 或 `20261231`
            let date = stamp.get(0..8).unwrap_or(stamp);
            if let Ok(parsed) = NaiveDate::parse_from_str(date, "%Y%m%d") {
                until = Some(parsed.format("%Y-%m-%d").to_string());
            }
        } else if let Some(number) = part.strip_prefix("COUNT=") {
            count = number.parse::<u32>().ok().filter(|count| *count > 0);
        } else if let Some(number) = part.strip_prefix("INTERVAL=") {
            interval = number
                .parse::<u32>()
                .ok()
                .filter(|interval| (1..=999).contains(interval))
                .unwrap_or(1);
        }
    }
    if value.contains("BYDAY=MO,TU,WE,TH,FR") {
        repeat = Repeat::Weekdays;
    }
    (repeat, until, count, interval)
}

fn ics_unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            },
            other => out.push(other),
        }
    }
    out
}

fn same_event(a: &Event, b: &Event) -> bool {
    a.date == b.date && a.title == b.title && a.time == b.time && a.end_time == b.end_time
}

pub fn view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let today = Local::now().date_naive();

    let header = row![
        column![
            label(model.view_title(), TextStyle::Title2, aqua.palette.label),
            label(
                model
                    .selected
                    .map(selected_label)
                    .unwrap_or_else(|| crate::i18n::t("点一个日子", "Pick a day").to_string()),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ),
        ],
        aqua_ui::gap(Length::Fill, Length::Shrink),
        nav_button(app, "‹", Message::Calendar(id, Msg::Previous)),
        aqua_ui::gap(8.0, 0.0),
        nav_button(
            app,
            crate::i18n::t("今天", "Today"),
            Message::Calendar(id, Msg::Today),
        ),
        aqua_ui::gap(8.0, 0.0),
        nav_button(app, "›", Message::Calendar(id, Msg::Next)),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    // 视图切换、周起始、搜索、ICS 单独一行：挤在标题行会在 520 宽的窗口里溢出。
    let tools = row![
        nav_button(
            app,
            View::Day.label(),
            Message::Calendar(id, Msg::SetView(View::Day)),
        ),
        aqua_ui::gap(4.0, 0.0),
        nav_button(
            app,
            View::Week.label(),
            Message::Calendar(id, Msg::SetView(View::Week)),
        ),
        aqua_ui::gap(4.0, 0.0),
        nav_button(
            app,
            View::Month.label(),
            Message::Calendar(id, Msg::SetView(View::Month)),
        ),
        aqua_ui::gap(4.0, 0.0),
        nav_button(
            app,
            View::Year.label(),
            Message::Calendar(id, Msg::SetView(View::Year)),
        ),
        aqua_ui::gap(4.0, 0.0),
        nav_button(
            app,
            if model.week_start_sunday {
                crate::i18n::t("周日起", "Sun first")
            } else {
                crate::i18n::t("周一起", "Mon first")
            },
            Message::Calendar(id, Msg::ToggleWeekStart),
        ),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        text_input(crate::i18n::t("搜索日程", "Search events"), &model.query,)
            .on_input(move |query| Message::Calendar(id, Msg::SearchChanged(query)))
            .padding(Padding {
                top: 5.0,
                right: 8.0,
                bottom: 5.0,
                left: 8.0,
            })
            .size(12.0)
            .width(Length::Fixed(130.0)),
        aqua_ui::gap(6.0, 0.0),
        nav_button(
            app,
            crate::i18n::t("导入 ICS", "Import ICS"),
            Message::Calendar(id, Msg::ImportIcs),
        ),
        aqua_ui::gap(6.0, 0.0),
        nav_button(
            app,
            crate::i18n::t("导出 ICS", "Export ICS"),
            Message::Calendar(id, Msg::ExportIcs),
        ),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let weekday_names: [&str; 7] = if crate::i18n::english() {
        ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
    } else {
        ["一", "二", "三", "四", "五", "六", "日"]
    };
    // 周日起始时把周日挪到第一列，网格与表头才对得上。
    let weekday_names: Vec<&str> = if model.week_start_sunday {
        let mut names = weekday_names.to_vec();
        let sunday = names.pop().unwrap_or("Sun");
        names.insert(0, sunday);
        names
    } else {
        weekday_names.to_vec()
    };
    let weekdays: Vec<Element<'a, Message>> = weekday_names
        .into_iter()
        .map(|name| {
            container(label(
                name,
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ))
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .el()
        })
        .collect();

    let mut grid: Vec<Element<'a, Message>> = Vec::with_capacity(7);
    grid.push(row(weekdays).width(Length::Fill).el());
    for week in model.weeks() {
        let cells: Vec<Element<'a, Message>> = week
            .into_iter()
            .map(|date| day_cell(app, model, id, date, today))
            .collect();
        grid.push(row(cells).spacing(4.0).width(Length::Fill).el());
    }

    let calendar_pane = match model.view {
        View::Day => day_pane(app, model, id, today),
        View::Week => week_pane(app, model, id, today),
        View::Month => column(grid)
            .spacing(4.0)
            .width(Length::Fill)
            .height(Length::Fill)
            .el(),
        View::Year => year_pane(app, model, id, today),
    };

    let agenda_pane = container(agenda(app, model, id, model.selected.unwrap_or(today)))
        .width(Length::Fixed(236.0))
        .height(Length::Fill);

    let body = row![calendar_pane, aqua_ui::gap(18.0, 0.0), agenda_pane,]
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::Start);

    let pane = container(
        column![
            header,
            aqua_ui::gap(0.0, 6.0),
            tools,
            // 写盘失败不能只停在内存里：日历看起来保存成功、重启就丢
            // 。红色文字放在标题正下方，和 Finder 的横幅一致。
            if let Some(error) = &model.error {
                label(error.as_str(), TextStyle::Footnote, aqua.palette.red)
            } else if let Some(status) = &model.status {
                label(status.as_str(), TextStyle::Footnote, aqua.palette.accent)
            } else {
                label("", TextStyle::Footnote, aqua.palette.label_secondary)
            },
            aqua_ui::gap(0.0, 12.0),
            body,
        ]
        .height(Length::Fill),
    )
    .padding(24.0)
    .width(Length::Fill)
    .height(Length::Fill)
    .el();

    // 导入 / 导出的文件面板浮在日历上
    match model.sheet.as_ref() {
        Some(panel) => iced::widget::stack![
            pane,
            sheet::view(app, panel, id, move |msg| Message::Calendar(id, Msg::Sheet(msg)))
        ]
        .el(),
        None => pane,
    }
}

fn agenda<'a>(app: &App, model: &'a Model, id: u64, date: NaiveDate) -> Element<'a, Message> {
    let aqua = app.aqua;
    let events = model.events_on(date);
    let searching = !model.query.trim().is_empty();

    let header = row![
        label(
            if searching {
                crate::i18n::t("搜索结果", "Search Results")
            } else {
                crate::i18n::t("日程", "Events")
            },
            TextStyle::Headline,
            aqua.palette.label
        ),
        label(
            if searching {
                model.matching_events().len().to_string()
            } else if crate::i18n::english() {
                date.format("%b %d").to_string()
            } else {
                date.format("%m月%d日").to_string()
            },
            TextStyle::Footnote,
            aqua.palette.label_secondary
        ),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        nav_button(
            app,
            crate::i18n::t("＋ 新建", "＋ New"),
            Message::Calendar(id, Msg::Add)
        ),
    ]
    .spacing(8.0)
    .align_y(Alignment::Center);

    let mut body = column![].spacing(4.0).height(Length::Fill);
    if model.editing {
        let title = text_input(
            crate::i18n::t("事件标题", "Event title"),
            &model.draft_title,
        )
        .on_input(move |value| Message::Calendar(id, Msg::TitleChanged(value)))
        .padding(Padding {
            top: 5.0,
            right: 8.0,
            bottom: 5.0,
            left: 8.0,
        })
        .size(12.0);

        let mut form = column![title].spacing(4.0).width(Length::Fill);
        if model.draft_all_day {
            form = form.push(label(
                crate::i18n::t("全天（不占用具体时段）", "All day (no specific time)"),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ));
        } else {
            let start = text_input(
                crate::i18n::t("开始 09:00", "Start 09:00"),
                &model.draft_time,
            )
            .on_input(move |value| Message::Calendar(id, Msg::TimeChanged(value)))
            .padding(Padding {
                top: 5.0,
                right: 6.0,
                bottom: 5.0,
                left: 6.0,
            })
            .size(12.0)
            .width(Length::Fixed(86.0));
            let end = text_input(
                crate::i18n::t("结束 10:00", "End 10:00"),
                &model.draft_end_time,
            )
            .on_input(move |value| Message::Calendar(id, Msg::EndTimeChanged(value)))
            .padding(Padding {
                top: 5.0,
                right: 6.0,
                bottom: 5.0,
                left: 6.0,
            })
            .size(12.0)
            .width(Length::Fixed(86.0));

            form = form.push(
                row![
                    start,
                    label("–", TextStyle::Body, aqua.palette.label_secondary),
                    end
                ]
                .spacing(3.0)
                .align_y(Alignment::Center)
                .el(),
            );
        }

        form = form.push(
            row![
                label(
                    crate::i18n::t("重复", "Repeat"),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ),
                nav_button_owned(
                    app,
                    model.draft_repeat.label(),
                    Message::Calendar(id, Msg::SetRepeat(model.draft_repeat.next())),
                ),
            ]
            .spacing(6.0)
            .align_y(Alignment::Center)
            .el(),
        );

        form = form.push(form_input(
            app,
            crate::i18n::t("时区，如 Asia/Shanghai", "Time zone, e.g. Asia/Shanghai"),
            &model.draft_timezone,
            move |value| Message::Calendar(id, Msg::TimezoneChanged(value)),
        ));
        form = form.push(form_input(
            app,
            crate::i18n::t("地点", "Location"),
            &model.draft_location,
            move |value| Message::Calendar(id, Msg::LocationChanged(value)),
        ));
        form = form.push(form_input(
            app,
            crate::i18n::t("备注", "Notes"),
            &model.draft_notes,
            move |value| Message::Calendar(id, Msg::NotesChanged(value)),
        ));
        form = form.push(form_input(
            app,
            crate::i18n::t("URL", "URL"),
            &model.draft_url,
            move |value| Message::Calendar(id, Msg::UrlChanged(value)),
        ));
        form = form.push(form_input(
            app,
            crate::i18n::t("参与者，逗号分隔", "Attendees, comma separated"),
            &model.draft_attendees,
            move |value| Message::Calendar(id, Msg::AttendeesChanged(value)),
        ));

        if model.draft_repeat != Repeat::None {
            form = form.push(
                row![
                    form_input(
                        app,
                        crate::i18n::t("截止 2026-12-31", "Until 2026-12-31"),
                        &model.draft_repeat_until,
                        move |value| Message::Calendar(id, Msg::RepeatUntilChanged(value)),
                    ),
                    form_input(
                        app,
                        crate::i18n::t("次数", "Count"),
                        &model.draft_repeat_count,
                        move |value| Message::Calendar(id, Msg::RepeatCountChanged(value)),
                    ),
                ]
                .spacing(4.0)
                .el(),
            );
            form = form.push(form_input(
                app,
                crate::i18n::t("间隔（1 = 每次，2 = 隔一次）", "Interval (1 = every time)"),
                &model.draft_repeat_interval,
                move |value| Message::Calendar(id, Msg::RepeatIntervalChanged(value)),
            ));
        }

        // 全天日程不参与到点提醒，就不给这一行，省得设置了也不响。
        if !model.draft_all_day {
            let remind = if model.draft_remind == 0 {
                crate::i18n::t("准点", "On time").to_string()
            } else {
                crate::i18n::t_fmt(
                    "提前 {} 分钟",
                    "{} min before",
                    &[model.draft_remind.to_string()],
                )
            };
            form = form.push(
                row![
                    label(
                        crate::i18n::t("提醒", "Remind"),
                        TextStyle::Footnote,
                        aqua.palette.label_secondary,
                    ),
                    nav_button_owned(app, remind, Message::Calendar(id, Msg::CycleRemind)),
                ]
                .spacing(6.0)
                .align_y(Alignment::Center)
                .el(),
            );
        }

        form = form.push(
            row![
                nav_button(
                    app,
                    if model.draft_all_day {
                        crate::i18n::t("☑ 全天", "☑ All day")
                    } else {
                        crate::i18n::t("☐ 全天", "☐ All day")
                    },
                    Message::Calendar(id, Msg::ToggleAllDay),
                ),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                nav_button(
                    app,
                    crate::i18n::t("保存", "Save"),
                    Message::Calendar(id, Msg::SaveEvent)
                ),
                nav_button(
                    app,
                    crate::i18n::t("取消", "Cancel"),
                    Message::Calendar(id, Msg::CancelEvent)
                ),
            ]
            .spacing(5.0)
            .align_y(Alignment::Center)
            .el(),
        );

        // 高级字段一多，236 宽的侧栏会超出窗口高度；整块表单滚动，保存/取消
        // 永远够得着，而不是被底边裁掉。
        body = body.push(scrollable(form).height(Length::Fill).el());
    }

    if searching && !model.editing {
        let matches = model.matching_events();
        if matches.is_empty() {
            body = body.push(label(
                crate::i18n::t("没有匹配的日程。", "No matching events."),
                TextStyle::Footnote,
                aqua.palette.label_tertiary,
            ));
        } else {
            let rows: Vec<Element<'a, Message>> = matches
                .iter()
                .map(|(index, event)| {
                    let parsed = NaiveDate::parse_from_str(&event.date, "%Y-%m-%d").ok();
                    let date_label = parsed
                        .map(|date| {
                            if crate::i18n::english() {
                                date.format("%b %d").to_string()
                            } else {
                                date.format("%m月%d日").to_string()
                            }
                        })
                        .unwrap_or_else(|| event.date.clone());
                    let jump_to = parsed.unwrap_or(date);
                    row![
                        container(
                            column![
                                label(date_label, TextStyle::Caption, aqua.palette.label_secondary),
                                label(
                                    event.time_label(),
                                    TextStyle::Caption,
                                    aqua.palette.label_tertiary
                                ),
                            ]
                            .spacing(1.0)
                        )
                        .width(Length::Fixed(86.0))
                        .el(),
                        mouse_area(
                            container(label(
                                event.title.as_str(),
                                TextStyle::Body,
                                aqua.palette.label
                            ))
                            .width(Length::Fill),
                        )
                        .on_press(Message::Calendar(id, Msg::Select(jump_to)))
                        .el(),
                        mouse_area(label("×", TextStyle::Body, aqua.palette.label_tertiary))
                            .on_press(Message::Calendar(id, Msg::DeleteEvent(*index))),
                    ]
                    .spacing(6.0)
                    .align_y(Alignment::Center)
                    .width(Length::Fill)
                    .el()
                })
                .collect();
            body = body.push(
                scrollable(column(rows).spacing(3.0))
                    .height(Length::Fill)
                    .el(),
            );
        }
    } else if events.is_empty() && !model.editing {
        body = body.push(label(
            crate::i18n::t("这一天还没有事件。", "No events on this day."),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
    } else {
        let rows: Vec<Element<'a, Message>> = events
            .iter()
            .map(|(index, event)| {
                let mut when = column![label(
                    event.time_label(),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                )]
                .spacing(1.0)
                .width(Length::Fixed(86.0));
                if event.repeat != Repeat::None {
                    when = when.push(label(
                        event.repeat.label(),
                        TextStyle::Caption,
                        aqua.palette.accent,
                    ));
                }
                let mut title_column = column![label(
                    event.title.as_str(),
                    TextStyle::Body,
                    aqua.palette.label
                )]
                .spacing(1.0)
                .width(Length::Fill);
                if !event.location.trim().is_empty() {
                    title_column = title_column.push(label(
                        format!("{} {}", crate::i18n::t("地点", "At"), event.location),
                        TextStyle::Caption,
                        aqua.palette.label_secondary,
                    ));
                }
                if !event.notes.trim().is_empty() {
                    title_column = title_column.push(label(
                        event.notes.as_str(),
                        TextStyle::Caption,
                        aqua.palette.label_tertiary,
                    ));
                }
                row![
                    container(when).el(),
                    mouse_area(container(title_column).width(Length::Fill))
                        .on_press(Message::Calendar(id, Msg::EditEvent(*index)))
                        .el(),
                    mouse_area(label("×", TextStyle::Body, aqua.palette.label_tertiary))
                        .on_press(Message::Calendar(id, Msg::DeleteEvent(*index))),
                ]
                .spacing(6.0)
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .el()
            })
            .collect();
        body = body.push(
            scrollable(column(rows).spacing(3.0))
                .height(Length::Fill)
                .el(),
        );
    }

    container(column![header, aqua_ui::gap(0.0, 6.0), body])
        .height(Length::Fill)
        .width(Length::Fill)
        .el()
}

/// 表单里的小输入框：宽度跟着侧栏走，字号比正文小一号。
fn form_input<'a>(
    _app: &App,
    placeholder: &'a str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    text_input(placeholder, value)
        .on_input(on_input)
        .padding(Padding {
            top: 5.0,
            right: 8.0,
            bottom: 5.0,
            left: 8.0,
        })
        .size(12.0)
        .width(Length::Fill)
        .el()
}

fn nav_button<'a>(app: &App, text: &'a str, message: Message) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(
        container(label(text, TextStyle::Body, aqua.palette.label))
            .padding(Padding {
                top: 5.0,
                right: 12.0,
                bottom: 5.0,
                left: 12.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: aqua_ui::glass::rounded_corners(8.0, false),
                ..container::Style::default()
            }),
    )
    .on_press(message)
    .el()
}

/// 和 `nav_button` 一样，只是文案来自运行时（重复规则的名字）。
fn nav_button_owned<'a>(app: &App, text: String, message: Message) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(
        container(label(text, TextStyle::Body, aqua.palette.label))
            .padding(Padding {
                top: 5.0,
                right: 12.0,
                bottom: 5.0,
                left: 12.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: aqua_ui::glass::rounded_corners(8.0, false),
                ..container::Style::default()
            }),
    )
    .on_press(message)
    .el()
}

/// 周视图：7 列，每列一天；事件只显示时间+标题，点一天回到右侧议程。
/// 日视图：24 小时时间轴。点整点直接在那一刻新建日程，点日程改它。
///
/// 全天日程单独放在顶部，不占小时格——和 macOS 日视图一致。
fn day_pane<'a>(app: &App, model: &'a Model, id: u64, today: NaiveDate) -> Element<'a, Message> {
    let aqua = app.aqua;
    let date = model.selected.unwrap_or(today);
    let events = model.events_on(date);
    let (all_day, timed): (Vec<_>, Vec<_>) = events
        .into_iter()
        .partition(|(_, event)| event.all_day || event.time.trim().is_empty());

    let mut rows: Vec<Element<'a, Message>> = Vec::new();

    if !all_day.is_empty() {
        let mut chips: Vec<Element<'a, Message>> = vec![
            label(
                crate::i18n::t("全天", "All day"),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            )
            .into(),
        ];
        for (index, event) in all_day {
            chips.push(event_chip(
                app,
                id,
                index,
                &event.title,
                aqua.palette.fill_secondary,
            ));
        }
        rows.push(
            container(
                row![
                    container(label("—", TextStyle::Caption, aqua.palette.label_secondary))
                        .width(Length::Fixed(44.0)),
                    column(chips).spacing(3.0).width(Length::Fill),
                ]
                .spacing(6.0)
                .width(Length::Fill),
            )
            .padding(Padding {
                top: 2.0,
                right: 0.0,
                bottom: 6.0,
                left: 0.0,
            })
            .width(Length::Fill)
            .el(),
        );
    }

    for hour in 0..24u32 {
        let label_text = format!("{hour:02}:00");
        let mut chips: Vec<Element<'a, Message>> = Vec::new();
        for (index, event) in &timed {
            let Ok(time) = parse_time(&event.time) else {
                continue;
            };
            if time.format("%H").to_string() != format!("{hour:02}") {
                continue;
            }
            chips.push(event_chip(
                app,
                id,
                *index,
                &format!("{} · {}", event.time, event.title),
                aqua.palette.accent,
            ));
        }

        let gutter = mouse_area(
            container(label(
                label_text,
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ))
            .width(Length::Fixed(44.0))
            .height(Length::Fixed(26.0))
            .align_y(Alignment::Center),
        )
        .on_press(Message::Calendar(id, Msg::AddAt(format!("{hour:02}:00"))))
        .interaction(iced::mouse::Interaction::Pointer)
        .el();

        rows.push(
            row![
                gutter,
                container(column(chips).spacing(3.0))
                    .width(Length::Fill)
                    .height(Length::Fixed(26.0))
                    .style(move |_theme| container::Style {
                        border: iced::Border {
                            color: aqua.palette.separator,
                            width: 0.0,
                            radius: 0.0.into(),
                        },
                        ..container::Style::default()
                    }),
            ]
            .spacing(6.0)
            .width(Length::Fill)
            .align_y(Alignment::Start)
            .el(),
        );
    }

    scrollable(column(rows).spacing(1.0).width(Length::Fill))
        .height(Length::Fill)
        .el()
}

/// 年视图：12 个迷你月历，点某天直接进日视图。
fn year_pane<'a>(app: &App, model: &'a Model, id: u64, today: NaiveDate) -> Element<'a, Message> {
    let mut rows: Vec<Element<'a, Message>> = Vec::new();
    let months: Vec<u32> = (1..=12).collect();
    for chunk in months.chunks(4) {
        let cells: Vec<Element<'a, Message>> = chunk
            .iter()
            .map(|month| mini_month(app, model, id, model.month.year(), *month, today))
            .collect();
        rows.push(row(cells).spacing(10.0).width(Length::Fill).el());
    }
    scrollable(column(rows).spacing(10.0).width(Length::Fill))
        .height(Length::Fill)
        .el()
}

/// 年视图里的一格：月份标题 + 6×7 的日号，日号上有日程就点一个点。
fn mini_month<'a>(
    app: &App,
    model: &'a Model,
    id: u64,
    year: i32,
    month: u32,
    today: NaiveDate,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return aqua_ui::gap(0.0, 0.0).el();
    };
    let offset = if model.week_start_sunday {
        first.weekday().num_days_from_sunday() as i64
    } else {
        first.weekday().num_days_from_monday() as i64
    };
    let start = first - Duration::days(offset);

    let title = if crate::i18n::english() {
        first.format("%B").to_string()
    } else {
        format!("{month}月")
    };

    let mut grid: Vec<Element<'a, Message>> = Vec::new();
    for week in 0..6i64 {
        let mut cells: Vec<Element<'a, Message>> = Vec::new();
        for day in 0..7i64 {
            let date = start + Duration::days(week * 7 + day);
            let in_month = date.month() == month;
            let selected = model.selected == Some(date);
            let is_today = date == today;
            let has_events = model.events.iter().any(|event| event.occurs_on(date));
            let color = if selected {
                aqua.palette.label_on_accent
            } else if !in_month {
                aqua.palette.label_secondary
            } else if is_today {
                aqua.palette.accent
            } else {
                aqua.palette.label
            };
            let text = if has_events {
                format!("{}·", date.day())
            } else {
                date.day().to_string()
            };
            cells.push(
                mouse_area(
                    container(label(text, TextStyle::Caption, color))
                        .width(Length::Fill)
                        .height(Length::Fixed(16.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_theme| container::Style {
                            background: selected
                                .then(|| aqua_ui::glass::solid(aqua.palette.accent)),
                            border: aqua_ui::glass::rounded_corners(4.0, false),
                            ..container::Style::default()
                        }),
                )
                .on_press(Message::Calendar(id, Msg::OpenDay(date)))
                .interaction(iced::mouse::Interaction::Pointer)
                .el(),
            );
        }
        grid.push(row(cells).width(Length::Fill).spacing(1.0).el());
    }

    container(
        column![
            label(title, TextStyle::Footnote, aqua.palette.label),
            column(grid).spacing(1.0).width(Length::Fill),
        ]
        .spacing(4.0)
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding(Padding {
        top: 6.0,
        right: 6.0,
        bottom: 6.0,
        left: 6.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
        border: aqua_ui::glass::rounded_corners(8.0, false),
        ..container::Style::default()
    })
    .el()
}

/// 日视图里的一颗日程：点一下打开编辑。
fn event_chip<'a>(
    app: &App,
    id: u64,
    index: usize,
    title: &str,
    color: Color,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let text = title.to_string();
    mouse_area(
        container(label(text, TextStyle::Caption, aqua.palette.label))
            .width(Length::Fill)
            .padding(Padding {
                top: 2.0,
                right: 6.0,
                bottom: 2.0,
                left: 6.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(color)),
                border: aqua_ui::glass::rounded_corners(4.0, false),
                ..container::Style::default()
            }),
    )
    .on_press(Message::Calendar(id, Msg::EditEvent(index)))
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

fn week_pane<'a>(app: &App, model: &'a Model, id: u64, today: NaiveDate) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut columns: Vec<Element<'a, Message>> = Vec::with_capacity(7);

    for date in model.week_days() {
        let selected = model.selected == Some(date);
        let is_today = date == today;
        let weekday = if crate::i18n::english() {
            date.format("%a").to_string()
        } else {
            ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
                [date.weekday().num_days_from_monday() as usize]
                .to_string()
        };
        let header = container(
            column![
                label(
                    weekday,
                    TextStyle::Caption,
                    if is_today {
                        aqua.palette.accent
                    } else {
                        aqua.palette.label_secondary
                    },
                ),
                label(
                    date.day().to_string(),
                    TextStyle::Title3,
                    if is_today {
                        aqua.palette.accent
                    } else {
                        aqua.palette.label
                    },
                ),
            ]
            .spacing(1.0),
        )
        .padding(Padding {
            top: 3.0,
            right: 4.0,
            bottom: 3.0,
            left: 4.0,
        });

        let mut children: Vec<Element<'a, Message>> = vec![header.el()];
        let events = model.events_on(date);
        for (_, event) in events.iter().take(6) {
            children.push(
                mouse_area(
                    container(
                        column![
                            label(
                                event.time_label(),
                                TextStyle::Caption,
                                aqua.palette.label_secondary,
                            ),
                            label(event.title.as_str(), TextStyle::Caption, aqua.palette.label),
                        ]
                        .spacing(0.0)
                        .width(Length::Fill),
                    )
                    .padding(Padding {
                        top: 2.0,
                        right: 3.0,
                        bottom: 2.0,
                        left: 3.0,
                    })
                    .width(Length::Fill)
                    .style(move |_theme| container::Style {
                        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                        border: iced::Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: 4.0.into(),
                        },
                        ..container::Style::default()
                    }),
                )
                .on_press(Message::Calendar(id, Msg::Select(date)))
                .el(),
            );
        }
        if events.len() > 6 {
            children.push(label(
                format!("+{}", events.len() - 6),
                TextStyle::Caption,
                aqua.palette.label_tertiary,
            ));
        }

        columns.push(
            container(column(children).spacing(3.0))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    top: 2.0,
                    right: 2.0,
                    bottom: 2.0,
                    left: 2.0,
                })
                .style(move |_theme| container::Style {
                    background: selected.then(|| aqua_ui::glass::solid(aqua.palette.selection)),
                    border: iced::Border {
                        color: if is_today {
                            aqua.palette.accent
                        } else {
                            Color::TRANSPARENT
                        },
                        width: if is_today { 1.0 } else { 0.0 },
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                })
                .el(),
        );
    }

    row(columns)
        .spacing(4.0)
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
}

fn day_cell<'a>(
    app: &App,
    model: &Model,
    id: u64,
    date: NaiveDate,
    today: NaiveDate,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let in_month = date.month() == model.month.month() && date.year() == model.month.year();
    let selected = model.selected == Some(date);
    let is_today = date == today;

    let ink = if selected {
        aqua.palette.label_on_accent
    } else if in_month {
        aqua.palette.label
    } else {
        aqua.palette.label_tertiary
    };

    let fill = if selected {
        Some(aqua_ui::glass::solid(aqua.palette.accent))
    } else if is_today {
        Some(aqua_ui::glass::solid(aqua.palette.fill_secondary))
    } else {
        None
    };

    let has_event = model.events.iter().any(|event| event.occurs_on(date));

    let day = column![
        label(format!("{}", date.day()), TextStyle::Body, ink),
        if has_event {
            label("•", TextStyle::Caption, ink)
        } else {
            label(" ", TextStyle::Caption, Color::TRANSPARENT)
        },
    ]
    .spacing(0.0)
    .align_x(Alignment::Center);

    mouse_area(
        container(day)
            .width(Length::Fill)
            .height(Length::Fixed(54.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: fill,
                border: aqua_ui::glass::rounded_corners(10.0, false),
                ..container::Style::default()
            }),
    )
    .on_press(Message::Calendar(id, Msg::Select(date)))
    .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model_for(month: NaiveDate) -> Model {
        Model {
            month,
            selected: None,
            events: Vec::new(),
            editing: false,
            draft_title: String::new(),
            draft_time: String::new(),
            draft_end_time: String::new(),
            draft_all_day: false,
            draft_repeat: Repeat::None,
            editing_index: None,
            persist: false,
            error: None,
            status: None,
            fired: std::collections::HashSet::new(),
            query: String::new(),
            view: View::Month,
            week_start_sunday: false,
            persist_prefs: false,
            draft_remind: 0,
            draft_timezone: String::new(),
            draft_location: String::new(),
            draft_notes: String::new(),
            draft_url: String::new(),
            draft_attendees: String::new(),
            draft_repeat_until: String::new(),
            draft_repeat_count: String::new(),
            draft_repeat_interval: "1".to_string(),
            sheet: None,
        }
    }

    /// 新建日程只要动过输入就算草稿；空表单、编辑已有条目不算。
    #[test]
    fn draft_only_counts_when_something_was_typed() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.draft_time = "09:00".to_string();
        model.draft_end_time = "10:00".to_string();

        model.editing = true;
        assert!(!model.has_draft(), "刚点「新建」还没输入，不该拦关窗");

        model.draft_title = "评审".to_string();
        assert!(model.has_draft());

        model.discard_draft();
        assert!(!model.editing);
        assert!(!model.has_draft());
        assert!(model.draft_title.is_empty(), "放弃后草稿要清干净");

        // 编辑已有条目：原条目仍在盘上，关窗不丢东西，不算草稿
        model.editing = true;
        model.editing_index = Some(0);
        model.draft_title = "改个名".to_string();
        assert!(!model.has_draft());
    }

    #[test]
    fn week_view_starts_on_monday_and_shifts_seven_days() {        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 9).unwrap());
        model.view = View::Week;

        assert_eq!(
            model.week_start(),
            NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
            "2026-12-09 是周三，周一应是 12-07"
        );
        assert_eq!(model.week_days().len(), 7);

        model.apply(Msg::Next);
        assert_eq!(
            model.selected,
            Some(NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()),
            "周视图翻页要挪 7 天"
        );
    }

    #[test]
    fn day_and_year_views_shift_by_a_day_and_a_year() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 9).unwrap());
        model.view = View::Day;
        model.apply(Msg::Next);
        assert_eq!(
            model.selected,
            Some(NaiveDate::from_ymd_opt(2026, 12, 10).unwrap()),
            "日视图往后一天"
        );
        model.apply(Msg::Previous);
        assert_eq!(
            model.selected,
            Some(NaiveDate::from_ymd_opt(2026, 12, 9).unwrap())
        );

        model.view = View::Year;
        model.apply(Msg::Next);
        assert_eq!(model.month.year(), 2027, "年视图往后一年");
        assert_eq!(model.month.month(), 1, "落到那年 1 月");
        model.apply(Msg::Previous);
        assert_eq!(model.month.year(), 2026);
    }

    #[test]
    fn weeks_can_start_on_sunday() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 9).unwrap());
        assert_eq!(
            model.week_start(),
            NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
            "默认周一起"
        );

        model.apply(Msg::ToggleWeekStart);
        assert!(model.week_start_sunday);
        assert_eq!(
            model.week_start(),
            NaiveDate::from_ymd_opt(2026, 12, 6).unwrap(),
            "切到周日起后，12-09 所在周从 12-06 开始"
        );
        assert_eq!(
            model.weeks()[0][0].weekday(),
            chrono::Weekday::Sun,
            "月网格第一列也要变成周日"
        );
    }

    #[test]
    fn a_reminder_can_fire_ten_minutes_early() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.events.push(Event {
            date: "2026-12-05".to_string(),
            title: "出发".to_string(),
            time: "09:30".to_string(),
            end_time: String::new(),
            all_day: false,
            repeat: Repeat::None,
            remind_minutes: 10,
            ..Event::blank()
        });
        let day = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();

        assert!(
            model
                .due_reminders(day.and_hms_opt(9, 19, 0).unwrap())
                .is_empty(),
            "还没到提前量不响"
        );
        assert_eq!(
            model.due_reminders(day.and_hms_opt(9, 20, 0).unwrap()),
            vec![("09:30".to_string(), "出发".to_string())]
        );
        assert!(
            model
                .due_reminders(day.and_hms_opt(9, 30, 0).unwrap())
                .is_empty(),
            "同一分钟不能重复弹"
        );
    }

    #[test]
    fn clicking_an_hour_drafts_an_event_at_that_time() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 9).unwrap());
        model.apply(Msg::AddAt("14:00".to_string()));
        assert!(model.editing);
        assert_eq!(model.draft_time, "14:00");
        assert_eq!(model.draft_end_time, "15:00", "默认给一小时");
    }

    #[test]
    fn search_matches_title_time_and_date() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.events = vec![
            Event {
                date: "2026-12-08".to_string(),
                title: "项目评审".to_string(),
                time: "09:00".to_string(),
                end_time: "10:00".to_string(),
                all_day: false,
                repeat: Repeat::None,
                remind_minutes: 0,
                ..Event::blank()
            },
            Event {
                date: "2026-12-09".to_string(),
                title: "体检".to_string(),
                time: "14:30".to_string(),
                end_time: String::new(),
                all_day: false,
                repeat: Repeat::None,
                remind_minutes: 0,
                ..Event::blank()
            },
        ];

        model.query = "评审".to_string();
        assert_eq!(model.matching_events().len(), 1);
        assert_eq!(model.matching_events()[0].1.title, "项目评审");

        model.query = "12-09".to_string();
        assert_eq!(model.matching_events()[0].1.title, "体检");

        model.query = "14:30".to_string();
        assert_eq!(model.matching_events()[0].1.title, "体检");
    }

    #[test]
    fn shifting_months_wraps_the_year() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.apply(Msg::Next);
        assert_eq!(model.month, NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
        model.apply(Msg::Previous);
        assert_eq!(model.month, NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
    }

    #[test]
    fn weeks_start_on_monday_and_cover_the_month() {
        let model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        let weeks = model.weeks();
        assert_eq!(weeks.len(), 6);
        assert_eq!(weeks[0][0].weekday(), chrono::Weekday::Mon);
        assert!(weeks.iter().flatten().any(|date| *date == model.month));
        assert!(weeks.iter().flatten().any(|date| date.day() == 31));
    }

    #[test]
    fn selecting_an_outside_day_turns_the_page() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        let outside = NaiveDate::from_ymd_opt(2027, 1, 2).unwrap();
        model.apply(Msg::Select(outside));
        assert_eq!(model.month, NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
        assert_eq!(model.selected, Some(outside));
    }

    #[test]
    fn events_are_grouped_by_the_selected_day() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 4).unwrap());
        model.draft_title = "评审".to_string();
        model.draft_time = "10:30".to_string();
        model.apply(Msg::SaveEvent);
        assert_eq!(model.events.len(), 1);
        assert_eq!(model.events[0].title, "评审");
        assert_eq!(
            model
                .events_on(NaiveDate::from_ymd_opt(2026, 12, 4).unwrap())
                .len(),
            1
        );
        model.apply(Msg::DeleteEvent(0));
        assert!(model.events.is_empty());
    }

    #[test]
    fn a_reminder_fires_once_inside_its_minute() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.events.push(Event {
            date: "2026-12-05".to_string(),
            title: "评审".to_string(),
            time: "09:30".to_string(),
            end_time: String::new(),
            all_day: false,
            repeat: Repeat::None,
            remind_minutes: 0,
            ..Event::blank()
        });

        assert!(
            model
                .due_reminders(day.and_hms_opt(9, 29, 59).unwrap())
                .is_empty(),
            "提前一秒不能响"
        );
        assert_eq!(
            model.due_reminders(day.and_hms_opt(9, 30, 0).unwrap()),
            vec![("09:30".to_string(), "评审".to_string())]
        );
        assert!(
            model
                .due_reminders(day.and_hms_opt(9, 30, 30).unwrap())
                .is_empty(),
            "同一分钟里 Tick 每秒一次，不能重复弹"
        );
        assert!(
            model
                .due_reminders(day.and_hms_opt(9, 31, 0).unwrap())
                .is_empty(),
            "过了这一分钟不再补响"
        );
    }

    #[test]
    fn reminders_ignore_other_days_and_bad_times() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.events.push(Event {
            date: "2026-12-06".to_string(),
            title: "明天".to_string(),
            time: "09:30".to_string(),
            end_time: String::new(),
            all_day: false,
            repeat: Repeat::None,
            remind_minutes: 0,
            ..Event::blank()
        });
        model.events.push(Event {
            date: "2026-12-05".to_string(),
            title: "坏时间".to_string(),
            time: "上午".to_string(),
            end_time: String::new(),
            all_day: false,
            repeat: Repeat::None,
            remind_minutes: 0,
            ..Event::blank()
        });

        assert!(
            model
                .due_reminders(day.and_hms_opt(9, 30, 0).unwrap())
                .is_empty()
        );
    }

    /// 旧版 calendar.json 只有 date/title/time，新字段必须能缺省读进来。
    #[test]
    fn old_events_without_end_time_still_load() {
        let event: Event =
            serde_json::from_str(r#"{"date":"2026-12-05","title":"旧日程","time":"09:30"}"#)
                .expect("旧格式要能反序列化");
        assert_eq!(event.end_time, "");
        assert!(!event.all_day);
        assert_eq!(event.repeat, Repeat::None);
        assert_eq!(event.time_label(), "09:30");
    }

    #[test]
    fn a_weekly_event_appears_on_every_matching_weekday() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.events.push(Event {
            date: "2026-12-07".to_string(),
            title: "周会".to_string(),
            time: "10:00".to_string(),
            end_time: "10:30".to_string(),
            all_day: false,
            repeat: Repeat::Weekly,
            remind_minutes: 0,
            ..Event::blank()
        });

        let first = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        let next_week = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let tuesday = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        assert_eq!(model.events_on(first).len(), 1);
        assert_eq!(
            model.events_on(next_week).len(),
            1,
            "下周同一星期几也要出现"
        );
        assert!(model.events_on(tuesday).is_empty());
        assert!(
            model
                .events_on(NaiveDate::from_ymd_opt(2026, 12, 6).unwrap())
                .is_empty(),
            "起始日之前不能出现"
        );
    }

    #[test]
    fn a_weekday_event_skips_the_weekend() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.events.push(Event {
            date: "2026-12-07".to_string(),
            title: "上班".to_string(),
            time: "09:00".to_string(),
            end_time: String::new(),
            all_day: false,
            repeat: Repeat::Weekdays,
            remind_minutes: 0,
            ..Event::blank()
        });

        assert_eq!(
            model
                .events_on(NaiveDate::from_ymd_opt(2026, 12, 8).unwrap())
                .len(),
            1,
            "周二要出现"
        );
        assert!(
            model
                .events_on(NaiveDate::from_ymd_opt(2026, 12, 12).unwrap())
                .is_empty(),
            "周六不出现"
        );
        assert_eq!(
            model
                .events_on(NaiveDate::from_ymd_opt(2026, 12, 14).unwrap())
                .len(),
            1,
            "下周一要出现"
        );
    }

    #[test]
    fn a_yearly_event_returns_on_the_same_date_next_year() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.events.push(Event {
            date: "2026-12-25".to_string(),
            title: "圣诞".to_string(),
            time: String::new(),
            end_time: String::new(),
            all_day: true,
            repeat: Repeat::Yearly,
            remind_minutes: 0,
            ..Event::blank()
        });

        assert_eq!(
            model
                .events_on(NaiveDate::from_ymd_opt(2027, 12, 25).unwrap())
                .len(),
            1
        );
        assert!(
            model
                .events_on(NaiveDate::from_ymd_opt(2027, 12, 24).unwrap())
                .is_empty()
        );
    }

    #[test]
    fn a_monthly_event_skips_months_without_that_day() {
        let model_day = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        let model = Model {
            events: vec![Event {
                date: "2027-01-31".to_string(),
                title: "月底结算".to_string(),
                time: String::new(),
                end_time: String::new(),
                all_day: true,
                repeat: Repeat::Monthly,
                remind_minutes: 0,
                ..Event::blank()
            }],
            ..model_for(model_day)
        };

        assert_eq!(
            model
                .events_on(NaiveDate::from_ymd_opt(2027, 1, 31).unwrap())
                .len(),
            1
        );
        assert!(
            model
                .events_on(NaiveDate::from_ymd_opt(2027, 2, 28).unwrap())
                .is_empty(),
            "2 月没有 31 日，不能挤到 28 日"
        );
        assert_eq!(
            model
                .events_on(NaiveDate::from_ymd_opt(2027, 3, 31).unwrap())
                .len(),
            1
        );
    }

    #[test]
    fn ics_export_writes_dates_recurrence_and_escaped_titles() {
        let events = vec![
            Event {
                date: "2026-12-25".to_string(),
                title: "圣诞, 聚会; 交换礼物".to_string(),
                time: String::new(),
                end_time: String::new(),
                all_day: true,
                repeat: Repeat::None,
                remind_minutes: 0,
                ..Event::blank()
            },
            Event {
                date: "2026-12-07".to_string(),
                title: "周会".to_string(),
                time: "10:00".to_string(),
                end_time: "10:30".to_string(),
                all_day: false,
                repeat: Repeat::Weekly,
                remind_minutes: 0,
                ..Event::blank()
            },
        ];

        let text = ics_text(&events);
        assert!(text.starts_with("BEGIN:VCALENDAR\r\n"));
        assert!(text.trim_end().ends_with("END:VCALENDAR"));
        assert!(text.contains("DTSTART;VALUE=DATE:20261225\r\n"));
        assert!(
            text.contains("DTEND;VALUE=DATE:20261226\r\n"),
            "全天日程的结束日期是次日（iCalendar 用排他结束）"
        );
        assert!(text.contains("DTSTART:20261207T100000\r\n"));
        assert!(text.contains("DTEND:20261207T103000\r\n"));
        assert!(text.contains("RRULE:FREQ=WEEKLY\r\n"));
        assert!(
            text.contains("SUMMARY:圣诞\\, 聚会\\; 交换礼物\r\n"),
            "逗号和分号必须转义：{text}"
        );
    }

    #[test]
    fn a_daily_event_reminds_again_the_next_day() {
        let first = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.events.push(Event {
            date: "2026-12-05".to_string(),
            title: "吃药".to_string(),
            time: "09:30".to_string(),
            end_time: String::new(),
            all_day: false,
            repeat: Repeat::Daily,
            remind_minutes: 0,
            ..Event::blank()
        });

        assert_eq!(
            model.due_reminders(first.and_hms_opt(9, 30, 0).unwrap()),
            vec![("09:30".to_string(), "吃药".to_string())]
        );
        assert!(
            model
                .due_reminders(first.and_hms_opt(9, 30, 30).unwrap())
                .is_empty(),
            "同一天同一分钟不重复"
        );

        let next = first + Duration::days(1);
        assert_eq!(
            model.due_reminders(next.and_hms_opt(9, 30, 0).unwrap()),
            vec![("09:30".to_string(), "吃药".to_string())],
            "第二天要重新提醒"
        );
    }

    #[test]
    fn editing_an_event_replaces_it_instead_of_appending() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 4).unwrap());
        model.events.push(Event {
            date: "2026-12-04".to_string(),
            title: "评审".to_string(),
            time: "09:30".to_string(),
            end_time: "10:00".to_string(),
            all_day: false,
            repeat: Repeat::None,
            remind_minutes: 0,
            ..Event::blank()
        });

        model.apply(Msg::EditEvent(0));
        assert_eq!(model.editing_index, Some(0));
        assert_eq!(model.draft_end_time, "10:00");
        model.apply(Msg::TitleChanged("设计评审".to_string()));
        model.apply(Msg::EndTimeChanged("11:00".to_string()));
        model.apply(Msg::SaveEvent);

        assert_eq!(model.events.len(), 1, "改一条不能变成两条");
        assert_eq!(model.events[0].title, "设计评审");
        assert_eq!(model.events[0].end_time, "11:00");
        assert_eq!(model.editing_index, None);
    }

    #[test]
    fn editing_a_repeated_occurrence_keeps_the_series_start() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.events.push(Event {
            date: "2026-12-07".to_string(),
            title: "周会".to_string(),
            time: "10:00".to_string(),
            end_time: "10:30".to_string(),
            all_day: false,
            repeat: Repeat::Weekly,
            remind_minutes: 0,
            ..Event::blank()
        });
        // 用户点开的是 12-14 那一次。
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 14).unwrap());
        model.apply(Msg::EditEvent(0));
        model.apply(Msg::TitleChanged("设计周会".to_string()));
        model.apply(Msg::SaveEvent);

        assert_eq!(model.events.len(), 1);
        assert_eq!(
            model.events[0].date, "2026-12-07",
            "改一次不能把整条系列的起点挪到这一次"
        );
        assert_eq!(model.events[0].title, "设计周会");
    }

    #[test]
    fn an_end_before_the_start_is_rejected() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 4).unwrap());
        model.draft_title = "写反了".to_string();
        model.draft_time = "10:00".to_string();
        model.draft_end_time = "09:00".to_string();
        model.apply(Msg::SaveEvent);

        assert!(model.events.is_empty(), "结束早于开始的日程不能落盘");
        assert!(model.editing, "留在编辑态让用户改");
        assert!(model.error.is_some());
    }

    #[test]
    fn an_all_day_event_drops_its_times_and_stays_quiet() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(day);
        model.draft_title = "搬家".to_string();
        model.draft_time = "09:00".to_string();
        model.draft_end_time = "10:00".to_string();
        model.draft_all_day = true;
        model.apply(Msg::SaveEvent);

        assert_eq!(model.events.len(), 1);
        assert!(model.events[0].all_day);
        assert_eq!(model.events[0].time, "");
        assert_eq!(model.events[0].end_time, "");
        assert_eq!(model.events[0].time_label(), "全天");
        assert!(
            model
                .due_reminders(day.and_hms_opt(9, 0, 0).unwrap())
                .is_empty(),
            "全天日程不能按 09:00 响提醒"
        );
    }

    #[test]
    fn ics_import_reads_events_and_folds_long_lines() {
        let ics = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
DTSTART:20261210T093000Z\r\n\
DTEND:20261210T103000Z\r\n\
SUMMARY:Design review\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
DTSTART;VALUE=DATE:20261211\r\n\
SUMMARY:团队午餐，记得\n 带门禁卡\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

        let events = parse_ics(ics);
        assert_eq!(events.len(), 2);

        // DTSTART 是 UTC：按本地时区换算，测试机在哪个时区都成立。
        let utc = NaiveDateTime::parse_from_str("20261210T093000", "%Y%m%dT%H%M%S").unwrap();
        let local = chrono::TimeZone::from_utc_datetime(&Local, &utc);
        assert_eq!(events[0].date, local.format("%Y-%m-%d").to_string());
        assert_eq!(events[0].time, local.format("%H:%M").to_string());
        assert_eq!(events[0].title, "Design review");
        assert_eq!(events[0].repeat, Repeat::Weekdays);
        assert!(!events[0].all_day);

        assert_eq!(events[1].date, "2026-12-11");
        assert!(events[1].all_day);
        assert_eq!(events[1].title, "团队午餐，记得带门禁卡");
        assert_eq!(events[1].repeat, Repeat::None);
    }

    #[test]
    fn ics_import_ignores_alarms_and_empty_events() {
        let ics = "BEGIN:VCALENDAR\r\n\
BEGIN:VEVENT\r\n\
DTSTART:20261210T093000\r\n\
SUMMARY:有提醒的会议\r\n\
BEGIN:VALARM\r\n\
TRIGGER:-PT15M\r\n\
SUMMARY:不要拿这条当标题\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
DTSTART:20261211T093000\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

        let events = parse_ics(ics);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "有提醒的会议");
    }

    #[test]
    fn repeat_count_and_until_close_the_series() {
        let mut counted = Event::blank();
        counted.date = "2026-12-07".to_string();
        counted.title = "站会".to_string();
        counted.repeat = Repeat::Daily;
        counted.repeat_count = Some(3);

        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        assert!(counted.occurs_on(day(7)));
        assert!(counted.occurs_on(day(9)));
        assert!(!counted.occurs_on(day(10)), "COUNT=3 只能出现三次");

        let mut until = Event::blank();
        until.date = "2026-12-07".to_string();
        until.title = "周会".to_string();
        until.repeat = Repeat::Weekly;
        until.repeat_until = Some("2026-12-14".to_string());
        assert!(until.occurs_on(day(14)), "截止日当天还算一次");
        assert!(!until.occurs_on(day(21)), "过了截止日不再出现");

        // 次数比截止日更早时，以次数为准。
        let mut both = until.clone();
        both.repeat_count = Some(2);
        assert!(both.occurs_on(day(14)));
        assert!(!both.occurs_on(day(21)));
    }

    #[test]
    fn repeat_interval_skips_periods_and_counts_occurrences() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();

        let mut every_three_days = Event::blank();
        every_three_days.date = "2026-12-07".to_string();
        every_three_days.title = "隔两天".to_string();
        every_three_days.repeat = Repeat::Daily;
        every_three_days.repeat_interval = 3;
        assert!(every_three_days.occurs_on(day(7)));
        assert!(!every_three_days.occurs_on(day(8)));
        assert!(every_three_days.occurs_on(day(10)));
        every_three_days.repeat_count = Some(2);
        assert!(every_three_days.occurs_on(day(10)), "第二次仍然发生");
        assert!(!every_three_days.occurs_on(day(13)), "COUNT 数的是发生次数");

        let mut biweekly = Event::blank();
        biweekly.date = "2026-12-07".to_string();
        biweekly.title = "双周会".to_string();
        biweekly.repeat = Repeat::Weekly;
        biweekly.repeat_interval = 2;
        assert!(biweekly.occurs_on(day(7)));
        assert!(!biweekly.occurs_on(day(14)));
        assert!(biweekly.occurs_on(day(21)));

        let mut every_two_workdays = Event::blank();
        every_two_workdays.date = "2026-12-07".to_string(); // 周一
        every_two_workdays.title = "隔一个工作日".to_string();
        every_two_workdays.repeat = Repeat::Weekdays;
        every_two_workdays.repeat_interval = 2;
        assert!(every_two_workdays.occurs_on(day(7)));
        assert!(!every_two_workdays.occurs_on(day(8)));
        assert!(every_two_workdays.occurs_on(day(9)));
    }

    #[test]
    fn ics_roundtrips_details_and_repeat_limit() {
        let mut event = Event::blank();
        event.date = "2026-12-07".to_string();
        event.title = "设计评审, 第 2 轮".to_string();
        event.time = "09:30".to_string();
        event.end_time = "10:30".to_string();
        event.repeat = Repeat::Weekly;
        event.repeat_count = Some(4);
        event.repeat_interval = 2;
        event.timezone = "Asia/Shanghai".to_string();
        event.location = "3 楼会议室".to_string();
        event.notes = "带上原型；迟到请留言".to_string();
        event.url = "https://example.com/review".to_string();
        event.attendees = vec!["lin@example.com".to_string()];

        let text = ics_text(std::slice::from_ref(&event));
        assert!(text.contains("DTSTART;TZID=Asia/Shanghai:20261207T093000"));
        assert!(text.contains("LOCATION:3 楼会议室"));
        assert!(text.contains("ATTENDEE;CN=lin@example.com:mailto:lin@example.com"));
        assert!(text.contains("RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=4"));

        let parsed = parse_ics(&text);
        assert_eq!(parsed.len(), 1);
        let back = &parsed[0];
        assert_eq!(back.title, event.title, "逗号要能转义回来");
        assert_eq!(back.timezone, "Asia/Shanghai");
        assert_eq!(back.location, "3 楼会议室");
        assert_eq!(back.notes, "带上原型；迟到请留言");
        assert_eq!(back.url, "https://example.com/review");
        assert_eq!(back.attendees, vec!["lin@example.com".to_string()]);
        assert_eq!(back.repeat, Repeat::Weekly);
        assert_eq!(back.repeat_count, Some(4));
        assert_eq!(back.repeat_interval, 2);
    }

    #[test]
    fn ics_import_reads_until_and_attendees() {
        let ics = "BEGIN:VCALENDAR\r\n\
BEGIN:VEVENT\r\n\
DTSTART;TZID=Europe/Berlin:20261207T090000\r\n\
SUMMARY:Standup\r\n\
RRULE:FREQ=DAILY;UNTIL=20261211T235959Z\r\n\
LOCATION:Room 1\r\n\
ATTENDEE;CN=Ada:mailto:ada@example.com\r\n\
ATTENDEE:mailto:bob@example.com\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";
        let events = parse_ics(ics);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].timezone, "Europe/Berlin");
        assert_eq!(events[0].repeat_until.as_deref(), Some("2026-12-11"));
        assert_eq!(
            events[0].attendees,
            vec!["ada@example.com".to_string(), "bob@example.com".to_string()]
        );
        assert_eq!(events[0].location, "Room 1");
    }

    #[test]
    fn saving_details_keeps_them_in_the_event() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 4).unwrap());
        model.draft_title = "评审".to_string();
        model.draft_repeat = Repeat::Weekly;
        model.draft_timezone = "Asia/Shanghai".to_string();
        model.draft_location = "会议室".to_string();
        model.draft_notes = "带原型".to_string();
        model.draft_url = "https://example.com".to_string();
        model.draft_attendees = "a@example.com, b@example.com".to_string();
        model.draft_repeat_until = "2026-12-31".to_string();
        model.draft_repeat_count = "5".to_string();
        model.draft_repeat_interval = "2".to_string();
        model.apply(Msg::SaveEvent);

        assert_eq!(model.events.len(), 1);
        let event = &model.events[0];
        assert_eq!(event.timezone, "Asia/Shanghai");
        assert_eq!(event.location, "会议室");
        assert_eq!(event.notes, "带原型");
        assert_eq!(event.url, "https://example.com");
        assert_eq!(event.attendees.len(), 2);
        assert_eq!(event.repeat_until.as_deref(), Some("2026-12-31"));
        assert_eq!(event.repeat_count, Some(5));
        assert_eq!(event.repeat_interval, 2);

        model.apply(Msg::EditEvent(0));
        assert_eq!(model.draft_location, "会议室");
        assert_eq!(model.draft_attendees, "a@example.com, b@example.com");
        assert_eq!(model.draft_repeat_count, "5");
        assert_eq!(model.draft_repeat_interval, "2");
    }

    #[test]
    fn bad_repeat_end_keeps_the_editor_open() {
        let mut model = model_for(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        model.selected = Some(NaiveDate::from_ymd_opt(2026, 12, 4).unwrap());
        model.draft_title = "评审".to_string();
        model.draft_repeat = Repeat::Weekly;
        model.draft_repeat_until = "2026-12-01".to_string();
        model.apply(Msg::SaveEvent);
        assert!(model.events.is_empty());
        assert!(model.editing);
        assert!(model.error.is_some());

        model.draft_repeat_until.clear();
        model.draft_repeat_count = "0".to_string();
        model.apply(Msg::SaveEvent);
        assert!(model.events.is_empty(), "COUNT=0 不是有效重复");
        assert!(model.error.is_some());

        model.draft_repeat_count.clear();
        model.draft_repeat_interval = "0".to_string();
        model.apply(Msg::SaveEvent);
        assert!(model.events.is_empty(), "间隔 0 不是有效重复");
        assert!(model.error.is_some());
    }
}
