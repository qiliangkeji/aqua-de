//! 按应用的权限决定（「设置 › 隐私与安全性」的那张表）。
//!
//! portal 的 `Access` 以前每次都弹一张一次性确认框：允许过的应用下次再要
//! 摄像头、再要开机自启，还是得再点一遍；设置里也没有地方能撤销。这里把
//! 决定落盘成 `permissions.json`，portal 先查表、外壳在里面记录和撤销。
//!
//! 存储位置：`$AQUA_PERMISSIONS_FILE` → `$XDG_CONFIG_HOME/aqua/permissions.json`
//! → `$HOME/.config/aqua/permissions.json`。
//!
//! 只记**认得出的能力**（摄像头、麦克风、录屏、定位、开机自启）。`Access`
//! 也用来问「要不要打开这个链接」「要不要装这个应用」这类一次性问题，
//! 那些标题不落盘——把一次「允许打开链接」记成永久授权就太宽了。
//!
//! 文件形状（版本化，方便以后迁移）：
//!
//! ```json
//! {
//!   "version": 1,
//!   "apps": {
//!     "org.gnome.Cheese": {
//!       "camera": { "allow": true, "asked": 1770000000, "title": "摄像头" }
//!     }
//!   }
//! }
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 认得出的能力。`key` 落盘，`label` 只给没有原始标题的旧记录兜底。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    pub key: &'static str,
    pub label_zh: &'static str,
    pub label_en: &'static str,
}

const CAPABILITIES: &[Capability] = &[
    Capability {
        key: "camera",
        label_zh: "摄像头",
        label_en: "Camera",
    },
    Capability {
        key: "microphone",
        label_zh: "麦克风",
        label_en: "Microphone",
    },
    Capability {
        key: "screen",
        label_zh: "屏幕录制",
        label_en: "Screen Recording",
    },
    Capability {
        key: "location",
        label_zh: "定位服务",
        label_en: "Location Services",
    },
    Capability {
        key: "autostart",
        label_zh: "开机自启",
        label_en: "Open at Login",
    },
];

impl Capability {
    pub fn label(&self, chinese: bool) -> &'static str {
        if chinese {
            self.label_zh
        } else {
            self.label_en
        }
    }
}

/// 从 `Access` 的标题/正文里认出能力。认不出返回 `None`（不落盘）。
pub fn capability_of(title: &str, body: &str) -> Option<Capability> {
    let text = format!("{} {}", title, body).to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| text.contains(needle));

    let key = if has(&["摄像头", "camera", "webcam", "摄像机"]) {
        "camera"
    } else if has(&["麦克风", "microphone", "microfono", "录音"]) {
        "microphone"
    } else if has(&["屏幕录制", "录屏", "screen record", "screencast", "共享屏幕"]) {
        "screen"
    } else if has(&["定位", "location", "地理位置"]) {
        "location"
    } else if has(&["开机自启", "登录时打开", "autostart", "open at login", "startup"]) {
        "autostart"
    } else {
        return None;
    };

    CAPABILITIES.iter().find(|cap| cap.key == key).copied()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub allow: bool,
    #[serde(default)]
    pub asked: u64,
    /// 应用最后一次**真的用到**这项能力的时间（不是「问过的」时间）。
    /// 设置页要能回答「上周是谁开了摄像头」。
    #[serde(default)]
    pub last_used: u64,
    #[serde(default)]
    pub title: String,
}

/// 设置页要展示的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub app_id: String,
    pub capability: String,
    pub allow: bool,
    pub asked: u64,
    pub last_used: u64,
    pub title: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default = "file_version")]
    version: u32,
    #[serde(default)]
    apps: BTreeMap<String, BTreeMap<String, Decision>>,
}

fn file_version() -> u32 {
    1
}

/// 权限表。加载失败（没有文件 / JSON 坏了）按空表处理，不阻塞弹框。
#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
    apps: BTreeMap<String, BTreeMap<String, Decision>>,
}

