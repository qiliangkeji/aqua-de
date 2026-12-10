//! 界面语言（简体中文 / English）。
//!
//! 只做一件小事：全局记住当前语言，调用方用 [`t`] 一次写出两种文案，渲染时挑一个。
//!
//! 为什么不走 `.po` / 资源包：这个外壳没有 `locale` 目录、没有构建期代码生成，
//! 真机上换一块 ISO 就得能跑；一条 `key=value` 配置 + 一张常量表最省事，也最不容易
//! 在离线构建里翻车。文案都写死在调用点上，读代码时中英对照一眼就能看见。
//!
//! 约定：**中文在前、英文在后**。`t("文件", "File")`。
//!
//! 注意：真实文件系统的名字（`~/Desktop`、`~/Documents`）不在这里翻译——
//! 那是磁盘上的真名，Finder 只负责把几个「特殊目录」显示成本地化名字，
//! 见 `apps::finder::display_name`。

use std::sync::atomic::{AtomicU8, Ordering};

/// 界面语言
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
    Ja,
    De,
    Fr,
    Es,
}

impl Lang {
    pub const ALL: [Lang; 6] = [Lang::Zh, Lang::En, Lang::Ja, Lang::De, Lang::Fr, Lang::Es];

    /// 写进配置文件的值
    pub fn key(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
            Self::Ja => "ja",
            Self::De => "de",
            Self::Fr => "fr",
            Self::Es => "es",
        }
    }

    /// 设置里显示的名字（这一项**不**跟着语言变：要让人在乱码语言下也找得到）
    pub fn label(self) -> &'static str {
        match self {
            Self::Zh => "简体中文",
            Self::En => "English",
            Self::Ja => "日本語",
            Self::De => "Deutsch",
            Self::Fr => "Français",
            Self::Es => "Español",
        }
    }

    /// 这个语言对应的 `LANG=` 值。
    pub fn locale(self) -> &'static str {
        match self {
            Self::Zh => "zh_CN.UTF-8",
            Self::En => "en_US.UTF-8",
            Self::Ja => "ja_JP.UTF-8",
            Self::De => "de_DE.UTF-8",
            Self::Fr => "fr_FR.UTF-8",
            Self::Es => "es_ES.UTF-8",
        }
    }

    /// `LANGUAGE=` 的优先级列表。
    pub fn language_list(self) -> &'static str {
        match self {
            Self::Zh => "zh_CN:zh",
            Self::En => "en_US:en",
            Self::Ja => "ja_JP:ja",
            Self::De => "de_DE:de",
            Self::Fr => "fr_FR:fr",
            Self::Es => "es_ES:es",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "zh_cn" | "cn" | "chinese" => Some(Self::Zh),
            "en" | "en-us" | "en_us" | "english" => Some(Self::En),
            "ja" | "ja-jp" | "ja_jp" | "jp" | "japanese" => Some(Self::Ja),
            "de" | "de-de" | "de_de" | "german" => Some(Self::De),
            "fr" | "fr-fr" | "fr_fr" | "french" => Some(Self::Fr),
            "es" | "es-es" | "es_es" | "spanish" => Some(Self::Es),
            _ => None,
        }
    }
}

impl Default for Lang {
    fn default() -> Self {
        Self::Zh
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// 测试里的语言覆盖（每线程一份）。
///
/// 单测是并行跑的，以前 `set_lang` 直接改全局量：一个测试切到 English，
/// 另一个正在断中文菜单的测试就会随机失败（此前的
/// `switching_language_relocalizes_menus_clock_and_finder_labels`
/// 偶发「Finder 条目种类还是旧语言」就是这个）。测试构建里把语言变成
/// 线程局部，互不干扰；正式构建仍然用全局量。
#[cfg(test)]
thread_local! {
    static TEST_LANG: std::cell::Cell<Option<Lang>> = const { std::cell::Cell::new(None) };
}

/// 当前语言
pub fn lang() -> Lang {
    #[cfg(test)]
    if let Some(lang) = TEST_LANG.with(std::cell::Cell::get) {
        return lang;
    }
    if CURRENT.load(Ordering::Relaxed) == 0 {
        Lang::Zh
    } else {
        match CURRENT.load(Ordering::Relaxed) {
            1 => Lang::En,
            2 => Lang::Ja,
            3 => Lang::De,
            4 => Lang::Fr,
            _ => Lang::Es,
        }
    }
}

/// 换语言（只管这一个全局量，落盘由 `App` 负责）
pub fn set_lang(lang: Lang) {
    #[cfg(test)]
    {
        TEST_LANG.with(|current| current.set(Some(lang)));
        return;
    }
    #[cfg(not(test))]
    CURRENT.store(
        match lang {
            Lang::Zh => 0,
            Lang::En => 1,
            Lang::Ja => 2,
            Lang::De => 3,
            Lang::Fr => 4,
            Lang::Es => 5,
        },
        Ordering::Relaxed,
    );
}

/// 是不是中文。日/德/法/西暂时回落英文文案（界面字符串只有中英两套），
/// 但日期、时钟与 `LANG=` 已经按所选语言走。
pub fn english() -> bool {
    lang() != Lang::Zh
}

/// 二选一取词：中文在前，英文在后。
pub fn t(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

/// 带占位符的二选一：`t_fmt("便签 {} 张", "{} notes", notes)`。
///
/// 只做最朴素的 `{}` 替换——文案里最多一两个洞，没必要上格式化库。
pub fn t_fmt(zh: &'static str, en: &'static str, args: &[String]) -> String {
    let mut out = String::with_capacity(zh.len() + 8);
    let template = if english() { en } else { zh };
    let mut rest = template;
    let mut index = 0;
    while let Some(pos) = rest.find("{}") {
        out.push_str(&rest[..pos]);
        if let Some(arg) = args.get(index) {
            out.push_str(arg);
        }
        index += 1;
        rest = &rest[pos + 2..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_is_the_default() {
        set_lang(Lang::Zh);
        assert_eq!(lang(), Lang::Zh);
        assert_eq!(t("文件", "File"), "文件");
        set_lang(Lang::En);
        assert_eq!(t("文件", "File"), "File");
        set_lang(Lang::Zh);
    }

    #[test]
    fn round_trips_through_the_config_value() {
        for lang in Lang::ALL {
            assert_eq!(Lang::parse(lang.key()), Some(lang));
        }
        assert_eq!(Lang::parse("EN_us"), Some(Lang::En));
        assert_eq!(Lang::parse("klingon"), None);
    }

    #[test]
    fn six_languages_have_unique_keys_and_locales() {
        assert_eq!(Lang::ALL.len(), 6);
        for (index, lang) in Lang::ALL.iter().enumerate() {
            assert!(!lang.locale().is_empty());
            assert!(!lang.language_list().is_empty());
            assert_eq!(Lang::parse(lang.key()), Some(*lang));
            for other in &Lang::ALL[index + 1..] {
                assert_ne!(lang.key(), other.key());
                assert_ne!(lang.locale(), other.locale());
            }
        }
    }

    #[test]
    fn formats_both_languages() {
        set_lang(Lang::Zh);
        assert_eq!(
            t_fmt("便签 {} 张", "{} notes", &["3".to_string()]),
            "便签 3 张"
        );
        set_lang(Lang::En);
        assert_eq!(
            t_fmt("便签 {} 张", "{} notes", &["3".to_string()]),
            "3 notes"
        );
        set_lang(Lang::Zh);
    }
}
