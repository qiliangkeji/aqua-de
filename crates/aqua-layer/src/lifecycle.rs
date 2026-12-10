//! layer surface 的生命周期状态机。
//!
//! 这里列了六条「自研 layer-shell 必踩」的坑，这个模块把六条
//! 全部写成**可断言的状态转移**，用 `cargo test` 锁住，而不是靠记忆：
//!
//! 1. configure 前 attach buffer → `commit_frame()` 返回 `BeforeConfigure`
//! 2. 忽略后续 configure → 每次 configure 都产出 `Ack` + `Resize`
//! 3. `exclusive_zone` 运行期变更 → `ExclusiveChanged` 产出 `Recommit`
//! 4. `keyboard_interactivity` 切换 → 产出 `Remap`，解 map 期间禁止提交
//! 5. surface 销毁顺序 → `destroy()` 返回固定顺序的 `DestroyPlan`
//! 6. 多输出 → `OutputLeave` 到 0 时 `Suspended`，不再绘制
//!
//! 第 6 条有个真实变体：**合成器要等你 attach 了 buffer 才发 `wl_surface.enter`**。
//! 所以「输出数 = 0」有两种含义——「还没进过任何输出」和「离开了所有输出」，
//! 前者必须放行（否则首帧永远画不出去），后者必须挡住。这里用 `entered_once`
//! 区分，并且在 `on(Configure)` 之前一直按「尚未 enter」处理。
//!
//! 状态机不认识 wayland 对象，只产出「该做什么」，由 `wayland.rs` 执行。

/// 外部世界喂给表面的输入
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceEvent {
    /// `zwlr_layer_surface_v1::configure`
    Configure {
        serial: u32,
        width: u32,
        height: u32,
    },
    /// `wl_surface::enter`（进入某块输出）
    OutputEnter,
    /// `wl_surface::leave`
    OutputLeave,
    /// 键盘交互三态被改了（上层调用 `set_keyboard_interactivity`）
    KeyboardChanged,
    /// 独占区 / 锚点 / 留白被改了
    ExclusiveChanged,
    /// 合成器要求关掉（`closed`）
    CloseRequested,
}

/// 状态机要求调用方做的事
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reaction {
    /// 必须回 `ack_configure(serial)`
    Ack(u32),
    /// 按新尺寸重配交换链 / 重新布局
    Resize { width: u32, height: u32 },
    /// 重新 map（先 destroy layer surface 再建一个新的）
    Remap,
    /// 重新 commit 一次属性，让合成器重新布局
    Recommit,
    /// 输出全没了，暂停绘制
    Suspend,
    /// 又有输出了，恢复绘制
    Resume,
    /// 合成器关了这块表面，走销毁流程
    Closed,
}

/// 提交一帧为什么不行
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitError {
    /// 还没收到首个 configure（坑 1）
    BeforeConfigure,
    /// 正在等 remap 完成后的 configure（坑 4）
    WhileRemapping,
    /// 所有输出都 leave 了（坑 6）
    Suspended,
    /// 已经销毁
    Destroyed,
}

/// 销毁顺序（坑 5）：layer surface 先死，wl_surface 后死
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DestroyPlan {
    pub destroy_layer_surface_first: bool,
    pub destroy_wl_surface_after: bool,
}

/// 一块 layer surface 的运行期状态
#[derive(Clone, Debug)]
pub struct SurfaceLifecycle {
    configured: bool,
    mapped: bool,
    needs_remap: bool,
    size: (u32, u32),
    outputs: usize,
    /// 是否至少进过一次输出：区分「还没 enter」与「输出全走了」
    entered_once: bool,
    destroyed: bool,
    frames: u64,
}

impl Default for SurfaceLifecycle {
    fn default() -> Self {
        Self::new()
    }
}

impl SurfaceLifecycle {
    pub const fn new() -> Self {
        Self {
            configured: false,
            mapped: false,
            needs_remap: false,
            size: (0, 0),
            outputs: 0,
            entered_once: false,
            destroyed: false,
            frames: 0,
        }
    }

    pub const fn size(&self) -> (u32, u32) {
        self.size
    }

    pub const fn is_mapped(&self) -> bool {
        self.mapped
    }

