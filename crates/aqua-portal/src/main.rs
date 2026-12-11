//! Aqua DE 的 portal 后端。
//!
//! 已实现：
//! - `org.freedesktop.impl.portal.Screenshot`：整屏截图（`grim` 落盘，回
//!   `file://` URI）与吸管取色（`slurp -p` 选点 + `grim` 采 1×1，回 `(ddd)`）；
//! - `org.freedesktop.impl.portal.FileChooser`：系统「打开 / 存储 / 选文件夹」
//!   面板。GTK 的对话框在 Aqua 上既不合风格也没有 aqua 的窗口管理，所以这里
//!   把请求转给外壳（`aqua-shell --cmd file-chooser …`），由外壳画一块和访达
//!   同款的面板；用户选完把路径回过来，再翻成 `uris`；
//! - `org.freedesktop.impl.portal.Request`：请求句柄上的 `Close()`。关闭时
//!   杀掉还在跑的 `grim` / `slurp`；选择面板则反过来通知外壳把对话框关掉，
//!   并回 `response=1`（用户取消）。
//!
//! 这样外部应用（截图工具、取色器、任何用 xdg-desktop-portal 选文件的应用）
//! 不再依赖 `xdg-desktop-portal-wlr` 的 slurp 交互式选区，也不会在取消后留下
//! 一个永远转圈的请求。

