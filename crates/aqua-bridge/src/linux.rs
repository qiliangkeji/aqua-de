//! Linux 上的真实现：一个线程轮询 `aqua-services`，把变化压成 [`Event`]。
//!
//! 为什么是「轮询」而不是回调：服务层自己已经有 zbus 监听（NetworkManager、
//! MPRIS、pactl），但它的结构体没有暴露「变了」的通知（只有 `ArcSwap` 快照），
//! 所以这里按域去读快照、只把**变化**发出去。读快照是纯内存操作，
//! 真正慢的是服务层内部那 1-2s 一次的采样线程，那部分不会因为我们多看几眼变慢。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use aqua_services::record::{
    RecordAudio, RecordBackend, RecordOptions, RecordService, RecordStatus, RecordTarget,
};
use aqua_services::tray::dbus_menu::DBusMenuItem;
use aqua_services::{
    BatteryStatus, ClipboardItem, ClipboardService, ConfigService, LauncherService, LyricsService,
    MediaTrack, MprisService, NetworkService, NetworkStatus, PolkitAuthRequest,
    PolkitResponder, PolkitService, PowerProfile, PowerService, ShelfService, SniHostService, SniItem,
    SystemService, WeatherService,
};

use crate::model::{
    AppEntry, AppMenu, AudioDevice, AudioDevices, AudioState, BatteryState, BluetoothDevice,
    CaptureState, ClipboardEntry, Command, Event, IdleInhibitors, LyricsState, LyricLine, MediaState,
    NetworkState, Notification, PolkitPrompt, PowerAction, PowerMode, RecordAudioChoice, RecordPhase,
    RecordScope, RecordState, ShelfEntry, SnippetEntry, TrayItem, TrayMenuItem, WeatherState,
    WifiNetwork, fraction_to_percent, percent_to_fraction,
};
use crate::schedule::{Intervals, Ticker};
use crate::{Handle, Options};

/// 命令之间最多等这么久；同时也是采样节拍的上限（50ms，比最快的域 250ms 细）。
const IDLE_WAIT: Duration = Duration::from_millis(50);

/// 起桥线程。
pub fn spawn(options: Options) -> Option<Handle> {
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let (command_tx, command_rx) = std::sync::mpsc::channel();
    let alive = Arc::new(AtomicBool::new(true));
    let alive_in_thread = alive.clone();

    std::thread::Builder::new()
        .name("aqua-bridge".to_string())
        .spawn(move || {
            run(event_tx, command_rx, options);
            alive_in_thread.store(false, Ordering::Relaxed);
        })
        .ok()?;

    Some(Handle::new(event_rx, command_tx, alive))
}

/// 一条正在等密码的 polkit 请求。
///
/// 为什么不在命令处理里直接 `await`：认证要几十毫秒到几秒，桥线程一停，
/// 音量/媒体这些域全部跟着卡住。所以认证扔给 tokio，结果从
/// `std::sync::mpsc` 回来，下一次 50ms 的节拍再收。
struct PolkitWait {
    request: PolkitAuthRequest,
    /// 服务层那个 agent 的应答通道：**只有成功或取消才回**，
    /// 密码错时留着——polkit 的语义就是「同一个 cookie 可以重试」。
    responder: PolkitResponder,
    /// 正在验证的那次认证（`None` = 空闲，等用户输入）
    checking: Option<Receiver<Result<(), String>>>,
    /// 上一次失败的原因（给界面显示）
    error: Option<String>,
}

impl PolkitWait {
    fn prompt(&self) -> PolkitPrompt {
        PolkitPrompt {
            action_id: self.request.action_id.clone(),
            message: self.request.message.clone(),
            user_name: self.request.user_name.clone(),
        }
    }
}

/// 桥线程手里那一把服务。
///
/// 以前这些是 `run()` 里的局部变量 + 一堆 `&` 参数，加了托盘/polkit/启动器
/// 之后参数表已经长到没法读，收成一个结构体。
struct Domains {
    system: SystemService,
    network: NetworkService,
    power: PowerService,
    mpris: MprisService,
    record: RecordService,
    weather: Option<WeatherService>,
    lyrics: Option<LyricsService>,
    media: MediaState,
    tray: Option<SniHostService>,
    polkit: Option<PolkitService>,
    launcher: Option<LauncherService>,
    clipboard: Option<ClipboardService>,
    /// 暂存架：纯内存服务，没有 D-Bus 单例；出图模式也可以建（不抢 name）。
    shelf: Option<ShelfService>,
    /// 录屏后端启动时探测一次；没有 `gpu-screen-recorder`/`wl-screenrec` 就置 false。
    record_available: bool,
    /// 停止后 `RecordService` 会把 session 丢掉，路径只能由桥自己记。
    record_path: Arc<Mutex<Option<String>>>,
    record_error: Arc<Mutex<Option<String>>>,
    /// 这一路录制的「后端 · 目标 · 音频」摘要；停在最后一次的记录上，停止后清空。
    record_summary: Arc<Mutex<Option<String>>>,
    /// polkit 的「正在等密码」——responder 挂在这里，别的地方不能碰。
    pending_polkit: Option<PolkitWait>,
    /// logind 抑制剂的采样结果（服务层每 5s 问一次，主循环只读通道）。
    inhibitors: Option<Receiver<aqua_services::idle::Inhibitors>>,
}

impl Domains {
    fn new(options: Options) -> Self {
        // 构造即开始内部采样（每个服务自己起 tokio 任务，用的是 aqua-services 的
        // 兜底 runtime，所以这里不需要再带一个 Runtime 进来）。
        let system = SystemService::new();
        let network = NetworkService::new();
        let power = PowerService::new();
        let mpris = MprisService::new(ConfigService::new());
        let record = RecordService::new();
        let record_available = RecordBackend::detect_preferred().is_some();
        // 天气会主动连 wttr.in：出图/预览模式只轮询本地，不发外部请求。
        let weather = options.daemons.then(WeatherService::new);
        // 歌词同理：只有真桌面才去 lrclib.net 拉，出图模式不碰网络。
        let lyrics = options.daemons.then(LyricsService::new);

        // 托盘 host / polkit 代理都是**进程级单例**（抢 D-Bus name / 注册
        // AuthenticationAgent），出图模式绝不能起。
        let (tray, polkit, launcher, clipboard) = if options.daemons {
            let tray = SniHostService::new();
            tray.start();
            (Some(tray), Some(PolkitService::new()), Some(LauncherService::new()), Some(ClipboardService::new()))
        } else {
            (None, None, None, None)
        };
        // 暂存架不抢 D-Bus name，出图模式也给一份（`--shot` 能直接截到有内容的架子）。
        let shelf = Some(ShelfService::new());

        // logind 的抑制剂表：真桌面才问（出图模式不碰 D-Bus）。轮询在服务层的
        // tokio 里跑，桥主循环只从通道读结果，D-Bus 慢也不会把音量/媒体拖住。
        let inhibitors = options
            .daemons
            .then(aqua_services::idle::spawn_inhibitor_poller);

        Self {
            system,
            network,
            power,
            mpris,
            record,
            weather,
            lyrics,
            media: MediaState::default(),
            tray,
            polkit,
            launcher,
            clipboard,
            shelf,
            record_available,
            record_path: Arc::new(Mutex::new(None)),
            record_error: Arc::new(Mutex::new(None)),
            record_summary: Arc::new(Mutex::new(None)),
            pending_polkit: None,
            inhibitors,
        }
    }
}

