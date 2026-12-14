//! （`/usr/local/bin/aqua-*`、`/etc/aqua/*`、niri 配置、主题资源），Debian 的
//! 包更新仍然交给 apt。好处是每一步都可测、失败能退回原样、不需要重启进
//! 另一个根分区；代价是它不是「整机原子切换」，内核和 initrd 升级还是 apt 的活。
//!
//! 清单里同步写清楚了哪些没做，没有假装做过。
//!
//! ## 为什么 shell 自己实现 sha256
//!
//! 外壳这张依赖表里没有 `sha2`（那是 `aqua-services` 的），为一次校验拉一个
//! 加密库不值得；`sha256sum` 又要求 `coreutils` 在 PATH 里，Live 救援环境下
//! 不一定有。六十行的实现 + 四组标准测试向量，比多一条运行时依赖便宜。

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::config;

/// manifest 的格式版本。不认识的版本一律拒绝：宁可检查失败，也不要按
/// 猜出来的字段去覆盖系统。
pub const MANIFEST_FORMAT: u32 = 1;

/// 更新包里的固定目录名。
pub const BUNDLE_META: &str = "aqua-update";

/// 一次构建的版本信息（`/etc/aqua-build`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildInfo {
    pub version: String,
    pub build_time: String,
    pub debian_snapshot: String,
    pub packages_sha: String,
    /// 这一版是从哪儿读出来的（给人看的）。
    pub source: String,
    pub storage: Storage,
}

/// 当前会话的存储语义，和 `/run/aqua/storage` 同一份（25.1）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Storage {
    /// 有 AQUA-STATE 状态盘：overlay 上层落在盘上，`/etc`、`/var`、`/opt`、
    /// 装出来的软件和 `/home` 都持久，系统更新可以直接装。
    Persistent,
    /// 没有状态盘：整棵根跑在内存盘里，重启还原。
    Volatile,
    #[default]
    Unknown,
}

impl Storage {
    pub fn key(self) -> &'static str {
        match self {
            Self::Persistent => "persistent",
            Self::Volatile => "volatile",
            Self::Unknown => "",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "persistent" => Self::Persistent,
            "volatile" => Self::Volatile,
            _ => Self::Unknown,
        }
    }

    /// 能不能直接把更新落到根文件系统上。
    ///
    /// 没有状态盘时 `/` 是内存盘，写进去重启就没了——这种时候「安装」必须
    /// 拒绝，只能说「可以下载，做启动盘用」。
    pub fn can_install(self) -> bool {
        matches!(self, Self::Persistent)
    }
}

impl BuildInfo {
    /// 读当前构建信息。先 `/etc/aqua-build`，再退回编译期版本。
    pub fn current() -> Self {
        let mut info = Self {
            // 没有 `/etc/aqua-build` 就是开发构建：用代码里的 BUILD_TAG，
            // 和启动日志那一行同源，不要退回 crate 版本号（0.1.0）——
            // 那会让「更新检查」把旧版镜像当成 0.1.0 去比。
            version: crate::BUILD_TAG.trim_start_matches('v').to_string(),
            source: "编译期常量 BUILD_TAG（不是打包镜像）".to_string(),
            storage: read_storage(),
            ..Self::default()
        };

        let Ok(text) = std::fs::read_to_string("/etc/aqua-build") else {
            return info;
        };
        let values = parse_pairs(&text);
        if let Some(version) = values.get("AQUA_VERSION").filter(|value| !value.is_empty()) {
            info.version = version.clone();
        }
        info.build_time = values.get("AQUA_BUILD_TIME").cloned().unwrap_or_default();
        info.debian_snapshot = values
            .get("AQUA_DEBIAN_SNAPSHOT")
            .cloned()
            .unwrap_or_default();
        info.packages_sha = values
            .get("AQUA_PACKAGES_SHA256")
            .cloned()
            .unwrap_or_default();
        info.source = "/etc/aqua-build".to_string();
        info
    }

    /// 这个版本号能不能比较（`v1`、`1`、`1.0.0` 都算）。
    pub fn parsed(&self) -> Option<Version> {
        Version::parse(&self.version)
    }
}

fn read_storage() -> Storage {
    std::fs::read_to_string("/run/aqua/storage")
        .map(|text| Storage::parse(&text))
        .unwrap_or_default()
}

/// 版本号：按 `.` / `-` / `_` 切开，数字段按数值比，文字段按字典序比。
///
/// 不用 semver：这仓库的版本号是 `166` 这种构建号，硬塞进三段式反而
/// 会出现「167 解析失败」这种荒唐事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    parts: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Number(u64),
    Text(String),
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let cleaned = text.trim().trim_start_matches(['v', 'V']);
        if cleaned.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        for chunk in cleaned.split(['.', '-', '_', '+']) {
            if chunk.is_empty() {
                continue;
            }
            match chunk.parse::<u64>() {
                Ok(number) => parts.push(Segment::Number(number)),
                Err(_) => {
                    // `167rc1` 这种混写：拆成数字 + 文字两段，比较时数字在前。
                    let mut digits = String::new();
                    let mut rest = String::new();
                    for ch in chunk.chars() {
                        if ch.is_ascii_digit() && rest.is_empty() {
                            digits.push(ch);
                        } else {
                            rest.push(ch);
                        }
                    }
                    if let Ok(number) = digits.parse::<u64>() {
                        parts.push(Segment::Number(number));
                    }
                    parts.push(Segment::Text(rest.to_ascii_lowercase()));
                }
            }
        }
        (!parts.is_empty()).then_some(Self { parts })
    }

    fn segment(&self, index: usize) -> Segment {
        self.parts.get(index).cloned().unwrap_or(Segment::Number(0))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut first = true;
        for part in &self.parts {
            if !first {
                write!(formatter, ".")?;
            }
            first = false;
            match part {
                Segment::Number(number) => write!(formatter, "{number}")?,
                Segment::Text(text) => write!(formatter, "{text}")?,
            }
        }
        Ok(())
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let length = self.parts.len().max(other.parts.len());
        for index in 0..length {
            let left = self.segment(index);
            let right = other.segment(index);
            let ordering = match (&left, &right) {
                (Segment::Number(a), Segment::Number(b)) => a.cmp(b),
                (Segment::Text(a), Segment::Text(b)) => a.cmp(b),
                // 数字段比文字段「大」：1.0 > 1.0rc1。
                (Segment::Number(_), Segment::Text(_)) => Ordering::Greater,
                (Segment::Text(_), Segment::Number(_)) => Ordering::Less,
            };
            if ordering != Ordering::Equal {
                return ordering;
            }
        }
        Ordering::Equal
    }
}

/// 更新通道。稳定版不接收 beta 的 manifest；beta 通道两者都收。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Channel {
    #[default]
    Stable,
    Beta,
}

impl Channel {
    pub fn key(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "beta" | "testing" | "nightly" => Self::Beta,
            _ => Self::Stable,
        }
    }

    pub fn accepts(self, other: Channel) -> bool {
        match self {
            Self::Beta => true,
            Self::Stable => other == Self::Stable,
        }
    }
}

/// 一份更新清单。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub format: u32,
    pub version: String,
    pub channel: Channel,
    pub released: String,
    pub notes: String,
    /// 系统更新包（`.tar.gz`）。已安装系统走这条。
    pub rootfs_url: Option<String>,
    pub rootfs_sha256: Option<String>,
    pub rootfs_size: Option<u64>,
    /// 完整 ISO，用来做启动盘；Live 模式只提示这个。
    pub iso_url: Option<String>,
    pub iso_sha256: Option<String>,
    pub iso_size: Option<u64>,
    /// 低于这个版本必须先整盘重装（跨代更新不保证能覆盖）。
    pub min_version: Option<String>,
    /// manifest 自己是从哪儿来的，相对地址按它解析。
    pub origin: String,
}

impl Manifest {
    pub fn parse(text: &str, origin: &str) -> Result<Self, String> {
        let values = parse_pairs(text);
        let format: u32 = values
            .get("format")
            .ok_or_else(|| "manifest 缺少 format".to_string())?
            .parse()
            .map_err(|_| "manifest 的 format 不是数字".to_string())?;
        if format != MANIFEST_FORMAT {
            return Err(format!(
                "manifest 格式是 {format}，这个版本只认 {MANIFEST_FORMAT}"
            ));
        }

        let version = values
            .get("version")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| "manifest 缺少 version".to_string())?
            .clone();
        if Version::parse(&version).is_none() {
            return Err(format!("manifest 的 version「{version}」看不懂"));
        }

        let rootfs_sha256 = optional_sha(&values, "rootfs_sha256")?;
        let iso_sha256 = optional_sha(&values, "iso_sha256")?;
        let rootfs_url = resolve_url(origin, values.get("rootfs_url"));
        let iso_url = resolve_url(origin, values.get("iso_url"));

