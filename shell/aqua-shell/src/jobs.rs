//! 主线程之外的外围 IO。
//!
//! 外壳的 `update` 是在 Wayland 事件循环里同步跑的：在 `update` 里
//! `read_dir` 一个几十万项的目录，整个桌面（Dock、菜单栏、所有窗口）
//! 都会一起停住。这里给这类活开一条后台线程池，结果回到
//! 主线程再套用。
//!
//! **为什么不用 iced 的 `Task`**：Linux 上根本没有 iced 运行时
//! （`crates/aqua-layer` 自己驱动事件循环），`Task` 返回了也没人执行。
//! 用一个进程内的 mpsc 队列，两条平台（Windows 的 iced 订阅 / Linux
//! 的 `layer_shell` 循环）都能接。
//!
//! 现在只有目录扫描和 PDF 光栅化两种任务；`curl` 抓网页这类慢活以后
//! 往 [`Job`] 里加变体即可。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};

use crate::apps::finder::Entry;

/// 后台任务。结果里带的 `token` 是发起时领的号：用户连点两次目录，
/// 先回来的旧结果必须能被丢掉。
#[derive(Debug, Clone)]
pub enum Job {
    DirScanned {
        token: u64,
        result: Result<Vec<Entry>, String>,
    },
    /// Finder 搜索框的结果（P1-2）。
    ///
    /// `query` 原样回传：后台回来时用户往往已经又敲了几个字，主线程要能
    /// 按「号 + 词」双重校验，旧结果不许覆盖新查询。`hits` 为 `None`
    /// 表示这次查询在 debounce 窗口里就被更晚的输入取代了，根本没读盘。
    DirSearched {
        token: u64,
        query: String,
        hits: Option<Vec<Entry>>,
    },
    /// PDF 渲染成 PNG 页。`token` 同样用来丢弃「已经切到别的文件」的旧结果。
    PdfRendered {
        token: u64,
        result: Result<Vec<PathBuf>, String>,
    },
    /// PDF 文字层（`pdftotext -bbox-layout`）。和渲染分开跑：
    /// 用户没开「文字」时不必付这份钱，开了以后也不用等整本重渲染。
    PdfTextExtracted {
        token: u64,
        result: Result<Vec<crate::pdf_text::PageText>, String>,
    },
    /// 复制 / 移动 / 解压 / 清倒废纸篓。这些操作在 Finder 的 `update`
    /// 里同步跑时，几 GB 的文件会让整个桌面停住；结果回主线程
    /// 后再刷新目录。
    FileOpDone {
        token: u64,
        /// 操作完成后生成 / 覆盖的路径（批量操作有多个）；清倒废纸篓为空。
        targets: Vec<PathBuf>,
        /// 给失败提示用的动词：「拷贝」「解压」……
        verb: &'static str,
        result: Result<(), String>,
    },
    /// 在线汇率：`curl` 回来的原始 JSON，由计算器自己解析。
    RatesFetched { result: Result<String, String> },
    /// CUPS 打印机列表（`lpstat -p` + `lpstat -d`）。
    PrintersListed {
        token: u64,
        result: Result<Vec<crate::print::Printer>, String>,
    },
    /// `lp` 的回执：成功是 `request id is …`，失败是 stderr。
    PrintSubmitted {
        token: u64,
        result: Result<String, String>,
    },
    /// `scanimage -L` 的设备列表。
    ScannedDevicesListed {
        token: u64,
        result: Result<Vec<crate::scan::Device>, String>,
    },
    /// 一次扫描结束：多页已经合成一个 PDF，回的是最终文件。
    ScanFinished {
        token: u64,
        result: Result<PathBuf, String>,
    },
    /// `gio mount` 连服务器，成功时带上新出现的 GVfs 挂载点。
    ServerMounted {
        token: u64,
        result: Result<PathBuf, String>,
    },
    /// 更新清单检查完了（含「版本一样」和「跨代不让升」两种结论）。
    UpdateChecked {
        token: u64,
        availability: crate::update::Availability,
    },
    /// 下载进度。一条下载会回很多次，和安装器进度一样不算任务结束。
    UpdateProgress {
        token: u64,
        received: u64,
        total: u64,
    },
    /// 下载 + 校验结束，`Ok` 带的是落盘路径。
    UpdateDownloaded {
        token: u64,
        result: Result<std::path::PathBuf, String>,
    },
    /// 安装（覆盖 + 备份）结束。
    UpdateInstalled {
        token: u64,
        result: Result<crate::update::InstallReport, String>,
    },
    /// 回滚结束。`Ok` 是「撤回了多少个文件」的说明。
    UpdateRolledBack {
        token: u64,
        result: Result<String, String>,
    },
    /// `.deb` / AppImage 装完、或者卸载完。`Ok` 是给用户看的一行回执。
    AppInstallFinished {
        token: u64,
        result: Result<String, String>,
    },
    /// 一张缩略图在后台解完了（P0-3）。
    ///
    /// 结果已经写进 `assets` 的缓存，这条消息只是「这扇窗可以重画了」的
    /// 信号：`dirty_of` 拿它把照片 / 访达窗口标脏，下一帧就是内存命中。
    /// 不占 `pending` 名额（不走 `spawn_*`），所以计数减少时要防下溢。
    ThumbReady {
        path: String,
        width: u32,
        height: u32,
    },
}