impl Default for Store {
    fn default() -> Self {
        Self::load()
    }
}

impl Store {
    /// 从默认位置加载。
    pub fn load() -> Self {
        let path = default_path();
        Self::load_from(path)
    }

    pub fn load_from(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let apps = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<File>(&text) {
                Ok(file) => file.apps,
                Err(err) => {
                    eprintln!("[permissions] {} 解析失败：{err}", path.display());
                    BTreeMap::new()
                }
            },
            Err(_) => BTreeMap::new(),
        };
        Self { path, apps }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 这个应用在这项能力上有没有已存的决定。
    pub fn decision(&self, app_id: &str, capability: &str) -> Option<&Decision> {
        if app_id.is_empty() {
            return None;
        }
        self.apps.get(app_id)?.get(capability)
    }

    /// 记一条决定并落盘。空 `app_id` 不记（匿名请求没法在设置里撤销）。
    pub fn record(
        &mut self,
        app_id: &str,
        capability: &str,
        allow: bool,
        title: &str,
        asked: u64,
    ) -> std::io::Result<bool> {
        if app_id.is_empty() || capability.is_empty() {
            return Ok(false);
        }
        let entry = Decision {
            allow,
            asked,
            last_used: asked,
            title: title.to_string(),
        };
        let capabilities = self.apps.entry(app_id.to_string()).or_default();
        // 同样的决定不重复写盘：portal 每次请求都会回一条，避免把磁盘写热。
        if let Some(old) = capabilities.get(capability) {
            if old.allow == allow {
                return Ok(false);
            }
        }
        capabilities.insert(capability.to_string(), entry);
        self.save()?;
        Ok(true)
    }

    /// 记「这个应用刚刚真的用了这项能力」。
    ///
    /// 和 [`Self::record`] 分开：那条是「用户做了决定」（要落盘、要能撤销），
    /// 这条只是刷新时间戳，60 秒内的重复调用不写盘 —— 否则一个开着摄像头的
    /// 应用能把这一个 JSON 写成每秒一换。
    pub fn touch(&mut self, app_id: &str, capability: &str, when: u64) -> std::io::Result<bool> {
        let Some(decision) = self.apps.get_mut(app_id).and_then(|map| map.get_mut(capability)) else {
            return Ok(false);
        };
        if !decision.allow || when.saturating_sub(decision.last_used) < 60 {
            return Ok(false);
        }
        decision.last_used = when;
        self.save()?;
        Ok(true)
    }

    /// 撤销一条（设置页的「撤销」按钮）。
    pub fn revoke(&mut self, app_id: &str, capability: &str) -> std::io::Result<bool> {
        let Some(capabilities) = self.apps.get_mut(app_id) else {
            return Ok(false);
        };
        let removed = capabilities.remove(capability).is_some();
        if capabilities.is_empty() {
            self.apps.remove(app_id);
        }
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// 撤销一个应用的全部权限。
    pub fn revoke_app(&mut self, app_id: &str) -> std::io::Result<bool> {
        let removed = self.apps.remove(app_id).is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// 全部记录，按应用名排序（`BTreeMap` 已经是字典序）。
    pub fn entries(&self) -> Vec<Entry> {
        let mut entries = Vec::new();
        for (app_id, capabilities) in &self.apps {
            for (capability, decision) in capabilities {
                entries.push(Entry {
                    app_id: app_id.clone(),
                    capability: capability.clone(),
                    allow: decision.allow,
                    asked: decision.asked,
                    last_used: decision.last_used,
                    title: decision.title.clone(),
                });
            }
        }
        entries
    }

    /// 设置页展示用：没存标题的旧记录退回能力的本地化名。
    pub fn display_title(entry: &Entry, chinese: bool) -> String {
        if !entry.title.is_empty() {
            return entry.title.clone();
        }
        CAPABILITIES
            .iter()
            .find(|cap| cap.key == entry.capability)
            .map(|cap| cap.label(chinese).to_string())
            .unwrap_or_else(|| entry.capability.clone())
    }

    fn save(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File {
            version: 1,
            apps: self.apps.clone(),
        };
        let text = serde_json::to_string_pretty(&file)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        // 先写临时文件再改名：中途掉电不会留下半截 JSON（下次读会当空表，
        // 等于把用户所有的授权决定悄悄清掉）。
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, &self.path)
    }
}

/// 权限表的默认路径。环境变量优先，测试和出图都用得上。
pub fn default_path() -> PathBuf {
    if let Some(path) = std::env::var_os("AQUA_PERMISSIONS_FILE") {
        return PathBuf::from(path);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("aqua").join("permissions.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "aqua-permissions-{name}-{}-{:?}.json",
            std::process::id(),
            std::thread::current().id()
        ))
    }