    /// 收到过首个 configure 没有（坑 1 的判据；上层据此决定「能不能开画」）
    pub const fn is_configured(&self) -> bool {
        self.configured
    }

    /// 输出全走了才算挂起；从没 enter 过不算（否则首帧画不出去）
    pub const fn is_suspended(&self) -> bool {
        self.entered_once && self.outputs == 0
    }

    pub const fn entered_once(&self) -> bool {
        self.entered_once
    }

    pub const fn frames(&self) -> u64 {
        self.frames
    }

    /// 事件入口：返回按顺序要执行的动作
    pub fn on(&mut self, event: SurfaceEvent) -> Vec<Reaction> {
        let mut out = Vec::new();

        if self.destroyed {
            return out;
        }

        match event {
            // 坑 1 + 坑 2：首个 configure 之前不能画；之后每次都要 ack 并跟着改尺寸
            SurfaceEvent::Configure {
                serial,
                width,
                height,
            } => {
                out.push(Reaction::Ack(serial));

                let was_mapped = self.mapped;
                let size_changed = self.size != (width, height);
                self.size = (width, height);
                self.configured = true;
                self.mapped = true;
                self.needs_remap = false;

                if size_changed || !was_mapped {
                    out.push(Reaction::Resize { width, height });
                }
            }

            SurfaceEvent::OutputEnter => {
                self.outputs += 1;
                self.entered_once = true;
                if self.outputs == 1 {
                    out.push(Reaction::Resume);
                }
            }

            // 坑 6：输出走空了就别画了，等它回来
            SurfaceEvent::OutputLeave => {
                self.outputs = self.outputs.saturating_sub(1);
                if self.outputs == 0 && self.entered_once {
                    out.push(Reaction::Suspend);
                }
            }

            // 坑 4：键盘交互只能 unmap→map，期间不许提交
            SurfaceEvent::KeyboardChanged => {
                self.needs_remap = true;
                self.mapped = false;
                out.push(Reaction::Remap);
            }

            // 坑 3：属性改完要重新 commit，合成器才会让别的窗口重新避让
            SurfaceEvent::ExclusiveChanged => {
                out.push(Reaction::Recommit);
            }

            SurfaceEvent::CloseRequested => {
                out.push(Reaction::Closed);
            }
        }

        out
    }

    /// 提交一帧前的闸门
    pub fn commit_frame(&mut self) -> Result<(u32, u32), CommitError> {
        if self.destroyed {
            return Err(CommitError::Destroyed);
        }
        if self.needs_remap {
            return Err(CommitError::WhileRemapping);
        }
        if !self.configured {
            return Err(CommitError::BeforeConfigure);
        }
        if self.is_suspended() {
            return Err(CommitError::Suspended);
        }

        self.frames += 1;
        Ok(self.size)
    }