        if rootfs_url.is_some() && rootfs_sha256.is_none() {
            return Err("manifest 给了 rootfs_url 却没有 rootfs_sha256".to_string());
        }
        if iso_url.is_some() && iso_sha256.is_none() {
            return Err("manifest 给了 iso_url 却没有 iso_sha256".to_string());
        }
        if rootfs_url.is_none() && iso_url.is_none() {
            return Err("manifest 里既没有 rootfs_url 也没有 iso_url".to_string());
        }

        Ok(Self {
            format,
            version,
            channel: values
                .get("channel")
                .map(|value| Channel::parse(value))
                .unwrap_or_default(),
            released: values.get("released").cloned().unwrap_or_default(),
            notes: values
                .get("notes")
                .cloned()
                .unwrap_or_default()
                .replace("\\n", "\n"),
            rootfs_url,
            rootfs_sha256,
            rootfs_size: optional_size(&values, "rootfs_size")?,
            iso_url,
            iso_sha256,
            iso_size: optional_size(&values, "iso_size")?,
            min_version: values.get("min_version").cloned(),
            origin: origin.to_string(),
        })
    }

    /// 这一版比当前构建新吗？
    pub fn newer_than(&self, build: &BuildInfo) -> bool {
        let (Some(remote), Some(local)) = (Version::parse(&self.version), build.parsed()) else {
            // 有一边看不懂就别硬比：宁可报「未知」，也不要怂恿用户升级。
            return false;
        };
        remote > local
    }
}

fn optional_sha(values: &BTreeMap<String, String>, key: &str) -> Result<Option<String>, String> {
    let Some(value) = values.get(key).filter(|value| !value.trim().is_empty()) else {
        return Ok(None);
    };
    let value = value.trim().to_ascii_lowercase();
    if value.len() != 64 || !value.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(format!("manifest 的 {key} 不是 64 位十六进制"));
    }
    Ok(Some(value))
}

fn optional_size(values: &BTreeMap<String, String>, key: &str) -> Result<Option<u64>, String> {
    match values.get(key).filter(|value| !value.trim().is_empty()) {
        Some(value) => value
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| format!("manifest 的 {key} 不是数字")),
        None => Ok(None),
    }
}

/// 相对地址按 manifest 自己的位置补全。
fn resolve_url(origin: &str, value: Option<&String>) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    if value.contains("://") || value.starts_with('/') {
        return Some(value.to_string());
    }
    if let Some(index) = origin.rfind('/') {
        return Some(format!("{}/{}", &origin[..index], value));
    }
    Some(value.to_string())
}

/// `key=value` 解析：`#` 开头是注释，空行跳过，键按大写不敏感。
fn parse_pairs(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        out.insert(key.trim().to_string(), value.trim().to_string());
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// 检查
// ─────────────────────────────────────────────────────────────────────────────

/// 检查结果。`Blocked` 是「有新版本，但不让你直接升」——跨代必须重装。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Availability {
    /// 还没检查
    #[default]
    Unknown,
    UpToDate,
    Available(Manifest),
    Blocked(String),
    Failed(String),
}

impl Availability {
    pub fn manifest(&self) -> Option<&Manifest> {
        match self {
            Self::Available(manifest) => Some(manifest),
            _ => None,
        }
    }
}

/// 比版本，给出结论。
pub fn evaluate(build: &BuildInfo, manifest: &Manifest, channel: Channel) -> Availability {
    if !channel.accepts(manifest.channel) {
        return Availability::UpToDate;
    }
    if !manifest.newer_than(build) {
        return Availability::UpToDate;
    }
    let minimum = manifest.min_version.as_deref().and_then(Version::parse);
    if let (Some(minimum), Some(local)) = (minimum, build.parsed())
        && local < minimum
    {
        return Availability::Blocked(format!(
            "这一版要求至少 {}（当前 {}），需要整盘重装，不能在线更新。",
            minimum, local
        ));
    }
    Availability::Available(manifest.clone())
}

// ─────────────────────────────────────────────────────────────────────────────
// 配置（`~/.config/aqua-de/update.conf`，系统级 `/etc/aqua/update.conf` 兜底）
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub manifest_url: String,
    /// 国内镜像前缀（`https://ghfast.top/` 这类）。空 = 直连。
    ///
    /// 客户端把前缀拼在 `manifest_url` 前面去取清单；清单里的 `rootfs_url`
    /// 是相对地址，按「套过前缀的地址」补全后天然带着同一个前缀，
    /// 所以更新包不用再单独套一遍。换镜像只改这一行。
    pub mirror: String,
    pub channel: Channel,
    pub auto_check: bool,
    /// 上次检查的 unix 时间戳（秒）；0 = 从没检查过。
    pub last_check: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            manifest_url: String::new(),
            mirror: String::new(),
            channel: Channel::Stable,
            auto_check: true,
            last_check: 0,
        }
    }
}

impl Config {
    pub fn user_path() -> PathBuf {
        config::config_dir().join("update.conf")
    }

    pub fn system_path() -> PathBuf {
        PathBuf::from("/etc/aqua/update.conf")
    }

    /// 系统级先读，用户级覆盖：打包时能给一个默认服务器，用户仍能改。
    pub fn load() -> Self {
        let mut config = Self::default();
        for path in [Self::system_path(), Self::user_path()] {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let values = parse_pairs(&text);
            if let Some(url) = values.get("manifest_url") {
                config.manifest_url = url.clone();
            }
            if let Some(mirror) = values.get("mirror") {
                config.mirror = mirror.clone();
            }
            if let Some(channel) = values.get("channel") {
                config.channel = Channel::parse(channel);
            }
            if let Some(auto) = values.get("auto_check") {
                config.auto_check = matches!(auto.as_str(), "1" | "true" | "yes" | "on");
            }
            if let Some(stamp) = values.get("last_check") {
                config.last_check = stamp.parse().unwrap_or(0);
            }
        }
        config
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::user_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("建不了配置目录 {}：{error}", parent.display()))?;
        }
        let body = format!(
            "# Aqua DE 更新配置（设置 → 软件更新里改，也可以手改）\n\
             manifest_url={}\n\
             mirror={}\n\
             channel={}\n\
             auto_check={}\n\
             last_check={}\n",
            self.manifest_url,
            self.mirror,
            self.channel.key(),
            if self.auto_check { 1 } else { 0 },
            self.last_check
        );
        crate::atomic::write(&path, body.as_bytes())
            .map_err(|error| format!("写不进 {}：{error}", path.display()))
    }

    /// 实际去取的清单地址（套上镜像前缀之后的）。
    pub fn effective_url(&self) -> String {
        apply_mirror(&self.manifest_url, &self.mirror)
    }

    /// 距上次检查是否已经超过 `hours` 小时。
    pub fn stale(&self, hours: i64) -> bool {
        let now = chrono::Local::now().timestamp();
        now.saturating_sub(self.last_check) >= hours * 3600
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 取 manifest / 下载
// ─────────────────────────────────────────────────────────────────────────────

fn is_remote(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// 给 http(s) 地址套上镜像前缀（`https://ghfast.top/` 这类）。
///
/// 只处理远程地址：本地路径和 `file://` 原样返回。已经带着同一前缀的地址
/// 不再套第二遍——用户可能直接把镜像地址粘进设置页，重套会拼出
/// `前缀/前缀/https://…` 这种取不到的地址。
pub fn apply_mirror(url: &str, mirror: &str) -> String {
    let mirror = mirror.trim();
    if mirror.is_empty() || !is_remote(url) {
        return url.to_string();
    }
    let mut prefix = mirror.to_string();
    if !prefix.ends_with('/') {
        prefix.push('/');
    }
    if url.starts_with(&prefix) {
        return url.to_string();
    }
    format!("{prefix}{url}")
}

/// 把 `file://` 和裸路径都变成路径。
fn local_path(url: &str) -> PathBuf {
    match url.strip_prefix("file://") {
        Some(rest) => PathBuf::from(rest),
        None => PathBuf::from(url),
    }
}

/// 拉 manifest 的原始文本。
///
/// 网络这条走 `curl`：外壳不引 HTTP 栈（和计算器拉汇率同一个理由，
/// 见 `jobs::spawn_rates_fetch`），Live 镜像里 curl 是基础包。
pub fn fetch_manifest(url: &str) -> Result<String, String> {
    if url.trim().is_empty() {
        return Err("还没有配置更新服务器（设置 → 软件更新里填 manifest 地址）".to_string());
    }
    if !is_remote(url) {
        let path = local_path(url);
        return std::fs::read_to_string(&path)
            .map_err(|error| format!("读不了 {}：{error}", path.display()));
    }

    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "10",
            "--max-time",
            "45",
            "--retry",
            "2",
            url,
        ])
        .output()
        .map_err(|error| format!("找不到 curl（{error}）；镜像里应该预装"))?;

    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "取更新清单失败（curl 退出码 {}）：{}",
            output.status.code().unwrap_or(-1),
            if detail.is_empty() {
                "没有错误输出".to_string()
            } else {
                detail
            }
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| format!("更新清单不是 UTF-8：{error}"))
}