    #[test]
    fn recognises_the_permissions_people_actually_get_asked_about() {
        assert_eq!(capability_of("摄像头", "某应用想使用摄像头").unwrap().key, "camera");
        assert_eq!(capability_of("Camera", "").unwrap().key, "camera");
        assert_eq!(capability_of("麦克风", "").unwrap().key, "microphone");
        assert_eq!(capability_of("屏幕录制", "").unwrap().key, "screen");
        assert_eq!(capability_of("", "允许定位服务").unwrap().key, "location");
        assert_eq!(capability_of("开机自启", "").unwrap().key, "autostart");
        // 一次性问题不落盘
        assert!(capability_of("打开链接", "要在浏览器里打开这个地址吗").is_none());
    }

    #[test]
    fn records_reads_and_revokes_a_decision() {
        let path = temp_path("roundtrip");
        let mut store = Store::load_from(&path);
        assert!(store.decision("org.gnome.Cheese", "camera").is_none());

        assert!(store
            .record("org.gnome.Cheese", "camera", true, "摄像头", 10)
            .expect("写盘"));
        let loaded = Store::load_from(&path);
        let decision = loaded
            .decision("org.gnome.Cheese", "camera")
            .expect("重新加载后还在");
        assert!(decision.allow);
        assert_eq!(decision.title, "摄像头");
        assert_eq!(decision.asked, 10);

        // 同一个决定不重复写
        assert!(!store
            .record("org.gnome.Cheese", "camera", true, "摄像头", 11)
            .expect("写盘"));

        let mut store = loaded;
        assert!(store.revoke("org.gnome.Cheese", "camera").expect("撤销"));
        assert!(Store::load_from(&path)
            .decision("org.gnome.Cheese", "camera")
            .is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn anonymous_requests_are_not_persisted() {
        let path = temp_path("anon");
        let mut store = Store::load_from(&path);
        assert!(!store.record("", "camera", true, "摄像头", 1).expect("忽略"));
        assert!(store.entries().is_empty());
        assert!(!path.exists(), "不该凭空建文件");
    }

    #[test]
    fn entries_are_sorted_by_app_then_capability() {
        let path = temp_path("sorted");
        let mut store = Store::load_from(&path);
        store.record("org.z.App", "camera", false, "摄像头", 1).unwrap();
        store.record("org.a.App", "microphone", true, "麦克风", 2).unwrap();
        store.record("org.a.App", "camera", false, "摄像头", 3).unwrap();

        let entries = store.entries();
        let pairs: Vec<(&str, &str)> = entries
            .iter()
            .map(|entry| (entry.app_id.as_str(), entry.capability.as_str()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("org.a.App", "camera"),
                ("org.a.App", "microphone"),
                ("org.z.App", "camera"),
            ]
        );
        assert!(store.revoke_app("org.a.App").expect("撤销应用"));
        assert_eq!(store.entries().len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_corrupt_file_is_treated_as_empty_instead_of_panicking() {
        let path = temp_path("corrupt");
        std::fs::write(&path, "{not json").unwrap();
        let store = Store::load_from(&path);
        assert!(store.entries().is_empty());
        let _ = std::fs::remove_file(path);
    }
}
