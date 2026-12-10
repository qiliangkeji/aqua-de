//! 系统剪贴板后端：把 iced 的 `Clipboard` 请求落到真实剪贴板。
//!
//! layer 运行时不是完整的 iced 应用，没有 executor 来执行 `Task`；以前
//! `UiRuntime::update` 把 `State::Updated { clipboard, .. }` 直接丢掉了，
//! 所以只有外壳自己经桥复制的那几处能用，`text_input` 的原生 ⌘C/⌘V、
//! 图片复制全是哑的。现在运行时把请求交给这里：
//!
//! - Linux/Wayland：`arboard` 的 `wayland-data-control` 后端（wlr-data-control），
//!   不依赖 XWayland，也不用每次 fork `wl-copy`；
//! - Windows：arboard 的 Win32 后端，开发机上也能用。
//!
//! 每次操作新建一个 `arboard::Clipboard`，不把句柄跨线程存着：Wayland 的
//! data-control 需要活着的连接来服务粘贴请求，arboard 会自己处理 fork/线程；
//! 句柄放在我们的 `Arc` 里反而容易和 GUI 线程的 lifetime 打架。

use std::sync::Arc;

use aqua_layer::ClipboardBackend;
use iced::advanced::graphics::core::clipboard::{Content, Error as ClipboardError, Image, Kind};
use iced::advanced::graphics::core::{Bytes, Size};

pub struct SystemClipboard;

impl SystemClipboard {
    pub fn new() -> Arc<Self> {
        Arc::new(Self)
    }
}

fn map_error(error: arboard::Error) -> ClipboardError {
    match error {
        arboard::Error::ContentNotAvailable => ClipboardError::ContentNotAvailable,
        arboard::Error::ClipboardNotSupported => ClipboardError::ClipboardUnavailable,
        arboard::Error::ClipboardOccupied => ClipboardError::ClipboardOccupied,
        arboard::Error::ConversionFailure => ClipboardError::ConversionFailure,
        arboard::Error::Unknown { description } => ClipboardError::Unknown {
            description: Arc::new(description),
        },
        other => ClipboardError::Unknown {
            description: Arc::new(other.to_string()),
        },
    }
}

impl ClipboardBackend for SystemClipboard {
    fn read(&self, kind: Kind) -> Result<Content, ClipboardError> {
        let mut clipboard = arboard::Clipboard::new().map_err(map_error)?;

        match kind {
            Kind::Text => clipboard.get_text().map(Content::Text).map_err(map_error),
            Kind::Image => {
                let image = clipboard.get_image().map_err(map_error)?;
                Ok(Content::Image(Image {
                    rgba: Bytes::from(image.bytes.into_owned()),
                    size: Size::new(image.width as u32, image.height as u32),
                }))
            }
            // arboard 不提供 HTML / 文件列表读取；返回「格式不可用」而不是
            // 假装空字符串，调用方才能区分「剪贴板是空的」和「不支持」。
            Kind::Html | Kind::Files => Err(ClipboardError::ContentNotAvailable),
            _ => Err(ClipboardError::ContentNotAvailable),
        }
    }

    fn write(&self, content: &Content) -> Result<(), ClipboardError> {
        let mut clipboard = arboard::Clipboard::new().map_err(map_error)?;

        match content {
            Content::Text(text) => clipboard.set_text(text.clone()).map_err(map_error),
            Content::Html(_html) => {
                // 只写纯文本会让富文本粘贴丢格式；但写错格式更糟。这里明确拒绝，
                // 由调用方决定要不要先降级成 Text。
                Err(ClipboardError::ContentNotAvailable)
            }
            Content::Image(image) => {
                let width = image.size.width as usize;
                let height = image.size.height as usize;
                let expected = width.saturating_mul(height).saturating_mul(4);
                if image.rgba.len() != expected {
                    return Err(ClipboardError::ConversionFailure);
                }

                clipboard
                    .set_image(arboard::ImageData {
                        width,
                        height,
                        bytes: image.rgba.to_vec().into(),
                    })
                    .map_err(map_error)
            }
            Content::Files(_paths) => Err(ClipboardError::ContentNotAvailable),
            _ => Err(ClipboardError::ContentNotAvailable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实系统剪贴板在 CI/无头环境里可能不可用；这里只钉住错误映射，
    /// 避免把 arboard 的 `ClipboardNotSupported` 误报成「内容不存在」。
    #[test]
    fn error_mapping_keeps_the_useful_variants() {
        assert_eq!(
            map_error(arboard::Error::ContentNotAvailable),
            ClipboardError::ContentNotAvailable
        );
        assert_eq!(
            map_error(arboard::Error::ClipboardNotSupported),
            ClipboardError::ClipboardUnavailable
        );
        assert_eq!(
            map_error(arboard::Error::ClipboardOccupied),
            ClipboardError::ClipboardOccupied
        );
    }
}