/// 检查一次：拉清单 → 解析 → 和当前版本比。
pub fn check(url: &str, build: &BuildInfo, channel: Channel) -> Availability {
    match fetch_manifest(url) {
        Ok(text) => match Manifest::parse(&text, url) {
            Ok(manifest) => evaluate(build, &manifest, channel),
            Err(error) => Availability::Failed(error),
        },
        Err(error) => Availability::Failed(error),
    }
}

/// 下载目录：家目录里（Live 也能下，装不装另说）。
pub fn download_dir() -> PathBuf {
    config::state_dir().join("updates")
}

/// 盘上已经下好、最新的一个更新包（重启外壳后还能接着装）。
pub fn latest_downloaded() -> Option<PathBuf> {
    let dir = download_dir();
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in std::fs::read_dir(&dir).ok()?.flatten() {
        let sub = entry.path();
        if !sub.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&sub) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string());
            let Some(name) = name else { continue };
            if !name.starts_with("rootfs-") || !name.ends_with(".tar.gz") {
                continue;
            }
            let stamp = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|span| span.as_secs())
                .unwrap_or(0);
            if best.as_ref().is_none_or(|(seen, _)| stamp > *seen) {
                best = Some((stamp, path));
            }
        }
    }
    best.map(|(_, path)| path)
}

/// 某个版本的更新包放在哪儿。
pub fn bundle_path(manifest: &Manifest) -> PathBuf {
    download_dir()
        .join(format!("v{}", safe_component(&manifest.version)))
        .join(format!(
            "rootfs-{}.tar.gz",
            safe_component(&manifest.version)
        ))
}

/// 文件名里只留安全字符：版本号来自网络，不能让它拼出 `../`。
fn safe_component(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                // `.` 也换掉：`..` 和 `../../etc` 都靠它拼出来，
                // 版本号不需要小数点（`0.1.0` 变成 `0_1_0` 已经够读了）。
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('_').to_string();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

/// 下载并校验。`progress(received, total)` 会被反复调用（total 可能是 0）。
pub fn download(
    url: &str,
    dest: &Path,
    expected_sha: Option<&str>,
    expected_size: Option<u64>,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("建不了下载目录 {}：{error}", parent.display()))?;
    }
    let partial = dest.with_extension("part");
    let total = expected_size.unwrap_or(0);

    if is_remote(url) {
        // 镜像代理不一定支持 Range：带着半截 `.part` 续传会被 curl 以 33
        // （服务器不支持字节范围）拒掉，之后就一直是这个错。这里丢掉半包
        // 从头下一遍，比让用户自己去删 `.part` 强。
        let mut resume = partial.exists();
        loop {
            let mut command = Command::new("curl");
            command.args(["-fL", "--retry", "3", "--connect-timeout", "10"]);
            if resume {
                // 断点续传：上一次下到一半的 `.part` 接着下，别让 1 GB 白费。
                command.args(["-C", "-"]);
            }
            let mut child = command
                .args(["-o"])
                .arg(&partial)
                .arg(url)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|error| format!("启动 curl 失败：{error}"))?;

            let mut last = 0u64;
            let status = loop {
                std::thread::sleep(Duration::from_millis(150));
                let size = std::fs::metadata(&partial)
                    .map(|meta| meta.len())
                    .unwrap_or(0);
                if size != last {
                    last = size;
                    progress(size, total);
                }
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) => {}
                    Err(error) => return Err(format!("等待下载失败：{error}")),
                }
            };

            if status.success() {
                break;
            }
            let code = status.code().unwrap_or(-1);
            let mut detail = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut detail);
            }
            if resume && code == 33 {
                let _ = std::fs::remove_file(&partial);
                resume = false;
                progress(0, total);
                continue;
            }
            return Err(format!("下载失败（curl 退出码 {code}）：{}", detail.trim()));
        }
    } else {
        // 本地文件：分块复制，照样报进度，这样「从 U 盘导入」也有反馈。
        let source = local_path(url);
        let mut input = std::fs::File::open(&source)
            .map_err(|error| format!("打不开 {}：{error}", source.display()))?;
        let mut output = std::fs::File::create(&partial)
            .map_err(|error| format!("写不了 {}：{error}", partial.display()))?;
        let mut buffer = vec![0u8; 256 * 1024];
        let mut copied = 0u64;
        loop {
            let read = input
                .read(&mut buffer)
                .map_err(|error| format!("读 {} 失败：{error}", source.display()))?;
            if read == 0 {
                break;
            }
            output
                .write_all(&buffer[..read])
                .map_err(|error| format!("写 {} 失败：{error}", partial.display()))?;
            copied += read as u64;
            progress(copied, total.max(copied));
        }
        output
            .flush()
            .map_err(|error| format!("落盘失败：{error}"))?;
    }

    if let Some(expected) = expected_sha {
        let actual = sha256_file(&partial)?;
        if !actual.eq_ignore_ascii_case(expected) {
            let _ = std::fs::remove_file(&partial);
            return Err(format!(
                "校验失败：清单写的是 {expected}，下到的是 {actual}。文件已删除，请重试。"
            ));
        }
    }

    let size = std::fs::metadata(&partial)
        .map(|meta| meta.len())
        .unwrap_or(0);
    if let Some(expected) = expected_size
        && expected != 0
        && size != expected
    {
        let _ = std::fs::remove_file(&partial);
        return Err(format!(
            "大小不对：清单写 {expected} 字节，下到 {size} 字节。"
        ));
    }

    std::fs::rename(&partial, dest)
        .map_err(|error| format!("改名 {} 失败：{error}", dest.display()))?;
    Ok(dest.to_path_buf())
}

// ─────────────────────────────────────────────────────────────────────────────
// 安装 / 回滚
// ─────────────────────────────────────────────────────────────────────────────

/// 回滚目录的根。系统级：`/var/lib/aqua/rollback`。
///
/// 单测不靠环境变量改道（`set_var` 在多线程测试进程里是竞态，
/// Windows 上还会把环境块写坏）：需要换根的地方走 `*_in` 变体，显式传参。
pub fn rollback_root() -> PathBuf {
    PathBuf::from("/var/lib/aqua/rollback")
}

/// 更新历史：系统级 `/var/lib/aqua/updates/history.tsv`。
///
/// 不放家目录：安装是 `pkexec` 重跑本进程，`HOME` 会变成 `/root`，
/// 写进去用户就再也看不到了。系统级一份，权限 0644，谁都能读。
pub fn history_path() -> PathBuf {
    PathBuf::from("/var/lib/aqua/updates/history.tsv")
}

#[derive(Debug, Clone, Default)]
pub struct InstallReport {
    pub version: String,
    pub files: usize,
    pub backup: PathBuf,
}

/// 安装一个更新包（需要在 root 下跑；调用方负责提权）。
///
/// 包结构：
///
/// ```text
/// aqua-update/manifest      version=167
/// root/usr/local/bin/aqua-shell
/// root/etc/aqua/...
/// ```
///
/// 解包 → 逐文件备份 → 覆盖 → 写 `/etc/aqua-build`。任何一步失败按 journal
/// 倒着撤回去，撤完再报错；不会留下「一半新一半旧」的根文件系统。
pub fn install_bundle(bundle: &Path) -> Result<InstallReport, String> {
    install_bundle_into(bundle, Path::new("/"), &rollback_root())
}