fn run(tx: Sender<Event>, commands: Receiver<Command>, options: Options) {
    // 通知守护是**进程级单例**：出图模式（--shot）不能起，否则会把正在跑的
    // 桌面那个 org.freedesktop.Notifications 顶掉。
    // 抢不到 name 时（dunst / mako 已经在跑）只打一行日志，不影响其它域。
    if options.daemons {
        aqua_services::spawn_tokio(async {
            if let Err(err) = aqua_services::notifications::start_notification_server().await {
                eprintln!("[bridge] 通知守护没起来（可能已被别的守护占用）：{err}");
            }
        });
    }

    let mut domains = Domains::new(options);
    let mut ticker = Ticker::new(Intervals::default());

    let mut last_audio: Option<AudioState> = None;
    let mut last_audio_devices: Option<AudioDevices> = None;
    let mut last_brightness: Option<f32> = None;
    let mut last_network: Option<NetworkState> = None;
    let mut last_battery: Option<Option<BatteryState>> = None;
    let mut last_power: Option<PowerMode> = None;
    let mut last_record: Option<RecordState> = None;
    let mut last_capture: Option<CaptureState> = None;
    let mut last_weather: Option<Option<WeatherState>> = None;
    let mut last_media: Option<MediaState> = None;
    let mut last_lyrics: Option<Option<LyricsState>> = None;
    let mut lyrics_key = String::new();
    let mut last_notifications: Option<Vec<Notification>> = None;
    let mut last_tray: Option<Vec<TrayItem>> = None;
    let mut last_apps: Option<Vec<AppEntry>> = None;
    let mut last_polkit: Option<Option<PolkitPrompt>> = None;
    let mut last_shelf: Option<Vec<ShelfEntry>> = None;
    let mut last_inhibitors: Option<IdleInhibitors> = None;

    loop {
        // ⓪ polkit 的认证结果（异步回来的）先收掉：它决定提示框留不留。
        poll_polkit_results(&mut domains, &tx);

        // 外部 idle / sleep 抑制剂：后台 task 每 5s 问一次 logind，这里只收变化。
        if let Some(rx) = &domains.inhibitors {
            while let Ok(status) = rx.try_recv() {
                let status = IdleInhibitors {
                    idle: status.idle,
                    sleep: status.sleep,
                };
                if last_inhibitors != Some(status) {
                    last_inhibitors = Some(status);
                    let _ = tx.send(Event::Inhibitors(status));
                }
            }
        }

        // ① 命令：阻塞到「有命令」或 50ms 到点，正好当这一轮的节拍。
        match commands.recv_timeout(IDLE_WAIT) {
            Ok(command) => apply(command, &mut domains, &tx),
            Err(RecvTimeoutError::Timeout) => {}
            // 句柄没了（外壳退出）→ 线程跟着退出。
            Err(RecvTimeoutError::Disconnected) => break,
        }

        // ② 采样：只读到期的那几个域，只在变化时发事件。
        let due = ticker.due(Instant::now());

        if due.audio {
            let status = domains.system.get_status();
            // 隐私指示：摄像头/麦克风占用跟音频同一个节拍读（纯 ArcSwap 快照）。
            let capture_status = domains.system.get_capture_status();
            let capture = CaptureState {
                camera: capture_status.camera_in_use,
                microphone: capture_status.microphone_in_use,
                camera_apps: capture_status.camera_apps.clone(),
                microphone_apps: capture_status.microphone_apps.clone(),
            };
            // 比较按引用做，只有真的变了才克隆一份留给下一轮比。原来写成
            // `last_capture != Some(capture)` 会先把 capture 移进比较里，后面两行
            // 再用它就直接 E0382——这段只在 Linux 上编，Windows 上 check 不到。
            if last_capture.as_ref() != Some(&capture) {
                last_capture = Some(capture.clone());
                let _ = tx.send(Event::Capture(capture));
            }
            let audio = AudioState::from_percent(status.volume, status.is_muted);
            if last_audio != Some(audio) {
                last_audio = Some(audio);
                let _ = tx.send(Event::Audio(audio));
            }
            let devices = AudioDevices {
                sinks: status
                    .audio_sinks
                    .iter()
                    .map(|sink| audio_device(&sink.name, &sink.description, sink.is_default))
                    .collect(),
                sources: status
                    .audio_sources
                    .iter()
                    .map(|source| audio_device(&source.name, &source.description, source.is_default))
                    .collect(),
                input_volume: status.input_volume.min(100) as u8,
                input_muted: status.is_input_muted,
            };
            if last_audio_devices.as_ref() != Some(&devices) {
                last_audio_devices = Some(devices.clone());
                let _ = tx.send(Event::AudioDevices(devices));
            }
        }

        if due.brightness {
            let raw = aqua_services::system::brightness::fetch_brightness();
            if let Ok(percent) = block_on(raw) {
                let value = percent_to_fraction(percent);
                if last_brightness != Some(value) {
                    last_brightness = Some(value);
                    let _ = tx.send(Event::Brightness(value));
                }
            }
        }

        if due.network {
            let state = network_state(&domains.network.get_status());
            if last_network.as_ref() != Some(&state) {
                last_network = Some(state.clone());
                let _ = tx.send(Event::Network(state));
            }
        }

        if due.battery {
            let state = battery_state(domains.power.get_battery());
            if last_battery != Some(state) {
                last_battery = Some(state);
                let _ = tx.send(Event::Battery(state));
            }
            let mode = power_mode(domains.power.get_active_profile());
            if last_power != Some(mode) {
                last_power = Some(mode);
                let _ = tx.send(Event::Power(mode));
            }
            if let Some(weather) = &domains.weather {
                let state = weather.get_status().map(weather_state);
                if last_weather.as_ref() != Some(&state) {
                    last_weather = Some(state.clone());
                    let _ = tx.send(Event::Weather(state));
                }
            }
        }

        if due.notifications {
            let list: Vec<Notification> = aqua_services::notifications::NotificationStore::global()
                .get_all_notifications()
                .iter()
                .map(notification_state)
                .collect();
            if last_notifications.as_ref() != Some(&list) {
                last_notifications = Some(list.clone());
                let _ = tx.send(Event::Notifications(list));
            }
        }

        if due.media {
            let track = domains.mpris.get_current_track();
            let key = format!(
                "{} - {} - {}",
                track.title.to_lowercase(),
                track.artist.to_lowercase(),
                track.album.to_lowercase()
            );
            if key != lyrics_key {
                lyrics_key = key;
                if let Some(lyrics) = &domains.lyrics {
                    if !track.title.is_empty() && track.title != "Silence" {
                        lyrics.fetch_lyrics_in_background(
                            track.title.clone(),
                            track.artist.clone(),
                            (!track.album.is_empty()).then(|| track.album.clone()),
                            track.length_micros.map(|micros| {
                                (micros.max(0) as u64) / 1_000_000
                            }),
                        );
                    }
                }
            }

            let state = media_state(&track);
            domains.media = state.clone();
            if last_media.as_ref() != Some(&state) {
                last_media = Some(state.clone());
                let _ = tx.send(Event::Media(state));
            }

            let lyrics = domains
                .lyrics
                .as_ref()
                .and_then(|service| lyrics_snapshot(&track, service));
            if last_lyrics.as_ref() != Some(&lyrics) {
                last_lyrics = Some(lyrics.clone());
                let _ = tx.send(Event::Lyrics(lyrics));
            }

            let record = record_state(&domains);
            if last_record.as_ref() != Some(&record) {
                last_record = Some(record.clone());
                let _ = tx.send(Event::Record(record));
            }
        }

        if due.tray
            && let Some(tray) = &domains.tray
        {
            let items = tray_state(&tray.get_items());
            if last_tray.as_ref() != Some(&items) {
                last_tray = Some(items.clone());
                let _ = tx.send(Event::Tray(items));
            }
        }

        if due.shelf
            && let Some(shelf) = &domains.shelf
        {
            let items: Vec<ShelfEntry> = shelf
                .get_items()
                .iter()
                .map(shelf_entry)
                .collect();
            if last_shelf.as_ref() != Some(&items) {
                last_shelf = Some(items.clone());
                let _ = tx.send(Event::Shelf(items));
            }
        }

        if due.polkit
            && let Some(polkit) = &domains.polkit
        {
            // 权威方撤销（超时 / 别处认证成功）→ 把提示收掉。
            while let Some(cookie) = polkit.pop_cancelled() {
                if domains
                    .pending_polkit
                    .as_ref()
                    .is_some_and(|wait| wait.request.cookie == cookie)
                {
                    domains.pending_polkit = None;
                }
            }

            // 新请求进来：一次只显示一条，后面的排队（polkit 自己会来催）。
            if domains.pending_polkit.is_none()
                && let Some((request, responder)) = polkit.pop_request()
            {
                domains.pending_polkit = Some(PolkitWait {
                    request,
                    responder,
                    checking: None,
                    error: None,
                });
            }

            let prompt = domains
                .pending_polkit
                .as_ref()
                .map(PolkitWait::prompt);
            if last_polkit.as_ref() != Some(&prompt) {
                last_polkit = Some(prompt.clone());
                let _ = tx.send(Event::Polkit(prompt));
            }
        }

        if due.apps
            && let Some(launcher) = &domains.launcher
        {
            let list: Vec<AppEntry> = launcher
                .get_apps()
                .iter()
                .map(app_entry)
                .collect();
            if last_apps.as_ref() != Some(&list) {
                last_apps = Some(list.clone());
                let _ = tx.send(Event::Apps(list));
            }
        }
    }
}