mod autostart;

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::io::Write;
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use futures::StreamExt;
    use serde::{Deserialize, Serialize};
    use zbus::interface;
    use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue, Structure, Type, Value};

    const LOG: &str = "/tmp/aqua-portal.log";
    /// portal 的 `Response`：0 成功、1 用户取消、2 其它错误。
    const OK: u32 = 0;
    const CANCELLED: u32 = 1;
    const FAILED: u32 = 2;

    /// 秒级时间戳。权限表的 `asked` / `last_used` 都用它，口径一致。
    fn now_unix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0)
    }

    /// 外壳二进制。发行版装进 `/usr/bin` 时 `aqua-shell` 与 portal 同目录；
    /// Live 镜像退回 `/usr/local/bin`。`AQUA_SHELL_BIN` 可显式覆盖。
    fn shell_binary() -> PathBuf {
        if let Some(path) = std::env::var_os("AQUA_SHELL_BIN") {
            return PathBuf::from(path);
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let sibling = dir.join("aqua-shell");
                if sibling.is_file() {
                    return sibling;
                }
            }
        }
        PathBuf::from("/usr/local/bin/aqua-shell")
    }

    fn log(msg: &str) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(LOG)
        {
            let _ = writeln!(f, "{msg}");
        }
    }

    /// portal `Access` 的 `choices` 选项（`a(ssa(ss)s)`）。
    ///
    /// 每个 choice 是一组单选：`id` / 标题 / 选项 `(id,label)` / 当前选中项。
    /// 真实后端（GNOME / KDE）会把它画成单选行，回执里用 `(id, selected_id)`
    /// 告诉前端用户选了什么。
    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct AccessChoice {
        id: String,
        label: String,
        options: Vec<(String, String)>,
        selected: String,
    }

    /// 把这次「允许 / 拒绝」落到权限表，下次不再弹框（设置里可撤销）。
    ///
    /// 只对认得出的能力、且没有 `choices` 的请求生效；匿名请求（空 `app_id`）
    /// 也不记——设置页里没法撤销的授权等于没有撤销入口。
    fn remember_access(
        store: &mut aqua_bridge::permissions::Store,
        app_id: &str,
        capability: Option<aqua_bridge::permissions::Capability>,
        plain_request: bool,
        allow: bool,
        title: &str,
    ) {
        if !plain_request {
            return;
        }
        let Some(capability) = capability else {
            return;
        };
        if app_id.is_empty() {
            return;
        }
        let asked = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0);
        match store.record(app_id, capability.key, allow, title, asked) {
            Ok(true) => log(&format!(
                "AccessDialog 已记住 app_id={app_id:?} {} allow={allow}",
                capability.key
            )),
            Ok(false) => {}
            Err(err) => log(&format!("AccessDialog 权限表写盘失败：{err}")),
        }
    }

    fn access_choices(options: &HashMap<String, Value<'_>>) -> Vec<AccessChoice> {
        let Some(raw) = options.get("choices") else {
            return Vec::new();
        };
        let Ok(rows) = Vec::<Structure<'_>>::try_from(raw.clone()) else {
            log("AccessDialog choices 不是 a(ssa(ss)s)");
            return Vec::new();
        };
        rows.iter()
            .filter_map(|row| {
                let fields = row.fields();
                let id = String::try_from(fields.first()?.clone()).ok()?;
                let label = String::try_from(fields.get(1)?.clone()).ok()?;
                let raw_options = Vec::<Structure<'_>>::try_from(fields.get(2)?.clone()).ok()?;
                let options: Vec<(String, String)> = raw_options
                    .iter()
                    .filter_map(|option| {
                        let fields = option.fields();
                        Some((
                            String::try_from(fields.first()?.clone()).ok()?,
                            String::try_from(fields.get(1)?.clone()).ok()?,
                        ))
                    })
                    .collect();
                let selected = String::try_from(fields.get(3)?.clone()).unwrap_or_default();
                let selected = if selected.is_empty() {
                    options.first().map(|(id, _)| id.clone()).unwrap_or_default()
                } else {
                    selected
                };
                Some(AccessChoice {
                    id,
                    label,
                    options,
                    selected,
                })
            })
            .collect()
    }

    /// 一个请求句柄的共享状态：`Close()` 会把 `closed` 置位并杀掉子进程。
    ///
    /// `pid` 在子进程存活期间是正数，退出后清零；`Close()` 与等待方可能并发，
    /// 用原子量避免「刚 spawn 完就被 kill」（pid=0 时什么都不做）。
    #[derive(Default)]
    struct RequestState {
        pid: AtomicI32,
        closed: AtomicBool,
        /// 叫醒等面板的那个任务。`close()` 只做「置位 + notify_one」，
        /// 绝不在 D-Bus 方法里 spawn / kill，避免方法本身卡住不回执。
        wake: tokio::sync::Notify,
    }

    struct RequestPortal {
        state: Arc<RequestState>,
    }

    #[interface(name = "org.freedesktop.impl.portal.Request")]
    impl RequestPortal {
        /// 前端（应用 / xdg-desktop-portal）关闭请求时调用。
        ///
        /// 只做三件不阻塞的事：置位、按需杀自己 spawn 的 `grim` / `slurp`、
        /// 叫醒等着的那一方。文件选择面板的收尾（杀客户端 + 通知外壳）由
        /// `run_dialog` 里等着的任务去做——D-Bus 方法里一旦有阻塞动作，
        /// 前端就可能等不到回执（当时真撞到过 `Close` 超时）。
        async fn close(&self) {
            self.state.closed.store(true, Ordering::SeqCst);
            let pid = self.state.pid.load(Ordering::SeqCst);
            log(&format!("Request.Close pid={pid}"));
            if pid > 0 {
                // SAFETY：pid 来自我们自己 spawn 的子进程，且只在 1..=i32::MAX。
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
            self.state.wake.notify_one();
        }
    }

    /// 解析 grim 写出的 PPM（P6）二进制，取左上角那个像素。
    ///
    /// 为什么要绕这一圈：这一版 slurp（1.5）的 `-p` 只选**一个像素并打印坐标**
    /// （`1350,400 1x1`），不给颜色。所以先用 `slurp -p -f "%x %y"` 拿坐标，
    /// 再用 `grim -g 1x1+x+y -t ppm` 采那一个像素。P6 头是
    /// `P6\n<w> <h>\n<max>\n`，后面直接是 RGB 字节，不引 PNG 解码依赖。
    fn parse_ppm_pixel(bytes: &[u8]) -> Option<(f64, f64, f64)> {
        if !bytes.starts_with(b"P6") {
            return None;
        }
        let mut i = 2;
        let mut vals = [0usize; 3];
        for slot in vals.iter_mut() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if start == i {
                return None;
            }
            *slot = std::str::from_utf8(&bytes[start..i]).ok()?.parse().ok()?;
        }
        // 头和数据之间只有一个空白（\n 或 \r\n）；不能把数据首字节也吃掉。
        if i < bytes.len() && bytes[i] == b'\r' {
            i += 1;
        }
        if i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let (width, height, max) = (vals[0], vals[1], vals[2]);
        if width == 0 || height == 0 || max == 0 || max > 255 {
            return None;
        }
        if bytes.len() < i + 3 {
            return None;
        }
        let scale = f64::from(max as u32);
        Some((
            f64::from(bytes[i]) / scale,
            f64::from(bytes[i + 1]) / scale,
            f64::from(bytes[i + 2]) / scale,
        ))
    }

    /// `slurp -p -f "%x %y"` 的输出是「x y」；默认格式是「x,y wxh」。
    /// 两种都认：先找逗号，没有再按空白切。
    fn parse_point(text: &str) -> Option<(i32, i32)> {
        let line = text.lines().next()?.trim();
        let mut it = line.split_whitespace();
        let first = it.next()?;
        if let Some((x, y)) = first.split_once(',') {
            return Some((x.parse().ok()?, y.parse().ok()?));
        }
        let x = first.parse().ok()?;
        let y = it.next()?.trim_end_matches(',').parse().ok()?;
        Some((x, y))
    }

    /// `slurp` 默认输出「x,y wxh」（例如 `100,200 300x400`）。
    /// 原样交给 `grim -g`，但先校验四个数，避免把异常文本当几何参数传下去。
    fn parse_slurp_geometry(text: &str) -> Option<String> {
        let line = text.lines().next()?.trim();
        let (origin, size) = line.split_once(char::is_whitespace)?;
        let (x, y) = origin.split_once(',')?;
        let (w, h) = size.split_once('x')?;
        let x: i32 = x.parse().ok()?;
        let y: i32 = y.parse().ok()?;
        let w: i32 = w.parse().ok()?;
        let h: i32 = h.parse().ok()?;
        (w > 0 && h > 0).then(|| format!("{x},{y} {w}x{h}"))
    }

    struct ScreenshotPortal {
        /// 请求句柄要导出到**同一根**会话总线上，前端才找得到；所以这里
        /// 持有连接本体（`zbus::Connection` 内部是 Arc，clone 很便宜）。
        conn: zbus::Connection,
    }

    impl ScreenshotPortal {
        /// 跑一个前台采集程序，并把请求句柄导出成 `org.freedesktop.impl.portal.Request`。
        ///
        /// 返回 `Ok(stdout)`；`Err(1)` 表示被 `Close()` 取消，`Err(2)` 表示程序
        /// 失败或起不来。句柄对象无论成败都会摘掉，避免不同请求串号。
        async fn run_capture(
            &self,
            handle: &OwnedObjectPath,
            program: &str,
            args: &[&str],
        ) -> Result<String, u32> {
            let state = Arc::new(RequestState::default());
            if let Err(err) = self
                .conn
                .object_server()
                .at(
                    handle.clone(),
                    RequestPortal {
                        state: state.clone(),
                    },
                )
                .await
            {
                // 句柄路径被别人占着不是致命错误：请求本身还能做完。
                log(&format!("export request {handle} failed: {err}"));
            }

            let spawned = tokio::process::Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();

            let child = match spawned {
                Ok(child) => child,
                Err(err) => {
                    log(&format!("{program} spawn failed: {err}"));
                    let _ = self
                        .conn
                        .object_server()
                        .remove::<RequestPortal, _>(handle)
                        .await;
                    return Err(FAILED);
                }
            };

            state
                .pid
                .store(child.id().unwrap_or(0) as i32, Ordering::SeqCst);
            let output = child.wait_with_output().await;
            state.pid.store(0, Ordering::SeqCst);

            let _ = self
                .conn
                .object_server()
                .remove::<RequestPortal, _>(handle)
                .await;

            if state.closed.load(Ordering::SeqCst) {
                log(&format!("{program} cancelled by Request.Close"));
                return Err(CANCELLED);
            }

            match output {
                Ok(out) if out.status.success() => {
                    Ok(String::from_utf8_lossy(&out.stdout).to_string())
                }
                Ok(out) => {
                    log(&format!(
                        "{program} failed status={:?} stderr={}",
                        out.status.code(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                    Err(FAILED)
                }
                Err(err) => {
                    log(&format!("{program} wait failed: {err}"));
                    Err(FAILED)
                }
            }
        }
    }

    #[interface(name = "org.freedesktop.impl.portal.Screenshot")]
    impl ScreenshotPortal {
        /// 后端接口版本。3 表示认 `target` 选项；我们支持整屏和区域，见
        /// `AvailableTargets` 的 bit 0 和 bit 2。
        #[zbus(property, name = "version")]
        fn version(&self) -> u32 {
            3
        }

        /// bit 0 = Screen、bit 2 = Area。窗口 / 活动窗口暂不支持，别向 portal 谎报。
        #[zbus(property)]
        fn available_targets(&self) -> u32 {
            1 | 4
        }

        #[zbus(name = "Screenshot")]
        async fn screenshot(
            &self,
            handle: OwnedObjectPath,
            app_id: String,
            parent_window: String,
            options: HashMap<String, Value<'_>>,
        ) -> (u32, HashMap<String, OwnedValue>) {
            let target = options
                .get("target")
                .and_then(|v| match v {
                    Value::U32(n) => Some(*n),
                    _ => None,
                })
                .unwrap_or(1);
            log(&format!(
                "Screenshot handle={handle} app_id={app_id:?} parent={parent_window:?} target={target}"
            ));

            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let path = format!("/tmp/aqua-screenshot-{}-{stamp}.png", std::process::id());

            // 绝对路径，避免 D-Bus 激活环境的 PATH 与登录 shell 不一致。
            let mut results: HashMap<String, OwnedValue> = HashMap::new();
            let capture = match target {
                1 => {
                    self.run_capture(&handle, "/usr/bin/grim", &[path.as_str()])
                        .await
                }
                // 4 = Area：先用 slurp 选矩形，再把几何原样交给 grim。
                4 => {
                    if !std::path::Path::new("/usr/bin/slurp").is_file() {
                        log("slurp 不存在，区域截图不可用");
                        return (FAILED, results);
                    }
                    let selection = match self.run_capture(&handle, "/usr/bin/slurp", &[]).await
                    {
                        Ok(stdout) => stdout,
                        Err(code) => {
                            // slurp 是交互式的：Esc / 右键取消都返回非零，
                            // 按 portal 约定回 1，别让前端弹错误框。
                            return (
                                if code == FAILED { CANCELLED } else { code },
                                results,
                            );
                        }
                    };
                    let Some(geometry) = parse_slurp_geometry(&selection) else {
                        log(&format!("slurp: 解析不了选区输出 {selection:?}"));
                        return (CANCELLED, results);
                    };
                    self.run_capture(
                        &handle,
                        "/usr/bin/grim",
                        &["-g", geometry.as_str(), path.as_str()],
                    )
                    .await
                }
                // 2 = Window、8 = Active Window 还没做；返回失败而不是偷偷整屏。
                _ => {
                    log(&format!("Screenshot target={target} 不受支持"));
                    return (FAILED, results);
                }
            };
            match capture {
                Ok(_) => {
                    log(&format!("grim ok path={path}"));
                    if let Ok(uri) = OwnedValue::try_from(Value::from(format!("file://{path}"))) {
                        results.insert("uri".to_string(), uri);
                    }
                    (OK, results)
                }
                Err(code) => (code, results),
            }
        }

        /// 吸管取色：`slurp -p` 让用户点一个像素，`grim` 采那一个像素，
        /// 回 `color` / `color_srgb`（都是 `(ddd)`，0..=1）。
        ///
        /// 两个键都给：GNOME / KDE 后端都同时回，前端取第一个存在的即可。
        #[zbus(name = "PickColor")]
        async fn pick_color(
            &self,
            handle: OwnedObjectPath,
            app_id: String,
            parent_window: String,
            _options: HashMap<String, Value<'_>>,
        ) -> (u32, HashMap<String, OwnedValue>) {
            log(&format!(
                "PickColor handle={handle} app_id={app_id:?} parent={parent_window:?}"
            ));

            let mut results: HashMap<String, OwnedValue> = HashMap::new();
            let point = match self
                .run_capture(&handle, "/usr/bin/slurp", &["-p", "-f", "%x %y"])
                .await
            {
                Ok(stdout) => match parse_point(&stdout) {
                    Some(point) => point,
                    None => {
                        log(&format!("slurp: 解析不了坐标输出 {stdout:?}"));
                        return (FAILED, results);
                    }
                },
                Err(code) => {
                    // 取色是交互式的，除了「进程起不来」，失败基本就是用户按
                    // Esc 取消。按 portal 约定回 1（取消），别让前端弹错误框。
                    return (if code == FAILED { CANCELLED } else { code }, results);
                }
            };
            let (x, y) = point;
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let path = format!("/tmp/aqua-pick-{}-{stamp}.ppm", std::process::id());
            let geometry = format!("1x1+{x}+{y}");
            if let Err(code) = self
                .run_capture(
                    &handle,
                    "/usr/bin/grim",
                    &["-g", geometry.as_str(), "-t", "ppm", path.as_str()],
                )
                .await
            {
                let _ = std::fs::remove_file(&path);
                return (code, results);
            }

            let bytes = std::fs::read(&path).unwrap_or_default();
            let _ = std::fs::remove_file(&path);
            let Some((r, g, b)) = parse_ppm_pixel(&bytes) else {
                log(&format!(
                    "grim: PPM 解析失败（{path}，{} 字节）",
                    bytes.len()
                ));
                return (FAILED, results);
            };
            log(&format!("pick ok at {x},{y} color=({r:.4},{g:.4},{b:.4})"));

            for key in ["color", "color_srgb"] {
                if let Ok(value) =
                    OwnedValue::try_from(Value::Structure(Structure::from((r, g, b))))
                {
                    results.insert(key.to_string(), value);
                }
            }
            (OK, results)
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct FilterSpec {
        name: String,
        globs: Vec<String>,
        mimes: Vec<String>,
    }

    /// 文件选择面板的选项（portal `FileChooser` 的 `a{sv}`）。
    fn option_bool(options: &HashMap<String, Value<'_>>, key: &str) -> bool {
        options
            .get(key)
            .and_then(|value| match value {
                Value::Bool(flag) => Some(*flag),
                _ => None,
            })
            .unwrap_or(false)
    }

    /// 取一个字符串选项。`current_folder` 按规范是 `ay`（NUL 结尾的字节串），
    /// 但有的应用直接传 `s`——两种都认。
    fn option_string(options: &HashMap<String, Value<'_>>, key: &str) -> Option<String> {
        let value = options.get(key)?;
        match value {
            Value::Str(text) => Some(text.to_string()),
            _ => Vec::<u8>::try_from(value.clone()).ok().map(|bytes| {
                String::from_utf8_lossy(&bytes)
                    .trim_end_matches('\0')
                    .to_string()
            }),
        }
    }

    /// 过滤器选项（门户 `filters`）。两种签名都认：
    ///
    /// * 1.19+：`a(sa(us))`，每个模式带类型（0 = glob、1 = MIME）；
    /// * 旧版：`a(saay)`，`ay` 是 NUL 结尾的字节串。
    ///
    /// 实测：ISO 里的前端会校验签名，传 `av` / `a(saay)` 都直接
    /// `InvalidArgument`，所以探针侧也得按 `a(sa(us))` 拼。
    fn option_filters(
        options: &HashMap<String, Value<'_>>,
        key: &str,
    ) -> Vec<FilterSpec> {
        let Some(value) = options.get(key) else {
            return Vec::new();
        };
        if let Ok(list) = Vec::<(String, Vec<(u32, String)>)>::try_from(value.clone()) {
            return list
                .into_iter()
                .filter_map(|(name, patterns)| {
                    let mut globs = Vec::new();
                    let mut mimes = Vec::new();
                    for (kind, pattern) in patterns {
                        let pattern = pattern.trim_end_matches('\0').to_string();
                        if pattern.is_empty() {
                            continue;
                        }
                        match kind {
                            0 => globs.push(pattern),
                            1 => mimes.push(pattern),
                            _ => {}
                        }
                    }
                    (!globs.is_empty() || !mimes.is_empty()).then_some(FilterSpec {
                        name,
                        globs,
                        mimes,
                    })
                })
                .collect();
        }
        let Ok(list) = Vec::<(String, Vec<Vec<u8>>)>::try_from(value.clone()) else {
            return Vec::new();
        };
        list.into_iter()
            .map(|(name, patterns)| {
                let globs = patterns
                    .into_iter()
                    .map(|bytes| {
                        String::from_utf8_lossy(&bytes)
                            .trim_end_matches('\0')
                            .to_string()
                    })
                    .filter(|glob| !glob.is_empty())
                    .collect();
                FilterSpec {
                    name,
                    globs,
                    mimes: Vec::new(),
                }
            })
            .filter(|filter| !filter.globs.is_empty() || !filter.mimes.is_empty())
            .collect()
    }

    /// `current_filter`（`(sa(us))` / 旧版 `(saay)`）：应用希望预选哪个过滤器。
    fn option_filter_one(options: &HashMap<String, Value<'_>>, key: &str) -> Option<String> {
        let value = options.get(key)?;
        if let Ok((name, _)) = <(String, Vec<(u32, String)>)>::try_from(value.clone()) {
            return Some(name);
        }
        let (name, _) = <(String, Vec<Vec<u8>>)>::try_from(value.clone()).ok()?;
        Some(name)
    }

    /// 百分号编码：只留下不用转义的字符，`/` 保留（路径仍可读）。
    ///
    /// 走控制通道必须编码：命令是「一行 + 空格分词」，路径里的空格、
    /// 标题里的中文都不能原样塞进去。
    fn percent_encode(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for byte in text.as_bytes() {
            let plain = matches!(
                byte,
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/'
            );
            if plain {
                out.push(*byte as char);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }

    /// 控制通道按空白分词，空字段必须写成 `-`，否则后面的字段整体错位。
    fn dialog_field(text: &str) -> String {
        if text.is_empty() {
            "-".to_string()
        } else {
            percent_encode(text)
        }
    }

    /// 系统文件选择面板。
    ///
    /// 不在 portal 里画对话框：外壳才是窗口管理器 + 主题的所有者。这里只负责
    /// 「D-Bus 选项 → 一行控制命令 → 等路径 → `uris`」。
    struct FileChooserPortal {
        conn: zbus::Connection,
    }

    /// 把一次请求转成外壳对话框，等它回一行结果。
    ///
    /// 请求句柄要能被前端的 `Request.Close` 打到，所以先挂进对象树；
    /// 挂/摘都走 `export_request` / `drop_request`。
    ///
    /// **关面板不由 close() 自己动手**：`Request.Close` 只置位 + 叫醒这里，
    /// 真正的「杀掉客户端 / 让外壳收面板」都在本任务里做。这样 D-Bus 方法
    /// 处理里没有任何阻塞动作，最坏也只是晚一个调度周期。
    ///
    /// zbus 说 dispatch 期间可以改对象树；在 VM 上撞到过「这个
    /// 进程的句柄本地查得到、别的连接却回 `UnknownObject` / 打不通」的怪状
    /// （同样的二进制在构建机上连做三轮都正常），所以挂完立刻回头自查一次，
    /// 把结果写进日志——出问题时能一眼分清「没挂上」还是「挂上了看不到」。
    async fn export_request(
        conn: &zbus::Connection,
        handle: &OwnedObjectPath,
        state: Arc<RequestState>,
    ) {
        match conn
            .object_server()
            .at(handle.clone(), RequestPortal { state })
            .await
        {
            Ok(added) => log(&format!("export {handle} added={added}")),
            Err(err) => log(&format!("export {handle} failed: {err}")),
        }
        match conn
            .object_server()
            .interface::<_, RequestPortal>(handle.clone())
            .await
        {
            Ok(_) => log(&format!("handle {handle} 在对象树里")),
            Err(err) => log(&format!("handle {handle} 不在对象树里：{err}")),
        }
    }

    /// 摘掉请求句柄。
    async fn drop_request(conn: &zbus::Connection, handle: &OwnedObjectPath) {
        let _ = conn
            .object_server()
            .remove::<RequestPortal, _>(handle.clone())
            .await;
    }

    /// `cancel_command`：`Request.Close` 时发给外壳的那条命令
    /// （文件面板是 `file-chooser-cancel`，权限框是 `access-cancel`）。
    async fn run_dialog(
        conn: &zbus::Connection,
        handle: &OwnedObjectPath,
        command: &str,
        cancel_command: &str,
    ) -> Result<String, u32> {
        let state = Arc::new(RequestState::default());
        export_request(conn, handle, state.clone()).await;

        let spawned = tokio::process::Command::new(shell_binary())
            .args(["--cmd", command])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let child = match spawned {
            Ok(child) => child,
            Err(err) => {
                log(&format!("aqua-shell spawn failed: {err}"));
                drop_request(conn, handle).await;
                return Err(FAILED);
            }
        };

        // 客户端在别的任务里等，本任务只负责「谁先到」：客户端自己退出，
        // 或者前端发来 `Close`（`close()` 只置位 + 叫醒，不做任何阻塞动作）。
        let child_task = tokio::spawn(async move { child.wait_with_output().await });
        let output = tokio::select! {
            out = child_task => match out {
                Ok(out) => out,
                Err(err) => {
                    log(&format!("aqua-shell task failed: {err}"));
                    Err(std::io::Error::other("join failed"))
                }
            },
            _ = state.wake.notified() => {
                log(&format!("Request.Close → aqua-shell --cmd {cancel_command}"));
                let _ = tokio::process::Command::new(shell_binary())
                    .arg("--cmd")
                    .arg(cancel_command)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                drop_request(conn, handle).await;
                log("dialog cancelled by Request.Close");
                return Err(CANCELLED);
            }
        };
        drop_request(conn, handle).await;

        if state.closed.load(Ordering::SeqCst) {
            log("dialog cancelled by Request.Close");
            return Err(CANCELLED);
        }

        match output {
            Ok(out) if out.status.success() => {
                Ok(String::from_utf8_lossy(&out.stdout).to_string())
            }
            Ok(out) => {
                log(&format!(
                    "aqua-shell failed status={:?} stderr={}",
                    out.status.code(),
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
                Err(FAILED)
            }
            Err(err) => {
                log(&format!("aqua-shell wait failed: {err}"));
                Err(FAILED)
            }
        }
    }

    impl FileChooserPortal {
        async fn choose(
            &self,
            handle: &OwnedObjectPath,
            app_id: &str,
            parent_window: &str,
            title: &str,
            options: &HashMap<String, Value<'_>>,
            save: bool,
        ) -> (u32, HashMap<String, OwnedValue>) {
            let directory = option_bool(options, "directory");
            let multiple = option_bool(options, "multiple");
            let current_name = option_string(options, "current_name").unwrap_or_default();
            let dir = option_string(options, "current_folder")
                .filter(|path| !path.is_empty())
                .or_else(|| std::env::var("HOME").ok())
                .unwrap_or_else(|| "/".to_string());
            // 过滤器：`current_filter` 指定的那一项挪到最前，外壳默认选第一个。
            let mut filters = option_filters(options, "filters");
            if let Some(current) = option_filter_one(options, "current_filter") {
                if let Some(index) = filters.iter().position(|filter| filter.name == current) {
                    let pick = filters.remove(index);
                    filters.insert(0, pick);
                }
            }
            let mode = if save {
                "save"
            } else if directory {
                "folder"
            } else {
                "open"
            };
            log(&format!(
                "FileChooser mode={mode} multiple={multiple} dir={dir:?} name={current_name:?} \
                 app_id={app_id:?} parent={parent_window:?} title={title:?}"
            ));
            let raw: Vec<String> = options
                .iter()
                .map(|(key, value)| format!("{key}:{}", value.value_signature()))
                .collect();
            log(&format!("FileChooser options=[{}]", raw.join(", ")));

            // 门户按**接口**路由：一旦声明 `FileChooser=aqua`，`SaveFile` 也会
            // 过来，所以这里两种都要真的能用（另存为的默认名就是 `current_name`）。
            //
            // 第七十九轮：`flags` / `filters` 两个字段带上多选与后缀过滤。
            // `filters` 编码成 `名称:glob1;glob2|名称2:…`，各段单独百分号编码——
            // 分隔符（`:` `;` `|`）在编码结果里不可能出现，解析不会歧义。
            let flags = if multiple { "multiple" } else { "-" };
            let filter_text = if filters.is_empty() {
                "-".to_string()
            } else {
                filters
                    .iter()
                    .map(|filter| {
                        let patterns = filter
                            .globs
                            .iter()
                            .map(|glob| format!("g:{}", percent_encode(glob)))
                            .chain(
                                filter
                                    .mimes
                                    .iter()
                                    .map(|mime| format!("m:{}", percent_encode(mime))),
                            )
                            .collect::<Vec<_>>()
                            .join(";");
                        format!("{}:{}", percent_encode(&filter.name), patterns)
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            };
            log(&format!(
                "FileChooser flags={flags} filters={:?}",
                filters.iter().map(|filter| &filter.name).collect::<Vec<_>>()
            ));
            let command = format!(
                "file-chooser {mode} {} {} {flags} {filter_text} {}",
                percent_encode(&dir),
                percent_encode(title),
                percent_encode(&current_name),
            );

            let mut results: HashMap<String, OwnedValue> = HashMap::new();
            let stdout = match run_dialog(&self.conn, handle, &command, "file-chooser-cancel").await {
                Ok(stdout) => stdout,
                Err(code) => return (code, results),
            };
            // 回执是「一行一个结果」：取消是 `ok !cancelled`，多选是若干行
            // `ok <路径>`。只要出现取消就整体算取消（用户中途按了 Esc）。
            let mut paths: Vec<&str> = Vec::new();
            let mut cancelled = false;
            for line in stdout.lines().map(str::trim).filter(|line| !line.is_empty()) {
                match line.strip_prefix("ok ") {
                    Some("!cancelled") => cancelled = true,
                    Some(answer) if !answer.is_empty() => paths.push(answer),
                    _ => log(&format!("FileChooser 忽略回执行 {line:?}")),
                }
            }
            if cancelled || paths.is_empty() {
                if cancelled {
                    log("FileChooser 用户取消");
                    return (CANCELLED, results);
                }
                log(&format!("FileChooser 失败回执 {stdout:?}"));
                return (FAILED, results);
            }
            // URI 里的空格、中文都得转义（`file:///home/aqua/a b.txt` 不是合法 URI，
            // GIO 会当成「文件名 a」+ 尾巴）。`/` 保留，读日志时路径仍可读。
            let uris: Vec<String> = paths
                .iter()
                .map(|answer| format!("file://{}", percent_encode(answer)))
                .collect();
            match OwnedValue::try_from(Value::from(uris.clone())) {
                Ok(value) => {
                    results.insert("uris".to_string(), value);
                }
                Err(err) => log(&format!("打包 uris 失败：{err}")),
            }
            log(&format!("FileChooser ok count={} uris={}", uris.len(), uris.join(" ")));
            (OK, results)
        }
    }

    #[interface(name = "org.freedesktop.impl.portal.FileChooser")]
    impl FileChooserPortal {
        /// 后端接口版本：3 = 认 `directory` / `multiple` / `filters` 选项。
        #[zbus(property, name = "version")]
        fn version(&self) -> u32 {
            3
        }

        #[zbus(name = "OpenFile")]
        async fn open_file(
            &self,
            handle: OwnedObjectPath,
            app_id: String,
            parent_window: String,
            title: String,
            options: HashMap<String, Value<'_>>,
        ) -> (u32, HashMap<String, OwnedValue>) {
            self.choose(&handle, &app_id, &parent_window, &title, &options, false)
                .await
        }

        /// 另存为：和打开共用一块面板，只是多一行文件名、默认名由应用给。
        #[zbus(name = "SaveFile")]
        async fn save_file(
            &self,
            handle: OwnedObjectPath,
            app_id: String,
            parent_window: String,
            title: String,
            options: HashMap<String, Value<'_>>,
        ) -> (u32, HashMap<String, OwnedValue>) {
            self.choose(&handle, &app_id, &parent_window, &title, &options, true)
                .await
        }
    }

    /// 原生权限对话框（`org.freedesktop.impl.portal.Access`）。
    ///
    /// 前端（xdg-desktop-portal）在应用要摄像头 / 要开机自启时会调这个后端；
    /// 以前落到 `xdg-desktop-portal-gtk`，画的是一块 GTK3 窗口。这里改成
    /// 外壳的模态卡片，按钮顺序、圆角和字号都跟系统一致。
    ///
    /// 返回值：0 允许、1 拒绝/取消、2 其它错误。
    struct AccessPortal {
        conn: zbus::Connection,
    }

    #[interface(name = "org.freedesktop.impl.portal.Access")]
    impl AccessPortal {
        #[zbus(property, name = "version")]
        fn version(&self) -> u32 {
            1
        }

        #[zbus(name = "AccessDialog")]
        async fn access_dialog(
            &self,
            handle: OwnedObjectPath,
            app_id: String,
            parent_window: String,
            title: String,
            subtitle: String,
            body: String,
            options: HashMap<String, Value<'_>>,
        ) -> (u32, HashMap<String, OwnedValue>) {
            let grant = option_string(&options, "grant_label").unwrap_or_default();
            let deny = option_string(&options, "deny_label").unwrap_or_default();
            let choices = access_choices(&options);
            // 认得出的能力（摄像头、麦克风、录屏…）先查持久化的权限表：
            // 用户在设置里给过的决定不再每次重新问一遍；撤销后又会重新问。
            // 带 `choices` 的请求（共享屏幕内容）每次都问：记住一次「共享整个
            // 屏幕」比记住「允许用摄像头」危险得多。
            let capability = aqua_bridge::permissions::capability_of(&title, &body);
            let mut store = aqua_bridge::permissions::Store::load();
            if choices.is_empty() {
                if let Some(capability) = capability {
                    if let Some(decision) = store.decision(&app_id, capability.key) {
                        log(&format!(
                            "AccessDialog app_id={app_id:?} {} 使用已保存的决定 allow={}",
                            capability.key, decision.allow
                        ));
                        if decision.allow {
                            // 「上次使用」记在这里：命中已保存的决定 = 应用此刻真的在用。
                            let _ = store.touch(&app_id, capability.key, now_unix());
                            return (OK, HashMap::new());
                        }
                        return (CANCELLED, HashMap::new());
                    }
                }
            }
            log(&format!(
                "AccessDialog handle={handle} app_id={app_id:?} parent={parent_window:?} \
                 title={title:?} subtitle={subtitle:?} grant={grant:?} deny={deny:?} \
                 choices={}",
                choices.len()
            ));

            // 空字段必须写成 `-`：控制通道按空白分词，连续空格会被吞掉，
            // 后面的字段就整体错位（file-chooser、ScreenCast
            // 确认框都踩过：空 app_id 让「允许录制」跑到正文里，两个按钮都变
            // 成默认的「不允许」）。
            let choices_json = if choices.is_empty() {
                String::new()
            } else {
                serde_json::to_string(&choices).unwrap_or_default()
            };
            let command = format!(
                "access-dialog {} {} {} {} {} {} {}",
                dialog_field(&title),
                dialog_field(&subtitle),
                dialog_field(&body),
                dialog_field(&app_id),
                dialog_field(&grant),
                dialog_field(&deny),
                dialog_field(&choices_json),
            );

            let mut results: HashMap<String, OwnedValue> = HashMap::new();
            let stdout = match run_dialog(&self.conn, &handle, &command, "access-cancel").await {
                Ok(stdout) => stdout,
                Err(code) => return (code, results),
            };
            let answer = stdout
                .lines()
                .map(str::trim)
                .find(|line| line.starts_with("ok "))
                .unwrap_or("");
            if answer == "ok deny" || answer == "ok !cancelled" {
                log("AccessDialog denied/cancelled");
                // 只有明确的「拒绝」才落盘；Esc / 关窗是「这次不问」，
                // 记成永久拒绝会让用户以后连弹框都看不到。
                if answer == "ok deny" {
                    remember_access(&mut store, &app_id, capability, choices.is_empty(), false, &title);
                }
                return (CANCELLED, results);
            }
            if let Some(selected) = answer.strip_prefix("ok allow") {
                let selected = selected.trim();
                if !selected.is_empty() {
                    match serde_json::from_str::<Vec<(String, String)>>(selected) {
                        Ok(selected) => match OwnedValue::try_from(Value::from(selected)) {
                            Ok(value) => {
                                results.insert("choices".to_string(), value);
                            }
                            Err(err) => log(&format!("AccessDialog choices 编码失败：{err}")),
                        },
                        Err(err) => log(&format!("AccessDialog choices 回执解析失败：{err}")),
                    }
                }
                log("AccessDialog allowed");
                remember_access(&mut store, &app_id, capability, choices.is_empty(), true, &title);
                if let Some(capability) = capability {
                    let _ = store.touch(&app_id, capability.key, now_unix());
                }
                return (OK, results);
            }
            log(&format!("AccessDialog 无法识别的回执 {answer:?}（原始 {stdout:?}）"));
            (FAILED, results)
        }
    }

    // ==== ScreenCast：原生后端 =====================================
    //
    // 不再借 xdg-desktop-portal-gnome（它一进 niri 会话就 SIGSEGV，而且会把
    // Nautilus / GTK4 拖进 ISO）。niri 自己实现了 org.gnome.Mutter.ScreenCast，
    // 这里直接调它：CreateSession → RecordMonitor → Start，等
    // PipeWireStreamAddedV2 拿到 node-id / node-serial，再按
    // org.freedesktop.impl.portal.ScreenCast 的形状回给前端。
    //
    // 前端（xdg-desktop-portal）自己持有 PipeWire 连接，OpenPipeWireRemote()
    // 由它把 fd 交给应用；后端只需要把 stream 描述（节点 id / serial /
    // position / size）说清楚。这也是本条能只依赖 zbus 的原因。

    const NIRI_SCREENCAST_SERVICE: &str = "org.gnome.Mutter.ScreenCast";
    const NIRI_SCREENCAST_PATH: &str = "/org/gnome/Mutter/ScreenCast";
    const NIRI_SCREENCAST_IFACE: &str = "org.gnome.Mutter.ScreenCast";
    const NIRI_DISPLAY_SERVICE: &str = "org.gnome.Mutter.DisplayConfig";
    const NIRI_DISPLAY_PATH: &str = "/org/gnome/Mutter/DisplayConfig";
    const NIRI_DISPLAY_IFACE: &str = "org.gnome.Mutter.DisplayConfig";

    #[derive(Clone, Debug, Serialize, Deserialize, Type)]
    struct MutterMode {
        #[allow(dead_code)]
        id: String,
        width: i32,
        height: i32,
        #[allow(dead_code)]
        refresh_rate: f64,
        #[allow(dead_code)]
        preferred_scale: f64,
        #[allow(dead_code)]
        supported_scales: Vec<f64>,
        properties: HashMap<String, OwnedValue>,
    }

    #[derive(Clone, Debug, Serialize, Deserialize, Type)]
    struct MutterMonitor {
        names: (String, String, String, String),
        modes: Vec<MutterMode>,
        #[allow(dead_code)]
        properties: HashMap<String, OwnedValue>,
    }

    #[derive(Clone, Debug, Serialize, Deserialize, Type)]
    struct MutterLogicalMonitor {
        x: i32,
        y: i32,
        scale: f64,
        transform: u32,
        #[allow(dead_code)]
        is_primary: bool,
        monitors: Vec<(String, String, String, String)>,
        #[allow(dead_code)]
        properties: HashMap<String, OwnedValue>,
    }

    type MutterDisplayState = (
        u32,
        Vec<MutterMonitor>,
        Vec<MutterLogicalMonitor>,
        HashMap<String, OwnedValue>,
    );

    fn logical_stream_size(mode: &MutterMode, scale: f64, transform: u32) -> (i32, i32) {
        let scale = if scale > 0.0 { scale } else { 1.0 };
        // transform 1/3/5/7 是 90/270 旋转，逻辑尺寸要交换宽高。
        let swapped = matches!(transform, 1 | 3 | 5 | 7);
        let (pixel_w, pixel_h) = if swapped {
            (mode.height, mode.width)
        } else {
            (mode.width, mode.height)
        };
        (
            ((pixel_w as f64) / scale).round() as i32,
            ((pixel_h as f64) / scale).round() as i32,
        )
    }

    /// 从 niri 的 DisplayConfig 快照里挑一块屏。
    ///
    /// 单独拆出来是为了能单测：真实调用要一条带 niri 的会话总线，单测不需要。
    fn pick_monitor(
        monitors: &[MutterMonitor],
        logicals: &[MutterLogicalMonitor],
    ) -> Option<(String, (i32, i32), (i32, i32))> {
        let logical = logicals
            .iter()
            .find(|monitor| monitor.is_primary)
            .or_else(|| logicals.first())?;
        let connector = logical.monitors.first()?.0.clone();
        let monitor = monitors.iter().find(|monitor| monitor.names.0 == connector)?;
        let mode = monitor
            .modes
            .iter()
            .find(|mode| {
                mode.properties
                    .get("is-current")
                    .and_then(|value| bool::try_from(value.clone()).ok())
                    .unwrap_or(false)
            })
            .or_else(|| monitor.modes.first())?;
        let size = logical_stream_size(mode, logical.scale, logical.transform);
        Some((connector, (logical.x, logical.y), size))
    }

    /// 选一块屏给 ScreenCast。niri 的 DisplayConfig 里 `is_primary` 恒为 false，
    /// 所以取第一块逻辑屏；有主屏标记时优先主屏。
    async fn primary_monitor(conn: &zbus::Connection) -> zbus::Result<(String, (i32, i32), (i32, i32))> {
        let proxy = zbus::Proxy::new(
            conn,
            NIRI_DISPLAY_SERVICE,
            NIRI_DISPLAY_PATH,
            NIRI_DISPLAY_IFACE,
        )
        .await?;
        let state: MutterDisplayState = proxy.call("GetCurrentState", &()).await?;
        let (_serial, monitors, logicals, _props) = state;
        pick_monitor(&monitors, &logicals)
            .ok_or_else(|| zbus::Error::Failure("niri 没有已启用的输出".into()))
    }

    async fn niri_create_session(conn: &zbus::Connection) -> zbus::Result<OwnedObjectPath> {
        let proxy = zbus::Proxy::new(
            conn,
            NIRI_SCREENCAST_SERVICE,
            NIRI_SCREENCAST_PATH,
            NIRI_SCREENCAST_IFACE,
        )
        .await?;
        let properties: HashMap<&str, Value<'_>> = HashMap::new();
        proxy
            .call::<_, _, OwnedObjectPath>("CreateSession", &(properties,))
            .await
    }

    async fn niri_stop_session(conn: &zbus::Connection, path: &OwnedObjectPath) {
        if let Ok(proxy) = zbus::Proxy::new(
            conn,
            NIRI_SCREENCAST_SERVICE,
            path.as_str(),
            "org.gnome.Mutter.ScreenCast.Session",
        )
        .await
        {
            if let Err(err) = proxy.call::<_, _, ()>("Stop", &()).await {
                log(&format!("Mutter.ScreenCast Stop {path} failed: {err}"));
            }
        }
    }

    #[derive(Clone)]
    struct ScreenCastState {
        niri_session: OwnedObjectPath,
        source_type: u32,
        multiple: bool,
        cursor_mode: u32,
        connector: Option<String>,
        position: (i32, i32),
        size: (i32, i32),
    }

    type ScreenCastSessions = Arc<tokio::sync::Mutex<HashMap<String, ScreenCastState>>>;

    struct ScreenCastPortal {
        conn: zbus::Connection,
        sessions: ScreenCastSessions,
    }

    struct ScreenCastSession {
        path: OwnedObjectPath,
        conn: zbus::Connection,
        sessions: ScreenCastSessions,
    }

    #[interface(name = "org.freedesktop.impl.portal.Session")]
    impl ScreenCastSession {
        async fn close(&self) {
            let state = self.sessions.lock().await.remove(self.path.as_str());
            if let Some(state) = state {
                log(&format!(
                    "ScreenCast session {} closed (niri {})",
                    self.path, state.niri_session
                ));
                niri_stop_session(&self.conn, &state.niri_session).await;
            }
            let _ = self
                .conn
                .object_server()
                .remove::<ScreenCastSession, _>(self.path.clone())
                .await;
        }
    }

    impl ScreenCastPortal {
        async fn start_stream(
            &self,
            state: &ScreenCastState,
        ) -> zbus::Result<Vec<(u32, HashMap<String, OwnedValue>)>> {
            let (connector, position, size) = match &state.connector {
                Some(connector) => (connector.clone(), state.position, state.size),
                None => primary_monitor(&self.conn).await?,
            };
            let session = zbus::Proxy::new(
                &self.conn,
                NIRI_SCREENCAST_SERVICE,
                state.niri_session.as_str(),
                "org.gnome.Mutter.ScreenCast.Session",
            )
            .await?;
            let mut properties: HashMap<&str, Value<'_>> = HashMap::new();
            properties.insert("cursor-mode", Value::from(state.cursor_mode));
            properties.insert("is-recording", Value::from(true));
            let stream_path: OwnedObjectPath = session
                .call("RecordMonitor", &(connector.as_str(), properties))
                .await?;
            let stream = zbus::Proxy::new(
                &self.conn,
                NIRI_SCREENCAST_SERVICE,
                stream_path.as_str(),
                "org.gnome.Mutter.ScreenCast.Stream",
            )
            .await?;

            // 先订信号再 Start：niri 在 Start 之后才真正建 PipeWire 节点，
            // 但信号是异步的，订晚了会漏。
            let mut added = stream.receive_signal("PipeWireStreamAddedV2").await?;
            session.call::<_, _, ()>("Start", &()).await?;
            let message = tokio::time::timeout(std::time::Duration::from_secs(10), added.next())
                .await
                .map_err(|_| zbus::Error::Failure("等待 PipeWireStreamAddedV2 超时".into()))?
                .ok_or_else(|| zbus::Error::Failure("PipeWireStreamAddedV2 流已结束".into()))?;
            let properties: HashMap<String, OwnedValue> = message.body().deserialize()?;
            let node_id = properties
                .get("node-id")
                .and_then(|value| u32::try_from(value.clone()).ok())
                .ok_or_else(|| zbus::Error::Failure("PipeWire 信号没有 node-id".into()))?;
            let node_serial = properties
                .get("node-serial")
                .and_then(|value| u64::try_from(value.clone()).ok())
                .ok_or_else(|| zbus::Error::Failure("PipeWire 信号没有 node-serial".into()))?;

            let mut stream_props: HashMap<String, OwnedValue> = HashMap::new();
            if let Ok(value) = OwnedValue::try_from(Value::from(node_serial)) {
                stream_props.insert("pipewire-serial".into(), value);
            }
            if let Ok(value) =
                OwnedValue::try_from(Value::Structure(Structure::from(position)))
            {
                stream_props.insert("position".into(), value);
            }
            if let Ok(value) = OwnedValue::try_from(Value::Structure(Structure::from(size))) {
                stream_props.insert("size".into(), value);
            }
            if let Ok(value) = OwnedValue::try_from(Value::from(state.source_type)) {
                stream_props.insert("source_type".into(), value);
            }
            if let Ok(value) = OwnedValue::try_from(Value::from(connector.clone())) {
                stream_props.insert("id".into(), value);
            }
            log(&format!(
                "ScreenCast stream node={node_id} serial={node_serial} connector={connector} \
                 position={position:?} size={size:?}"
            ));
            Ok(vec![(node_id, stream_props)])
        }
    }

    #[interface(name = "org.freedesktop.impl.portal.ScreenCast")]
    impl ScreenCastPortal {
        #[zbus(property, name = "version")]
        fn version(&self) -> u32 {
            4
        }

        /// 前端会拿这个位掩码校验 SelectSources 的 cursor_mode；
        /// 不导出时前端认为后端一种模式都不支持，连 1 都回 InvalidArgument。
        /// niri 的 RecordMonitor 支持 1=embedded、2=metadata，故为 3。
        #[zbus(property, name = "AvailableCursorModes")]
        fn available_cursor_modes(&self) -> u32 {
            1 | 2
        }

        async fn create_session(
            &self,
            handle: OwnedObjectPath,
            session_handle: OwnedObjectPath,
            app_id: String,
            _options: HashMap<String, Value<'_>>,
        ) -> (u32, HashMap<String, OwnedValue>) {
            log(&format!(
                "ScreenCast.CreateSession handle={handle} session={session_handle} app={app_id:?}"
            ));
            let niri_session = match niri_create_session(&self.conn).await {
                Ok(path) => path,
                Err(err) => {
                    log(&format!("CreateSession 调 niri 失败：{err}"));
                    return (FAILED, HashMap::new());
                }
            };
            let state = ScreenCastState {
                niri_session: niri_session.clone(),
                source_type: 1,
                multiple: false,
                cursor_mode: 1,
                connector: None,
                position: (0, 0),
                size: (0, 0),
            };
            self.sessions
                .lock()
                .await
                .insert(session_handle.to_string(), state);
            let exported = self
                .conn
                .object_server()
                .at(
                    session_handle.clone(),
                    ScreenCastSession {
                        path: session_handle.clone(),
                        conn: self.conn.clone(),
                        sessions: self.sessions.clone(),
                    },
                )
                .await;
            if let Err(err) = exported {
                log(&format!("导出 ScreenCast Session {session_handle} 失败：{err}"));
                self.sessions.lock().await.remove(session_handle.as_str());
                niri_stop_session(&self.conn, &niri_session).await;
                return (FAILED, HashMap::new());
            }
            (OK, HashMap::new())
        }

        async fn select_sources(
            &self,
            handle: OwnedObjectPath,
            session_handle: OwnedObjectPath,
            app_id: String,
            options: HashMap<String, Value<'_>>,
        ) -> (u32, HashMap<String, OwnedValue>) {
            let types = options
                .get("types")
                .and_then(|value| u32::try_from(value.clone()).ok())
                .unwrap_or(1);
            let multiple = option_bool(&options, "multiple");
            let cursor_mode = options
                .get("cursor_mode")
                .and_then(|value| u32::try_from(value.clone()).ok())
                .unwrap_or(1);
            log(&format!(
                "ScreenCast.SelectSources handle={handle} session={session_handle} \
                 app={app_id:?} types={types} multiple={multiple} cursor_mode={cursor_mode}"
            ));
            let mut sessions = self.sessions.lock().await;
            let Some(state) = sessions.get_mut(session_handle.as_str()) else {
                log("SelectSources：session 不存在");
                return (FAILED, HashMap::new());
            };
            state.source_type = if types & 1 != 0 { 1 } else { types };
            state.multiple = multiple;
            state.cursor_mode = cursor_mode;
            (OK, HashMap::new())
        }

        async fn start(
            &self,
            handle: OwnedObjectPath,
            session_handle: OwnedObjectPath,
            app_id: String,
            parent_window: String,
            _options: HashMap<String, Value<'_>>,
        ) -> (u32, HashMap<String, OwnedValue>) {
            let state = self
                .sessions
                .lock()
                .await
                .get(session_handle.as_str())
                .cloned();
            let Some(mut state) = state else {
                log("Start：session 不存在");
                return (FAILED, HashMap::new());
            };
            // 先选屏，确认框里能写出具体是哪一块。
            if let Ok((connector, position, size)) = primary_monitor(&self.conn).await {
                state.connector = Some(connector);
                state.position = position;
                state.size = size;
            }
            let connector = state.connector.clone().unwrap_or_else(|| "主显示器".into());
            let title = format!("“{app_id}”想录制你的屏幕");
            let body = format!("允许后，{app_id} 可以读取 {connector} 的画面。");
            let command = format!(
                "access-dialog {} {} {} {} {} {}",
                dialog_field(&title),
                dialog_field("屏幕录制"),
                dialog_field(&body),
                dialog_field(&app_id),
                dialog_field("允许录制"),
                dialog_field("不允许")
            );
            let stdout = match run_dialog(&self.conn, &handle, &command, "access-cancel").await {
                Ok(stdout) => stdout,
                Err(code) => return (code, HashMap::new()),
            };
            if !stdout.lines().any(|line| line.trim() == "ok allow") {
                log(&format!(
                    "ScreenCast.Start 用户未允许：{}",
                    stdout.trim()
                ));
                return (CANCELLED, HashMap::new());
            }
            if let Some(state_ref) = self.sessions.lock().await.get_mut(session_handle.as_str()) {
                *state_ref = state.clone();
            }
            match self.start_stream(&state).await {
                Ok(streams) => match OwnedValue::try_from(Value::from(streams)) {
                    Ok(value) => {
                        let mut results = HashMap::new();
                        results.insert("streams".to_string(), value);
                        log(&format!(
                            "ScreenCast.Start ok app={app_id:?} parent={parent_window:?}"
                        ));
                        (OK, results)
                    }
                    Err(err) => {
                        log(&format!("ScreenCast streams 编码失败：{err}"));
                        (FAILED, HashMap::new())
                    }
                },
                Err(err) => {
                    log(&format!("ScreenCast.Start 失败：{err}"));
                    (FAILED, HashMap::new())
                }
            }
        }

        /// 前端把应用要用的 PipeWire 远端 fd 转给应用。这里连的是
        /// PipeWire 守护进程的 Unix socket；应用拿到 fd 后自己
        /// `pw_context_connect_fd`，不需要我们再持有 PipeWire 对象。
        async fn open_pipe_wire_remote(
            &self,
            session_handle: OwnedObjectPath,
            _options: HashMap<String, Value<'_>>,
        ) -> zbus::fdo::Result<OwnedFd> {
            let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
            let path = format!("{runtime}/pipewire-0");
            let stream = std::os::unix::net::UnixStream::connect(&path).map_err(|err| {
                log(&format!(
                    "ScreenCast.OpenPipeWireRemote session={session_handle} 连 {path} 失败：{err}"
                ));
                zbus::fdo::Error::Failed(format!("connect {path}: {err}"))
            })?;
            log(&format!(
                "ScreenCast.OpenPipeWireRemote session={session_handle} socket={path} fd={}",
                std::os::fd::AsRawFd::as_raw_fd(&stream)
            ));
            Ok(OwnedFd::from(std::os::fd::OwnedFd::from(stream)))
        }
    }

    // ==== Settings：把 Aqua 的深浅色/强调色答给应用 ==================
    //
    // xdg-desktop-portal 会把应用对 `org.freedesktop.appearance` 的查询转到
    // 这里（portals.conf 里 `Settings=aqua`）。外壳每次改外观会写
    // `~/.config/aqua-de/theme`，这里每次读文件——不缓存，改完立刻生效。
    //
    // 这条不实现的话，GTK4 / Qt 6.5+ / Flatpak 应用会一直认为系统是浅色，
    // 和桌面完全脱节（6）。

    const APPEARANCE_NS: &str = "org.freedesktop.appearance";

    fn portal_theme_path() -> std::path::PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config"))
            })
            .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
        base.join("aqua-de").join("theme")
    }

    #[derive(Clone, Copy)]
    struct PortalTheme {
        dark: bool,
        accent: (f64, f64, f64),
    }

    impl Default for PortalTheme {
        fn default() -> Self {
            // Aqua 的默认强调色（系统蓝），和 config::Accent::Blue 一致。
            Self {
                dark: false,
                accent: (0.0, 0.478, 1.0),
            }
        }
    }

    fn read_portal_theme() -> PortalTheme {
        let Ok(text) = std::fs::read_to_string(portal_theme_path()) else {
            return PortalTheme::default();
        };
        let mut theme = PortalTheme::default();
        for line in text.lines() {
            let line = line.trim();
            if let Some(value) = line.strip_prefix("dark=") {
                theme.dark = value.trim() == "1";
            } else if let Some(value) = line.strip_prefix("accent=") {
                let parts: Vec<f64> = value
                    .split(',')
                    .filter_map(|part| part.trim().parse::<f64>().ok())
                    .collect();
                if let [r, g, b] = parts.as_slice() {
                    theme.accent = (r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0));
                }
            }
        }
        theme
    }

    struct SettingsPortal;

    #[interface(name = "org.freedesktop.impl.portal.Settings")]
    impl SettingsPortal {
        /// 返回 `v`：调用方按 `(namespace, key)` 取一个变体。
        async fn read(
            &self,
            namespace: String,
            key: String,
        ) -> zbus::fdo::Result<OwnedValue> {
            let theme = read_portal_theme();
            let value: Value<'_> = match (namespace.as_str(), key.as_str()) {
                // 1 = prefer dark，2 = prefer light（portal 规范）
                (APPEARANCE_NS, "color-scheme") => Value::from(if theme.dark { 1u32 } else { 2u32 }),
                (APPEARANCE_NS, "accent-color") => Value::from(Structure::from(theme.accent)),
                // 高对比度：Aqua 的辅助功能开关还没有对外的 portal 值，先答 0。
                (APPEARANCE_NS, "contrast") => Value::from(0u32),
                _ => {
                    return Err(zbus::fdo::Error::InvalidArgs(format!(
                        "unknown setting {namespace}.{key}"
                    )));
                }
            };
            OwnedValue::try_from(value)
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))
        }

        /// 老前端只问一个键。
        async fn read_one(
            &self,
            namespace: String,
            key: String,
        ) -> zbus::fdo::Result<OwnedValue> {
            self.read(namespace, key).await
        }
    }

    /// 用户目录；portal 跑在会话里，HOME 一定有。没有就明确失败。
    fn home_dir() -> Result<PathBuf, String> {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| "HOME 不是绝对路径".to_string())
    }

    fn autostart_path(id: &str) -> Result<PathBuf, String> {
        Ok(home_dir()?.join(".config/autostart").join(format!("{id}.desktop")))
    }

    /// 找应用自己的 desktop 文件：用户目录优先，其次系统目录。
    fn autostart_source(id: &str) -> Option<PathBuf> {
        let file = format!("{id}.desktop");
        let mut roots = vec![
            PathBuf::from("/usr/share/applications"),
            PathBuf::from("/usr/local/share/applications"),
        ];
        if let Ok(home) = home_dir() {
            roots.insert(0, home.join(".local/share/applications"));
        }
        roots
            .into_iter()
            .map(|root| root.join(&file))
            .find(|path| path.is_file())
    }

    /// 写 `~/.config/autostart/<id>.desktop`。返回落盘路径。
    ///
    /// 有应用自己的 `.desktop` 就复制并覆盖 `Exec`；没有但 portal 给了
    /// `commandline`，就生成一个最小可用的登录项。两者都没有就明确失败。
    fn write_autostart(
        id: &str,
        enable: bool,
        commandline: &[String],
    ) -> Result<PathBuf, String> {
        if !crate::autostart::valid_id(id) {
            return Err(format!("非法 autostart_id {id:?}"));
        }
        let destination = autostart_path(id)?;
        let text = if destination.is_file() {
            std::fs::read_to_string(&destination)
                .map_err(|error| format!("读 {} 失败：{error}", destination.display()))?
        } else if let Some(source) = autostart_source(id) {
            std::fs::read_to_string(&source)
                .map_err(|error| format!("读 {} 失败：{error}", source.display()))?
        } else if !commandline.is_empty() {
            crate::autostart::minimal(id)
        } else {
            return Err(format!("找不到 {id}.desktop，portal 也没给 commandline"));
        };
        let exec = (!commandline.is_empty()).then(|| crate::autostart::desktop_exec(commandline));
        let text = crate::autostart::apply(&text, !enable, exec.as_deref())
            .ok_or_else(|| format!("{id}.desktop 没有 [Desktop Entry] 段"))?;
        if enable && !text.lines().any(|line| line.starts_with("Exec=")) {
            return Err(format!("{id}.desktop 没有 Exec=，不能开机启动"));
        }
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建 {} 失败：{error}", parent.display()))?;
        }
        let temporary = destination.with_extension(format!("desktop.tmp-{}", std::process::id()));
        std::fs::write(&temporary, text)
            .map_err(|error| format!("写 {} 失败：{error}", temporary.display()))?;
        std::fs::rename(&temporary, &destination)
            .map_err(|error| format!("替换 {} 失败：{error}", destination.display()))?;
        Ok(destination)
    }

    /// `org.freedesktop.impl.portal.Background`：让应用通过 portal 请求
    /// 开机自启，而不是自己往 `~/.config/autostart` 里丢文件。
    ///
    /// Aqua 没有“后台驻留应用”模型：`GetAppState` 返回空表（没有后台应用），
    /// `NotifyBackground` 明确回 0（不允许后台），不假装支持。只有
    /// `EnableAutostart` 真正落盘。
    struct BackgroundPortal;

    #[interface(name = "org.freedesktop.impl.portal.Background")]
    impl BackgroundPortal {
        /// 规范：`GetAppState() -> a{sv}`，key 是 app id，value 是 u
        /// （0 后台 / 1 有窗口 / 2 前台）。Aqua 不跟踪后台应用，回空表。
        #[zbus(name = "GetAppState")]
        async fn get_app_state(&self) -> HashMap<String, OwnedValue> {
            HashMap::new()
        }

        /// 规范：`NotifyBackground(o handle, s app_id, s name) -> (u, a{sv})`。
        /// 没有后台模型，回 `result=0`（禁止），并记录是谁。
        #[zbus(name = "NotifyBackground")]
        async fn notify_background(
            &self,
            handle: OwnedObjectPath,
            app_id: String,
            name: String,
        ) -> (u32, HashMap<String, OwnedValue>) {
            log(&format!(
                "Background.NotifyBackground handle={handle} app_id={app_id:?} name={name:?}（不支持后台，回 0）"
            ));
            let mut results = HashMap::new();
            if let Ok(value) = OwnedValue::try_from(Value::from(0u32)) {
                results.insert("result".to_string(), value);
            }
            (0, results)
        }

        /// 规范（已废弃，但 Debian bookworm 的 xdg-desktop-portal 仍会调）：
        /// `EnableAutostart(s app_id, b enable, as commandline, u flags) -> b`。
        /// flags bit 0 = 用 D-Bus 激活；Aqua 的会话启动器只认 `Exec=`，不支持。
        #[zbus(name = "EnableAutostart")]
        async fn enable_autostart(
            &self,
            app_id: String,
            enable: bool,
            commandline: Vec<String>,
            flags: u32,
        ) -> bool {
            if flags & 1 != 0 {
                log(&format!(
                    "Background.EnableAutostart app_id={app_id:?} 请求 D-Bus 激活，Aqua 不支持"
                ));
                return false;
            }
            let id = app_id.strip_suffix(".desktop").unwrap_or(app_id.as_str());
            match write_autostart(id, enable, &commandline) {
                Ok(path) => {
                    log(&format!(
                        "Background.EnableAutostart app_id={app_id:?} id={id:?} enable={enable} -> {}",
                        path.display()
                    ));
                    true
                }
                Err(error) => {
                    log(&format!(
                        "Background.EnableAutostart app_id={app_id:?} id={id:?} enable={enable} 失败：{error}"
                    ));
                    false
                }
            }
        }
    }

    pub async fn run() -> zbus::Result<()> {
        log(&format!("aqua-portal starting pid={}", std::process::id()));
        let conn = zbus::connection::Builder::session()?
            .name("org.freedesktop.impl.portal.desktop.aqua")?
            .build()
            .await?;
        // 先 build 再 at()：这样门户对象里能直接持有同一根连接，
        // 请求句柄（`/org/freedesktop/portal/desktop/request/...`）才能
        // 导出到前端实际调用的那条总线上。
        conn.object_server()
            .at(
                "/org/freedesktop/portal/desktop",
                ScreenshotPortal { conn: conn.clone() },
            )
            .await?;
        // 同一个对象路径上挂第二个接口（`FileChooser`）。zbus 允许一个对象
        // 有多个接口，但一个类型只能有一个 `#[interface]`，所以是另一个结构体。
        conn.object_server()
            .at(
                "/org/freedesktop/portal/desktop",
                FileChooserPortal { conn: conn.clone() },
            )
            .await?;
        conn.object_server()
            .at(
                "/org/freedesktop/portal/desktop",
                AccessPortal { conn: conn.clone() },
            )
            .await?;
        // ScreenCast 也走同一个对象路径，后端直接调 niri 的
        // org.gnome.Mutter.ScreenCast；不再拉 xdg-desktop-portal-gnome。
        conn.object_server()
            .at(
                "/org/freedesktop/portal/desktop",
                ScreenCastPortal {
                    conn: conn.clone(),
                    sessions: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
                },
            )
            .await?;
        // 登录项：应用通过 portal 请求 EnableAutostart，落成
        // ~/.config/autostart/<id>.desktop；不再让每个应用自己猜目录。
        conn.object_server()
            .at("/org/freedesktop/portal/desktop", BackgroundPortal)
            .await?;
        // 外观：深浅色 + 强调色，走 portal 而不是让每个工具包各自猜。
        conn.object_server()
            .at("/org/freedesktop/portal/desktop", SettingsPortal)
            .await?;
        log("aqua-portal ready");
        std::future::pending::<()>().await;
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::{
            access_choices, dialog_field, logical_stream_size, option_bool, option_filter_one,
            option_filters, option_string, parse_point, parse_ppm_pixel, parse_slurp_geometry,
            percent_encode,
            pick_monitor, primary_monitor, FilterSpec, MutterLogicalMonitor, MutterMode,
            MutterMonitor, ScreenCastPortal, ScreenCastState,
        };
        use std::collections::HashMap;
        use std::sync::Arc;
        use zbus::object_server::{ObjectServer, SignalEmitter};
        use zbus::zvariant::{OwnedObjectPath, OwnedValue, Structure, Value};

        struct MockStream;

        #[zbus::interface(name = "org.gnome.Mutter.ScreenCast.Stream")]
        impl MockStream {
            #[zbus(signal)]
            async fn pipe_wire_stream_added_v2(
                ctxt: &SignalEmitter<'_>,
                properties: HashMap<String, OwnedValue>,
            ) -> zbus::Result<()>;
        }

        struct MockScreenCast {
            session: OwnedObjectPath,
        }

        #[zbus::interface(name = "org.gnome.Mutter.ScreenCast")]
        impl MockScreenCast {
            async fn create_session(
                &self,
                _properties: HashMap<&str, Value<'_>>,
            ) -> OwnedObjectPath {
                self.session.clone()
            }

            #[zbus(property)]
            fn version(&self) -> u32 {
                5
            }
        }

        struct MockDisplayConfig {
            monitors: Vec<MutterMonitor>,
            logicals: Vec<MutterLogicalMonitor>,
        }

        #[zbus::interface(name = "org.gnome.Mutter.DisplayConfig")]
        impl MockDisplayConfig {
            async fn get_current_state(
                &self,
            ) -> (
                u32,
                Vec<MutterMonitor>,
                Vec<MutterLogicalMonitor>,
                HashMap<String, OwnedValue>,
            ) {
                (0, self.monitors.clone(), self.logicals.clone(), HashMap::new())
            }
        }

        struct MockSession {
            stream: OwnedObjectPath,
        }

        #[zbus::interface(name = "org.gnome.Mutter.ScreenCast.Session")]
        impl MockSession {
            async fn record_monitor(
                &self,
                _connector: &str,
                _properties: HashMap<&str, Value<'_>>,
            ) -> OwnedObjectPath {
                self.stream.clone()
            }

            async fn start(&self, #[zbus(object_server)] server: &ObjectServer) {
                let iface = server
                    .interface::<_, MockStream>(&self.stream)
                    .await
                    .expect("mock stream 已导出");
                let properties = HashMap::from([
                    ("node-id".to_string(), OwnedValue::from(7u32)),
                    ("node-serial".to_string(), OwnedValue::from(42u64)),
                ]);
                MockStream::pipe_wire_stream_added_v2(iface.signal_emitter(), properties)
                    .await
                    .expect("发 PipeWireStreamAddedV2");
            }
        }

        #[tokio::test]
        async fn screencast_calls_mutter_and_reads_pipewire_stream() {
            // 私有会话总线，避免碰构建机上真实会话里的 niri / 其它测试。
            let output = std::process::Command::new("dbus-daemon")
                .args(["--session", "--print-address=1", "--fork"])
                .output()
                .expect("启动 dbus-daemon");
            assert!(output.status.success(), "dbus-daemon 退出码 {:?}", output.status);
            let address = String::from_utf8_lossy(&output.stdout).trim().to_string();
            assert!(!address.is_empty(), "dbus-daemon 没打印地址");

            let conn = zbus::connection::Builder::address(address.as_str())
                .expect("解析总线地址")
                .build()
                .await
                .expect("连接私有总线");
            conn.request_name("org.gnome.Mutter.ScreenCast")
                .await
                .expect("占住 Mutter.ScreenCast 名字");
            conn.request_name("org.gnome.Mutter.DisplayConfig")
                .await
                .expect("占住 Mutter.DisplayConfig 名字");

            let stream_path = OwnedObjectPath::try_from("/org/gnome/Mutter/ScreenCast/Stream/u1")
                .expect("stream path");
            let session_path = OwnedObjectPath::try_from("/org/gnome/Mutter/ScreenCast/Session/u1")
                .expect("session path");
            conn.object_server()
                .at(stream_path.clone(), MockStream)
                .await
                .expect("导出 mock stream");
            conn.object_server()
                .at(
                    "/org/gnome/Mutter/ScreenCast",
                    MockScreenCast {
                        session: session_path.clone(),
                    },
                )
                .await
                .expect("导出 mock ScreenCast");
            conn.object_server()
                .at(
                    session_path.clone(),
                    MockSession {
                        stream: stream_path,
                    },
                )
                .await
                .expect("导出 mock session");
            conn.object_server()
                .at(
                    "/org/gnome/Mutter/DisplayConfig",
                    MockDisplayConfig {
                        monitors: vec![monitor("Virtual-1", vec![mode(1600, 900, true)])],
                        logicals: vec![logical("Virtual-1", 0, 0, 1.0, 0, false)],
                    },
                )
                .await
                .expect("导出 mock DisplayConfig");
            let picked = primary_monitor(&conn).await.expect("primary_monitor");
            assert_eq!(picked, ("Virtual-1".into(), (0, 0), (1600, 900)));

            let portal = ScreenCastPortal {
                conn: conn.clone(),
                sessions: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            };
            assert_eq!(portal.available_cursor_modes(), 3);
            let request = OwnedObjectPath::try_from(
                "/org/freedesktop/portal/desktop/request/test/screencast",
            )
            .expect("request path");
            let backend_session = OwnedObjectPath::try_from(
                "/org/freedesktop/portal/desktop/session/test/screencast",
            )
            .expect("backend session path");
            let (code, _) = portal
                .create_session(
                    request,
                    backend_session.clone(),
                    "org.example.Recorder".into(),
                    HashMap::new(),
                )
                .await;
            assert_eq!(code, 0, "CreateSession 应成功");
            let mut select: HashMap<String, Value<'_>> = HashMap::new();
            select.insert("types".into(), Value::from(1u32));
            select.insert("cursor_mode".into(), Value::from(2u32));
            let (code, _) = portal
                .select_sources(
                    OwnedObjectPath::try_from(
                        "/org/freedesktop/portal/desktop/request/test/select",
                    )
                    .expect("select request"),
                    backend_session.clone(),
                    "org.example.Recorder".into(),
                    select,
                )
                .await;
            assert_eq!(code, 0, "SelectSources 应成功");
            assert_eq!(
                portal
                    .sessions
                    .lock()
                    .await
                    .get(backend_session.as_str())
                    .map(|state| state.cursor_mode),
                Some(2)
            );

            let state = ScreenCastState {
                niri_session: session_path,
                source_type: 1,
                multiple: false,
                cursor_mode: 2,
                connector: Some("Virtual-1".into()),
                position: (0, 0),
                size: (1600, 900),
            };
            let streams = portal.start_stream(&state).await.expect("start_stream");
            assert_eq!(streams.len(), 1);
            let (node, properties) = &streams[0];
            assert_eq!(*node, 7);
            assert_eq!(
                properties
                    .get("pipewire-serial")
                    .and_then(|value| u64::try_from(value.clone()).ok()),
                Some(42)
            );
            assert_eq!(
                properties
                    .get("position")
                    .and_then(|value| <(i32, i32)>::try_from(value.clone()).ok()),
                Some((0, 0))
            );
            assert_eq!(
                properties
                    .get("size")
                    .and_then(|value| <(i32, i32)>::try_from(value.clone()).ok()),
                Some((1600, 900))
            );
        }

        fn mode(width: i32, height: i32, current: bool) -> MutterMode {
            let properties = if current {
                HashMap::from([("is-current".to_string(), OwnedValue::from(true))])
            } else {
                HashMap::new()
            };
            MutterMode {
                id: format!("{width}x{height}@60"),
                width,
                height,
                refresh_rate: 60.0,
                preferred_scale: 1.0,
                supported_scales: vec![1.0, 2.0],
                properties,
            }
        }

        fn monitor(connector: &str, modes: Vec<MutterMode>) -> MutterMonitor {
            MutterMonitor {
                names: (
                    connector.to_string(),
                    "Aqua".into(),
                    "Virtual".into(),
                    connector.into(),
                ),
                modes,
                properties: HashMap::new(),
            }
        }

        fn logical(
            connector: &str,
            x: i32,
            y: i32,
            scale: f64,
            transform: u32,
            is_primary: bool,
        ) -> MutterLogicalMonitor {
            MutterLogicalMonitor {
                x,
                y,
                scale,
                transform,
                is_primary,
                monitors: vec![(
                    connector.to_string(),
                    "Aqua".into(),
                    "Virtual".into(),
                    connector.into(),
                )],
                properties: HashMap::new(),
            }
        }

        #[test]
        fn picks_the_first_logical_monitor_and_its_current_mode() {
            let monitors = vec![
                monitor("eDP-1", vec![mode(2560, 1600, true), mode(1920, 1200, false)]),
                monitor("HDMI-A-1", vec![mode(1920, 1080, true)]),
            ];
            let logicals = vec![
                logical("eDP-1", 0, 0, 2.0, 0, false),
                logical("HDMI-A-1", 1280, 0, 1.0, 0, false),
            ];
            assert_eq!(
                pick_monitor(&monitors, &logicals),
                Some(("eDP-1".into(), (0, 0), (1280, 800)))
            );
        }

        #[test]
        fn primary_flag_wins_and_rotation_swaps_logical_size() {
            let monitors = vec![
                monitor("eDP-1", vec![mode(2560, 1600, true)]),
                monitor("HDMI-A-1", vec![mode(1920, 1080, true)]),
            ];
            let logicals = vec![
                logical("eDP-1", 0, 0, 2.0, 0, false),
                logical("HDMI-A-1", 1280, 0, 1.0, 1, true),
            ];
            assert_eq!(
                pick_monitor(&monitors, &logicals),
                Some(("HDMI-A-1".into(), (1280, 0), (1080, 1920)))
            );
            let current = mode(3840, 2160, true);
            assert_eq!(logical_stream_size(&current, 2.0, 3), (1080, 1920));
        }

        #[test]
        fn screencast_streams_encode_as_a_ua_v() {
            let mut properties = HashMap::new();
            properties.insert("pipewire-serial".to_string(), OwnedValue::from(42u64));
            properties.insert(
                "position".to_string(),
                OwnedValue::try_from(Value::Structure(Structure::from((0i32, 0i32))))
                    .expect("position"),
            );
            let streams = vec![(7u32, properties)];
            let value = Value::from(streams);
            assert_eq!(value.value_signature().to_string(), "a(ua{sv})");
        }

        #[test]
        fn encodes_paths_for_the_control_channel() {
            assert_eq!(percent_encode("/home/aqua x"), "/home/aqua%20x");
            assert_eq!(percent_encode("中文.txt"), "%E4%B8%AD%E6%96%87.txt");
            assert_eq!(percent_encode("a/b-c_d.e~f"), "a/b-c_d.e~f");
            assert_eq!(percent_encode("100%"), "100%25");
        }

        #[test]
        fn dialog_fields_keep_empty_slots() {
            // 空 app_id 必须占位，否则后面的允许/拒绝文案会整体错位。
            assert_eq!(dialog_field(""), "-");
            assert_eq!(dialog_field("allow"), "allow");
        }

        #[test]
        fn reads_portal_options() {
            let mut options: HashMap<String, Value<'_>> = HashMap::new();
            options.insert("directory".to_string(), Value::from(true));
            options.insert("current_name".to_string(), Value::from("note.txt"));
            // `current_folder` 规范是 `ay`（NUL 结尾）
            options.insert(
                "current_folder".to_string(),
                Value::from(vec![b'/', b't', b'm', b'p', 0]),
            );

            assert!(option_bool(&options, "directory"));
            assert!(!option_bool(&options, "multiple"));
            assert_eq!(
                option_string(&options, "current_name").as_deref(),
                Some("note.txt")
            );
            assert_eq!(
                option_string(&options, "current_folder").as_deref(),
                Some("/tmp")
            );
            assert_eq!(option_string(&options, "filters"), None);
        }

        #[test]
        fn reads_filters_option() {
            use zbus::zvariant::{Array, Signature};

            let pattern = |glob: &str| (0u32, glob.to_string());
            let mime = |mime: &str| (1u32, mime.to_string());
            let filter = |name: &str, patterns: Vec<(u32, String)>| {
                let mut list =
                    Array::new(&Signature::from_bytes(b"(us)").expect("签名"));
                for (kind, text) in patterns {
                    list.append(Value::Structure(Structure::from((kind, text))))
                        .expect("append");
                }
                Value::Structure(Structure::from((name.to_string(), list)))
            };
            let mut list =
                Array::new(&Signature::from_bytes(b"(sa(us))").expect("签名"));
            list.append(filter(
                "文本",
                vec![pattern("*.txt"), mime("text/plain")],
            ))
            .expect("append");
            list.append(filter("图片", vec![pattern("*.png")]))
                .expect("append");

            let mut options: HashMap<String, Value<'_>> = HashMap::new();
            options.insert("filters".to_string(), Value::Array(list));
            assert_eq!(
                option_filters(&options, "filters"),
                vec![
                    FilterSpec {
                        name: "文本".to_string(),
                        globs: vec!["*.txt".to_string()],
                        mimes: vec!["text/plain".to_string()],
                    },
                    FilterSpec {
                        name: "图片".to_string(),
                        globs: vec!["*.png".to_string()],
                        mimes: Vec::new(),
                    },
                ]
            );

            // 旧版 `a(saay)` 也要认
            options.insert(
                "filters".to_string(),
                Value::from(vec![Value::Structure(Structure::from((
                    "旧".to_string(),
                    vec![b"*.log\0".to_vec()],
                )))]),
            );
            assert_eq!(
                option_filters(&options, "filters"),
                vec![FilterSpec {
                    name: "旧".to_string(),
                    globs: vec!["*.log".to_string()],
                    mimes: Vec::new(),
                }]
            );

            options.insert(
                "current_filter".to_string(),
                filter("图片", vec![pattern("*.png")]),
            );
            assert_eq!(
                option_filter_one(&options, "current_filter").as_deref(),
                Some("图片")
            );
            assert!(option_filters(&options, "missing").is_empty());
        }
        #[test]
        fn parses_access_choices() {
            let choice = Structure::from((
                "share".to_string(),
                "共享内容".to_string(),
                vec![
                    ("audio".to_string(), "音频".to_string()),
                    ("video".to_string(), "视频".to_string()),
                ],
                "video".to_string(),
            ));
            let options: HashMap<String, Value<'_>> = HashMap::from([(
                "choices".to_string(),
                Value::Array(vec![Value::Structure(choice)].into()),
            )]);
            let parsed = access_choices(&options);
            assert_eq!(parsed.len(), 1);
            assert_eq!(parsed[0].id, "share");
            assert_eq!(parsed[0].options.len(), 2);
            assert_eq!(parsed[0].selected, "video");
            assert!(access_choices(&HashMap::new()).is_empty());

            // 回执必须是 `a(ss)`，前端按这个签名解。
            let value = OwnedValue::try_from(Value::from(vec![(
                "share".to_string(),
                "video".to_string(),
            )]))
            .expect("choices 回执可编码");
            assert_eq!(value.value_signature().to_string(), "a(ss)");
        }

        #[test]
        fn parses_slurp_point() {
            assert_eq!(parse_point("1350 400\n"), Some((1350, 400)));
            assert_eq!(parse_point("1350,400"), Some((1350, 400)));
            // slurp 默认格式带一个几何尾巴
            assert_eq!(parse_point("1350,400 1x1\n"), Some((1350, 400)));
            assert_eq!(parse_point(""), None);
            assert_eq!(parse_point("x y"), None);

            assert_eq!(
                parse_slurp_geometry("100,200 300x400\n").as_deref(),
                Some("100,200 300x400")
            );
            assert_eq!(
                parse_slurp_geometry("-10,-20 1x1").as_deref(),
                Some("-10,-20 1x1")
            );
            assert_eq!(parse_slurp_geometry("100,200 0x400"), None);
            assert_eq!(parse_slurp_geometry("100,200 300x-1"), None);
            assert_eq!(parse_slurp_geometry("100 200 300x400"), None);
            assert_eq!(parse_slurp_geometry(""), None);
        }

        #[test]
        fn parses_ppm_pixel() {
            // 1×1、255 三通道；数据首字节故意是空白（0x0a），不能被头解析吃掉。
            let ppm = b"P6\n1 1\n255\n\x0a\x80\xff";
            let (r, g, b) = parse_ppm_pixel(ppm).expect("应当解析成功");
            assert!((r - 10.0 / 255.0).abs() < 1e-9);
            assert!((g - 128.0 / 255.0).abs() < 1e-9);
            assert!((b - 1.0).abs() < 1e-9);

            // CRLF 头
            let ppm = b"P6\r\n1 1\r\n255\r\n\xff\x00\x00";
            let (r, g, b) = parse_ppm_pixel(ppm).expect("CRLF 也要能读");
            assert!((r - 1.0).abs() < 1e-9);
            assert!((g - 0.0).abs() < 1e-9);
            assert!((b - 0.0).abs() < 1e-9);
        }

        #[test]
        fn rejects_bad_ppm() {
            assert_eq!(parse_ppm_pixel(b""), None);
            assert_eq!(parse_ppm_pixel(b"P5\n1 1\n255\n\x00"), None);
            assert_eq!(parse_ppm_pixel(b"P6\n1 1\n255\n\x00"), None); // 数据不足
            assert_eq!(parse_ppm_pixel(b"P6\n0 1\n255\n\x00\x00\x00"), None);
        }
    }
}

#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() -> zbus::Result<()> {
    linux::run().await
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("aqua-portal is a Linux-only session service");
    std::process::exit(1);
}
