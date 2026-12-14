//! 可移动介质自动挂载守护进程。
//!
//! 由 `/init` 以 root 身份拉起，轮询 `lsblk`。rootfs 里没有 udisks2，
//! 所以这里直接用 util-linux 的 `lsblk` / `mount` / `umount`，行为对齐
//! udisks2 的最小集：插盘自动挂到 `/run/media/aqua/<卷标>`，拔盘自动卸，
//! 用户主动卸掉后不重挂。
//!
//! 用法：
//!   aqua-mountd [--once] [--interval 2] [--base /run/media/aqua] [--uid 1000] [--gid 1000]

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn main() {
    eprintln!("aqua-mountd 是 Linux/FreeBSD 守护进程；这个构建只用于让 workspace 在 Windows 上能编译。");
}

#[cfg(target_os = "linux")]
fn main() {
    linux::run();
}

#[cfg(target_os = "freebsd")]
fn main() {
    freebsd::run();
}

/// FreeBSD：没有 udisks2 / lsblk，按「设备节点 + getmntinfo + mount(8)」做最小集。
///
/// 只看可移动介质会出现的设备名（`cd*`、`md*`、`da*s*` 切片），绝不碰 `ada*`/`nvd*`
/// 这类系统盘；挂载根是 `/var/run/media/<用户>`，卸载走 `umount(8)`。
#[cfg(target_os = "freebsd")]
mod freebsd {
    use aqua_platform::sysinfo;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct Args {
        once: bool,
        interval: u64,
        base: PathBuf,
    }

    fn desktop_user() -> String {
        if let Ok(text) = std::fs::read_to_string("/etc/passwd") {
            for line in text.lines() {
                let mut fields = line.split(':');
                let name = fields.next().unwrap_or("");
                let _password = fields.next();
                if fields.next().and_then(|v| v.parse::<u32>().ok()) == Some(1000) && !name.is_empty()
                {
                    return name.to_string();
                }
            }
        }
        "aqua".to_string()
    }

    impl Default for Args {
        fn default() -> Self {
            Self {
                once: false,
                interval: 2,
                base: PathBuf::from("/var/run/media").join(desktop_user()),
            }
        }
    }

    pub fn run() {
        let args = parse_args();
        log(&format!(
            "start pid={} base={} interval={}s",
            std::process::id(),
            args.base.display(),
            args.interval
        ));
        if let Err(err) = std::fs::create_dir_all(&args.base) {
            log(&format!("创建挂载根失败：{err}"));
            return;
        }
        loop {
            tick(&args);
            if args.once {
                break;
            }
            std::thread::sleep(Duration::from_secs(args.interval));
        }
    }

    fn tick(args: &Args) {
        let mounts = sysinfo::mounts();
        // 1) 设备没了 / 被外面卸了：把 base 下对应的空目录收掉。
        for mount in &mounts {
            if !mount.target.starts_with(&args.base) {
                continue;
            }
            if !Path::new(&mount.source).exists() {
                unmount(&mount.target);
            }
        }
        // 2) 新出现的块设备：能识别出文件系统才挂，识别不了就跳过（不猜）。
        for device in candidates() {
            let target = args.base.join(label(&device));
            if mounts.iter().any(|mount| mount.target == target) {
                continue;
            }
            let Ok(fstype) = fstyp(&device) else {
                continue;
            };
            if fstype.is_empty() || fstype == "cd9660" && device_is_audio(&device) {
                continue;
            }
            if let Err(err) = std::fs::create_dir_all(&target) {
                log(&format!("建挂载点 {} 失败：{err}", target.display()));
                continue;
            }
            match run_mount(&device, &fstype, &target) {
                Ok(()) => log(&format!(
                    "mounted {device} ({fstype}) -> {}",
                    target.display()
                )),
                Err(err) => {
                    log(&format!("挂载 {device} 失败：{err}"));
                    let _ = std::fs::remove_dir(&target);
                }
            }
        }
    }