    /// 销毁：返回固定的两步顺序，重复销毁不返回计划
    pub fn destroy(&mut self) -> Option<DestroyPlan> {
        if self.destroyed {
            return None;
        }
        self.destroyed = true;
        self.mapped = false;
        Some(DestroyPlan {
            destroy_layer_surface_first: true,
            destroy_wl_surface_after: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped() -> SurfaceLifecycle {
        let mut life = SurfaceLifecycle::new();
        life.on(SurfaceEvent::OutputEnter);
        life.on(SurfaceEvent::Configure {
            serial: 1,
            width: 1512,
            height: 34,
        });
        life
    }

    /// 坑 1
    #[test]
    fn cannot_draw_before_first_configure() {
        let mut life = SurfaceLifecycle::new();
        life.on(SurfaceEvent::OutputEnter);
        assert_eq!(life.commit_frame(), Err(CommitError::BeforeConfigure));
        assert!(!life.is_configured());
    }

    #[test]
    fn first_configure_acks_and_sizes() {
        let mut life = SurfaceLifecycle::new();
        life.on(SurfaceEvent::OutputEnter);
        let reactions = life.on(SurfaceEvent::Configure {
            serial: 7,
            width: 1512,
            height: 34,
        });
        assert!(life.is_configured());
        assert_eq!(
            reactions,
            vec![
                Reaction::Ack(7),
                Reaction::Resize {
                    width: 1512,
                    height: 34
                }
            ]
        );
        assert_eq!(life.commit_frame(), Ok((1512, 34)));
    }

    /// 坑 2
    #[test]
    fn every_followup_configure_is_acked_and_resized() {
        let mut life = mapped();
        let reactions = life.on(SurfaceEvent::Configure {
            serial: 8,
            width: 2560,
            height: 40,
        });
        assert_eq!(
            reactions,
            vec![
                Reaction::Ack(8),
                Reaction::Resize {
                    width: 2560,
                    height: 40
                }
            ]
        );
        assert_eq!(life.commit_frame(), Ok((2560, 40)));
    }

    #[test]
    fn same_size_configure_still_acks_but_skips_resize() {
        let mut life = mapped();
        let reactions = life.on(SurfaceEvent::Configure {
            serial: 9,
            width: 1512,
            height: 34,
        });
        assert_eq!(reactions, vec![Reaction::Ack(9)]);
    }

    /// 坑 3
    #[test]
    fn exclusive_zone_change_requires_recommit() {
        let mut life = mapped();
        assert_eq!(
            life.on(SurfaceEvent::ExclusiveChanged),
            vec![Reaction::Recommit]
        );
    }

    /// 坑 4
    #[test]
    fn keyboard_change_forces_remap_and_blocks_commits() {
        let mut life = mapped();
        assert_eq!(
            life.on(SurfaceEvent::KeyboardChanged),
            vec![Reaction::Remap]
        );
        assert!(!life.is_mapped());
        assert_eq!(life.commit_frame(), Err(CommitError::WhileRemapping));

        // 重新 map 之后合成器会再给一次 configure，这时才恢复
        life.on(SurfaceEvent::Configure {
            serial: 10,
            width: 1512,
            height: 34,
        });
        assert!(life.is_mapped());
        assert_eq!(life.commit_frame(), Ok((1512, 34)));
    }

    /// 坑 5
    #[test]
    fn destroy_order_is_layer_surface_first() {
        let mut life = mapped();
        let plan = life.destroy().expect("第一次销毁应有计划");
        assert!(plan.destroy_layer_surface_first);
        assert!(plan.destroy_wl_surface_after);

        assert!(life.destroy().is_none(), "重复销毁不能再产出计划");
        assert_eq!(life.commit_frame(), Err(CommitError::Destroyed));
    }

    /// 坑 6
    #[test]
    fn last_output_leaving_suspends_frames() {
        let mut life = mapped();
        assert_eq!(life.on(SurfaceEvent::OutputLeave), vec![Reaction::Suspend]);
        assert!(life.is_suspended());
        assert_eq!(life.commit_frame(), Err(CommitError::Suspended));

        assert_eq!(life.on(SurfaceEvent::OutputEnter), vec![Reaction::Resume]);
        assert_eq!(life.commit_frame(), Ok((1512, 34)));
    }

    /// 坑 6 的变体：合成器要 attach 后才发 enter，首帧不能被 enter 卡住
    #[test]
    fn first_frame_is_not_blocked_by_missing_enter() {
        let mut life = SurfaceLifecycle::new();
        life.on(SurfaceEvent::Configure {
            serial: 1,
            width: 1280,
            height: 34,
        });
        assert!(!life.is_suspended(), "没 enter 过 ≠ 输出走了");
        assert_eq!(life.commit_frame(), Ok((1280, 34)));

        // 首次 attach 之后合成器才发 enter
        life.on(SurfaceEvent::OutputEnter);
        assert!(life.entered_once());
        // 之后输出真的走空，才挡
        assert_eq!(life.on(SurfaceEvent::OutputLeave), vec![Reaction::Suspend]);
        assert_eq!(life.commit_frame(), Err(CommitError::Suspended));
    }

    #[test]
    fn multiple_outputs_suspend_only_at_zero() {
        let mut life = mapped();
        life.on(SurfaceEvent::OutputEnter);
        assert_eq!(life.on(SurfaceEvent::OutputLeave), vec![]);
        assert_eq!(life.on(SurfaceEvent::OutputLeave), vec![Reaction::Suspend]);
    }
}
