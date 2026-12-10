//! 运行中外壳的控制通道：`aqua-shell --cmd <命令>`。
//!
//! 以前只有「外壳自己吃到键盘」时才可能触发这些动作，真实窗口聚焦之后
//! （终端、浏览器）⌘Space / ⌃⌘Q 全部归 niri 和客户端，外壳收不到。这里补一条
//! **进程外**的入口，niri 的 `binds` 可以 `spawn "aqua-shell" "--cmd" "…"`。
//!
//! 协议是「一行命令 + 一行回执」：客户端写完命令后等外壳回 `ok …` 或
//! `err …`。外壳每个 16ms 片排空一次；执行结果由 `App::handle_ipc` 返回。
//! socket 放在 `$XDG_RUNTIME_DIR`（0700）下，退回 `/tmp/aqua-shell-<user>.sock`，
//! 文件权限 0600；命令只会被同一用户读写。
//!
//! 真正的命令解析在 `app.rs::handle_ipc`（跨平台、可单测），这里只负责收发。

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

/// 控制 socket 的路径。`AQUA_SOCKET_PATH` 可覆盖（测试/多会话时用）。
pub fn socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("AQUA_SOCKET_PATH") {
        return PathBuf::from(path);
    }
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let dir = PathBuf::from(dir);
        if dir.is_dir() {
            return dir.join("aqua-shell.sock");
        }
    }
    let user = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
    PathBuf::from(format!("/tmp/aqua-shell-{user}.sock"))
}

/// 一条待执行的命令 + 回执通道。
pub type Request = (String, Sender<String>);

/// 在外壳主进程里起监听线程。返回的通道每个 16ms 片被主循环排空。
pub fn serve() -> Option<Receiver<Request>> {
    let path = socket_path();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = fs::create_dir_all(parent);
    }
    // 上一次进程可能是被 kill 的，socket 文件会留在原地；先清掉再 bind。
    // 这是固定路径的专属文件，删掉不会碰用户别的东西。删不掉要出声：
    // 否则后面 bind 失败只会报一个更含糊的「地址已占用」。
    if let Err(err) = fs::remove_file(&path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("[ipc] 清不掉旧 socket {}：{err}", path.display());
    }

    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("[ipc] 无法绑定 {}：{err}", path.display());
            return None;
        }
    };
    // 权限设置失败不能静默：socket 目录是 0700 时还兜得住，目录被别人
    // 放宽时就是同机其他用户可写控制通道，必须让用户看见。
    if let Err(err) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
        eprintln!("[ipc] 设不了 {} 的 0600 权限：{err}", path.display());
    }

    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(stream) => stream,
                Err(err) => {
                    eprintln!("[ipc] accept 失败：{err}");
                    continue;
                }
            };
            let tx = tx.clone();
            // 一条连接会等回执；不能堵住 accept，所以每条连接一个短线程。
            thread::spawn(move || handle_connection(stream, tx));
        }
    });

    eprintln!("[ok] 控制通道：{}", path.display());
    Some(rx)
}

/// 一条命令最多等多久回执。
///
/// 默认 3 秒——控制命令都是同步回执，超过就是外壳卡了。两处例外都是
/// 「等用户点完才回话」的模态：文件选择面板（`file-chooser`）和
/// portal `Access` 权限框（`access-dialog`），可能是几分钟，给半小时。
/// 对应的 `*-cancel` 不用等，走默认值。
fn wait_for(command: &str) -> Duration {
    let chooser_wait = crate::chooser::is_command(command) && !crate::chooser::is_cancel(command);
    let access_wait = crate::access::is_command(command) && !crate::access::is_cancel(command);
    if chooser_wait || access_wait {
        Duration::from_secs(1800)
    } else {
        Duration::from_secs(3)
    }
}

fn handle_connection(stream: UnixStream, tx: Sender<Request>) {
    let Ok(mut reader) = stream.try_clone().map(BufReader::new) else {
        return;
    };
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let line = line.trim();
    if line.is_empty() {
        return;
    }

    let (reply_tx, reply_rx) = mpsc::channel();
    if tx.send((line.to_string(), reply_tx)).is_err() {
        return;
    }
    let answer = reply_rx.recv_timeout(wait_for(line)).unwrap_or_else(|_| {
        format!(
            "err timeout（外壳 {} 秒内没有处理这条命令）",
            wait_for(line).as_secs()
        )
    });

    let mut writer = stream;
    if let Err(err) = writer
        .write_all(answer.as_bytes())
        .and_then(|()| writer.write_all(b"\n"))
        .and_then(|()| writer.flush())
    {
        eprintln!("[ipc] 回执写不回去：{err}");
    }
}

/// 客户端：把一条命令发给正在跑的外壳，并等它的回执。
///
/// `Ok` 是外壳的 `ok …` 行；`Err` 包括连不上、超时和外壳明确回的 `err …`。
pub fn send(command: &str) -> Result<String, String> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path)
        .map_err(|err| format!("连不上 {}：{err}（外壳没在跑？）", path.display()))?;
    let _ = stream.set_read_timeout(Some(if wait_for(command) > Duration::from_secs(10) {
        // 等用户挑文件：读超时得比服务端的等待更宽，否则先自己断开。
        Duration::from_secs(1830)
    } else {
        Duration::from_secs(4)
    }));
    stream
        .write_all(command.trim().as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .and_then(|()| stream.flush())
        .map_err(|err| format!("写入失败：{err}"))?;

    let mut reply = String::new();
    stream
        .read_to_string(&mut reply)
        .map_err(|err| format!("读回执失败：{err}"))?;
    let reply = reply.trim();
    if reply.is_empty() {
        return Err("外壳没有回执（命令可能没被处理）".to_string());
    }
    if reply.starts_with("err") {
        Err(reply.to_string())
    } else {
        Ok(reply.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::wait_for;
    use std::time::Duration;

    /// 等用户点按钮的两条命令必须等半小时；它们对应的取消命令仍走 3 秒。
    /// 实测：`access-dialog` 没加进来，3 秒后客户端报 timeout，
    /// portal 把「对话框还开着」当成失败回了 response=2。
    #[test]
    fn modal_commands_wait_for_the_user() {
        assert_eq!(
            wait_for("access-dialog a b c d e f"),
            Duration::from_secs(1800)
        );
        assert_eq!(
            wait_for("file-chooser open /tmp"),
            Duration::from_secs(1800)
        );
        assert_eq!(wait_for("access-cancel"), Duration::from_secs(3));
        assert_eq!(wait_for("file-chooser-cancel"), Duration::from_secs(3));
        assert_eq!(wait_for("volume up"), Duration::from_secs(3));
    }
}