/// 在桥线程里跑一小段异步（`fetch_brightness` 读 sysfs，很轻）。
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    aqua_services::tokio_handle().block_on(future)
}

/// 收掉异步认证的结果：成功就给 polkit 应答并关提示，失败就留着提示重输。
fn poll_polkit_results(domains: &mut Domains, tx: &Sender<Event>) {
    let finished = match domains
        .pending_polkit
        .as_ref()
        .and_then(|wait| wait.checking.as_ref())
    {
        Some(rx) => match rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err("polkit-agent-helper 提前退出".to_string()))
            }
        },
        None => return,
    };

    match finished {
        Some(Ok(())) => {
            if let Some(done) = domains.pending_polkit.take() {
                let _ = done.responder.send(Ok(()));
            }
            let _ = tx.send(Event::Polkit(None));
        }
        Some(Err(err)) => {
            eprintln!("[bridge] polkit 认证失败：{err}");
            if let Some(wait) = domains.pending_polkit.as_mut() {
                wait.checking = None;
                wait.error = Some("密码不正确".to_string());
            }
            let _ = tx.send(Event::PolkitFailed("密码不正确".to_string()));
        }
        None => {}
    }
}

fn apply(command: Command, domains: &mut Domains, tx: &Sender<Event>) {
    match command {
        Command::SetVolume(value) => domains.system.set_volume_fast(fraction_to_percent(value)),
        Command::ToggleMute => {
            let system = domains.system.clone();
            aqua_services::spawn_tokio(async move {
                let _ = system.toggle_mute().await;
            });
        }
        Command::SetInputVolume(value) => {
            domains
                .system
                .set_input_volume_fast(fraction_to_percent(value));
        }
        Command::ToggleInputMute => {
            let system = domains.system.clone();
            aqua_services::spawn_tokio(async move {
                let _ = system.toggle_input_mute().await;
            });
        }
        Command::SetDefaultSink(name) => {
            let system = domains.system.clone();
            aqua_services::spawn_tokio(async move {
                let _ = system.set_default_sink(&name).await;
            });
        }
        Command::SetDefaultSource(name) => {
            let system = domains.system.clone();
            aqua_services::spawn_tokio(async move {
                let _ = system.set_default_source(&name).await;
            });
        }
        Command::SetBrightness(value) => {
            let percent = fraction_to_percent(value);
            let system = domains.system.clone();
            aqua_services::spawn_tokio(async move {
                let _ = system.set_brightness(percent).await;
            });
        }
        Command::ToggleWifi => domains.network.toggle_wifi(),
        Command::ToggleBluetooth => domains.network.toggle_bluetooth(),
        Command::RescanWifi => domains.network.rescan_wifi(),
        Command::ConnectWifi { ssid, password } => {
            domains.network.connect_wifi(&ssid, password.as_deref());
        }
        Command::DisconnectWifi(ssid) => domains.network.disconnect_wifi(&ssid),
        Command::ForgetWifi(ssid) => {
            if crate::netcfg::validate_ssid(&ssid).is_ok() {
                domains
                    .network
                    .run_nmcli_seq(vec![crate::netcfg::forget_wifi_args(&ssid)]);
            }
        }
        Command::ConnectHiddenWifi {
            ssid,
            password,
            security,
        } => {
            if crate::netcfg::validate_ssid(&ssid).is_ok()
                && crate::netcfg::validate_wifi_secret(security, &password).is_ok()
            {
                domains
                    .network
                    .run_nmcli_seq(crate::netcfg::hidden_wifi_args(&ssid, security, &password));
            }
        }
        Command::ConnectEnterpriseWifi(config) => {
            if config.validate().is_ok() {
                domains
                    .network
                    .run_nmcli_seq(crate::netcfg::enterprise_wifi_args(&config));
            }
        }
        Command::ImportVpn(path) => {
            if crate::netcfg::validate_import_path(&path).is_ok() {
                run_nmcli(crate::netcfg::import_vpn_args(&path));
            }
        }
        Command::AddWireGuard(spec) => {
            if spec.validate().is_ok() {
                run_nmcli_seq(crate::netcfg::wireguard_args(&spec));
            }
        }
        Command::OpenPortalLogin => run_portal_login(),
        Command::ScanBluetooth => domains.network.start_bluetooth_scan(),
        Command::ConnectBluetooth(mac) => domains.network.connect_bluetooth(&mac),
        Command::DisconnectBluetooth(mac) => domains.network.disconnect_bluetooth(&mac),
        Command::BluetoothForget(mac) => domains.network.forget_bluetooth(&mac),
        Command::ConnectVpn(name) => {
            if crate::netcfg::validate_vpn_name(&name).is_ok() {
                run_nmcli(crate::netcfg::vpn_args(&name, true));
            }
        }
        Command::DisconnectVpn(name) => {
            if crate::netcfg::validate_vpn_name(&name).is_ok() {
                run_nmcli(crate::netcfg::vpn_args(&name, false));
            }
        }
        Command::StartHotspot { ssid, password } => {
            if crate::netcfg::validate_hotspot(&ssid, &password).is_ok() {
                run_nmcli(crate::netcfg::hotspot_args(&ssid, &password));
            }
        }
        Command::StopHotspot => run_nmcli(crate::netcfg::stop_hotspot_args()),
        Command::SetStaticIpv4 {
            interface,
            address,
            prefix,
            gateway,
            dns,
        } => {
            let config = crate::netcfg::StaticIpv4 {
                address,
                prefix,
                gateway,
                dns,
            };
            if !interface.trim().is_empty() && config.validate().is_ok() {
                for args in crate::netcfg::static_ipv4_args(&interface, &config) {
                    run_nmcli(args);
                }
            }
        }
        Command::ClearStaticIpv4(interface) => {
            if !interface.trim().is_empty() {
                for args in crate::netcfg::clear_static_ipv4_args(&interface) {
                    run_nmcli(args);
                }
            }
        }
        Command::SetPowerMode(mode) => {
            domains.power.set_active_profile(power_profile(mode));
        }
        Command::StartRecording {
            directory,
            target,
            audio,
        } => start_recording(domains, tx, directory, target, audio),
        Command::StopRecording => stop_recording(domains, tx),
        Command::TogglePauseRecording => {
            let record = domains.record.clone();
            let error = domains.record_error.clone();
            aqua_services::spawn_tokio(async move {
                if let Err(err) = record.toggle_pause().await
                    && let Ok(mut slot) = error.lock()
                {
                    *slot = Some(err);
                }
            });
        }
        Command::CloseNotification(id) => {
            aqua_services::notifications::NotificationStore::global().remove_notification(id);
        }
        Command::SetDnd(enabled) => {
            aqua_services::notifications::NotificationStore::global().set_dnd(enabled);
        }
        Command::InvokeNotificationAction { id, key } => {
            aqua_services::notifications::NotificationStore::global().invoke_action(id, key);
        }
        Command::MediaPlayPause
        | Command::MediaNext
        | Command::MediaPrevious
        | Command::MediaStop => {
            let bus = domains.media.bus_name.clone();
            if bus.is_empty() {
                return;
            }
            let next = matches!(command, Command::MediaNext);
            let previous = matches!(command, Command::MediaPrevious);
            let stop = matches!(command, Command::MediaStop);
            aqua_services::spawn_tokio(async move {
                if next {
                    let _ = MprisService::next_bus(&bus).await;
                } else if previous {
                    let _ = MprisService::previous_bus(&bus).await;
                } else if stop {
                    let _ = MprisService::stop_bus(&bus).await;
                } else {
                    let _ = MprisService::play_pause_bus(&bus).await;
                }
            });
        }

        Command::TrayActivate(index) => {
            if let Some(tray) = &domains.tray {
                tray.activate_item(index);
            }
        }
        Command::TrayMenuItem { tray, id } => {
            if let Some(service) = &domains.tray
                && let Some(item) = service.get_items().get(tray)
                && let Some(path) = &item.menu_path
            {
                service.trigger_menu(item.bus_name.clone(), path.clone(), id);
            }
        }

        // 应用菜单发现要问好几次 D-Bus（属性、ListNames、GetLayout），
        // 放到服务层 runtime 里跑，桥主循环继续采样音量/网络。
        Command::RequestAppMenu {
            window_id,
            app_id,
            pid,
        } => {
            let tx = tx.clone();
            aqua_services::spawn_tokio(async move {
                let located = tokio::time::timeout(
                    Duration::from_millis(1800),
                    aqua_services::appmenu::fetch(&app_id, pid, window_id),
                )
                .await
                .ok()
                .flatten();
                let (bus_name, path, roots) = match located {
                    Some(menu) => (
                        menu.bus_name,
                        menu.path,
                        menu.roots.iter().filter_map(menu_item).collect(),
                    ),
                    None => (String::new(), String::new(), Vec::new()),
                };
                let _ = tx.send(Event::AppMenu(AppMenu {
                    window_id,
                    app_id,
                    bus_name,
                    path,
                    roots,
                }));
            });
        }
        Command::AppMenuItem { bus_name, path, id } => {
            aqua_services::spawn_tokio(async move {
                if let Err(err) = aqua_services::appmenu::activate(&bus_name, &path, id).await {
                    eprintln!("[appmenu] 点击没有送达（{bus_name} {path} #{id}）：{err}");
                }
            });
        }

        Command::CancelPolkit => {
            if let Some(wait) = domains.pending_polkit.take() {
                let _ = wait.responder.send(Err("cancelled by user".to_string()));
            }
            let _ = tx.send(Event::Polkit(None));
        }
        Command::AnswerPolkit(password) => {
            // 空密码 = 取消；否则认证，失败时**保留请求**让用户重输
            // （polkit 的 cookie 在本次 BeginAuthentication 里一直有效）。
            if password.is_empty() {
                if let Some(wait) = domains.pending_polkit.take() {
                    let _ = wait.responder.send(Err("cancelled by user".to_string()));
                }
                let _ = tx.send(Event::Polkit(None));
                return;
            }
            let Some(wait) = domains.pending_polkit.as_mut() else {
                return;
            };
            if wait.checking.is_some() {
                // 上一次还在验，别叠第二个 helper 进程。
                return;
            }
            let (result_tx, result_rx) = std::sync::mpsc::channel();
            wait.checking = Some(result_rx);
            wait.error = None;

            let user = wait.request.user_name.clone();
            let cookie = wait.request.cookie.clone();
            aqua_services::spawn_tokio(async move {
                let result = aqua_services::authenticate_user(&user, &cookie, &password).await;
                let _ = result_tx.send(result);
            });
        }

        Command::Sleep => {
            let tx = tx.clone();
            aqua_services::spawn_tokio(async move {
                if let Err(err) = aqua_services::power::logind::sleep().await {
                    eprintln!("[bridge] 睡眠失败：{err}");
                    let _ = tx.send(Event::PowerFailed {
                        action: PowerAction::Sleep,
                        message: err.to_string(),
                    });
                }
            });
        }
        Command::Restart => {
            let tx = tx.clone();
            aqua_services::spawn_tokio(async move {
                if let Err(err) = aqua_services::power::logind::reboot().await {
                    eprintln!("[bridge] 重启失败：{err}");
                    let _ = tx.send(Event::PowerFailed {
                        action: PowerAction::Restart,
                        message: err.to_string(),
                    });
                }
            });
        }
        Command::ShutDown => {
            let tx = tx.clone();
            aqua_services::spawn_tokio(async move {
                if let Err(err) = aqua_services::power::logind::power_off().await {
                    eprintln!("[bridge] 关机失败：{err}");
                    let _ = tx.send(Event::PowerFailed {
                        action: PowerAction::ShutDown,
                        message: err.to_string(),
                    });
                }
            });
        }
        Command::LogOut => {
            let tx = tx.clone();
            aqua_services::spawn_tokio(async move {
                if let Err(err) = aqua_services::power::logind::log_out().await {
                    eprintln!("[bridge] 退出登录失败：{err}");
                    let _ = tx.send(Event::PowerFailed {
                        action: PowerAction::LogOut,
                        message: err.to_string(),
                    });
                }
            });
        }
        Command::Unlock(password) => {
            // PAM 是阻塞调用（会话越长越慢），扔进阻塞线程池，别卡住轮询；
            // 结果用 `Event::Auth` 回给外壳，成功才真的解锁。
            let events = tx.clone();
            aqua_services::spawn_blocking(move || {
                let ok = match aqua_services::pam::PamService::authenticate_current_user(&password) {
                    Ok(ok) => ok,
                    Err(err) => {
                        eprintln!("[bridge] 锁屏认证失败：{err}");
                        false
                    }
                };
                let _ = events.send(Event::Auth(ok));
            });
        }

        Command::ChangePassword { current, new } => {
            // 和 Unlock 一样是阻塞 PAM；结果用 `Event::PasswordChanged` 回给设置页。
            let events = tx.clone();
            aqua_services::spawn_blocking(move || {
                let ok =
                    match aqua_services::pam::PamService::change_current_user_password(&current, &new)
                    {
                        Ok(ok) => ok,
                        Err(err) => {
                            eprintln!("[bridge] 改密码失败：{err}");
                            false
                        }
                    };
                let _ = events.send(Event::PasswordChanged(ok));
            });
        }

        Command::AddUser { name, password } => {
            // pkexec 会弹外壳自己的 polkit 卡片；密码只走 stdin，不进 argv。
            let events = tx.clone();
            aqua_services::spawn_blocking(move || {
                let result = add_local_user(&name, &password);
                let _ = events.send(Event::UserAdded(result));
            });
        }

        Command::EjectVolume(path) => eject_volume(path),

        Command::LaunchApp(id) => {
            if let Some(launcher) = &domains.launcher
                && let Some(app) = launcher
                    .get_apps()
                    .iter()
                    .find(|app| app.id == id)
                    .cloned()
            {
                if let Err(err) = app.launch() {
                    eprintln!("[launcher] 启动 {} 失败：{err:#}", app.name);
                }
            }
        }
        Command::QuitApp { id, force } => {
            // 外壳没有 pid：从 `.desktop` 的 `Exec` 里取可执行文件名，
            // 按 comm 精确匹配（`pkill -x`），避免 `-f` 把路径里带同一个词的
            // 编辑器 / 终端也一起杀掉。
            let program = domains
                .launcher
                .as_ref()
                .and_then(|launcher| {
                    launcher
                        .get_apps()
                        .iter()
                        .find(|app| app.id == id)
                        .map(|app| app.exec.clone())
                })
                .and_then(|exec| {
                    exec.split_whitespace()
                        .next()
                        .map(|program| program.to_string())
                });
            let Some(program) = program else {
                return;
            };
            let Some(name) = std::path::Path::new(&program)
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.to_string())
            else {
                return;
            };
            let signal = if force { "-KILL" } else { "-TERM" };
            let _ = ProcessCommand::new("pkill")
                .args([signal, "-x", &name])
                .status();
        }
        Command::RefreshClipboard => {
            if let Some(clipboard) = domains.clipboard.clone() {
                let events = tx.clone();
                aqua_services::spawn_blocking(move || {
                    publish_clipboard(&clipboard, &events);
                });
            }
        }
        Command::CopyClipboard(id) => {
            if let Some(clipboard) = &domains.clipboard {
                let items = clipboard.fetch_history();
                if let Some(item) = items.iter().find(|item| item.id == id) {
                    let _ = clipboard.copy_item(item);
                }
            }
        }
        Command::CopyText(text) => {
            if let Some(clipboard) = &domains.clipboard {
                let _ = clipboard.copy_text(&text);
            }
        }
        Command::ReadClipboard => {
            let text = domains
                .clipboard
                .as_ref()
                .and_then(ClipboardService::read_text);
            let _ = tx.send(Event::ClipboardText(text));
        }
        Command::ReadClipboardFiles => {
            let paths = domains
                .clipboard
                .as_ref()
                .map(ClipboardService::read_files)
                .unwrap_or_default();
            let _ = tx.send(Event::ClipboardFiles(paths));
        }
        Command::CopyPaths(paths) => {
            // 和暂存架同一条实现：`text/uri-list` + GNOME 的 copied-files 头，
            // 外部文件管理器（Nautilus/Thunar/Dolphin）才能直接粘贴。
            if let Some(shelf) = &domains.shelf {
                let paths: Vec<std::path::PathBuf> = paths
                    .iter()
                    .filter(|path| std::path::Path::new(path).exists())
                    .map(std::path::PathBuf::from)
                    .collect();
                if !paths.is_empty() {
                    shelf.copy_paths(&paths);
                }
            }
        }
        Command::ClearClipboard => {
            if let Some(clipboard) = &domains.clipboard {
                clipboard.clear_history();
            }
        }
        Command::PinClipboard(id) => {
            if let Some(clipboard) = &domains.clipboard {
                if let Some(item) = clipboard
                    .fetch_history()
                    .into_iter()
                    .find(|item| item.id == id)
                {
                    clipboard.pin_from_history(&item);
                }
                publish_clipboard(clipboard, &tx);
            }
        }
        Command::AddSnippet(content) => {
            if let Some(clipboard) = &domains.clipboard {
                let title = content
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(24)
                    .collect::<String>();
                let title = if title.trim().is_empty() {
                    "剪贴片段".to_string()
                } else {
                    title
                };
                clipboard.add_snippet(&title, &content);
                publish_clipboard(clipboard, &tx);
            }
        }
        Command::CopySnippet(id) => {
            if let Some(clipboard) = &domains.clipboard {
                let _ = clipboard.copy_snippet(&id);
            }
        }
        Command::UnpinSnippet(id) => {
            if let Some(clipboard) = &domains.clipboard {
                clipboard.remove_snippet(&id);
                publish_clipboard(clipboard, &tx);
            }
        }
        Command::UnpinClipboard(content) => {
            if let Some(clipboard) = &domains.clipboard {
                let id = clipboard
                    .get_snippets()
                    .into_iter()
                    .find(|snippet| snippet.content == content)
                    .map(|snippet| snippet.id);
                if let Some(id) = id {
                    clipboard.remove_snippet(&id);
                }
                publish_clipboard(clipboard, &tx);
            }
        }
        Command::AddToShelf(paths) => {
            if let Some(shelf) = &domains.shelf {
                let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
                shelf.add_paths(&paths);
            }
        }
        Command::RemoveShelfItem(id) => {
            if let Some(shelf) = &domains.shelf {
                shelf.remove_item(&id);
            }
        }
        Command::ClearShelf => {
            if let Some(shelf) = &domains.shelf {
                shelf.clear();
            }
        }
        Command::CopyShelfItem(id) => {
            if let Some(shelf) = &domains.shelf
                && let Some(item) = shelf
                    .get_items()
                    .into_iter()
                    .find(|item| item.id == id)
            {
                shelf.copy_item(&item);
            }
        }
        Command::CopyShelfAll => {
            if let Some(shelf) = &domains.shelf {
                shelf.copy_all();
            }
        }
        Command::PlaySound(event) => {
            play_system_sound(&event);
        }
    }
}