/// `install_bundle` 的可重定向版本：`root`/`backup_root` 能指到临时目录，
/// 这样「解包 → 读包内 manifest → 覆盖 → 回滚」整条链能在单测里跑一遍。
pub fn install_bundle_into(
    bundle: &Path,
    root: &Path,
    backup_root: &Path,
) -> Result<InstallReport, String> {
    let staging = std::env::temp_dir().join(format!(
        "aqua-update-{}-{}",
        std::process::id(),
        chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)
        .map_err(|error| format!("建不了暂存目录 {}：{error}", staging.display()))?;

    let result = (|| {
        let status = Command::new("tar")
            .arg("-xzf")
            .arg(bundle)
            .arg("-C")
            .arg(&staging)
            .status()
            .map_err(|error| format!("找不到 tar：{error}"))?;
        if !status.success() {
            return Err(format!(
                "解包失败（tar 退出码 {}）：文件可能不完整",
                status.code().unwrap_or(-1)
            ));
        }

        let meta = staging.join(BUNDLE_META).join("manifest");
        let text = std::fs::read_to_string(&meta)
            .map_err(|error| format!("更新包里没有 {BUNDLE_META}/manifest：{error}"))?;
        let values = parse_pairs(&text);
        let version = values
            .get("version")
            .cloned()
            .ok_or_else(|| "更新包的 manifest 没有 version".to_string())?;

        install_staged(&staging.join("root"), &version, root, backup_root)
    })();

    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// 把已经解好的 `tree` 覆盖到 `root` 上（备份到 `backup_root`）。
///
/// 单独拆出来是为了能测：测试里 `root` 和 `backup_root` 都是临时目录，
/// 真机上才是 `/` 和 `/var/lib/aqua/rollback`。
pub fn install_staged(
    tree: &Path,
    version: &str,
    root: &Path,
    backup_root: &Path,
) -> Result<InstallReport, String> {
    if !tree.is_dir() {
        return Err(format!("更新包里没有 root/（{}）", tree.display()));
    }

    let from = BuildInfo::current().version;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let backup = backup_root.join(format!(
        "{}-to-{}",
        safe_component(&from),
        safe_component(version)
    ));
    // 同名目录已经存在（同一版本重试）就加时间戳，不覆盖上一次的备份。
    let backup = if backup.exists() {
        backup_root.join(format!(
            "{}-to-{}-{}",
            safe_component(&from),
            safe_component(version),
            stamp
        ))
    } else {
        backup
    };
    std::fs::create_dir_all(&backup)
        .map_err(|error| format!("建不了备份目录 {}：{error}", backup.display()))?;

    let mut journal = Journal::new(backup.join("journal.tsv"))?;
    let mut files = Vec::new();
    collect(tree, tree, &mut files)?;
    files.sort();

    let mut written = 0usize;
    for relative in files {
        let source = tree.join(&relative);
        let target = root.join(&relative);
        match apply_file(&source, &target, &backup, &mut journal) {
            Ok(()) => written += 1,
            Err(error) => {
                // 先撤回已经写下的，再把原始错误交给用户；回滚失败要一起报，
                // 否则「撤销了一半」比「没撤销」更难查。
                let rollback = journal.unwind();
                return Err(match rollback {
                    Ok(()) => format!("{error}；已回滚到更新前的状态"),
                    Err(undo) => format!("{error}；回滚也失败了：{undo}"),
                });
            }
        }
    }
    journal.finish();

    // 版本信息最后写：前面全成功了才让系统自称新版本。
    // `root` 不是 `/` 时说明这是沙箱（单测），不去碰真实的 `/etc/aqua-build`。
    let real = root == Path::new("/");
    if real {
        write_build_stamp(version, &from, &stamp);
    }

    if real {
        append_history(version, &from, "ok", written);
    }
    Ok(InstallReport {
        version: version.to_string(),
        files: written,
        backup,
    })
}

fn write_build_stamp(version: &str, previous: &str, stamp: &str) {
    let body = format!(
        "AQUA_VERSION={version}\n\
         AQUA_BUILD_TIME={stamp}\n\
         AQUA_PREVIOUS_VERSION={previous}\n\
         AQUA_UPDATED_AT={stamp}\n"
    );
    let _ = std::fs::create_dir_all("/etc");
    let _ = std::fs::write("/etc/aqua-build", body);
}

fn append_history(version: &str, from: &str, status: &str, files: usize) {
    let path = history_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let line = format!(
        "{}\t{}\t{}\t{}\t{}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        from,
        version,
        status,
        files
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
    }
    // 0644：这份历史是给「设置 → 软件更新」读的，不该只有 root 能看。
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644));
    }
}

/// 备份 / 覆盖一个文件，并把动作写进 journal。
///
/// 顺序很关键：**先备份、先记账，再覆盖**。反过来的话，覆盖到一半断电
/// 就既没有新文件也没有旧文件。
fn apply_file(
    source: &Path,
    target: &Path,
    backup: &Path,
    journal: &mut Journal,
) -> Result<(), String> {
    let existed = target.exists();
    if existed {
        let saved = backup.join("files").join(strip_root(target));
        if let Some(parent) = saved.parent() {
            std::fs::create_dir_all(parent).map_err(|error| format!("建不了备份目录：{error}"))?;
        }
        std::fs::copy(target, &saved)
            .map_err(|error| format!("备份 {} 失败：{error}", target.display()))?;
        // 权限也要备份：直接 copy 只带内容，模式得单独抄。
        if let Ok(meta) = std::fs::metadata(target) {
            let _ = std::fs::set_permissions(&saved, meta.permissions());
        }
        journal.record("replace", target, Some(&saved))?;
    } else {
        journal.record("create", target, None)?;
    }

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("建不了目录 {}：{error}", parent.display()))?;
    }
    std::fs::copy(source, target).map_err(|error| {
        format!(
            "写 {} 失败：{error}（权限不足？这一步要用 root）",
            target.display()
        )
    })?;
    if let Ok(meta) = std::fs::metadata(source) {
        let _ = std::fs::set_permissions(target, meta.permissions());
    }
    Ok(())
}

/// 去掉开头的根/盘符，得到一个可以安全 `join` 到备份目录里的相对路径。
///
/// 只滤 `RootDir` 是不够的：Windows 上 `C:\a\b` 的 `C:` 是一个 `Prefix`
/// 组件，留着它再 `join`，`PathBuf::join` 会认为右值是绝对路径而**整条替换**，
/// 于是「备份到 backup/files/... 」变成了「备份到源文件自己」，
/// `fs::copy` 直接报 sharing violation。真机上（`/` 开头）碰不到，
/// 但单测就在 Windows 上跑，这条路必须是对的。
fn strip_root(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::RootDir
            | std::path::Component::Prefix(_)
            | std::path::Component::CurDir
            // `..` 一律丢掉：更新包里的路径不许往上走。
            | std::path::Component::ParentDir => {}
            other => out.push(other),
        }
    }
    out
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries =
        std::fs::read_dir(dir).map_err(|error| format!("读不了 {}：{error}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect(root, &path, out)?;
        } else if kind.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "路径不在包内".to_string())?
                .to_path_buf();
            out.push(relative);
        }
    }
    Ok(())
}

/// 一次安装的账本。每行 `动作\t目标\t备份`，用来倒着撤。
struct Journal {
    path: PathBuf,
    file: Option<std::fs::File>,
    entries: Vec<(String, PathBuf, Option<PathBuf>)>,
}

impl Journal {
    fn new(path: PathBuf) -> Result<Self, String> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&path)
            .map_err(|error| format!("写不了 {}：{error}", path.display()))?;
        Ok(Self {
            path,
            file: Some(file),
            entries: Vec::new(),
        })
    }

    fn record(&mut self, action: &str, target: &Path, backup: Option<&Path>) -> Result<(), String> {
        let line = format!(
            "{action}\t{}\t{}\n",
            target.display(),
            backup
                .map(|path| path.display().to_string())
                .unwrap_or_default()
        );
        if let Some(file) = self.file.as_mut() {
            file.write_all(line.as_bytes())
                .map_err(|error| format!("写不了 {}：{error}", self.path.display()))?;
            let _ = file.flush();
        }
        self.entries.push((
            action.to_string(),
            target.to_path_buf(),
            backup.map(Path::to_path_buf),
        ));
        Ok(())
    }

    fn finish(mut self) {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }
    }

    /// 倒着撤：后写的先撤，`create` 直接删，`replace` 拷回备份。
    fn unwind(&mut self) -> Result<(), String> {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }
        let mut errors = Vec::new();
        for (action, target, backup) in self.entries.clone().into_iter().rev() {
            match action.as_str() {
                "create" => {
                    if let Err(error) = std::fs::remove_file(&target)
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        errors.push(format!("删 {} 失败：{error}", target.display()));
                    }
                }
                "replace" => {
                    if let Some(backup) = backup {
                        if let Err(error) = std::fs::copy(&backup, &target) {
                            errors.push(format!("还 {} 失败：{error}", target.display()));
                        } else if let Ok(meta) = std::fs::metadata(&backup) {
                            let _ = std::fs::set_permissions(&target, meta.permissions());
                        }
                    }
                }
                _ => {}
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("；"))
        }
    }
}

/// 可回滚的一次更新。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackPoint {
    pub name: String,
    pub path: PathBuf,
    pub files: usize,
    /// 目录 mtime（unix 秒），只用来排序。
    pub stamp: u64,
}

/// 列出还能回滚的点（新到旧）。
pub fn rollback_points() -> Vec<RollbackPoint> {
    rollback_points_in(&rollback_root())
}

