//! 前端级端到端探针：像真实应用一样调 **xdg-desktop-portal 前端**
//! `org.freedesktop.portal.FileChooser`，并且**保持总线连接**直到收到 `Response`。
//!
//! 为什么需要它：`gdbus call` 拿到 handle 就退出，前端发现调用方消失会立刻给后端的
//! `Request` 发 `Close`，面板会瞬间关掉——只能证明「路由对了」，证明不了「用户点完能回传」。
//!
//! 用法（ISO 里是 `/usr/local/bin/aqua-portal-probe`）：
//!
//! ```text
//! aqua-portal-probe [open|save] [起始目录] [超时秒] [退出秒] [multiple] [过滤器]
//! aqua-portal-probe access-impl [标题] [正文]
//! aqua-portal-probe access-choices [标题] [正文]
//! aqua-portal-probe screencast [超时秒] [capture]
//! ```
//!
//! * `退出秒 > 0`：调用后 N 秒直接退出，模拟「应用在对话框打开时崩溃 / 退出」，
//!   前端应当反过来给后端的 Request 发 `Close`（已知限制就看这一项）。
//! * 第 5 个参数写 `multiple`：请求多选。
//! * 第 6 个参数是过滤器：`文本:*.txt;*.md|图片:*.png`（后缀 glob，多个用 `;`）。
//! * `screencast` 后写 `capture`：Start 成功后调用 `aqua-cast-probe`，真正连到
//!   PipeWire node 收帧；只打印 `OpenPipeWireRemote fd=` 只能证明拿到 fd，不能证明流可消费。
//! * `access-impl`：直接调**后端**的 `org.freedesktop.impl.portal.Access`
//!   （`AccessDialog`），验证「D-Bus → 外壳模态 → 允许/拒绝回执」整条链。
//!   `Response` 语义：0 允许、1 拒绝、2 其它错误。
//! * 退出码：0 = 收到 Response；2 = 超时；其它 = 出错。

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::time::Duration;

use futures::TryStreamExt;
use zbus::message::Type as MsgType;
use zbus::zvariant::{Array, OwnedObjectPath, OwnedValue, Signature, Structure, Value};
use zbus::MatchRule;

fn arg(args: &[String], index: usize, default: &str) -> String {
    args.get(index)
        .cloned()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// 等某个 Request 的 `Response`。ScreenCast 要连做三次（CreateSession /
/// SelectSources / Start），每次 handle 都不同，所以单独抽出来。
async fn wait_response(
    stream: &mut zbus::MessageStream,
    handle: &OwnedObjectPath,
    timeout: Duration,
) -> Result<(u32, HashMap<String, OwnedValue>), Box<dyn std::error::Error>> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let next = tokio::time::timeout_at(deadline, stream.try_next()).await;
        let msg = match next {
            Err(_) => return Err("timeout waiting for Response".into()),
            Ok(Ok(Some(msg))) => msg,
            Ok(Ok(None)) => return Err("message stream ended".into()),
            Ok(Err(err)) => return Err(err.into()),
        };
        if msg.message_type() != MsgType::Signal {
            continue;
        }
        if msg.header().path().map(|path| path.as_str()) != Some(handle.as_str()) {
            continue;
        }
        let (code, results): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize()?;
        return Ok((code, results));
    }
}

/// `名称:g:glob1;m:text/plain|名称2:g:glob` → 门户 `a(sa(us))` 的形状。
///
/// 这个版本的门户（1.19+）把 `filters` 从 `a(saay)` 改成了 `a(sa(us))`：
/// 每个模式带一个类型，0 = glob、1 = MIME。签名必须自己用 `Array::new` 拼，
/// 传 `Vec<Value>` 会被编成 `av`，前端直接回 `InvalidArgument`——
/// 此前第一次实测就是这么撞的（`Expected type 'a(sa(us))' ... got 'av'`）。
fn parse_filters(text: &str) -> Vec<(String, Vec<(u32, String)>)> {
    text.split('|')
        .filter(|item| !item.is_empty())
        .filter_map(|item| {
            let (name, patterns) = item.split_once(':')?;
            let patterns: Vec<(u32, String)> = patterns
                .split(';')
                .filter(|pattern| !pattern.is_empty())
                .map(|pattern| {
                    if let Some(mime) = pattern.strip_prefix("m:") {
                        (1, mime.to_string())
                    } else if let Some(glob) = pattern.strip_prefix("g:") {
                        (0, glob.to_string())
                    } else {
                        (0, pattern.to_string())
                    }
                })
                .collect();
            (!patterns.is_empty()).then(|| (name.to_string(), patterns))
        })
        .collect()
}

