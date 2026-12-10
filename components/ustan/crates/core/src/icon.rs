//! Icon bytes -> PNG, for the icons ustan copies out of `.exe` files and Windows shortcuts.

use crate::{pe, Error, Result};

/// The best (largest) icon of a PE executable rendered as PNG bytes.
pub fn icon_png(data: &[u8]) -> Result<Option<Vec<u8>>> {
    let Some(ico) = pe::icon_ico(data)? else { return Ok(None) };
    let img = image::load_from_memory_with_format(&ico, image::ImageFormat::Ico)
        .map_err(|e| Error::Format(format!("icon decode: {e}")))?;
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| Error::Format(format!("icon encode: {e}")))?;
    Ok(Some(png))
}
