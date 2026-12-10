use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub id: String,
    pub title: String,
    pub content: String,
    /// 图片片段：直接指向缓存里的 PNG。旧配置没有这个字段，默认 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SnippetsConfig {
    #[serde(default)]
    pub snippets: Vec<Snippet>,
}

impl SnippetsConfig {
    pub fn get_path() -> PathBuf {
        crate::resolve_file(&crate::config_dir(), &crate::legacy_config_dir(), "snippets.toml")
    }

    pub fn load() -> Self {
        let path = Self::get_path();
        if let Ok(content) = fs::read_to_string(&path)
            && let Ok(cfg) = toml::from_str::<SnippetsConfig>(&content)
        {
            return cfg;
        }

        let default_cfg = Self::default();
        let _ = default_cfg.save();
        default_cfg
    }

    /// 固定图片片段的持久目录（和 `snippets.toml` 同级）。
    pub fn image_dir() -> PathBuf {
        Self::get_path()
            .parent()
            .map(|parent| parent.join("snippet-images"))
            .unwrap_or_else(|| PathBuf::from("snippet-images"))
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::get_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let toml_str = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        fs::write(path, toml_str)
    }

    pub fn add(&mut self, title: String, content: String) -> Snippet {
        self.add_with_image(title, content, None)
    }

    /// 添加片段；`image_path` 非空时点击片段会复制图片而不是文本。
    pub fn add_with_image(
        &mut self,
        title: String,
        content: String,
        image_path: Option<String>,
    ) -> Snippet {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0);
        let id = format!("{timestamp}");
        // 图片片段不能只指向 /tmp：重启或「清除历史」会把缓存目录删掉。
        // 固定时复制一份到配置目录，snippets.toml 里存持久路径。
        let image_path = image_path.and_then(|source| {
            let directory = Self::image_dir();
            fs::create_dir_all(&directory).ok()?;
            let destination = directory.join(format!("{id}.png"));
            fs::copy(&source, &destination).ok()?;
            Some(destination.to_string_lossy().into_owned())
        });
        let snippet = Snippet {
            id,
            title,
            content,
            image_path,
        };
        self.snippets.insert(0, snippet.clone());
        let _ = self.save();
        snippet
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let previous_count = self.snippets.len();
        self.snippets.retain(|snippet| snippet.id != id);
        if self.snippets.len() != previous_count {
            let _ = self.save();
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_snippets_config_add_and_remove() {
        let mut config = SnippetsConfig::default();
        let snippet = config.add("Git Push".to_string(), "git push --force".to_string());
        assert_eq!(config.snippets.len(), 1);
        assert_eq!(config.snippets[0].title, "Git Push");

        let removed = config.remove(&snippet.id);
        assert!(removed);
        assert_eq!(config.snippets.len(), 0);
    }
}