/// 服务层的 `ShelfItem` → 桥的平铺结构。
fn shelf_entry(item: &aqua_services::ShelfItem) -> ShelfEntry {
    ShelfEntry {
        id: item.id.clone(),
        path: item.path.to_string_lossy().to_string(),
        name: item.name.clone(),
        size_bytes: item.size_bytes,
        is_dir: item.is_dir,
        is_image: item.is_image,
    }
}

/// 尽力播放系统提示音：优先 paplay，再退回 pw-play；都不存在就静默。
///
/// 不阻塞桥线程：`spawn` 之后不管子进程，播放器自己会退出。
fn play_system_sound(event: &str) {
    let candidates: &[&str] = match event {
        "message-new-instant" => &[
            "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga",
            "/usr/share/sounds/freedesktop/stereo/message.oga",
            "/usr/share/sounds/gnome/default/alerts/glass.ogg",
        ],
        _ => &[
            "/usr/share/sounds/freedesktop/stereo/complete.oga",
            "/usr/share/sounds/gnome/default/alerts/glass.ogg",
        ],
    };

    for player in ["paplay", "pw-play"] {
        for path in candidates {
            if !Path::new(path).is_file() {
                continue;
            }
            if ProcessCommand::new(player)
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok()
            {
                return;
            }
        }
    }
}