    /// 可移动介质候选：`/dev/md*`（内存盘/ISO）、`/dev/cd*`（光驱）、`/dev/da*s*`（U 盘切片）。
    /// 整盘 `da0`、系统盘 `ada*`/`nvd*` 一律不碰。
    fn candidates() -> Vec<String> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir("/dev") else {
            return out;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let keep = name.starts_with("md")
                || name.starts_with("cd")
                || (name.starts_with("da") && name.contains('s'));
            if keep {
                out.push(format!("/dev/{name}"));
            }
        }
        out.sort();
        out
    }

    fn label(device: &str) -> String {
        device
            .rsplit('/')
            .next()
            .unwrap_or("volume")
            .chars()
            .map(|c| if c == '/' { '_' } else { c })
            .collect()
    }

    fn fstyp(device: &str) -> Result<String, String> {
        let out = Command::new("fstyp")
            .arg(device)
            .output()
            .map_err(|err| format!("跑 fstyp 失败：{err}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    fn device_is_audio(_device: &str) -> bool {
        false
    }

    /// FreeBSD 的 mount(8) 不认 Linux 的 `-o uid=…,gid=…`：用 `-o noatime` 之类的通用项。
    fn run_mount(device: &str, fstype: &str, dir: &Path) -> Result<(), String> {
        let out = Command::new("mount")
            .arg("-t")
            .arg(fstype)
            .arg("-o")
            .arg("noatime")
            .arg(device)
            .arg(dir)
            .output()
            .map_err(|err| format!("跑 mount 失败：{err}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    fn unmount(dir: &Path) {
        let out = Command::new("umount").arg(dir).output();
        let ok = out.as_ref().map(|o| o.status.success()).unwrap_or(false);
        if !ok {
            // 设备拔掉后普通 umount 可能卡在失效句柄上，force 兜底。
            let _ = Command::new("umount").arg("-f").arg(dir).status();
        }
        match std::fs::remove_dir(dir) {
            Ok(()) => log(&format!("unmounted {}", dir.display())),
            Err(err) => log(&format!("unmounted {}（目录未删：{err}）", dir.display())),
        }
    }

    fn log(message: &str) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        println!("[mountd {secs}] {message}");
    }

    fn parse_args() -> Args {
        let mut args = Args::default();
        let argv: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0;
        while i < argv.len() {
            match argv[i].as_str() {
                "--once" => args.once = true,
                "--interval" => {
                    i += 1;
                    if let Some(value) = argv.get(i).and_then(|v| v.parse::<u64>().ok()) {
                        args.interval = value.max(1);
                    }
                }
                "--base" => {
                    i += 1;
                    if let Some(value) = argv.get(i) {
                        args.base = PathBuf::from(value);
                    }
                }
                "-h" | "--help" => {
                    println!("aqua-mountd [--once] [--interval 秒] [--base 目录]");
                    std::process::exit(0);
                }
                other => eprintln!("aqua-mountd: 忽略未知参数 {other}"),
            }
            i += 1;
        }
        args
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use aqua_mountd::{Device, Mounter};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct Args {
        once: bool,
        interval: u64,
        base: PathBuf,
        uid: u32,
        gid: u32,
    }

    /// 装进发行版时没有 `/init` 传 `--base/--uid/--gid`：取 1000 号账户，
    /// 挂到 udisks 与 Finder 都认的 `/run/media/<用户名>`。
    fn first_desktop_user() -> (String, u32, u32) {
        if let Ok(text) = std::fs::read_to_string("/etc/passwd") {
            for line in text.lines() {
                let mut fields = line.split(':');
                let name = fields.next().unwrap_or("");
                let _password = fields.next();
                let uid = fields.next().and_then(|value| value.parse::<u32>().ok());
                let gid = fields.next().and_then(|value| value.parse::<u32>().ok());
                if let (Some(uid), Some(gid)) = (uid, gid) {
                    if uid == 1000 && !name.is_empty() {
                        return (name.to_string(), uid, gid);
                    }
                }
            }
        }
        ("aqua".to_string(), 1000, 1000)
    }

    impl Default for Args {
        fn default() -> Self {
            let (user, uid, gid) = first_desktop_user();
            Self {
                once: false,
                interval: 2,
                base: PathBuf::from("/run/media").join(user),
                uid,
                gid,
            }
        }
    }

    pub fn run() {
        let args = parse_args();
        log(&format!(
            "start pid={} base={} interval={}s",
            std::process::id(),
            args.base.display(),
            args.interval
        ));
        if let Err(err) = std::fs::create_dir_all(&args.base) {
            log(&format!("创建挂载根失败：{err}"));
            return;
        }
        // 挂载根必须让桌面用户能进；里面的挂载点由 mount(8) 按文件系统权限呈现。
        let _ = Command::new("chown")
            .arg(format!("{}:{}", args.uid, args.gid))
            .arg(&args.base)
            .status();

        let mut mounter = Mounter::default();
        let base = args.base.clone();
        let gid = args.gid;
        std::thread::spawn(move || serve_eject(base, gid));
        let mut last_error: Option<String> = None;
        loop {
            match tick(&mut mounter, &args) {
                Ok(actions) => {
                    if actions > 0 {
                        last_error = None;
                    }
                }
                Err(err) => {
                    // 轮询失败每 2 秒一次，不能刷屏；同样的错误只报一次。
                    if last_error.as_deref() != Some(err.as_str()) {
                        log(&format!("{err}"));
                        last_error = Some(err);
                    }
                }
            }
            if args.once {
                break;
            }
            std::thread::sleep(Duration::from_secs(args.interval));
        }
    }

    fn tick(mounter: &mut Mounter, args: &Args) -> Result<usize, String> {
        let devices = read_devices()?;
        // 加密卷先解锁再挂：解锁成功后下一轮 lsblk 会多出一个 /dev/mapper 子设备，
        // 那时它就是一个普通的 ext4 卷，走原来的挂载路径。
        unlock_locked_volumes(&devices);
        let mounted = read_mounts();
        let plan = mounter.observe(&devices, &mounted, &args.base);
        let mut actions = 0;

        for dir in &plan.unmounts {
            unmount(dir);
            actions += 1;
        }
        // 用户主动卸掉留下的空挂载点：收掉，侧栏才不会继续列一个假卷。
        for dir in &plan.cleanup {
            let _ = std::fs::remove_dir(dir);
        }
        for request in &plan.mounts {
            match mount_one(&request.device, &request.dir, args.uid, args.gid) {
                Ok(()) => {
                    log(&format!(
                        "mounted /dev/{} ({}, {}) -> {}",
                        request.device.name,
                        request.device.fstype,
                        if request.device.label.is_empty() {
                            "-"
                        } else {
                            request.device.label.as_str()
                        },
                        request.dir.display()
                    ));
                    actions += 1;
                }
                Err(err) => {
                    log(&format!("{err}"));
                    // 挂失败就别占着目录，下一轮还会再试。
                    mounter.forget(&request.device.key());
                    let _ = std::fs::remove_dir(&request.dir);
                }
            }
        }
        Ok(actions)
    }

    /// `crypto_LUKS` 卷：写一个请求文件给外壳弹密码框，等外壳把密码写回来。
    ///
    /// 协议（`/run/aqua/luks/`，0700 root）：
    /// - mountd 写 `<key>.request`（一行卷标 + 一行设备路径），下一轮还会重写；
    /// - 外壳写 `<key>.pass`（密码，0600），mountd 读到就 `cryptsetup open`
    ///   并删掉两个文件。密码不落盘、不进日志、不留在命令行（走 stdin）。
    ///
    /// 没有 cryptsetup 的镜像上这一步只会写请求文件，不会假装修好了。
    fn unlock_locked_volumes(devices: &[Device]) {
        const DIR: &str = "/run/aqua/luks";
        let _ = std::fs::create_dir_all(DIR);
        let _ = std::fs::set_permissions(DIR, std::os::unix::fs::PermissionsExt::from_mode(0o700));
        for device in devices {
            if device.fstype != "crypto_LUKS" {
                continue;
            }
            let key = luks_key(&device.key());
            let mapper = format!("/dev/mapper/{key}");
            if Path::new(&mapper).exists() {
                continue;
            }
            let request = format!("{DIR}/{key}.request");
            let _ = std::fs::write(
                &request,
                format!(
                    "{}\n/dev/{}\n",
                    if device.label.is_empty() {
                        &device.name
                    } else {
                        &device.label
                    },
                    device.name
                ),
            );
            let pass = format!("{DIR}/{key}.pass");
            let Ok(secret) = std::fs::read_to_string(&pass) else {
                continue;
            };
            let secret = secret.trim_end_matches(['\r', '\n']);
            if secret.is_empty() {
                continue;
            }
            match open_luks(&device.name, &key, secret) {
                Ok(()) => log(&format!("unlocked /dev/{} -> {mapper}", device.name)),
                Err(err) => log(&format!("unlock /dev/{} 失败：{err}", device.name)),
            }
            // 不管成功失败都删密码：错了让用户重新输，不留在磁盘上反复试。
            let _ = std::fs::remove_file(&pass);
            let _ = std::fs::remove_file(&request);
        }
    }

    /// 映射名只留字母数字和下划线：卷标/UUID 里可能有 `-` `.`，device-mapper 不认。
    fn luks_key(raw: &str) -> String {
        let cleaned: String = raw
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        format!("aqua_{cleaned}")
    }

    /// `cryptsetup open --type luks2 --key-file -`，密码从 stdin 进。
    fn open_luks(device: &str, key: &str, secret: &str) -> Result<(), String> {
        use std::io::Write;
        use std::process::Stdio;
        let mut child = Command::new("cryptsetup")
            .args(["open", "--type", "luks2", "--key-file", "-"])
            .arg(format!("/dev/{device}"))
            .arg(key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("找不到 cryptsetup：{err}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            // cryptsetup 读一行就够；换行丢了反而会等 EOF。
            let _ = stdin.write_all(secret.as_bytes());
            let _ = stdin.write_all(b"\n");
        }
        let output = child
            .wait_with_output()
            .map_err(|err| format!("cryptsetup 没跑完：{err}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
        }
    }

    fn read_devices() -> Result<Vec<Device>, String> {
        let out = Command::new("lsblk")
            .args([
                "-P",
                "-n",
                "-b",
                "-o",
                "NAME,TYPE,FSTYPE,LABEL,UUID,RM,MOUNTPOINT,SIZE",
            ])
            .output()
            .map_err(|err| format!("跑 lsblk 失败：{err}"))?;
        if !out.status.success() {
            return Err(format!(
                "lsblk 退出码 {}：{}",
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(aqua_mountd::parse_lsblk(&String::from_utf8_lossy(&out.stdout)))
    }

    fn read_mounts() -> Vec<String> {
        // 挂载点枚举按平台走：Linux 是 `/proc/mounts`，FreeBSD 是 `getmntinfo(3)`，
        // 两者都由 aqua-platform 收口，这里只取 target。
        let mut out = BTreeSet::new();
        for mount in aqua_platform::sysinfo::mounts() {
            let path = mount.target.to_string_lossy().into_owned();
            out.insert(unescape_mount(&path));
        }
        out.into_iter().collect()
    }

    /// `/proc/mounts` 用八进制转义空格 / 制表符 / 反斜杠。
    fn unescape_mount(field: &str) -> String {
        let bytes = field.as_bytes();
        let mut out = String::with_capacity(field.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 3 < bytes.len() {
                let oct = std::str::from_utf8(&bytes[i + 1..i + 4]).unwrap_or("");
                if let Ok(value) = u8::from_str_radix(oct, 8) {
                    out.push(value as char);
                    i += 4;
                    continue;
                }
            }
            let ch = field[i..].chars().next().unwrap_or('?');
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    fn mount_one(device: &Device, dir: &Path, uid: u32, gid: u32) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|err| format!("建挂载点 {} 失败：{err}", dir.display()))?;
        let source = format!("/dev/{}", device.name);
        let opts = device.mount_options(uid, gid);
        let first_err = match run_mount(&source, &device.fstype, &opts, dir) {
            Ok(()) => return Ok(()),
            Err(err) => err,
        };
        // 读写挂不上（脏 ext4 / 只读介质）时退回只读，至少让用户能取文件。
        match run_mount(&source, &device.fstype, "ro,nosuid,nodev", dir) {
            Ok(()) => {
                log(&format!(
                    "/dev/{} 读写挂载失败，已按只读挂上（{}）",
                    device.name, first_err
                ));
                Ok(())
            }
            Err(second) => Err(format!(
                "挂载 /dev/{} 到 {} 失败：{}；只读重试也失败：{}",
                device.name,
                dir.display(),
                first_err,
                second
            )),
        }
    }

    fn run_mount(source: &str, fstype: &str, opts: &str, dir: &Path) -> Result<(), String> {
        let out = Command::new("mount")
            .arg("-t")
            .arg(fstype)
            .arg("-o")
            .arg(opts)
            .arg(source)
            .arg(dir)
            .output()
            .map_err(|err| format!("跑 mount 失败：{err}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    fn unmount(dir: &Path) {
        let out = Command::new("umount").arg(dir).output();
        let ok = out.as_ref().map(|o| o.status.success()).unwrap_or(false);
        if !ok {
            // 设备已经拔掉时普通 umount 可能卡在失效句柄上，lazy 兜底。
            let _ = Command::new("umount").arg("-l").arg(dir).status();
        }
        match std::fs::remove_dir(dir) {
            Ok(()) => log(&format!("unmounted {}", dir.display())),
            Err(err) => log(&format!("unmounted {}（目录未删：{err}）", dir.display())),
        }
    }

    fn log(message: &str) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        println!("[mountd {secs}] {message}");
    }

    /// 监听 `/run/aqua-mountd.sock`，替桌面用户执行 `umount`。
    ///
    /// 协议一行：`eject <挂载点>`，回 `ok` 或 `err <原因>`。只接受 base 下的路径，
    /// 防止一条消息把 `/` 或 `/home` 卸了。
    fn serve_eject(base: PathBuf, gid: u32) {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;

        let socket = PathBuf::from("/run/aqua-mountd.sock");
        let _ = std::fs::remove_file(&socket);
        // base 是 aqua 可写的目录，里面可能存在用户建的符号链接；先取真实路径，
        // 后面每次推出都把目标 canonicalize 一遍，防止 `x -> /home` 把别的挂载卸了。
        let base = std::fs::canonicalize(&base).unwrap_or(base);
        let listener = match UnixListener::bind(&socket) {
            Ok(listener) => listener,
            Err(err) => {
                log(&format!("无法监听 {}：{err}", socket.display()));
                return;
            }
        };
        let _ = std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o660));
        // 组用桌面用户的 GID：已安装系统可能把 aqua 组改名，
        // 继续 chown root:aqua 会让普通用户连不上这个 socket。
        let _ = Command::new("chown")
            .arg(format!("root:{gid}"))
            .arg(&socket)
            .status();
        log(&format!("listening {}", socket.display()));

        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                continue;
            };
            let base = base.clone();
            std::thread::spawn(move || {
                let mut writer = match stream.try_clone() {
                    Ok(writer) => writer,
                    Err(_) => return,
                };
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    return;
                }
                let Some(dir) = line.trim().strip_prefix("eject ") else {
                    let _ = writeln!(writer, "err unknown-command");
                    return;
                };
                let dir = PathBuf::from(dir.trim());
                let inside = dir.starts_with(&base)
                    && !dir
                        .components()
                        .any(|part| part == std::path::Component::ParentDir);
                if !inside {
                    let _ = writeln!(writer, "err outside-base");
                    return;
                }
                // 只允许真实的目录，且 canonicalize 之后仍在 base 下。
                let Ok(meta) = std::fs::symlink_metadata(&dir) else {
                    let _ = writeln!(writer, "err no-such-mount");
                    return;
                };
                if meta.file_type().is_symlink() {
                    let _ = writeln!(writer, "err symlink");
                    return;
                }
                let Ok(real) = std::fs::canonicalize(&dir) else {
                    let _ = writeln!(writer, "err no-such-mount");
                    return;
                };
                if !real.starts_with(&base) {
                    let _ = writeln!(writer, "err outside-base");
                    return;
                }
                let out = Command::new("umount").arg(&real).output();
                match out {
                    Ok(out) if out.status.success() => {
                        let _ = std::fs::remove_dir(&dir);
                        log(&format!("ejected {}", dir.display()));
                        let _ = writeln!(writer, "ok");
                    }
                    Ok(out) => {
                        let reason = String::from_utf8_lossy(&out.stderr)
                            .trim()
                            .replace('\n', " ");
                        log(&format!("推出 {} 失败：{reason}", dir.display()));
                        let _ = writeln!(writer, "err {reason}");
                    }
                    Err(err) => {
                        let _ = writeln!(writer, "err {err}");
                    }
                }
            });
        }
    }

    fn parse_args() -> Args {
        let mut args = Args::default();
        let argv: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0;
        while i < argv.len() {
            match argv[i].as_str() {
                "--once" => args.once = true,
                "--interval" => {
                    i += 1;
                    if let Some(value) = argv.get(i).and_then(|v| v.parse::<u64>().ok()) {
                        args.interval = value.max(1);
                    }
                }
                "--base" => {
                    i += 1;
                    if let Some(value) = argv.get(i) {
                        args.base = PathBuf::from(value);
                    }
                }
                "--uid" => {
                    i += 1;
                    if let Some(value) = argv.get(i).and_then(|v| v.parse().ok()) {
                        args.uid = value;
                    }
                }
                "--gid" => {
                    i += 1;
                    if let Some(value) = argv.get(i).and_then(|v| v.parse().ok()) {
                        args.gid = value;
                    }
                }
                "-h" | "--help" => {
                    println!("aqua-mountd [--once] [--interval 秒] [--base 目录] [--uid N] [--gid N]");
                    std::process::exit(0);
                }
                other => eprintln!("aqua-mountd: 忽略未知参数 {other}"),
            }
            i += 1;
        }
        args
    }
}