/// 交给后台线程的文件操作。放在这里而不是 `finder` 里，是为了让
/// `jobs` 自己就能跑测试，不必构造整个 Finder 模型。
#[derive(Debug)]
pub enum FileOp {
    Copy {
        from: PathBuf,
        to: PathBuf,
    },
    Move {
        from: PathBuf,
        to: PathBuf,
    },
    /// `zip=true` 走 `unzip`，否则走 `tar -xf`。
    Extract {
        archive: PathBuf,
        dest: PathBuf,
        zip: bool,
    },
    /// 先试 `zip -r`，失败再退回 `tar -czf`；两个工具都不在时才算失败。
    Compress {
        parent: PathBuf,
        /// 压缩包名（不含扩展名），重名时由 `compress_children` 自动加序号。
        stem: String,
        /// 要压进同一个包的子项（同一个目录里的文件名）。
        children: Vec<String>,
    },
    /// 多个操作按顺序跑（批量复制 / 压缩 / 解压）。
    ///
    /// 单个失败不打断其余的：已经完成的路径照样要回报，撤销栈靠它。
    Batch {
        ops: Vec<FileOp>,
    },
    /// 清空废纸篓：删掉目录里的每个条目，再删原位置索引。
    EmptyTrash {
        dir: PathBuf,
    },
}

impl FileOp {
    /// 真正跑阻塞 IO。返回「生成 / 覆盖的路径」和第一个错误。
    ///
    /// 结果为 `Err` 时 `Vec` 里仍然可能有路径：批量操作中途失败时，
    /// 已经完成的那些必须让主线程知道（不然用户按 ⌘Z 撤不掉）。
    fn run(self) -> (Vec<PathBuf>, Option<String>) {
        match self {
            Self::Copy { from, to } => match crate::apps::finder::copy_path(&from, &to) {
                Ok(()) => (vec![to], None),
                Err(error) => (Vec::new(), Some(error.to_string())),
            },
            Self::Move { from, to } => match crate::apps::finder::move_path(&from, &to) {
                Ok(()) => (vec![to], None),
                Err(error) => (Vec::new(), Some(error.to_string())),
            },
            Self::Extract { archive, dest, zip } => {
                let output = if zip {
                    std::process::Command::new("unzip")
                        .args([
                            "-q",
                            "-o",
                            &archive.to_string_lossy(),
                            "-d",
                            &dest.to_string_lossy(),
                        ])
                        .output()
                } else {
                    std::process::Command::new("tar")
                        .args([
                            "-xf",
                            &archive.to_string_lossy(),
                            "-C",
                            &dest.to_string_lossy(),
                        ])
                        .output()
                };

                match output {
                    Ok(output) if output.status.success() => (vec![dest], None),
                    Ok(output) => {
                        // 失败时别留下一个空壳目录，用户会以为解压成功了一半
                        let _ = std::fs::remove_dir_all(&dest);
                        let detail = String::from_utf8_lossy(&output.stderr);
                        let detail = detail.trim();
                        let message = if detail.is_empty() {
                            crate::i18n::t(
                                "压缩包格式不支持或文件损坏",
                                "Unsupported archive or corrupted file",
                            )
                            .to_string()
                        } else {
                            detail.to_string()
                        };
                        (Vec::new(), Some(message))
                    }
                    Err(error) => {
                        let _ = std::fs::remove_dir_all(&dest);
                        (Vec::new(), Some(error.to_string()))
                    }
                }
            }
            Self::Compress {
                parent,
                stem,
                children,
            } => match crate::apps::finder::compress_children(&parent, &stem, &children) {
                Ok(target) => (vec![target], None),
                Err(error) => (Vec::new(), Some(error)),
            },
            Self::Batch { ops } => {
                let mut targets = Vec::new();
                let mut first_error = None;
                for op in ops {
                    let (found, error) = op.run();
                    targets.extend(found);
                    if first_error.is_none() {
                        first_error = error;
                    }
                }
                (targets, first_error)
            }
            Self::EmptyTrash { dir } => {
                let read = match std::fs::read_dir(&dir) {
                    Ok(read) => read,
                    Err(error) => return (Vec::new(), Some(error.to_string())),
                };
                for entry in read.filter_map(|entry| entry.ok()) {
                    let path = entry.path();
                    if path.file_name().is_some_and(|name| name == ".origins") {
                        continue;
                    }
                    let result = if path.is_dir() {
                        std::fs::remove_dir_all(&path)
                    } else {
                        std::fs::remove_file(&path)
                    };
                    if let Err(error) = result {
                        return (Vec::new(), Some(error.to_string()));
                    }
                }
                let _ = std::fs::remove_file(crate::config::trash_index_path());
                crate::config::clear_trash_info();
                (Vec::new(), None)
            }
        }
    }
}