fn audio_device(name: &str, description: &str, is_default: bool) -> AudioDevice {
    AudioDevice {
        name: name.to_string(),
        description: if description.trim().is_empty() {
            name.to_string()
        } else {
            description.to_string()
        },
        is_default,
    }
}

fn power_mode(profile: PowerProfile) -> PowerMode {
    match profile {
        PowerProfile::Performance => PowerMode::Performance,
        PowerProfile::Balanced => PowerMode::Balanced,
        PowerProfile::PowerSaver => PowerMode::PowerSaver,
    }
}

fn power_profile(mode: PowerMode) -> PowerProfile {
    match mode {
        PowerMode::Performance => PowerProfile::Performance,
        PowerMode::Balanced => PowerProfile::Balanced,
        PowerMode::PowerSaver => PowerProfile::PowerSaver,
    }
}

fn weather_state(status: aqua_services::WeatherStatus) -> WeatherState {
    WeatherState {
        temp_c: status.temp_c,
        description: status.description,
        city: status.city,
        icon: status.icon.to_string(),
    }
}

fn record_state(domains: &Domains) -> RecordState {
    let phase = match domains.record.get_status() {
        RecordStatus::Recording => RecordPhase::Recording,
        RecordStatus::Paused => RecordPhase::Paused,
        RecordStatus::Stopped => RecordPhase::Stopped,
    };
    RecordState {
        phase,
        duration_secs: domains.record.get_duration_secs(),
        output_path: domains
            .record_path
            .lock()
            .ok()
            .and_then(|slot| slot.clone()),
        available: domains.record_available,
        error: domains.record_error.lock().ok().and_then(|slot| slot.clone()),
        summary: domains
            .record_summary
            .lock()
            .ok()
            .and_then(|slot| slot.clone()),
    }
}