/// 指定备份根下列回滚点。单测用临时目录，不走系统路径。
pub fn rollback_points_in(root: &Path) -> Vec<RollbackPoint> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut points: Vec<RollbackPoint> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            let journal = entry.path().join("journal.tsv");
            let files = std::fs::read_to_string(&journal)
                .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
                .unwrap_or(0);
            // 按目录 mtime 排（谁最后写的谁在最前），不按版本号字符串：
            // `166-to-167` 和 `0.1.0-to-170` 放一起比字典序毫无意义。
            let stamp = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|span| span.as_secs())
                .unwrap_or(0);
            RollbackPoint {
                name: entry.file_name().to_string_lossy().to_string(),
                path: entry.path(),
                files,
                stamp,
            }
        })
        .filter(|point| point.files > 0)
        .collect();
    points.sort_by(|a, b| b.stamp.cmp(&a.stamp).then_with(|| b.name.cmp(&a.name)));
    points
}

/// 撤回到某一个回滚点（含写入 `/etc/aqua-build` 与更新历史）。
pub fn rollback(point: &RollbackPoint) -> Result<usize, String> {
    let restored = restore(point)?;
    let from = point
        .name
        .split("-to-")
        .next()
        .unwrap_or("unknown")
        .to_string();
    write_build_stamp(
        &from,
        "unknown",
        &chrono::Local::now().format("%Y%m%d-%H%M%S").to_string(),
    );
    append_history("rollback", &from, "rollback", restored);
    Ok(restored)
}

/// 只把文件搬回去，不碰 `/etc/aqua-build` 和历史。
///
/// 单测要的就是这一层：临时目录里没有真正的 `/etc`，写版本号只会写歪。
pub fn restore(point: &RollbackPoint) -> Result<usize, String> {
    let text = std::fs::read_to_string(point.path.join("journal.tsv"))
        .map_err(|error| format!("读不了 {}：{error}", point.path.display()))?;
    let mut restored = 0usize;
    let mut errors = Vec::new();

    for line in text.lines().rev() {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 2 {
            continue;
        }
        let target = PathBuf::from(fields[1]);
        match fields[0] {
            "create" => {
                if let Err(error) = std::fs::remove_file(&target)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    errors.push(format!("删 {} 失败：{error}", target.display()));
                }
                restored += 1;
            }
            "replace" => {
                let backup = PathBuf::from(fields.get(2).copied().unwrap_or_default());
                if backup.as_os_str().is_empty() {
                    continue;
                }
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                match std::fs::copy(&backup, &target) {
                    Ok(_) => {
                        if let Ok(meta) = std::fs::metadata(&backup) {
                            let _ = std::fs::set_permissions(&target, meta.permissions());
                        }
                        restored += 1;
                    }
                    Err(error) => errors.push(format!("还 {} 失败：{error}", target.display())),
                }
            }
            _ => {}
        }
    }

    if errors.is_empty() {
        Ok(restored)
    } else {
        Err(errors.join("；"))
    }
}

/// 最近一次更新 / 回滚记录（给设置页显示一行）。
pub fn last_history() -> Option<String> {
    let text = std::fs::read_to_string(history_path()).ok()?;
    let line = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .next_back()?;
    let fields: Vec<&str> = line.split('\t').collect();
    if fields.len() < 4 {
        return None;
    }
    Some(format!(
        "{}  {} → {}（{}，{} 个文件）",
        fields[0],
        fields[1],
        fields[2],
        fields[3],
        fields[4.min(fields.len() - 1)]
    ))
}

// ─────────────────────────────────────────────────────────────────────────────
// 应用安装 / 卸载（.deb、AppImage）
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppKind {
    Deb,
    AppImage,
}

impl AppKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Deb => "deb",
            Self::AppImage => "appimage",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "deb" => Some(Self::Deb),
            "appimage" => Some(Self::AppImage),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    pub kind: AppKind,
    /// `.deb` 是包名，AppImage 是可执行文件名。
    pub name: String,
    /// 原文件 / 安装后路径。
    pub path: PathBuf,
    /// 安装时间（抄的字符串，只用来显示）。
    pub installed_at: String,
}

/// 我们自己装的软件记录：`~/.local/state/aqua/installed-apps.tsv`。
///
/// 不去解析 `apt-mark showmanual`：那是整机的手工包清单（几百条），
/// 和「用户在这里装的」不是一回事；卸载入口列一堆 libc6-dev 只会吓人。
pub fn apps_registry() -> PathBuf {
    config::state_dir().join("installed-apps.tsv")
}

pub fn installed_apps() -> Vec<InstalledApp> {
    let Ok(text) = std::fs::read_to_string(apps_registry()) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 4 {
                return None;
            }
            Some(InstalledApp {
                kind: AppKind::parse(fields[0])?,
                name: fields[1].to_string(),
                path: PathBuf::from(fields[2]),
                installed_at: fields[3].to_string(),
            })
        })
        .collect()
}

fn record_app(app: &InstalledApp) -> Result<(), String> {
    let path = apps_registry();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("建不了 {}：{error}", parent.display()))?;
    }
    let line = format!(
        "{}\t{}\t{}\t{}\n",
        app.kind.key(),
        app.name,
        app.path.display(),
        app.installed_at
    );
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| format!("写不了 {}：{error}", path.display()))?;
    file.write_all(line.as_bytes())
        .map_err(|error| format!("写不了 {}：{error}", path.display()))
}

fn forget_app(app: &InstalledApp) -> Result<(), String> {
    let path = apps_registry();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let kept: String = text
        .lines()
        .filter(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            !(fields.len() >= 2 && fields[1] == app.name)
        })
        .map(|line| format!("{line}\n"))
        .collect();
    crate::atomic::write(&path, kept.as_bytes())
        .map_err(|error| format!("写不了 {}：{error}", path.display()))
}

/// 扩展名判断，给「候选安装包列表」和拖放用。
pub fn detect_kind(path: &Path) -> Option<AppKind> {
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    if name.ends_with(".deb") {
        Some(AppKind::Deb)
    } else if name.ends_with(".appimage") {
        Some(AppKind::AppImage)
    } else {
        None
    }
}

/// `~/Downloads` 和 `~/Desktop` 里能双击装的东西（最多 20 个，新的在前）。
pub fn candidate_packages() -> Vec<PathBuf> {
    let Some(home) = config::home() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for dir in [home.join("Downloads"), home.join("Desktop")] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && detect_kind(&path).is_some() {
                found.push(path);
            }
        }
    }
    found.sort_by_key(|path| {
        std::cmp::Reverse(
            std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|span| span.as_secs())
                .unwrap_or(0),
        )
    });
    found.truncate(20);
    found
}

/// 装一个 `.deb`：`pkexec apt-get install -y <file>`，依赖交给 apt。
pub fn install_deb(path: &Path) -> Result<String, String> {
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = path;
        return Err("只在 Linux 上可用".to_string());
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let name = deb_package_name(path)?;
        let output = elevated(
            "apt-get",
            &[
                "install",
                "-y",
                "--no-install-recommends",
                path.to_string_lossy().as_ref(),
            ],
        )?;
        record_app(&InstalledApp {
            kind: AppKind::Deb,
            name: name.clone(),
            path: path.to_path_buf(),
            installed_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        })?;
        Ok(format!("已安装 {name}。\n{}", tail(&output, 6)))
    }
}

