//! 非 Linux 上的空实现：服务层整体被 cfg 掉，桥也就只能是个 `None`。
//!
//! 外壳在 Windows 上仍然照旧跑（出图、单测都在这边），只是拿不到真实硬件状态。

use crate::{Handle, Options};

pub fn spawn(options: Options) -> Option<Handle> {
    let _ = options;
    None
}
