//! 每个域一个节流（W3 的硬要求）：音频 250ms、网络 1s、电池 30s、亮度 5s、媒体 1s。
//!
//! 桥是**单线程轮询**，所以这里只算「这一轮哪几个域到期了」，不负责等待。
//! 纯逻辑、不碰时钟，方便单测把 `now` 往后拨。

use std::time::{Duration, Instant};

/// 十个域的采样间隔。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Intervals {
    pub audio: Duration,
    pub brightness: Duration,
    pub network: Duration,
    pub battery: Duration,
    pub media: Duration,
    /// 通知：服务层那个 store 是内存快照，读它很便宜，500ms 够跟手。
    pub notifications: Duration,
    /// 托盘：SNI 快照是内存里的 `ArcSwap`，读它不碰 D-Bus。
    pub tray: Duration,
    /// polkit 队列：只是一个 `Mutex<VecDeque>`，但认证请求要跟手。
    pub polkit: Duration,
    /// 启动器索引：`refresh()` 会扫 `.desktop`，只在真的过期/变了才动。
    pub apps: Duration,
    /// 暂存架：纯内存快照，但入料来自 Finder 点击，500ms 内要跟手。
    pub shelf: Duration,
}

impl Default for Intervals {
    fn default() -> Self {
        Self {
            // `wpctl` 一次要起进程，别比 4Hz 更勤；拖滑杆的即时反馈走 `set_volume_fast`。
            audio: Duration::from_millis(250),
            // 亮度键现在也走 OSD：1s 采样才能让提示跟手（brightnessctl 很轻）。
            brightness: Duration::from_secs(1),
            // nmcli / NetworkManager 本来就慢，1s 足够跟手。
            network: Duration::from_secs(1),
            // 电池百分比变化以分钟计。
            battery: Duration::from_secs(30),
            // 播放进度只要「换歌」能跟上。
            media: Duration::from_secs(1),
            notifications: Duration::from_millis(500),
            // 托盘图标什么时候出现由 SNI host 自己的 D-Bus 事件驱动，
            // 这里只负责把快照搬进外壳。
            tray: Duration::from_secs(1),
            // polkit 是「人等着输入密码」的场景，越短越好；队列本身不加锁竞争。
            polkit: Duration::from_millis(250),
            // 索引本身由 inotify 触发刷新，这里只是兜底（新装的应用 30s 内也能搜到）。
            apps: Duration::from_secs(30),
            // 暂存架只有在 Finder 入料 / 用户移除时变，500ms 够跟手。
            shelf: Duration::from_millis(500),
        }
    }
}

/// 本轮到期了哪几个域。第一次轮询全是 `true`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Due {
    pub audio: bool,
    pub brightness: bool,
    pub network: bool,
    pub battery: bool,
    pub media: bool,
    pub notifications: bool,
    pub tray: bool,
    pub polkit: bool,
    pub apps: bool,
    pub shelf: bool,
}

impl Due {
    pub fn any(self) -> bool {
        self.audio
            || self.brightness
            || self.network
            || self.battery
            || self.media
            || self.notifications
            || self.tray
            || self.polkit
            || self.apps
            || self.shelf
    }
}

/// 记着每个域上次采样的时刻。
#[derive(Debug, Clone)]
pub struct Ticker {
    intervals: Intervals,
    last: [Option<Instant>; 10],
}

const AUDIO: usize = 0;
const BRIGHTNESS: usize = 1;
const NETWORK: usize = 2;
const BATTERY: usize = 3;
const MEDIA: usize = 4;
const NOTIFICATIONS: usize = 5;
const TRAY: usize = 6;
const POLKIT: usize = 7;
const APPS: usize = 8;
const SHELF: usize = 9;

impl Ticker {
    pub fn new(intervals: Intervals) -> Self {
        Self {
            intervals,
            last: [None; 10],
        }
    }

    pub fn intervals(&self) -> Intervals {
        self.intervals
    }

    /// 到期的域；同时把它们的时间戳推到 `now`。
    pub fn due(&mut self, now: Instant) -> Due {
        let mut due = Due::default();

        let mut check = |slot: usize, interval: Duration, flag: &mut bool| {
            let ready = match self.last[slot] {
                None => true,
                Some(last) => now.saturating_duration_since(last) >= interval,
            };
            if ready {
                *flag = true;
                self.last[slot] = Some(now);
            }
        };

        check(AUDIO, self.intervals.audio, &mut due.audio);
        check(BRIGHTNESS, self.intervals.brightness, &mut due.brightness);
        check(NETWORK, self.intervals.network, &mut due.network);
        check(BATTERY, self.intervals.battery, &mut due.battery);
        check(MEDIA, self.intervals.media, &mut due.media);
        check(
            NOTIFICATIONS,
            self.intervals.notifications,
            &mut due.notifications,
        );
        check(TRAY, self.intervals.tray, &mut due.tray);
        check(POLKIT, self.intervals.polkit, &mut due.polkit);
        check(APPS, self.intervals.apps, &mut due.apps);
        check(SHELF, self.intervals.shelf, &mut due.shelf);

        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticker() -> Ticker {
        Ticker::new(Intervals::default())
    }

    #[test]
    fn first_round_samples_every_domain() {
        let now = Instant::now();
        let due = ticker().due(now);
        assert_eq!(
            due,
            Due {
                audio: true,
                brightness: true,
                network: true,
                battery: true,
                media: true,
                notifications: true,
                tray: true,
                polkit: true,
                apps: true,
                shelf: true,
            }
        );
        assert!(due.any());
    }

    #[test]
    fn second_round_inside_the_fastest_interval_is_quiet() {
        let t0 = Instant::now();
        let mut t = ticker();
        let _ = t.due(t0);
        let next = t.due(t0 + Duration::from_millis(100));
        assert!(!next.any(), "100ms 内不该有任何域到期：{next:?}");
    }

    #[test]
    fn each_domain_keeps_its_own_cadence() {
        let t0 = Instant::now();
        let mut t = ticker();
        let _ = t.due(t0);

        let at_300ms = t.due(t0 + Duration::from_millis(300));
        assert!(at_300ms.audio);
        assert!(at_300ms.polkit);
        assert!(!at_300ms.network);
        assert!(!at_300ms.battery);
        assert!(!at_300ms.tray);

        let at_1s = t.due(t0 + Duration::from_millis(1_000));
        assert!(at_1s.audio);
        assert!(at_1s.network);
        assert!(at_1s.media);
        assert!(at_1s.tray);
        assert!(at_1s.brightness);
        assert!(!at_1s.battery);

        let at_5s = t.due(t0 + Duration::from_secs(5));
        assert!(at_5s.brightness);
        assert!(!at_5s.battery);

        let at_30s = t.due(t0 + Duration::from_secs(30));
        assert!(at_30s.battery);
        assert!(at_30s.apps);
    }

    #[test]
    fn intervals_are_the_documented_ones() {
        let i = Intervals::default();
        assert_eq!(i.audio, Duration::from_millis(250));
        assert_eq!(i.brightness, Duration::from_secs(1));
        assert_eq!(i.network, Duration::from_secs(1));
        assert_eq!(i.battery, Duration::from_secs(30));
        assert_eq!(i.media, Duration::from_secs(1));
        assert_eq!(i.notifications, Duration::from_millis(500));
        assert_eq!(i.tray, Duration::from_secs(1));
        assert_eq!(i.polkit, Duration::from_millis(250));
        assert_eq!(i.apps, Duration::from_secs(30));
        assert_eq!(i.shelf, Duration::from_millis(500));
    }
}