/// `dpkg-deb -f <file> Package`：装之前就得知道包名，不然卸载没有抓手。
#[allow(dead_code)] // 只在 Linux 分支里调用；Windows 上编出来是空的
fn deb_package_name(path: &Path) -> Result<String, String> {
    let output = Command::new("dpkg-deb")
        .arg("-f")
        .arg(path)
        .arg("Package")
        .output()
        .map_err(|error| format!("找不到 dpkg-deb：{error}"))?;
    if !output.status.success() {
        return Err(format!(
            "读不出包名：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if name.is_empty() {
        Err("这个 .deb 没有 Package 字段".to_string())
    } else {
        Ok(name)
    }
}

/// 装一个 AppImage：拷到 `~/.local/bin`，补一个 `.desktop`。
pub fn install_appimage(path: &Path) -> Result<String, String> {
    let Some(home) = config::home() else {
        return Err("找不到家目录".to_string());
    };
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .filter(|stem| !stem.is_empty())
        .ok_or_else(|| "文件名看不懂".to_string())?;
    let bin_dir = home.join(".local").join("bin");
    let desktop_dir = home.join(".local").join("share").join("applications");
    std::fs::create_dir_all(&bin_dir)
        .map_err(|error| format!("建不了 {}：{error}", bin_dir.display()))?;
    std::fs::create_dir_all(&desktop_dir)
        .map_err(|error| format!("建不了 {}：{error}", desktop_dir.display()))?;

    let target = bin_dir.join(&stem);
    std::fs::copy(path, &target)
        .map_err(|error| format!("复制到 {} 失败：{error}", target.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
    }

    let desktop = desktop_dir.join(format!("{stem}.desktop"));
    let body = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={stem}\n\
         Exec={}\n\
         Terminal=false\n\
         Categories=Utility;\n",
        target.display()
    );
    std::fs::write(&desktop, body)
        .map_err(|error| format!("写 {} 失败：{error}", desktop.display()))?;

    record_app(&InstalledApp {
        kind: AppKind::AppImage,
        name: stem.clone(),
        path: target.clone(),
        installed_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
    })?;
    Ok(format!("已安装 {stem} → {}", target.display()))
}

/// 卸载：`.deb` 走 apt remove，AppImage 删文件 + desktop 条目。
pub fn uninstall(app: &InstalledApp) -> Result<String, String> {
    match app.kind {
        AppKind::Deb => {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            {
                let output = elevated("apt-get", &["remove", "-y", app.name.as_str()])?;
                forget_app(app)?;
                return Ok(format!("已卸载 {}。\n{}", app.name, tail(&output, 4)));
            }
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            {
                return Err("只在 Linux 上可用".to_string());
            }
        }
        AppKind::AppImage => {
            let _ = std::fs::remove_file(&app.path);
            if let Some(home) = config::home() {
                let desktop = home
                    .join(".local/share/applications")
                    .join(format!("{}.desktop", app.name));
                let _ = std::fs::remove_file(desktop);
            }
            forget_app(app)?;
            Ok(format!("已卸载 {}。", app.name))
        }
    }
}

/// 需要 root 的命令：已经是 root 就直接跑，否则 `pkexec`。
///
/// `--disable-internal-agent`：授权卡片由外壳自己的 polkit 代理弹（和安装器
/// 同一条路），否则 pkexec 会自己画一个 GTK 对话框，样式和系统对不上。
#[allow(dead_code)] // 只在 Linux 分支里调用
fn elevated(program: &str, args: &[&str]) -> Result<String, String> {
    let is_root = Command::new("id")
        .arg("-u")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
        .unwrap_or(false);

    let output = if is_root {
        Command::new(program).args(args).output()
    } else {
        Command::new("pkexec")
            .arg("--disable-internal-agent")
            .arg(program)
            .args(args)
            .output()
    }
    .map_err(|error| format!("启动 {program} 失败：{error}"))?;

    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        if !text.trim().is_empty() {
            text.push('\n');
        }
        text.push_str(stderr.trim());
    }

    if output.status.success() {
        Ok(text)
    } else {
        Err(format!(
            "{program} 退出码 {}：{}",
            output.status.code().unwrap_or(-1),
            if text.trim().is_empty() {
                "没有输出".to_string()
            } else {
                text.trim().to_string()
            }
        ))
    }
}

#[allow(dead_code)] // 只在 Linux 分支里调用
fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

// ─────────────────────────────────────────────────────────────────────────────
// 设置页用的状态
// ─────────────────────────────────────────────────────────────────────────────

/// 一次更新流程走到哪一步。界面上的按钮可用性全看它。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    Downloading,
    Installing,
}

/// 设置页「软件更新」的全部状态。
///
/// 只存「已经算出来的结论」，不做 IO；拉网络、解包这些都在后台线程
/// （`jobs::spawn_update_*`）里跑，结果再套回来。
#[derive(Debug, Clone, Default)]
pub struct View {
    pub build: BuildInfo,
    pub config: Config,
    pub availability: Availability,
    pub phase: Phase,
    /// 已下载好的更新包（盘上已经存在）。
    pub bundle: Option<PathBuf>,
    pub received: u64,
    pub total: u64,
    pub apps: Vec<InstalledApp>,
    pub candidates: Vec<PathBuf>,
    pub notice: Option<String>,
    /// 正在跑的任务号；回来时对不上就丢弃（用户连点了两次）。
    pub token: u64,
    /// 能不能回滚，以及回滚点是哪个。
    pub rollback: Vec<RollbackPoint>,
    pub history: Option<String>,
    /// 手动填的 manifest 地址（草稿）；空 = 用配置里的值。
    pub url_draft: String,
    /// 镜像前缀草稿。和 `url_draft` 不同：它一进页面就等于配置里的值，
    /// 这样点「保存」清空它才能真的把前缀去掉。
    pub mirror_draft: String,
}

impl View {
    pub fn load() -> Self {
        let build = BuildInfo::current();
        let config = Config::load();
        let mut view = Self {
            build,
            config,
            ..Self::default()
        };
        view.mirror_draft = view.config.mirror.clone();
        view.refresh_local();
        view
    }

    /// 重读磁盘上跟更新有关的东西（已下载的包、可回滚点、历史、应用列表）。
    pub fn refresh_local(&mut self) {
        // 不在这里「猜」该装哪个包：只负责把盘上最新的那个显示出来，
        // 真正点「安装」时还会按清单版本算一次路径（见 `app::Msg::UpdateInstall`）。
        self.bundle = latest_downloaded();
        self.rollback = rollback_points();
        self.history = last_history();
        self.apps = installed_apps();
        self.candidates = candidate_packages();
    }

    pub fn busy(&self) -> bool {
        matches!(
            self.phase,
            Phase::Checking | Phase::Downloading | Phase::Installing
        )
    }

    /// manifest 地址：页面里手填的优先，并按配置套上镜像前缀。
    pub fn manifest_url(&self) -> String {
        let draft = self.url_draft.trim();
        let base = if draft.is_empty() {
            self.config.manifest_url.as_str()
        } else {
            draft
        };
        apply_mirror(base, &self.config.mirror)
    }

    pub fn progress_percent(&self) -> Option<f32> {
        (self.total > 0).then(|| (self.received as f32 / self.total as f32).clamp(0.0, 1.0))
    }
}

/// 人类可读的字节数。
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut index = 0;
    while value >= 1024.0 && index < UNITS.len() - 1 {
        value /= 1024.0;
        index += 1;
    }
    if index == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[index])
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 命令行（`aqua-shell --update …`）
// ─────────────────────────────────────────────────────────────────────────────

/// `--update` 后面的动作。返回 `true` 表示已经处理完，不该继续启动界面。
///
/// 这条路径**不建任何表面**：它给脚本、`aqua-update` 单元和救援用，
/// 也是「提权后重新跑自己」的落点（`pkexec aqua-shell --update install …`）。
/// 是不是 root（`id -u` == 0）。Windows 上永远 false。
fn running_as_root() -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// 用 `pkexec` 把自己以 root 重跑一遍同一批 `--update` 参数，返回子进程退出码。
///
/// 装/回滚都要往 `/` 上写，普通用户直接跑只会在 `create_dir_all` 那儿拿到
/// 一句 `Permission denied`——CLI 不该把这种内核错误当答案丢给用户。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn escalate(args: &[String]) -> Option<i32> {
    let exe = std::env::current_exe().ok()?;
    let status = std::process::Command::new("pkexec")
        .arg("--disable-internal-agent")
        .arg(exe)
        .arg("--update")
        .args(args)
        .status()
        .ok()?;
    Some(status.code().unwrap_or(1))
}