struct Queue {
    tx: Sender<Job>,
    rx: Mutex<Receiver<Job>>,
    /// 还没被主线程取走的任务数。`mpsc::Receiver` 不能 `len()`，
    /// 用它来决定「要不要开轮询订阅」——闲着的时候一个 tick 都不发。
    pending: AtomicUsize,
}

static QUEUE: OnceLock<Queue> = OnceLock::new();
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// 最近一次「用户想搜的词」的号。搜索线程睡醒后先看这个：
/// 不是最新的就直接放弃，一次 `read_dir` 都不做。
static LATEST_SEARCH: AtomicU64 = AtomicU64::new(0);

/// 搜索 debounce 窗口：用户连着敲字时，中间的键不必真的扫盘。
///
/// 200ms 是「打字间隔」和「等结果」之间的折中：正常手速 150–250ms 一个键，
/// 停手后 200ms 出结果，体感上是「停下就出来了」。
pub const SEARCH_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

/// PDF 渲染一次只跑一个：同一个文件被两扇窗同时打开时，`pdftoppm`
/// 会往同一个缓存目录写同名文件，并发跑会读到半张图。串行化以后
/// 第二本直接吃第一本留下的缓存，反而更快。
static PDF_LOCK: Mutex<()> = Mutex::new(());

/// 进程里只有一条队列，`cargo test` 又是并行跑：动队列的测试先拿这把锁，
/// 免得互相把对方的任务取走。
#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

fn queue() -> &'static Queue {
    QUEUE.get_or_init(|| {
        let (tx, rx) = channel();
        Queue {
            tx,
            rx: Mutex::new(rx),
            pending: AtomicUsize::new(0),
        }
    })
}

/// 领一个全局唯一的号（跨窗口也不会撞）
pub fn next_token() -> u64 {
    NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
}