/// 外壳给的「录什么」→ 服务层的目标。
fn record_target(scope: Option<RecordScope>) -> RecordTarget {
    match scope {
        None | Some(RecordScope::Screen) => RecordTarget::Screen,
        Some(RecordScope::Monitor(name)) => RecordTarget::Monitor(name),
        Some(RecordScope::Region {
            x,
            y,
            width,
            height,
        }) => RecordTarget::Region {
            x,
            y,
            width,
            height,
        },
        Some(RecordScope::Window {
            id,
            x,
            y,
            width,
            height,
        }) => RecordTarget::Window {
            id,
            x,
            y,
            width,
            height,
        },
    }
}

/// 外壳给的「录哪一路声音」→ 服务层的音频模式 + 具体设备。
fn record_audio(choice: Option<RecordAudioChoice>) -> (RecordAudio, Option<String>) {
    match choice {
        // 没传 = 老行为：桌面声音，用后端默认那一路。
        None | Some(RecordAudioChoice::Desktop) => (RecordAudio::Desktop, None),
        Some(RecordAudioChoice::None) => (RecordAudio::None, None),
        Some(RecordAudioChoice::Microphone) => (RecordAudio::Microphone, None),
        Some(RecordAudioChoice::Both) => (RecordAudio::Both, None),
        // 指定了源就整条走 Custom：桌面声音的 `<sink>.monitor` 也是普通 source。
        Some(RecordAudioChoice::Device(id)) => (RecordAudio::Custom(id.clone()), Some(id)),
    }
}

fn start_recording(
    domains: &Domains,
    _tx: &Sender<Event>,
    directory: Option<String>,
    target: Option<RecordScope>,
    audio: Option<RecordAudioChoice>,
) {
    let Some(backend) = RecordBackend::detect_preferred() else {
        if let Ok(mut error) = domains.record_error.lock() {
            *error = Some("没有可用的录屏后端（缺 gpu-screen-recorder / wl-screenrec / wf-recorder）".into());
        }
        return;
    };
    let service = domains.record.clone();
    let path = domains.record_path.clone();
    let error = domains.record_error.clone();
    let summary_slot = domains.record_summary.clone();
    let (audio, audio_device) = record_audio(audio);
    let target = record_target(target);
    aqua_services::spawn_tokio(async move {
        // 目录由外壳的「保存位置」传进来；空/没传就走 ~/Videos。
        let dir = directory
            .map(|dir| dir.trim().to_string())
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        let options = RecordOptions {
            backend,
            target,
            audio,
            audio_device,
            output_path: dir
                .as_deref()
                .map(|dir| RecordService::generate_output_path_in(Some(dir), "mp4")),
            ..RecordOptions::default()
        };
        match service.start(options).await {
            Ok(output) => {
                if let Ok(mut slot) = path.lock() {
                    *slot = Some(output.to_string_lossy().into_owned());
                }
                if let Ok(mut slot) = error.lock() {
                    *slot = None;
                }
                // 先把 await 做完再拿锁：MutexGuard 不能跨 await，否则
                // 这个 future 不是 Send，spawn_tokio 在 Linux 上直接编不过。
                let summary = service.get_active_summary().await;
                if let Ok(mut slot) = summary_slot.lock() {
                    *slot = summary;
                }
            }
            Err(message) => {
                if let Ok(mut slot) = error.lock() {
                    *slot = Some(message);
                }
                if let Ok(mut slot) = summary_slot.lock() {
                    *slot = None;
                }
            }
        }
    });
}

fn stop_recording(domains: &Domains, _tx: &Sender<Event>) {
    let service = domains.record.clone();
    let path = domains.record_path.clone();
    let error = domains.record_error.clone();
    let summary_slot = domains.record_summary.clone();
    aqua_services::spawn_tokio(async move {
        match service.stop().await {
            Ok(output) => {
                if let Ok(mut slot) = path.lock() {
                    *slot = Some(output.to_string_lossy().into_owned());
                }
                if let Ok(mut slot) = error.lock() {
                    *slot = None;
                }
            }
            Err(message) => {
                if let Ok(mut slot) = error.lock() {
                    *slot = Some(message);
                }
            }
        }
        if let Ok(mut slot) = summary_slot.lock() {
            *slot = None;
        }
    });
}