/// 一个过滤器：`(s a(us))`，类型 0 = glob、1 = MIME。
fn filter_value(name: &str, patterns: &[(u32, String)]) -> Value<'static> {
    let mut list = Array::new(&Signature::from_bytes(b"(us)").expect("签名是常量"));
    for (kind, pattern) in patterns {
        list.append(Value::Structure(Structure::from((
            *kind,
            pattern.clone(),
        ))))
        .expect("追加过滤器模式");
    }
    Value::Structure(Structure::from((name.to_string(), list)))
}

/// 整个 `filters` 选项：`a(sa(us))`。
fn filters_value(filters: &[(String, Vec<(u32, String)>)]) -> Value<'static> {
    let mut list = Array::new(&Signature::from_bytes(b"(sa(us))").expect("签名是常量"));
    for (name, patterns) in filters {
        list.append(filter_value(name, patterns)).expect("追加过滤器");
    }
    Value::Array(list)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let mode = arg(&args, 1, "open");
    let dir = arg(&args, 2, "/usr/share/applications");
    let timeout: u64 = arg(&args, 3, "120").parse().unwrap_or(120);
    let exit_after: u64 = arg(&args, 4, "0").parse().unwrap_or(0);
    let multiple = args.get(5).map(|value| value == "multiple").unwrap_or(false);
    let filters = args.get(6).map(|value| parse_filters(value)).unwrap_or_default();

    let conn = zbus::Connection::session().await?;

    // `choices` 版本。真实应用（浏览器选共享内容）会传
    // `a(ssa(ss)s)`，这里按同一签名造两组单选，验证外壳把选中项回传。
    if mode == "access-choices" {
        let title = arg(&args, 2, "共享屏幕内容？");
        let body = arg(&args, 3, "请选择要共享的内容。");
        let handle = OwnedObjectPath::try_from(
            "/org/freedesktop/portal/desktop/request/aqua_probe/access_choices".to_string(),
        )?;
        let choice = Structure::from((
            "share".to_string(),
            "共享内容".to_string(),
            vec![
                ("screen".to_string(), "整个屏幕".to_string()),
                ("window".to_string(), "窗口".to_string()),
            ],
            "screen".to_string(),
        ));
        let choices: Array<'_> = vec![Value::Structure(choice)].into();
        let mut options: HashMap<&str, Value<'_>> = HashMap::new();
        options.insert("choices", Value::Array(choices));
        options.insert("grant_label", Value::from("开始共享"));
        options.insert("deny_label", Value::from("取消"));
        println!("access-choices title={title:?} body={body:?} handle={handle}");
        let reply = conn
            .call_method(
                Some("org.freedesktop.impl.portal.desktop.aqua"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.impl.portal.Access"),
                "AccessDialog",
                &(
                    handle,
                    "org.aqua.Probe",
                    "",
                    title,
                    "org.aqua.Probe 想使用系统能力",
                    body,
                    options,
                ),
            )
            .await?;
        let (code, results): (u32, HashMap<String, OwnedValue>) = reply.body().deserialize()?;
        println!("response={code} results={results:?}");
        println!(
            "{}",
            match code {
                0 => "ALLOWED",
                1 => "DENIED",
                _ => "FAILED",
            }
        );
        return Ok(());
    }

    // 直接打后端 `Access`。`xdg-desktop-portal` 前端会按
    // `niri-portals.conf` 里 `...Access=aqua` 把同样的参数转过来，
    // 所以这条链验完，剩下的只差前端路由（配置文件里已声明）。
    if mode == "access-impl" {
        let title = arg(&args, 2, "允许访问摄像头？");
        let body = arg(&args, 3, "该应用想在你使用时使用摄像头。");
        let handle = OwnedObjectPath::try_from(
            "/org/freedesktop/portal/desktop/request/aqua_probe/access".to_string(),
        )?;
        let options: HashMap<&str, Value<'_>> = HashMap::new();
        println!("access-impl title={title:?} body={body:?} handle={handle}");
        let reply = conn
            .call_method(
                Some("org.freedesktop.impl.portal.desktop.aqua"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.impl.portal.Access"),
                "AccessDialog",
                &(
                    handle,
                    "org.aqua.Probe",
                    "",
                    title,
                    "org.aqua.Probe 想使用系统能力",
                    body,
                    options,
                ),
            )
            .await?;
        let (code, results): (u32, HashMap<String, OwnedValue>) = reply.body().deserialize()?;
        println!("response={code} results={results:?}");
        println!(
            "{}",
            match code {
                0 => "ALLOWED",
                1 => "DENIED",
                _ => "FAILED",
            }
        );
        return Ok(());
    }

    // ScreenCast 前端级链路。只证明「能拿到 PipeWire stream 描述」，
    // 不消费流（消费要另接 PipeWire，探针不背这个锅）。
    if mode == "screencast" {
        println!("probe-rev=306 cursor_mode=1 capture=1 fd=1");
        let timeout: u64 = arg(&args, 2, "120").parse().unwrap_or(120);
        let timeout = Duration::from_secs(timeout);
        let rule = MatchRule::builder()
            .msg_type(MsgType::Signal)
            .interface("org.freedesktop.portal.Request")?
            .member("Response")?
            .build();
        let mut stream = zbus::MessageStream::for_match_rule(rule, &conn, Some(8)).await?;

        let mut options: HashMap<&str, Value<'_>> = HashMap::new();
        options.insert("handle_token", Value::from("aquaprobe_cs"));
        options.insert("session_handle_token", Value::from("aquaprobe"));
        let reply = conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.ScreenCast"),
                "CreateSession",
                &(options,),
            )
            .await?;
        let handle: OwnedObjectPath = reply.body().deserialize()?;
        println!("CreateSession handle={handle}");
        let (code, results) = wait_response(&mut stream, &handle, timeout).await?;
        if code != 0 {
            println!("CreateSession response={code} results={results:?}");
            std::process::exit(3);
        }
        let session = results
            .get("session_handle")
            .and_then(|value| String::try_from(value.clone()).ok())
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "CreateSession 没有 session_handle",
                )
            })?;
        println!("session_handle={session}");

        let session_path = OwnedObjectPath::try_from(session.clone())?;
        let mut options: HashMap<&str, Value<'_>> = HashMap::new();
        options.insert("handle_token", Value::from("aquaprobe_ss"));
        options.insert("types", Value::from(1u32)); // 1 = monitor，2 = window
        options.insert("multiple", Value::from(false));
        options.insert("cursor_mode", Value::from(1u32)); // 1 = embedded；niri 不支持 2
        let reply = conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.ScreenCast"),
                "SelectSources",
                &(&session_path, options),
            )
            .await?;
        let handle: OwnedObjectPath = reply.body().deserialize()?;
        println!("SelectSources handle={handle}");
        let (code, results) = wait_response(&mut stream, &handle, timeout).await?;
        if code != 0 {
            println!("SelectSources response={code} results={results:?}");
            std::process::exit(3);
        }
        println!("SelectSources response=0");

        let mut options: HashMap<&str, Value<'_>> = HashMap::new();
        options.insert("handle_token", Value::from("aquaprobe_st"));
        let reply = conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.ScreenCast"),
                "Start",
                &(&session_path, "", options),
            )
            .await?;
        let handle: OwnedObjectPath = reply.body().deserialize()?;
        println!("Start handle={handle}");
        let (code, results) = wait_response(&mut stream, &handle, timeout).await?;
        println!("Start response={code}");
        let mut first_node = None;
        for (key, value) in &results {
            match Vec::<(u32, HashMap<String, OwnedValue>)>::try_from(value.clone()) {
                Ok(streams) => {
                    println!("{key}: {} stream(s)", streams.len());
                    for (node, properties) in streams {
                        if first_node.is_none() {
                            first_node = Some(node);
                        }
                        println!("  node={node} properties={properties:?}");
                    }
                }
                Err(_) => println!("{key}={value:?}"),
            }
        }

        let reply = conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.ScreenCast"),
                "OpenPipeWireRemote",
                &(&session_path, HashMap::<&str, Value<'_>>::new()),
            )
            .await?;
        let fd: zbus::zvariant::OwnedFd = reply.body().deserialize()?;
        println!("OpenPipeWireRemote fd={} OK", fd.as_raw_fd());

        // 可选的真正消费验证：会话还活着时，让 C 探针连到 niri 导出的 node，
        // 协商视频格式并收帧。只拿 fd 不算消费，这里才证明 PipeWire 流可用。
        if args.get(3).map(|value| value == "capture").unwrap_or(false) {
            let node = first_node.ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "Start 没有返回可消费的 PipeWire node",
                )
            })?;
            println!("capture node={node}");
            // OpenPipeWireRemote 返回的 fd 默认带 CLOEXEC；要让子进程继承，
            // 必须先清掉，再把 fd 号传过去。消费端用 pw_context_connect_fd
            // 连的就是 portal 交出来的这条 PipeWire 连接，而不是默认 socket。
            let fd_num = fd.as_raw_fd();
            let flags = unsafe { libc::fcntl(fd_num, libc::F_GETFD) };
            if flags >= 0 {
                unsafe { libc::fcntl(fd_num, libc::F_SETFD, flags & !libc::FD_CLOEXEC) };
            }
            let status = std::process::Command::new("/usr/local/bin/aqua-cast-probe")
                .arg(node.to_string())
                .arg("5")
                .arg(fd_num.to_string())
                .status()?;
            println!("capture exit={status}");
        }
        return Ok(());
    }

    // 先订 Response 再发请求，避免后端秒回时漏掉。只按接口 / 成员过滤，路径在拿到
    // handle 之后再比——前端分配的 handle 里带我们的唯一名，事先猜不到。
    let rule = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .interface("org.freedesktop.portal.Request")?
        .member("Response")?
        .build();
    let mut stream = zbus::MessageStream::for_match_rule(rule, &conn, Some(8)).await?;

    let folder_bytes = {
        let mut bytes = dir.clone().into_bytes();
        bytes.push(0);
        bytes
    };
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from("aquaprobe"));
    options.insert("current_folder", Value::from(folder_bytes.as_slice()));
    options.insert("multiple", Value::from(multiple));
    options.insert("modal", Value::from(true));
    if !filters.is_empty() {
        options.insert("filters", filters_value(&filters));
    }
    println!(
        "current_folder signature={} len={} multiple={multiple} filters={}",
        options
            .get("current_folder")
            .map(|value| value.value_signature().to_string())
            .unwrap_or_default(),
        folder_bytes.len(),
        options
            .get("filters")
            .map(|value| value.value_signature().to_string())
            .unwrap_or_else(|| "-".to_string())
    );

    let method = if mode == "save" { "SaveFile" } else { "OpenFile" };
    let reply = conn
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.FileChooser"),
            method,
            &("", "Aqua 探针", options),
        )
        .await?;
    let handle: OwnedObjectPath = reply.body().deserialize()?;
    println!("handle={handle}");
    println!("mode={mode} dir={dir}");

    if exit_after > 0 {
        // 连接一断，前端应当给后端发 Request.Close（面板该自己关掉）。
        tokio::time::sleep(Duration::from_secs(exit_after)).await;
        println!("exit-by-app after {exit_after}s");
        return Ok(());
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout);
    loop {
        let next = tokio::time::timeout_at(deadline, stream.try_next()).await;
        let msg = match next {
            Err(_) => {
                println!("timeout after {timeout}s");
                std::process::exit(2);
            }
            Ok(Ok(Some(msg))) => msg,
            Ok(Ok(None)) => break,
            Ok(Err(err)) => return Err(err.into()),
        };
        if msg.message_type() != MsgType::Signal {
            continue;
        }
        if msg.header().path().map(|path| path.as_str()) != Some(handle.as_str()) {
            continue;
        }
        let body = msg.body();
        let (code, results): (u32, HashMap<String, Value<'_>>) = body.deserialize()?;
        println!("response={code}");
        for (key, value) in results {
            match Vec::<String>::try_from(value.clone()) {
                Ok(items) => println!("{key}=[{}]", items.join(", ")),
                Err(_) => println!("{key}={value:?}"),
            }
        }
        return Ok(());
    }
    println!("stream-ended");
    Ok(())
}