/// 把「搜这个词」丢给后台线程（P1-2）。
///
/// 线程先睡 [`SEARCH_DELAY`]，睡醒后确认自己仍是最新的搜索号；不是就直接
/// 回一条空结果收工。这样：
/// - 连续敲 `budget` 六个字母，只有最后一次真的扫盘；
/// - 扫盘不占 UI 线程（最坏 200 × 512KB 的正文匹配）；
/// - 旧结果带着旧号回来，主线程按号丢弃，不会盖掉新查询。
pub fn spawn_dir_search(token: u64, cwd: PathBuf, query: String) -> bool {
    // 先登记「最新号」再起线程：后发的键一定覆盖先发的。
    LATEST_SEARCH.store(token, Ordering::Relaxed);

    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-dir-search".into())
        .spawn(move || {
            std::thread::sleep(SEARCH_DELAY);
            let superseded = LATEST_SEARCH.load(Ordering::Relaxed) != token;
            let hits = if superseded {
                None
            } else {
                Some(crate::apps::finder::search_dir(&cwd, &query))
            };
            let _ = tx.send(Job::DirSearched { token, query, hits });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }

    true
}

/// 把「读这个目录」丢给后台线程。
///
/// 返回 `false` 表示线程没起来（极端情况）；调用方应该退回同步读，
/// 否则界面会一直显示「正在读取」。
pub fn spawn_dir_scan(token: u64, cwd: PathBuf) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-dir-scan".into())
        .spawn(move || {
            let result = crate::apps::finder::scan_dir(&cwd);
            let _ = tx.send(Job::DirScanned { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }

    true
}

/// 把「把这份 PDF 渲染成 PNG」丢给后台线程。
///
/// `render` 是调用方传进来的函数指针：`jobs` 不依赖 `preview`，
/// 免得两个模块互相引用；测试里也能塞一个假渲染器。
///
/// 返回 `false` 表示线程没起来（极端情况）；调用方应该退回同步渲染，
/// 否则界面会一直显示「正在渲染」。
pub fn spawn_pdf_render(
    token: u64,
    path: PathBuf,
    render: fn(&std::path::Path) -> Result<Vec<PathBuf>, String>,
) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-pdf-render".into())
        .spawn(move || {
            let _serial = PDF_LOCK.lock().unwrap_or_else(|error| error.into_inner());
            let result = render(&path);
            let _ = tx.send(Job::PdfRendered { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }

    true
}

/// 把「抽这份 PDF 的文字层」丢给后台线程。
///
/// 和渲染共用 `token`：用户换文件后，旧文字层回来一样要被丢掉。
/// `extract` 由调用方传（`jobs` 不反过来依赖 `preview` 的界面状态）。
pub fn spawn_pdf_text(
    token: u64,
    path: PathBuf,
    extract: fn(&std::path::Path) -> Result<Vec<crate::pdf_text::PageText>, String>,
) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-pdf-text".into())
        .spawn(move || {
            let result = extract(&path);
            let _ = tx.send(Job::PdfTextExtracted { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }

    true
}

/// 把复制 / 移动 / 解压 / 清倒废纸篓丢给后台线程。
///
/// `verb` 由调用方给（批量操作没法从 `FileOp` 反推动词）。
/// 返回 `false` 表示线程没起来；调用方要退回同步执行，否则用户点了
/// 「粘贴」会永远没有下文。
pub fn spawn_file_op(token: u64, op: FileOp, verb: &'static str) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-file-op".into())
        .spawn(move || {
            let (targets, error) = op.run();
            let _ = tx.send(Job::FileOpDone {
                token,
                targets,
                verb,
                result: match error {
                    Some(error) => Err(error),
                    None => Ok(()),
                },
            });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }

    true
}

/// 把「拉一次在线汇率」丢给后台线程。
///
/// 为什么要开线程：`curl` 在离线 / 慢网下会卡到 8 秒，放在 `update` 里
/// 整个桌面都跟着停。Windows 上没有 `curl` 这条路径，直接返回 `false`，
/// 让计算器在面板里说明白（不假装正在更新）。
pub fn spawn_rates_fetch(url: &str) -> bool {
    #[cfg(not(unix))]
    {
        let _ = url;
        return false;
    }

    #[cfg(unix)]
    {
        let queue = queue();
        queue.pending.fetch_add(1, Ordering::Relaxed);

        let tx = queue.tx.clone();
        let url = url.to_string();
        let spawned = std::thread::Builder::new()
            .name("aqua-rates-fetch".into())
            .spawn(move || {
                let result = std::process::Command::new("curl")
                    .args(["-sS", "--max-time", "8", "-L", &url])
                    .output()
                    .map_err(|error| format!("curl 起不来：{error}"))
                    .and_then(|output| {
                        if output.status.success() {
                            Ok(String::from_utf8_lossy(&output.stdout).to_string())
                        } else {
                            Err(format!(
                                "汇率请求失败：{}",
                                String::from_utf8_lossy(&output.stderr).trim()
                            ))
                        }
                    });
                let _ = tx.send(Job::RatesFetched { result });
            });

        if spawned.is_err() {
            queue.pending.fetch_sub(1, Ordering::Relaxed);
            return false;
        }
        true
    }
}

/// 把「列 CUPS 打印机」丢给后台线程。
pub fn spawn_printers(token: u64) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-printers".into())
        .spawn(move || {
            let result = crate::print::list_printers();
            let _ = tx.send(Job::PrintersListed { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// 把「提交打印任务」丢给后台线程。
pub fn spawn_print(
    token: u64,
    path: PathBuf,
    printer: String,
    copies: u32,
    title: String,
    options: crate::print::PrintOptions,
) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-print".into())
        .spawn(move || {
            let result = crate::print::submit_with(&path, &printer, copies, &title, &options);
            let _ = tx.send(Job::PrintSubmitted { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// 列扫描仪（`scanimage -L` 可能要几百毫秒，别卡住界面）。
pub fn spawn_scan_devices(token: u64) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-scan-list".into())
        .spawn(move || {
            let result = crate::scan::list_devices();
            let _ = tx.send(Job::ScannedDevicesListed { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// 扫描一页 / 多页，并在多页时合成 PDF。
///
/// 采集与合成都在后台跑完，界面只收最终文件路径。
pub fn spawn_scan(token: u64, options: crate::scan::Options) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-scan".into())
        .spawn(move || {
            let stamp = crate::scan::stamp();
            let result = crate::scan::scan(&options, &stamp).and_then(|pages| {
                if pages.len() > 1 {
                    crate::scan::write_pdf(
                        &pages,
                        &crate::scan::scan_dir(),
                        &format!("scan-{stamp}"),
                    )
                } else {
                    pages
                        .into_iter()
                        .next()
                        .ok_or_else(|| "扫描没有产出文件。".to_string())
                }
            });
            let _ = tx.send(Job::ScanFinished { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// 把「连接服务器」丢给后台线程：`gio mount` 可能要等网络握手，
/// 不能卡住 Wayland 事件循环。
pub fn spawn_server_mount(token: u64, uri: String) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-server-mount".into())
        .spawn(move || {
            let result = crate::connect::mount(&uri);
            let _ = tx.send(Job::ServerMounted { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// 检查更新：拉 manifest + 比版本。网络那一步最长 45 秒（curl 超时），
/// 放主线程会让整个桌面冻住，所以必走后台。
pub fn spawn_update_check(
    token: u64,
    url: String,
    build: crate::update::BuildInfo,
    channel: crate::update::Channel,
) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-update-check".into())
        .spawn(move || {
            let availability = crate::update::check(&url, &build, channel);
            let _ = tx.send(Job::UpdateChecked {
                token,
                availability,
            });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// 下载更新包。进度每 150 ms 回一条（`update::download` 自己节流），
/// 主线程只负责把数字画到进度条上。
pub fn spawn_update_download(token: u64, manifest: crate::update::Manifest) -> bool {
    let Some(url) = manifest.rootfs_url.clone() else {
        let _ = queue().tx.send(Job::UpdateDownloaded {
            token,
            result: Err("这一版没有系统更新包（只有 ISO，做启动盘用）".to_string()),
        });
        return true;
    };

    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-update-download".into())
        .spawn(move || {
            let dest = crate::update::bundle_path(&manifest);
            let progress_tx = tx.clone();
            let result = crate::update::download(
                &url,
                &dest,
                manifest.rootfs_sha256.as_deref(),
                manifest.rootfs_size,
                &mut |received, total| {
                    let _ = progress_tx.send(Job::UpdateProgress {
                        token,
                        received,
                        total,
                    });
                },
            );
            let _ = tx.send(Job::UpdateDownloaded { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// 安装已下载的更新包。
///
/// 覆盖 `/usr/local/bin` 和 `/etc` 要 root。外壳本身是普通用户，所以这里
/// 分两条路：已经是 root（`sudo aqua-shell`）就直接装；否则用 `pkexec`
/// 把自己重新拉起来跑 `--update install`，等它退出再收结果。
/// 提权卡片走外壳自己的 polkit 代理，和安装器一致。
pub fn spawn_update_install(token: u64, bundle: std::path::PathBuf) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-update-install".into())
        .spawn(move || {
            let result = install_in_background(&bundle);
            let _ = tx.send(Job::UpdateInstalled { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

fn install_in_background(bundle: &std::path::Path) -> Result<crate::update::InstallReport, String> {
    if is_root() {
        return crate::update::install_bundle(bundle);
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let exe = std::env::current_exe()
            .map_err(|error| format!("拿不到自己的路径，没法提权：{error}"))?;
        let output = std::process::Command::new("pkexec")
            .arg("--disable-internal-agent")
            .arg(&exe)
            .arg("--update")
            .arg("install")
            .arg(bundle)
            .output()
            .map_err(|error| format!("启动 pkexec 失败：{error}"))?;

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        if output.status.success() {
            // 子进程输出约定：`installed\t<版本>\t<文件数>\t<备份目录>`。
            for line in stdout.lines() {
                let fields: Vec<&str> = line.split('\t').collect();
                if fields.len() >= 4 && fields[0] == "installed" {
                    return Ok(crate::update::InstallReport {
                        version: fields[1].to_string(),
                        files: fields[2].parse().unwrap_or(0),
                        backup: std::path::PathBuf::from(fields[3]),
                    });
                }
            }
            Err(format!("安装命令成功了，但回执看不懂：{}", stdout.trim()))
        } else {
            let detail = if stderr.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                stderr.trim().to_string()
            };
            Err(if detail.is_empty() {
                format!("安装失败（退出码 {}）", output.status.code().unwrap_or(-1))
            } else {
                detail
            })
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = bundle;
        Err("系统更新只在 Linux 上可用".to_string())
    }
}

/// `id -u` == 0。Windows 上永远 false。
fn is_root() -> bool {
    #[cfg(unix)]
    {
        // 不引 libc：`id -u` 一行就够，而且容器里 `id` 一定在。
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// 回滚到某一次更新之前。和安装一样要写 `/`，所以同样走提权。
pub fn spawn_update_rollback(token: u64, name: String) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-update-rollback".into())
        .spawn(move || {
            let result = rollback_in_background(&name);
            let _ = tx.send(Job::UpdateRolledBack { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

fn rollback_in_background(name: &str) -> Result<String, String> {
    let point = crate::update::rollback_points()
        .into_iter()
        .find(|point| point.name == name)
        .ok_or_else(|| format!("找不到回滚点 {name}"))?;

    if is_root() {
        let count = crate::update::rollback(&point)?;
        return Ok(format!("已回滚 {}，恢复 {count} 个文件", point.name));
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let exe = std::env::current_exe()
            .map_err(|error| format!("拿不到自己的路径，没法提权：{error}"))?;
        let output = std::process::Command::new("pkexec")
            .arg("--disable-internal-agent")
            .arg(&exe)
            .arg("--update")
            .arg("rollback")
            .arg(name)
            .output()
            .map_err(|error| format!("启动 pkexec 失败：{error}"))?;
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            Ok(stdout.trim().to_string())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(if stderr.trim().is_empty() {
                format!("回滚失败（退出码 {}）", output.status.code().unwrap_or(-1))
            } else {
                stderr.trim().to_string()
            })
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        Err("回滚只在 Linux 上可用".to_string())
    }
}

/// 装一个 `.deb` / AppImage（后台跑：apt 可能要解几百个包）。
pub fn spawn_app_install(token: u64, path: std::path::PathBuf) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-app-install".into())
        .spawn(move || {
            let result = match crate::update::detect_kind(&path) {
                Some(crate::update::AppKind::Deb) => crate::update::install_deb(&path),
                Some(crate::update::AppKind::AppImage) => crate::update::install_appimage(&path),
                None => Err(format!("{} 不是 .deb 或 AppImage", path.display())),
            };
            let _ = tx.send(Job::AppInstallFinished { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// 卸载一个我们自己装的应用。
pub fn spawn_app_uninstall(token: u64, app: crate::update::InstalledApp) -> bool {
    let queue = queue();
    queue.pending.fetch_add(1, Ordering::Relaxed);

    let tx = queue.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("aqua-app-uninstall".into())
        .spawn(move || {
            let result = crate::update::uninstall(&app);
            let _ = tx.send(Job::AppInstallFinished { token, result });
        });

    if spawned.is_err() {
        queue.pending.fetch_sub(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// 不经 `spawn_*` 的后台线程（缩略图预取）的投递口。
///
/// 只往队列里塞一条结果，不动 `pending`：这类结果不需要「还有活儿」的
/// 轮询订阅（Linux 主循环每圈都在收），也不会把计数减成负数。
pub fn notify(job: Job) {
    let _ = queue().tx.send(job);
}

/// 主线程取一个已完成的任务（没有就返回 `None`，不阻塞）
pub fn try_recv() -> Option<Job> {
    let queue = queue();
    let job = queue.rx.lock().ok()?.try_recv().ok();
    // 下载一条任务会回很多条进度；只有终态才算这个任务结束，
    // 否则第一条进度就把 pending 减到 0，主循环不再轮询，完成消息永远收不到。
    if job
        .as_ref()
        .is_some_and(|job| !matches!(job, Job::UpdateProgress { .. }))
    {
        // 缩略图结果不占名额：`usize` 减到 0 以下会回绕成天文数字，
        // 那样 `pending()` 永远为真，轮询再也不停。
        let _ = queue.pending.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            n.checked_sub(1)
        });
    }
    job
}

/// 还有任务在飞吗
pub fn pending() -> bool {
    queue().pending.load(Ordering::Relaxed) > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_unique_and_increasing() {
        let a = next_token();
        let b = next_token();
        assert!(b > a);
    }

    #[test]
    fn scanning_runs_off_thread_and_comes_back_with_a_token() {
        let _guard = TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join("aqua-de-jobs-scan");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();

        let token = next_token();
        assert!(spawn_dir_scan(token, dir.clone()));
        assert!(pending());

        let mut got = None;
        for _ in 0..300 {
            if let Some(Job::DirScanned {
                token: back,
                result,
            }) = try_recv()
            {
                got = Some((back, result));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let (back, result) = got.expect("后台扫描 3 秒内应该回来");
        assert_eq!(back, token);
        let entries = result.expect("读目录不应失败");
        assert!(entries.iter().any(|entry| entry.name == "a.txt"));
        assert!(!pending());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_burst_of_keystrokes_only_scans_the_last_query() {
        let _guard = TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join("aqua-de-jobs-search");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("budget.txt"), b"x").unwrap();

        // 连敲两下：第一下还在 debounce 里睡，就被第二下取代了
        let first = next_token();
        assert!(spawn_dir_search(first, dir.clone(), "bud".into()));
        let second = next_token();
        assert!(spawn_dir_search(second, dir.clone(), "budget".into()));

        let mut seen: Vec<(u64, String, Option<Vec<Entry>>)> = Vec::new();
        for _ in 0..300 {
            while let Some(job) = try_recv() {
                if let Job::DirSearched { token, query, hits } = job {
                    seen.push((token, query, hits));
                }
            }
            if seen.len() == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        // 两条都要回话：主线程靠它把「后台还在忙」的号销掉
        assert_eq!(seen.len(), 2);
        let superseded = seen.iter().find(|(token, ..)| *token == first).unwrap();
        assert!(superseded.2.is_none(), "被取代的那次不该扫盘");
        let latest = seen.iter().find(|(token, ..)| *token == second).unwrap();
        assert_eq!(latest.1, "budget");
        let hits = latest.2.as_ref().expect("最后一次必须真扫");
        assert!(hits.iter().any(|entry| entry.name == "budget.txt"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copying_a_directory_runs_off_thread_and_reports_the_target() {
        let _guard = TEST_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join("aqua-de-jobs-copy");
        let _ = std::fs::remove_dir_all(&root);
        let from = root.join("from");
        std::fs::create_dir_all(from.join("nested")).unwrap();
        std::fs::write(from.join("nested").join("a.txt"), b"hello").unwrap();
        let to = root.join("to");

        let token = next_token();
        assert!(spawn_file_op(
            token,
            FileOp::Copy {
                from: from.clone(),
                to: to.clone(),
            },
            "拷贝"
        ));
        assert!(pending());

        let mut got = None;
        for _ in 0..300 {
            if let Some(Job::FileOpDone {
                token: back,
                targets,
                verb,
                result,
            }) = try_recv()
            {
                got = Some((back, targets, verb, result));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let (back, targets, verb, result) = got.expect("后台复制 3 秒内应该回来");
        assert_eq!(back, token);
        assert_eq!(verb, "拷贝");
        assert_eq!(targets, vec![to.clone()], "批量结果里要带回目标路径");
        assert_eq!(result, Ok(()));
        assert_eq!(
            std::fs::read_to_string(to.join("nested").join("a.txt")).unwrap(),
            "hello",
            "递归复制必须把子目录里的文件也带过去"
        );
        assert!(!pending());

        let _ = std::fs::remove_dir_all(&root);
    }
}