/// 后台跑一条 `nmcli`，把 stderr 留在日志里；UI 的状态仍由下一次轮询回读。
fn run_nmcli(args: Vec<String>) {
    std::thread::spawn(move || match std::process::Command::new("nmcli").args(&args).output() {
        Ok(output) if !output.status.success() => {
            eprintln!(
                "nmcli {:?} 失败：{}",
                args,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Err(error) => eprintln!("nmcli 起不来：{error}"),
        _ => {}
    });
}

/// 一串必须按顺序跑的 nmcli 命令（`connection add` → `connection up`）。
///
/// 前一条失败就停：`up` 一个没建成的连接只会再报一次错，掩盖真正的原因。
fn run_nmcli_seq(commands: Vec<Vec<String>>) {
    std::thread::spawn(move || {
        for args in commands {
            match std::process::Command::new("nmcli").args(&args).output() {
                Ok(output) if output.status.success() => {}
                Ok(output) => {
                    eprintln!(
                        "nmcli {:?} 失败：{}",
                        args,
                        String::from_utf8_lossy(&output.stderr).trim()
                    );
                    return;
                }
                Err(error) => {
                    eprintln!("nmcli 起不来：{error}");
                    return;
                }
            }
        }
    });
}

/// 门户登录：先用 nmcli 让 NetworkManager 重探一次，再交给默认浏览器。
///
/// 认证页是网关自己弹的 HTTP 重定向，外壳拿不到那个 URL，所以只能把用户送到
/// 一个一定会被重定向的地址（NetworkManager 自己的探测目标）。
fn run_portal_login() {
    std::thread::spawn(|| {
        let _ = std::process::Command::new("nmcli")
            .args(["networking", "connectivity", "check"])
            .output();
        let url = "http://nmcheck.gnome.org/check_network_status.txt";
        let opened = std::process::Command::new("xdg-open").arg(url).spawn();
        if opened.is_err() {
            let _ = std::process::Command::new("gio").args(["open", url]).status();
        }
    });
}

/// 推出外接卷：先用 `findmnt` 把挂载点翻成块设备，再交给 udisks。
///
/// 不直接 `umount`：Live 会话里普通用户没有 CAP_SYS_ADMIN，udisks 会经
/// polkit 拿权限；找不到块设备时退到 `gio mount -u`（GVFS 挂的 MTP/手机也能退）。
fn eject_volume(path: String) {
    std::thread::spawn(move || {
        let source = std::process::Command::new("findmnt")
            .args(["-no", "SOURCE", "-T", &path])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|source| source.starts_with("/dev/"));

        if let Some(source) = source {
            match std::process::Command::new("udisksctl")
                .args(["unmount", "-b", &source])
                .output()
            {
                Ok(output) if output.status.success() => return,
                Ok(output) => eprintln!(
                    "udisksctl unmount {source} 失败：{}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
                Err(error) => eprintln!("udisksctl 起不来：{error}"),
            }
        }

        match std::process::Command::new("gio")
            .args(["mount", "-u", &path])
            .output()
        {
            Ok(output) if !output.status.success() => eprintln!(
                "gio mount -u {path} 失败：{}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            Err(error) => eprintln!("gio 起不来：{error}"),
            _ => {}
        }
    });
}

fn network_state(status: &NetworkStatus) -> NetworkState {
    let mut wifi_networks: Vec<WifiNetwork> = Vec::new();
    for ap in &status.wifi_ap_list {
        if let Some(existing) = wifi_networks.iter_mut().find(|item| item.ssid == ap.ssid) {
            if ap.signal > existing.signal {
                *existing = WifiNetwork {
                    ssid: ap.ssid.clone(),
                    signal: ap.signal.min(100),
                    security: ap.security.clone(),
                    connected: ap.is_connected,
                    saved: ap.is_saved,
                };
            }
            continue;
        }
        wifi_networks.push(WifiNetwork {
            ssid: ap.ssid.clone(),
            signal: ap.signal.min(100),
            security: ap.security.clone(),
            connected: ap.is_connected,
            saved: ap.is_saved,
        });
    }
    wifi_networks.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.saved.cmp(&a.saved))
            .then(b.signal.cmp(&a.signal))
            .then(a.ssid.cmp(&b.ssid))
    });

    let mut bluetooth_devices: Vec<BluetoothDevice> = status
        .bluetooth_device_list
        .iter()
        .map(|device| BluetoothDevice {
            mac: device.mac.clone(),
            name: if device.name.trim().is_empty() {
                device.mac.clone()
            } else {
                device.name.clone()
            },
            connected: device.is_connected,
            paired: device.is_paired,
        })
        .collect();
    bluetooth_devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.paired.cmp(&a.paired))
            .then(a.name.cmp(&b.name))
    });

    NetworkState {
        wifi: status.wifi_enabled,
        bluetooth: status.bluetooth_enabled,
        ssid: status.wifi_ssid.clone(),
        signal: status.wifi_signal.min(100),
        ethernet: status.ethernet_connected,
        ethernet_name: status.ethernet_name.clone(),
        vpn_connected: status.vpn_connected,
        vpn_name: status.vpn_name.clone(),
        vpn_connections: status.vpn_connections.clone(),
        connecting: status.connecting_wifi_ssid.is_some(),
        wifi_networks,
        bluetooth_devices,
        scanning_wifi: status.is_scanning_wifi,
        scanning_bluetooth: status.is_scanning_bluetooth,
        connecting_ssid: status.connecting_wifi_ssid.clone(),
        connecting_mac: status.connecting_bluetooth_mac.clone(),
        wifi_error: status.wifi_error.clone(),
        bluetooth_error: status.bluetooth_error.clone(),
        portal: status.portal,
        connectivity: status.connectivity,
    }
}

fn battery_state(status: Option<BatteryStatus>) -> Option<BatteryState> {
    status.map(|b| BatteryState {
        percent: b.percentage.min(100),
        charging: b.is_charging,
    })
}

fn notification_state(item: &aqua_services::notifications::NotificationItem) -> Notification {
    Notification {
        id: item.id,
        app_name: item.app_name.clone(),
        app_icon: item.app_icon.clone(),
        summary: item.summary.clone(),
        body: item.body.clone(),
        actions: item.actions.clone(),
        age_secs: item.received_at.elapsed().as_secs(),
        timeout_secs: item.timeout.as_secs().max(1),
    }
}

fn media_state(track: &MediaTrack) -> MediaState {
    MediaState {
        bus_name: track.bus_name.clone(),
        title: track.title.clone(),
        artist: track.artist.clone(),
        playing: track.is_playing,
        can_next: track.can_go_next,
        can_previous: track.can_go_previous,
        has_media: track.has_media,
        art_path: track
            .local_art_path
            .clone()
            .filter(|path| std::path::Path::new(path).is_file()),
    }
}

/// 把服务层缓存的 LRC 换成桥的纯数据，并按 MPRIS 位置算出当前行。
fn lyrics_snapshot(track: &MediaTrack, service: &LyricsService) -> Option<LyricsState> {
    let cached = service.get_cached_lyrics(&track.title, &track.artist)??;
    if cached.synced_lines.is_empty() {
        return None;
    }

    let position_ms = track
        .position_micros
        .unwrap_or(0)
        .max(0)
        .try_into()
        .unwrap_or(0u64)
        / 1_000;
    let current = cached
        .synced_lines
        .partition_point(|line| line.timestamp.as_millis() as u64 <= position_ms)
        .checked_sub(1);
    let lines: Vec<LyricLine> = cached
        .synced_lines
        .iter()
        .map(|line| LyricLine {
            at_ms: line.timestamp.as_millis() as u64,
            text: line.text.clone(),
        })
        .collect();

    Some(LyricsState {
        title: cached.track_title,
        artist: cached.artist_name,
        lines,
        current,
    })
}

/// SNI 快照 → 托盘区要画的东西。
///
/// 图标路径只认服务层已经解析好的绝对路径：SNI 的 `IconName` 是主题名，
/// 外壳没法自己找（主题目录不在它这边）。
fn tray_state(items: &[SniItem]) -> Vec<TrayItem> {
    items
        .iter()
        .map(|item| TrayItem {
            key: format!("{}{}", item.bus_name, item.object_path),
            title: if item.title.is_empty() {
                item.id.clone()
            } else {
                item.title.clone()
            },
            icon_path: item
                .icon_file_path
                .clone()
                .filter(|path| std::path::Path::new(path).is_file()),
            menu: item
                .menu_items
                .iter()
                .filter_map(menu_item)
                .collect(),
        })
        .collect()
}

/// dbusmenu 的树 → 外壳的树。下划线助记符 `_File` 去掉，
/// `__` 是一个真下划线，保留一个。分隔线和不可见项在这里处理。
fn menu_item(item: &DBusMenuItem) -> Option<TrayMenuItem> {
    if !item.visible {
        return None;
    }
    if item.is_separator {
        return Some(TrayMenuItem {
            id: item.id,
            label: String::new(),
            enabled: false,
            separator: true,
            checked: None,
            icon_name: None,
            shortcut: None,
            children: Vec::new(),
        });
    }
    Some(TrayMenuItem {
        id: item.id,
        label: strip_mnemonic(&item.label),
        enabled: item.enabled,
        separator: false,
        checked: item.checked,
        icon_name: item.icon_name.clone(),
        shortcut: item.shortcut.clone(),
        children: item.children.iter().filter_map(menu_item).collect(),
    })
}