pub fn cli(flags: &[String]) -> bool {
    let Some(index) = flags.iter().position(|arg| arg == "--update") else {
        return false;
    };
    let args: Vec<String> = flags[index + 1..].to_vec();
    let verb = args.first().map(String::as_str).unwrap_or("status");

    // 装/回滚要写 `/`：普通用户就别让人看 `Permission denied` 了，先提权。
    if matches!(verb, "install" | "rollback") && !running_as_root() {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        match escalate(&args) {
            // 0 = 装好了；非 0 就把 pkexec 的退出码原样带出去，另补一句人能看懂的解释：
            // 无 polkit 的机器（容器、Live）上 pkexec 只会吐 `Error getting authority`。
            Some(code) => {
                if code != 0 {
                    eprintln!("提权没成功（退出码 {code}）。没有 polkit 的机器请用 sudo 跑这条。");
                }
                std::process::exit(code);
            }
            None => {
                eprintln!(
                    "这条要 root：用 `sudo aqua-shell --update {verb} …`，\n\
                     或者直接在设置页的「软件更新」里点——那边会自己弹授权框。"
                );
                std::process::exit(1);
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            eprintln!("系统更新只在 Linux 上可用");
            std::process::exit(1);
        }
    }

    match verb {
        "status" => {
            let config = Config::load();
            let build = BuildInfo::current();
            println!("version={}", build.version);
            println!("source={}", build.source);
            println!("build_time={}", build.build_time);
            println!("storage={}", build.storage.key());
            println!("manifest_url={}", config.manifest_url);
            println!("mirror={}", config.mirror);
            println!("effective_url={}", config.effective_url());
            if let Some(history) = last_history() {
                println!("last={history}");
            }
        }
        "check" => {
            let config = Config::load();
            let url = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| config.manifest_url.clone());
            let url = apply_mirror(&url, &config.mirror);
            let build = BuildInfo::current();
            match check(&url, &build, config.channel) {
                Availability::UpToDate => println!("up-to-date {}", build.version),
                Availability::Available(manifest) => {
                    println!("available {}", manifest.version);
                    if !manifest.notes.is_empty() {
                        println!("notes {}", manifest.notes.replace('\n', " "));
                    }
                }
                Availability::Blocked(reason) => println!("blocked {reason}"),
                Availability::Failed(error) => println!("failed {error}"),
                Availability::Unknown => println!("failed 还没检查"),
            }
        }
        "download" => {
            let config = Config::load();
            let url = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| config.manifest_url.clone());
            let url = apply_mirror(&url, &config.mirror);
            let build = BuildInfo::current();
            let result = (|| {
                let manifest = match check(&url, &build, config.channel) {
                    Availability::Available(manifest) => manifest,
                    Availability::UpToDate => return Ok("up-to-date".to_string()),
                    Availability::Blocked(reason) => return Err(reason),
                    Availability::Failed(error) => return Err(error),
                    Availability::Unknown => return Err("还没检查".to_string()),
                };
                let dest = bundle_path(&manifest);
                let url = manifest
                    .rootfs_url
                    .clone()
                    .ok_or_else(|| "这一版没有系统更新包".to_string())?;
                let path = download(
                    &url,
                    &dest,
                    manifest.rootfs_sha256.as_deref(),
                    manifest.rootfs_size,
                    &mut |received, total| {
                        if total > 0 {
                            eprint!("\r{} / {}", human_bytes(received), human_bytes(total));
                        }
                    },
                )?;
                eprintln!();
                Ok(path.display().to_string())
            })();
            match result {
                Ok(path) => println!("downloaded {path}"),
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
        }
        "install" => {
            let path = args.get(1).map(PathBuf::from);
            let result = (|| {
                let bundle = match path {
                    Some(path) => path,
                    None => {
                        let view = View::load();
                        view.bundle.ok_or_else(|| {
                            "没有已下载的更新包（先跑 `aqua-shell --update download`）".to_string()
                        })?
                    }
                };
                install_bundle(&bundle)
            })();
            match result {
                Ok(report) => {
                    // 机器可读的一行：`jobs::install_in_background` 通过 pkexec
                    // 重新跑本进程，就靠这行把「装到哪儿、备份到哪儿」带回来。
                    println!(
                        "installed\t{}\t{}\t{}",
                        report.version,
                        report.files,
                        report.backup.display()
                    );
                }
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
        }
        "rollback" => {
            let points = rollback_points();
            let point = match args.get(1) {
                Some(name) => points.into_iter().find(|point| &point.name == name),
                None => points.into_iter().next(),
            };
            let Some(point) = point else {
                eprintln!("没有可回滚的更新");
                std::process::exit(1);
            };
            match rollback(&point) {
                Ok(count) => println!("rolled-back {} ({count} files)", point.name),
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
        }
        other => {
            eprintln!(
                "用法：aqua-shell --update <status|check|download|install|rollback> [参数]\n\
                 不认识的动词：{other}"
            );
            std::process::exit(2);
        }
    }
    true
}

// ─────────────────────────────────────────────────────────────────────────────
// SHA-256（FIPS 180-4），只够算文件摘要
// ─────────────────────────────────────────────────────────────────────────────

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffered: usize,
    length: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0; 64],
            buffered: 0,
            length: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        if self.buffered > 0 {
            let take = (64 - self.buffered).min(data.len());
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&data[..take]);
            self.buffered += take;
            data = &data[take..];
            if self.buffered == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffered = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffered = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut words = [0u32; 64];
        for index in 0..16 {
            words[index] = u32::from_be_bytes([
                block[index * 4],
                block[index * 4 + 1],
                block[index * 4 + 2],
                block[index * 4 + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }

        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];
        let mut e = self.state[4];
        let mut f = self.state[5];
        let mut g = self.state[6];
        let mut h = self.state[7];

        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(majority);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn finish(mut self) -> String {
        let bits = self.length.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buffered != 56 {
            self.update(&[0]);
        }
        // `update` 会改 length，但这里已经用完它了。
        let mut tail = [0u8; 8];
        tail.copy_from_slice(&bits.to_be_bytes());
        self.update(&tail);
        debug_assert_eq!(self.buffered, 0);

        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }
}

/// 算文件的 sha256（小写十六进制）。
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|error| format!("打不开 {}：{error}", path.display()))?;
    // 断点续传会留下大文件，从 0 开始读更简单；这里只需要正确，不需要快。
    file.seek(SeekFrom::Start(0))
        .map_err(|error| format!("定位 {} 失败：{error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("读 {} 失败：{error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finish())
}

/// 内存版本：只给单测核对标准向量用，不进产物。
#[cfg(test)]
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finish()
}

/// 等一会儿再返回（下载轮询里用；抽出来方便测试替身）。
#[allow(dead_code)]
fn pause(millis: u64) {
    let deadline = Instant::now() + Duration::from_millis(millis);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aqua-update-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let million = vec![b'a'; 1_000_000];
        assert_eq!(
            sha256_bytes(&million),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn sha256_file_matches_in_memory() {
        let dir = temp_dir("sha");
        let path = dir.join("blob");
        let data = vec![7u8; 200_000];
        std::fs::write(&path, &data).unwrap();
        assert_eq!(sha256_file(&path).unwrap(), sha256_bytes(&data));
        // 清理失败不算测试失败：Windows 上杀毒软件会短暂占住刚解出来的文件。
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn versions_compare_numerically_not_lexically() {
        let less = Version::parse("166").unwrap();
        let more = Version::parse("167").unwrap();
        assert!(less < more);
        // 这一条是重点：字符串比较会把 "9" 判成比 "10" 大。
        assert!(Version::parse("9").unwrap() < Version::parse("10").unwrap());
        assert!(Version::parse("0.9.0").unwrap() < Version::parse("0.10.0").unwrap());
        assert_eq!(
            Version::parse("v166").unwrap(),
            Version::parse("166").unwrap()
        );
        assert!(Version::parse("167rc1").unwrap() < Version::parse("167").unwrap());
        assert!(Version::parse("").is_none());
    }

    #[test]
    fn manifest_parses_and_validates() {
        let text = "\
# Aqua DE 更新清单
format=1
version=170
channel=stable
released=2026-12-09
notes=修好录屏\\n加了更新页
rootfs_url=rootfs-170.tar.gz
rootfs_sha256=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
rootfs_size=1048576
iso_url=https://example.com/aqua-170.iso
iso_sha256=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
";
        let manifest = Manifest::parse(text, "https://example.com/stable/manifest.txt").unwrap();
        assert_eq!(manifest.version, "170");
        assert_eq!(manifest.channel, Channel::Stable);
        // 相对地址按 manifest 的位置补全
        assert_eq!(
            manifest.rootfs_url.as_deref(),
            Some("https://example.com/stable/rootfs-170.tar.gz")
        );
        assert_eq!(manifest.notes, "修好录屏\n加了更新页");
        assert!(manifest.newer_than(&BuildInfo {
            version: "169".into(),
            ..BuildInfo::default()
        }));
    }

    #[test]
    fn manifest_rejects_bad_input() {
        // 格式版本不对
        assert!(Manifest::parse("format=2\nversion=1\nrootfs_url=a\n", "x").is_err());
        // 缺 version
        assert!(Manifest::parse("format=1\nrootfs_url=a\n", "x").is_err());
        // 有地址没哈希：不允许，否则下什么装什么
        assert!(
            Manifest::parse("format=1\nversion=1\nrootfs_url=a\n", "x")
                .unwrap_err()
                .contains("rootfs_sha256")
        );
        // 哈希长度不对
        let short = "format=1\nversion=1\nrootfs_url=a\nrootfs_sha256=abcd\n";
        assert!(Manifest::parse(short, "x").is_err());
        // 一个产物都没有
        assert!(Manifest::parse("format=1\nversion=1\n", "x").is_err());
    }

    #[test]
    fn evaluate_respects_channel_and_minimum_version() {
        let build = BuildInfo {
            version: "160".into(),
            ..BuildInfo::default()
        };
        let mut manifest = Manifest {
            format: 1,
            version: "170".into(),
            channel: Channel::Beta,
            rootfs_url: Some("a".into()),
            rootfs_sha256: Some("a".repeat(64)),
            ..Manifest::default()
        };
        // 稳定通道不接 beta 的包
        assert_eq!(
            evaluate(&build, &manifest, Channel::Stable),
            Availability::UpToDate
        );
        assert!(matches!(
            evaluate(&build, &manifest, Channel::Beta),
            Availability::Available(_)
        ));

        manifest.channel = Channel::Stable;
        manifest.min_version = Some("165".into());
        match evaluate(&build, &manifest, Channel::Stable) {
            Availability::Blocked(reason) => assert!(reason.contains("165")),
            other => panic!("应该是 Blocked，得到 {other:?}"),
        }

        // 同版本不算更新
        manifest.version = "160".into();
        manifest.min_version = None;
        assert_eq!(
            evaluate(&build, &manifest, Channel::Stable),
            Availability::UpToDate
        );
    }

    #[test]
    fn install_backs_up_replaces_and_rolls_back() {
        let dir = temp_dir("install");
        let root = dir.join("root");
        let tree = dir.join("tree");
        std::fs::create_dir_all(root.join("usr/local/bin")).unwrap();
        std::fs::create_dir_all(tree.join("usr/local/bin")).unwrap();
        std::fs::create_dir_all(tree.join("etc/aqua")).unwrap();

        std::fs::write(root.join("usr/local/bin/aqua-shell"), b"old-shell").unwrap();
        std::fs::write(tree.join("usr/local/bin/aqua-shell"), b"new-shell").unwrap();
        std::fs::write(tree.join("etc/aqua/new.conf"), b"fresh").unwrap();

        // 备份根显式传临时目录：不改环境变量（多线程测试里 set_var 会打架）。
        let rollback_dir = dir.join("rollback");

        let report = install_staged(&tree, "170", &root, &rollback_dir).unwrap();
        assert_eq!(report.files, 2);
        assert_eq!(
            std::fs::read(root.join("usr/local/bin/aqua-shell")).unwrap(),
            b"new-shell"
        );
        assert_eq!(
            std::fs::read(root.join("etc/aqua/new.conf")).unwrap(),
            b"fresh"
        );

        let points = rollback_points_in(&rollback_dir);
        assert_eq!(points.len(), 1);
        let restored = restore(&points[0]).unwrap();
        assert_eq!(restored, 2);
        assert_eq!(
            std::fs::read(root.join("usr/local/bin/aqua-shell")).unwrap(),
            b"old-shell"
        );
        // 新增的文件应该被删掉
        assert!(!root.join("etc/aqua/new.conf").exists());

        // 清理失败不算测试失败：Windows 上杀毒软件会短暂占住刚解出来的文件。
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_bundle_unpacks_reads_version_and_rolls_back() {
        // 真打一个 tar.gz 出来跑：包内 manifest 的字段名、tar 的参数、
        // `install_staged` 的目录约定，这三处任一对不上，界面上的「安装」
        // 就会在真机上失败——单测必须覆盖到这一层。
        let dir = temp_dir("bundle");
        let stage = dir.join("stage");
        std::fs::create_dir_all(stage.join("aqua-update")).unwrap();
        std::fs::create_dir_all(stage.join("root/usr/local/bin")).unwrap();
        std::fs::write(
            stage.join("aqua-update/manifest"),
            b"format=1\nversion=171\nchannel=stable\n",
        )
        .unwrap();
        std::fs::write(stage.join("root/usr/local/bin/aqua-shell"), b"v171").unwrap();

        let root = dir.join("root");
        std::fs::create_dir_all(root.join("usr/local/bin")).unwrap();
        std::fs::write(root.join("usr/local/bin/aqua-shell"), b"v170").unwrap();

        let bundle = dir.join("rootfs-171.tar.gz");
        let status = Command::new("tar")
            .arg("-czf")
            .arg(&bundle)
            .arg("-C")
            .arg(&stage)
            .arg(".")
            .status();
        match status {
            Ok(status) if status.success() => {}
            // 没 tar 的机器（极简容器）跳过：这条测的是打包约定，不是 tar 本身。
            _ => {
                eprintln!("跳过：这台机器没有可用的 tar");
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        }

        let backup = dir.join("rollback");
        // Windows 上杀毒软件偶尔会占住刚解出来的文件，第一次安装会拿到
        // 共享冲突；等一拍重试一次，别把环境抖动记成产品缺陷。
        let report = match install_bundle_into(&bundle, &root, &backup) {
            Ok(report) => report,
            Err(first) if cfg!(windows) => {
                std::thread::sleep(std::time::Duration::from_millis(200));
                install_bundle_into(&bundle, &root, &backup)
                    .unwrap_or_else(|second| panic!("第一次 {first}；重试 {second}"))
            }
            Err(error) => panic!("{error}"),
        };
        assert_eq!(report.version, "171");
        assert_eq!(report.files, 1);
        assert_eq!(
            std::fs::read(root.join("usr/local/bin/aqua-shell")).unwrap(),
            b"v171"
        );

        let points = rollback_points_in(&backup);
        restore(&points[0]).unwrap();
        assert_eq!(
            std::fs::read(root.join("usr/local/bin/aqua-shell")).unwrap(),
            b"v170"
        );

        // 清理失败不算测试失败：Windows 上杀毒软件会短暂占住刚解出来的文件。
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_verifies_and_deletes_bad_files() {
        let dir = temp_dir("download");
        let source = dir.join("source.bin");
        std::fs::write(&source, b"payload").unwrap();
        let dest = dir.join("out/rootfs.tar.gz");

        let mut ticks = 0;
        let path = download(
            source.to_string_lossy().as_ref(),
            &dest,
            Some(&sha256_bytes(b"payload")),
            Some(7),
            &mut |_, _| ticks += 1,
        )
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"payload");
        assert!(ticks > 0);
        assert!(!dest.with_extension("part").exists());

        // 哈希不对：删掉临时文件并报错
        let err = download(
            source.to_string_lossy().as_ref(),
            &dir.join("bad.tar.gz"),
            Some(&"0".repeat(64)),
            None,
            &mut |_, _| {},
        )
        .unwrap_err();
        assert!(err.contains("校验失败"));
        assert!(!dir.join("bad.tar.gz.part").exists());
        // 清理失败不算测试失败：Windows 上杀毒软件会短暂占住刚解出来的文件。
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundle_paths_cannot_escape_the_directory() {
        let manifest = Manifest {
            version: "../../etc/passwd".into(),
            ..Manifest::default()
        };
        let path = bundle_path(&manifest);
        assert!(!path.to_string_lossy().contains(".."));
    }

    #[test]
    fn human_bytes_is_readable() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(90 * 1024 * 1024), "90.0 MB");
    }

    #[test]
    fn mirror_prefix_is_applied_exactly_once() {
        let url = "https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt";
        // 没配前缀：原样返回
        assert_eq!(apply_mirror(url, ""), url);
        // 前缀尾部有没有 `/` 都拼得对
        assert_eq!(
            apply_mirror(url, "https://ghfast.top"),
            format!("https://ghfast.top/{url}")
        );
        assert_eq!(
            apply_mirror(url, "https://ghfast.top/"),
            format!("https://ghfast.top/{url}")
        );
        // 用户直接把镜像地址粘进来时不能套第二遍
        let mirrored = format!("https://ghfast.top/{url}");
        assert_eq!(apply_mirror(&mirrored, "https://ghfast.top/"), mirrored);
        // 本地路径（U 盘导入、单测）不套前缀
        assert_eq!(
            apply_mirror("/tmp/update.txt", "https://ghfast.top/"),
            "/tmp/update.txt"
        );
    }

    #[test]
    fn manifest_relative_urls_keep_the_mirror_prefix() {
        // 这是镜像方案能成立的关键：清单里的包地址是相对地址，
        // 按「套过前缀的清单地址」补全，包自然也从同一个前缀下载。
        let origin = "https://ghfast.top/https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt";
        let text = format!(
            "format=1\nversion=2\nrootfs_url=rootfs-2.tar.gz\nrootfs_sha256={}\n",
            "a".repeat(64)
        );
        let manifest = Manifest::parse(&text, origin).unwrap();
        assert_eq!(
            manifest.rootfs_url.as_deref(),
            Some(
                "https://ghfast.top/https://github.com/qiliangkeji/aqua-de/releases/latest/download/rootfs-2.tar.gz"
            )
        );
    }

    #[test]
    fn view_manifest_url_applies_mirror_to_draft_and_config() {
        let mut view = View::default();
        view.config.manifest_url =
            "https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt".into();
        view.config.mirror = "https://ghfast.top/".into();
        assert_eq!(
            view.manifest_url(),
            "https://ghfast.top/https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt"
        );
        // 页面里手填的地址同样套前缀：换服务器不该丢掉国内加速。
        view.url_draft = "https://example.com/stable/update.txt".into();
        assert_eq!(
            view.manifest_url(),
            "https://ghfast.top/https://example.com/stable/update.txt"
        );
    }
}
