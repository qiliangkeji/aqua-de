//! 帧节流：跟着合成器的 frame callback 走。
//!
//! 第二条原则：不要自己按定时器刷帧，而是「请求一帧 → 等
//! `wl_callback::done` → 再画」。同一轮里多次 `request()` 只排一次 callback，
//! 否则会攒出一堆 callback，合成器一忙就雪崩。

/// 一帧的许可
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameTicket {
    /// 已经有一个 callback 在飞，等它回来即可
    AlreadyPending,
    /// 需要新注册一个 `wl_surface::frame` callback
    RequestCallback,
    /// 表面被挂起（输出没了 / 未 configure），别注册 callback
    Blocked,
}

#[derive(Clone, Debug, Default)]
pub struct FrameClock {
    pending: bool,
    requested_while_pending: bool,
    delivered: u64,
}

impl FrameClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// 上层想画一帧
    pub fn request(&mut self, drawable: bool) -> FrameTicket {
        if !drawable {
            return FrameTicket::Blocked;
        }
        if self.pending {
            self.requested_while_pending = true;
            FrameTicket::AlreadyPending
        } else {
            self.pending = true;
            FrameTicket::RequestCallback
        }
    }

    /// callback 回来了：要不要紧接着再画一帧
    pub fn on_callback(&mut self) -> bool {
        self.pending = false;
        self.delivered += 1;

        let again = self.requested_while_pending;
        self.requested_while_pending = false;
        if again {
            self.pending = true;
        }
        again
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn delivered(&self) -> u64 {
        self.delivered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_requests_within_one_frame() {
        let mut clock = FrameClock::new();
        assert_eq!(clock.request(true), FrameTicket::RequestCallback);
        assert_eq!(clock.request(true), FrameTicket::AlreadyPending);
        assert_eq!(clock.request(true), FrameTicket::AlreadyPending);

        assert!(clock.on_callback(), "积压的请求应换成一帧新 callback");
        assert!(clock.pending());
        assert_eq!(clock.delivered(), 1);

        assert!(!clock.on_callback());
        assert!(!clock.pending());
        assert_eq!(clock.delivered(), 2);
    }

    #[test]
    fn suspended_surface_gets_no_callback() {
        let mut clock = FrameClock::new();
        assert_eq!(clock.request(false), FrameTicket::Blocked);
        assert!(!clock.pending());
        assert_eq!(clock.delivered(), 0);
    }

    #[test]
    fn idle_request_is_single_shot() {
        let mut clock = FrameClock::new();
        clock.request(true);
        assert!(!clock.on_callback(), "没人再要帧就不该自己续");
        assert!(!clock.pending());
    }
}