fn strip_mnemonic(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if chars.peek() == Some(&'_') {
                out.push('_');
                chars.next();
            }
            // 单个下划线是助记符，丢掉。
            continue;
        }
        out.push(c);
    }
    out.trim().to_string()
}

fn app_entry(app: &aqua_services::Application) -> AppEntry {
    AppEntry {
        id: app.id.clone(),
        name: app.name.clone(),
        generic_name: app.generic_name.clone().unwrap_or_default(),
        comment: app.comment.clone().unwrap_or_default(),
        keywords: app.keywords.clone(),
        icon_path: app
            .icon_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .filter(|path| PathBuf::from(path).is_file()),
        exec: app.exec.clone(),
        terminal: app.terminal,
    }
}

fn clipboard_entry(item: &ClipboardItem, pinned: bool) -> ClipboardEntry {
    ClipboardEntry {
        id: item.id.clone(),
        preview: item.preview.clone(),
        is_image: item.is_image,
        pinned,
        image_path: item
            .image_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .filter(|path| PathBuf::from(path).is_file()),
    }
}

fn publish_clipboard(clipboard: &ClipboardService, tx: &std::sync::mpsc::Sender<Event>) {
    let items: Vec<ClipboardEntry> = clipboard
        .fetch_history()
        .iter()
        .map(|item| clipboard_entry(item, clipboard.is_pinned(&item.preview)))
        .collect();
    let snippets: Vec<SnippetEntry> = clipboard
        .get_snippets()
        .into_iter()
        .map(|snippet| SnippetEntry {
            id: snippet.id,
            title: snippet.title,
            content: snippet.content,
            image_path: snippet.image_path,
        })
        .collect();
    let _ = tx.send(Event::Clipboard(items));
    let _ = tx.send(Event::ClipboardSnippets(snippets));
}

/// `aqua-useradd` 的路径：`AQUA_USERADD` → 同目录（发行版装在 `/usr/bin`）→
/// Live 镜像的 `/usr/local/bin`。pkexec 只接受绝对路径，不能靠 PATH。
fn useradd_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("AQUA_USERADD") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("aqua-useradd");
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from("/usr/local/bin/aqua-useradd")
}

fn add_local_user(name: &str, password: &str) -> Result<(), String> {
    let mut child = ProcessCommand::new("pkexec")
        .arg("--disable-internal-agent")
        .arg(useradd_binary())
        .arg(name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("启动 pkexec 失败：{err}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(password.as_bytes());
        let _ = stdin.write_all(b"\n");
    }

    let output = child
        .wait_with_output()
        .map_err(|err| format!("等待 aqua-useradd 失败：{err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let reason = stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .unwrap_or("");
    Err(if reason.is_empty() {
        format!("创建用户失败（pkexec 退出码 {:?}）", output.status.code())
    } else {
        reason.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu_item(id: i32, label: &str) -> DBusMenuItem {
        DBusMenuItem {
            id,
            label: label.to_string(),
            enabled: true,
            visible: true,
            is_separator: false,
            checked: None,
            icon_name: None,
            shortcut: None,
            children: Vec::new(),
        }
    }

    /// 测试用的扁平化：桥的 `menu_item` 会保留 `children`（外壳画子菜单），
    /// 这里只把树按先序摊平，方便断言顺序和分隔线。
    fn flatten_menu(item: &DBusMenuItem) -> Vec<TrayMenuItem> {
        if !item.visible {
            return Vec::new();
        }
        let mut row = super::menu_item(item).expect("visible item projects to a row");
        row.children.clear();
        let mut out = vec![row];
        for child in &item.children {
            out.extend(flatten_menu(child));
        }
        out
    }

    #[test]
    fn tray_menu_is_flattened_in_order_with_separators() {
        let mut parent = menu_item(1, "_File");
        parent.children = vec![menu_item(2, "_Open"), menu_item(3, "__x")];
        let items = vec![
            parent,
            DBusMenuItem {
                id: 4,
                label: String::new(),
                enabled: true,
                visible: true,
                is_separator: true,
                checked: None,
                icon_name: None,
                shortcut: None,
                children: Vec::new(),
            },
            menu_item(5, "Quit"),
        ];

        let flat: Vec<TrayMenuItem> = items.iter().flat_map(flatten_menu).collect();
        assert_eq!(
            flat.iter().map(|item| item.label.as_str()).collect::<Vec<_>>(),
            vec!["File", "Open", "_x", "", "Quit"]
        );
        assert!(flat[3].separator);
        assert_eq!(flat[3].id, 4);
    }

    #[test]
    fn hidden_menu_entries_are_dropped_entirely() {
        let mut hidden = menu_item(9, "Invisible");
        hidden.visible = false;
        hidden.children = vec![menu_item(10, "Child")];
        assert!(flatten_menu(&hidden).is_empty());
    }

    /// dbusmenu 的勾选态要原样过桥；没有 toggle-type 的项必须是 `None`。
    #[test]
    fn checked_states_survive_the_projection() {
        let mut on = menu_item(20, "Enabled");
        on.checked = Some(true);
        let mut off = menu_item(21, "Disabled");
        off.checked = Some(false);
        let plain = menu_item(22, "Plain");

        let flat: Vec<TrayMenuItem> = [on, off, plain]
            .iter()
            .flat_map(flatten_menu)
            .collect();
        assert_eq!(flat[0].checked, Some(true));
        assert_eq!(flat[1].checked, Some(false));
        assert_eq!(flat[2].checked, None);
    }

    #[test]
    fn tray_items_without_a_usable_icon_file_are_reported_as_none() {
        let item = SniItem {
            service: "org.example".into(),
            bus_name: "org.example".into(),
            object_path: "/StatusNotifierItem".into(),
            id: "example".into(),
            title: String::new(),
            icon_name: "example".into(),
            icon_file_path: Some("/definitely/not/here.png".into()),
            menu_path: None,
            tooltip: String::new(),
            menu_items: Vec::new(),
        };
        let mapped = tray_state(&[item]);
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].title, "example", "空标题退回 id");
        assert_eq!(mapped[0].icon_path, None, "不存在的图标路径不能画");
    }

    /// 外壳的目标/音频选择要原样落到服务层，不能在半路退回「整屏 + 桌面」。
    #[test]
    fn record_scope_and_audio_are_mapped_faithfully() {
        assert_eq!(record_target(None), RecordTarget::Screen);
        assert_eq!(
            record_target(Some(RecordScope::Monitor("DP-1".into()))),
            RecordTarget::Monitor("DP-1".into())
        );
        assert_eq!(
            record_target(Some(RecordScope::Window {
                id: 12,
                x: 100,
                y: 50,
                width: 800,
                height: 600,
            })),
            RecordTarget::Window {
                id: 12,
                x: 100,
                y: 50,
                width: 800,
                height: 600,
            }
        );

        assert_eq!(record_audio(None), (RecordAudio::Desktop, None));
        assert_eq!(
            record_audio(Some(RecordAudioChoice::None)),
            (RecordAudio::None, None)
        );
        assert_eq!(
            record_audio(Some(RecordAudioChoice::Both)),
            (RecordAudio::Both, None)
        );
        assert_eq!(
            record_audio(Some(RecordAudioChoice::Device(
                "alsa_output.pci.monitor".into()
            ))),
            (
                RecordAudio::Custom("alsa_output.pci.monitor".into()),
                Some("alsa_output.pci.monitor".into())
            )
        );
    }
}
