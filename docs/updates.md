# Aqua DE 系统更新手册

> 面向两类人：**发版的人**（怎么把一版推出去）和**排障的人**（为什么某台机器收不到更新）。
> 客户端更新链路已经闭环；发布侧由 `tools/publish-update.sh` 发布到 GitHub Release。

---

## 1. 一句话概括

更新走「**GitHub Release 托管增量包 → 客户端拉清单 → 校验 sha256 → 逐文件备份覆盖 → 失败自动回滚**」。
Debian 软件包、内核、initrd 不在这条链路里，仍归 apt 管；整盘重装走 ISO。

> 只想发一版：直接看 **§13 推送更新（一步步）**。

覆盖范围（[make-update-bundle.sh](../tools/make-update-bundle.sh) 的 `PATHS` 表）：

| 路径 | 内容 |
|---|---|
| `usr/local/bin` | `aqua-*` 外壳与工具 |
| `etc/aqua` | 更新配置、会话配置等 |
| `etc/niri` | 合成器配置 |
| `usr/share/aqua` | 主题、图标、资源 |
| `usr/share/applications` | 只挑 `aqua*` 的 desktop 条目 |
| `etc/xdg` | 只挑 `aqua*` |
| `etc/systemd/system`、`usr/lib/systemd/system` | 只挑 `aqua*` 单元 |

---

## 2. 链路总览

```
构建机                                      GitHub Release                    客户端
──────────────────────────────────────      ─────────────────────────────     ─────────────────────────────
bash mk-iso.sh 165                          仓库 qiliangkeji/aqua-de          开机 / 点「检查更新」
  └─ 写 /etc/aqua-build                        │                                ├─ 版本 = /etc/aqua-build
       AQUA_VERSION=165                        │                                │        （没有则 BUILD_TAG）
                                               │                                ├─ 取清单（可套镜像前缀）
bash tools/publish-update.sh …                 │                                ├─ 解析 + 比版本 + 通道过滤
  ├─ 打包 rootfs-165.tar.gz ──────────────────▶ v165 这个 release               ├─ 下载 + sha256/大小校验
  ├─ 清单改名 update.txt ─────────────────────▶   ├─ update.txt                 ├─ 安装：备份 → 覆盖 → 写版本戳
  └─ 可选：上传 ISO ─────────────────────────▶   └─ rootfs-165.tar.gz          └─ 失败/手动回滚
                                               │
git push 源码 ──────────────────────────────▶ master
```

两个地址固定不变：

```
https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt   ← 清单
https://github.com/qiliangkeji/aqua-de/releases/latest/download/rootfs-<版本>.tar.gz
```

（包的真实地址由清单里的**相对地址**补全，见 §5。）

---

## 3. 涉及文件

| 文件 | 职责 |
|---|---|
| [shell/aqua-shell/src/update.rs](../shell/aqua-shell/src/update.rs) | 版本比较、清单解析、配置、下载校验、安装/回滚、CLI、设置页状态 |
| [shell/aqua-shell/src/jobs.rs](../shell/aqua-shell/src/jobs.rs) | 后台线程：检查 / 下载 / 提权安装 / 回滚 |
| [shell/aqua-shell/src/apps/settings.rs](../shell/aqua-shell/src/apps/settings.rs) | 设置 → 软件更新 的界面 |
| [shell/aqua-shell/src/app.rs](../shell/aqua-shell/src/app.rs) | 消息接线、自动检查、安装回执 |
| [shell/aqua-shell/src/main.rs](../shell/aqua-shell/src/main.rs) | `BUILD_TAG`（开发构建的版本兜底） |
| [tools/make-update-bundle.sh](../tools/make-update-bundle.sh) | 打增量包 + 生成清单 |
| [tools/publish-update.sh](../tools/publish-update.sh) | 发布到 GitHub Release |
| [tools/mk-iso.sh](../tools/mk-iso.sh) | 打 ISO，写 `/etc/aqua-build` |
| [tools/rootfs-base.sh](../tools/rootfs-base.sh) | 基础 rootfs；写默认 `/etc/aqua/update.conf` |
| [tools/aqua-doctor](../tools/aqua-doctor) | 体检：curl/tar、`/etc/aqua-build`、更新服务器是否配置 |

---

## 4. 版本号

### 4.1 本机版本从哪来

`BuildInfo::current()`（[update.rs](../shell/aqua-shell/src/update.rs)）按顺序：

1. **`/etc/aqua-build` 的 `AQUA_VERSION=`** —— 打包镜像走这条，`mk-iso.sh <版本号>` 写入；
2. 没有这个文件 → **编译期 `BUILD_TAG`**（去掉开头的 `v`）—— 开发构建走这条。

当前代码里：

```rust
// shell/aqua-shell/src/main.rs
pub(crate) const BUILD_TAG: &str = "v0.0.1";
```

> Cargo 里的 `0.1.0`（`[workspace.package] version`）**不参与**更新比较。
> 退化到它会把旧镜像当成 0.1.0，比较结果全是错的。

查看实际值：

```bash
aqua-shell --update status
# version=0.0.1
# source=/etc/aqua-build
# storage=persistent
# manifest_url=…
# mirror=…
# effective_url=…
```

### 4.2 解析与比较规则

不是 semver，是「按段数值比较」（`Version::parse` + `Ord`）：

1. 去首尾空白，去掉开头的 `v` / `V`；
2. 按 `.` `-` `_` `+` 切段；
3. 纯数字段 → 数字；混写（`167rc1`）→ 拆成「数字 + 文字」两段；
4. 逐段比较，第一个不等的段决定结果；**缺的段按 0**；
5. **数字段 > 文字段**（`1.0` > `1.0rc1`）。

| 输入 | 段 | 说明 |
|---|---|---|
| `0.0.1` / `v0.0.1` | `[0, 0, 1]` | 前缀 v 被去掉 |
| `167rc1` | `[167, "rc1"]` | 混写拆分 |
| `0.9.0` vs `0.10.0` | — | `0.9.0 < 0.10.0`（按数值，不是字典序） |
| `9` vs `10` | — | `9 < 10` |
| `` 空 | 解析失败 | 清单会被拒绝 |

**判定「有新版本」**：`远端 > 本机`（严格大于）。任一边解析失败 → 当作没有新版本，宁可「未知」也不怂恿升级。

以本机 `0.0.1` 为例：

| 远端清单 | 结果 |
|---|---|
| `0.0.2` / `0.1` / `1` | 有新版本 |
| `0.0.1` | 已是最新 |
| `0.0.1rc1` | 已是最新（rc 比正式版旧） |
| `164` | **有新版本**（164 > 0.0.1） |

### 4.3 编号策略

- 发布版本号传**纯数字或点分数字**，不要带 `v`（脚本自己拼 `v<版本>` 作为 tag）。
- 换成 `0.0.x` 编号后，历史上装 `164` 的机器在数值上认为自己更新，看不到 `0.0.x`；这些旧镜像本来也没有更新地址，实际影响是「收不到」，需要重装或手动填地址。
- 一旦开始发 `0.0.x`，后续必须递增：`0.0.2`、`0.0.3`……

---

## 5. 更新清单（manifest）

纯文本 `key=value`，`#` 开头是注释。由 `make-update-bundle.sh` 生成，客户端 `Manifest::parse` 严格校验。

| 字段 | 必填 | 规则 |
|---|---|---|
| `format` | ✅ | 必须等于 `1`，别的值直接拒绝 |
| `version` | ✅ | 必须可解析（见 §4.2） |
| `channel` | — | `stable`（默认）/ `beta`、`testing`、`nightly` |
| `released` | — | 日期字符串，只用于显示 |
| `notes` | — | 更新说明，`\n` 会被还原成换行 |
| `rootfs_url` | 与 `iso_url` 至少一个 | 相对地址会按清单自身位置补全成绝对地址 |
| `rootfs_sha256` | 有 `rootfs_url` 则 ✅ | 必须 64 位十六进制 |
| `rootfs_size` | — | 字节数；用于进度和下载后大小核对 |
| `iso_url` / `iso_sha256` / `iso_size` | 同理 | 只给整盘重装/做启动盘用 |
| `min_version` | — | 低于它的机器只能重装，不能在线覆盖 |

示例（`tools/publish-update.sh` 产出的 `update.txt`）：

```ini
# Aqua DE 更新清单
format=1
version=165
channel=stable
released=2026-12-11
notes=修好录屏
rootfs_url=rootfs-165.tar.gz
rootfs_sha256=6f1d…（64 位十六进制）
rootfs_size=52428800
iso_url=aqua-de-v165.iso
iso_sha256=9ab3…
iso_size=1363148800
```

**相对地址是关键**：`rootfs_url=rootfs-165.tar.gz` 会被解析为「清单地址去掉文件名 + 这个文件名」。
所以清单和包放在同一个 release、同一个目录下，客户端不用知道包叫什么，也不用改配置。

---

## 6. 检查

`check(url, build, channel)`：

```
取清单（curl -fsSL，或本地路径直接读）
  → Manifest::parse（格式严格校验）
  → evaluate：
      1. 通道：稳定版客户端收到 beta 清单 → 已是最新
      2. 版本：远端 > 本机 才继续
      3. min_version：本机低于它 → Blocked（提示整盘重装）
  → Available / UpToDate / Blocked / Failed
```

失败语义：取清单失败、格式错误都返回 `Failed(原因)`，**不会弹窗**，结论留在设置页。

自动检查（`maybe_auto_check_update`）只在同时满足时触发：

- `auto_check=1`
- `manifest_url` 非空
- 距 `last_check` **≥ 24 小时**

---

## 7. 下载

`download(url, dest, sha, size, progress)`：

- 远程走 `curl -fL --retry 3 -C - -o <dest>.part`，断点续传；
- **代理不支持 Range 的兜底**：curl 退出码 `33`（服务器不支持字节范围）时，删掉 `.part`、从头重下一次；
- 下完校验 sha256（不匹配删文件报错），再核对大小；
- 全部通过才从 `.part` 改名为正式文件名。

落盘位置：

```
<state>/updates/v<版本>/rootfs-<版本>.tar.gz
# Linux 默认 <state> = ~/.local/state/aqua
# 版本里的 . 会换成 _：0.0.1 → v0_0_1/rootfs-0_0_1.tar.gz
```

版本号来自网络，拼路径前只保留 `[A-Za-z0-9-_]`，防止 `../` 穿越。

---

## 8. 安装

### 8.1 包结构

```
rootfs-165.tar.gz
├── aqua-update/manifest     # format / version / channel / built_at / notes
└── root/                    # 以 / 为根的绝对路径树
    ├── usr/local/bin/aqua-shell
    ├── etc/aqua/update.conf
    ├── etc/niri/config.kdl
    └── …
```

### 8.2 步骤（`install_bundle_into`）

1. `tar -xzf` 解到临时目录；
2. 读 `aqua-update/manifest` 的 `version`；
3. 收集 `root/` 下所有文件并排序；
4. 逐个文件 **先备份、先记账、再覆盖**：
   - 已存在 → 拷到 `/var/lib/aqua/rollback/<旧>-to-<新>/files/<绝对路径>`，journal 记 `replace`；
   - 不存在 → journal 记 `create`；
5. 任何一步失败 → 按 journal **倒序撤销**，撤完再报错；
6. 全部成功 → 写 `/etc/aqua-build`，追加历史，返回报告。

`/etc/aqua-build` 内容：

```ini
AQUA_VERSION=165
AQUA_BUILD_TIME=20261211-093000
AQUA_PREVIOUS_VERSION=164
AQUA_UPDATED_AT=20261211-093000
```

更新历史：`/var/lib/aqua/updates/history.tsv`（权限 0644）

```
<时间>\t<旧版本>\t<新版本>\t<状态>\t<文件数>
```

### 8.3 提权

- 图形界面：后台线程调 `pkexec --disable-internal-agent <自己> --update install <包>`，授权卡片由外壳自己的 polkit 代理弹；
- CLI：`aqua-shell --update install` 检测到不是 root 会自动 pkexec 重跑；没有 polkit 的机器（容器、Live）提示改用 `sudo`；
- root 子进程用一行机器可读回执把结果带回：`installed\t<版本>\t<文件数>\t<备份目录>`。

### 8.4 存储语义闸门

读 `/run/aqua/storage`：

| 值 | 含义 | 能否在线安装 |
|---|---|---|
| `persistent` | 有状态盘，`/etc` `/var` `/home` 持久 | ✅ |
| `volatile` | 整根跑在内存盘，重启还原 | ❌ 只提示下载 ISO 做启动盘 |
| 空/缺失 | 不是 Aqua 会话 | ❌ 明确说「读不到存储模式」 |

---

## 9. 回滚

- 备份点：`/var/lib/aqua/rollback/<旧>-to-<新>/`（同名已存在时追加时间戳，不覆盖旧备份）；
- `journal.tsv` 每行 `动作\t目标\t备份`；
- 回滚就是**倒序**执行：`create` → 删掉，`replace` → 拷回备份并恢复权限；
- 回滚后重写 `/etc/aqua-build`，历史记一行 `rollback`；
- 界面只列最近的 3 个点，命令行可以按名字指定：

```bash
aqua-shell --update rollback                 # 最新的一个
aqua-shell --update rollback 164-to-165      # 指定
```

---

## 10. 配置

### 10.1 位置与优先级

| 层 | 路径 | 说明 |
|---|---|---|
| 系统级 | `/etc/aqua/update.conf` | 镜像构建时写入默认值（`tools/rootfs-base.sh`） |
| 用户级 | `~/.config/aqua-de/update.conf` | 在设置页改，覆盖系统级同名键 |

读取顺序：系统级先读，用户级逐键覆盖。

### 10.2 字段

```ini
# Aqua DE 更新配置（设置 → 软件更新里改，也可以手改）
manifest_url=https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt
mirror=
channel=stable
auto_check=1
last_check=0
```

| 键 | 说明 |
|---|---|
| `manifest_url` | 清单地址；**留空 = 不检查**。支持 `http(s)://`、`file://` 和裸路径 |
| `mirror` | 国内镜像前缀（如 `https://ghfast.top/`）；空 = 直连 |
| `channel` | `stable` / `beta`；beta 同时接收稳定版清单 |
| `auto_check` | `1`/`true`/`yes`/`on` 开启开机自动检查 |
| `last_check` | 上次检查的 unix 秒；自动检查的 24 小时节流靠它 |

---

## 11. 界面与自动检查

入口只有一个：**设置 → 软件更新**。

- 状态行：已是最新 / 有新版本（版本 + 日期 + 说明 + 包大小）/ 检查失败 / Blocked 原因；
- 按钮：检查更新 → 下载更新 → 安装并应用（只有「盘上的包正好是这个版本」才出现）；
- 进度：下载百分比 + 进度条；安装时提示「先备份、再覆盖，失败会自动撤回」；
- 回滚点列表（最近 3 个）+ 最近一次更新记录一行；
- 自动检查结果**不弹通知、不红点**，失败静默——只在设置页里能看到。

---

## 12. 命令行

```bash
aqua-shell --update status                      # 版本 / 来源 / 存储 / 地址 / 镜像 / 历史
aqua-shell --update check [url]                 # 检查一次（不给 url 用配置里的）
aqua-shell --update download [url]              # 检查 + 下载 + 校验
aqua-shell --update install [包路径]            # 安装（不给路径就用盘上最新的包）
aqua-shell --update rollback [备份名]           # 回滚
```

`install` / `rollback` 需要 root：不是 root 时自动 `pkexec` 重跑。

---

## 13. 推送更新（一步步）

推一版更新 = **打新镜像 → 打包发布到 GitHub Release → 验证 → 确认用户能收到**。
全程在构建机上跑，不碰用户机器。

### 13.1 先决条件

| 项 | 要求 |
|---|---|
| `gh`（GitHub CLI） | 构建机已安装，且 `gh auth login` 过 |
| 仓库权限 | 账号对 `qiliangkeji/aqua-de` 有写权限（发 Release 也算写） |
| 版本号 | 纯数字或点分数字（`165`、`0.0.2`），**必须大于用户当前版本**，不要带 `v` |
| 源码 | 已用 `tools/sync.sh` 同步到构建机，编译通过 |

### 13.2 第 1 步：打新镜像

```bash
bash /build/mk-iso.sh 165
```

`mk-iso.sh` 把版本写进镜像的 `/etc/aqua-build`：

```ini
AQUA_VERSION=165
```

这次编出来的 `/usr/local/bin/aqua-*` 就是要推的二进制。

### 13.3 第 2 步：打包并发布

```bash
cd /build/mine-src/aqua-de
bash tools/publish-update.sh /build/live-niri/root 165 /build/out \
  --base /build/live-niri/root-prev \
  --iso /build/aqua-de-v165.iso \
  --notes "修好录屏"
```

参数：

| 参数 | 作用 |
|---|---|
| `rootfs`（第 1 个位置参数） | 新 rootfs 目录，通常 `/build/live-niri/root` |
| `version`（第 2 个） | 版本号，和 `mk-iso.sh` 用的一致 |
| `outdir`（第 3 个） | 产物输出目录 |
| `--base` | 上一版 rootfs：逐文件 `cmp`，只打变化的文件（通常几十 MB）；不给就全量 |
| `--iso` | 一并上传完整 ISO，并把哈希写进清单 |
| `--channel beta` | 发成 prerelease，稳定版用户看不到 |
| `--notes` | 更新说明，会显示在设置页 |
| `--repo` | 默认 `qiliangkeji/aqua-de` |

脚本内部做的事：

1. 转调 `make-update-bundle.sh` 生成 `rootfs-165.tar.gz` + `update-165.txt`；
2. 把清单复制成固定名 `update.txt`；
3. `gh release create v165` 上传 `update.txt`、`rootfs-165.tar.gz`（有 ISO 一并上传）；
4. 同一版本重发 → `gh release upload --clobber` 覆盖同名资产；
5. `--channel beta` → 加 `--prerelease`，`latest` 不会指向它。

> 可选：`git push origin master` 同步源码。更新分发只认 Release 资产，
> 但源码不推会让 tag 和代码对不上。

### 13.4 第 3 步：验证发布

```bash
# 看 release 和资产：应该正好有 update.txt 和 rootfs-165.tar.gz
gh release view v165 --repo qiliangkeji/aqua-de

# 清单能公开取到，且 version 是这一版
curl -fsSL https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt

# 包地址返回 200（只看状态码，不真下）
curl -sL -o /dev/null -w '%{http_code}\n' \
  https://github.com/qiliangkeji/aqua-de/releases/latest/download/rootfs-165.tar.gz
```

清单里要能看到 `version=165`、`rootfs_url=rootfs-165.tar.gz`、`rootfs_sha256=<64 位十六进制>`。

### 13.5 第 4 步：确认用户能收到

客户端要**同时**满足这四条才会看到更新：

| 条件 | 说明 |
|---|---|
| 配了地址 | 新镜像默认指向 `releases/latest/download/update.txt`；旧镜像为空 → 收不到，需手动填 |
| 版本更大 | `165 > 用户当前版本`（按 §4.2 数值比较，不是字典序） |
| 通道匹配 | 稳定版清单给所有人；`--channel beta` 只给 beta 用户 |
| 到了检查时机 | 开机自动检查（24 小时一次），或用户手动点「检查更新」 |

收到之后**不会自动安装**：设置 → 软件更新里显示「有新版本 165」，用户点「下载更新」再点「安装并应用」才生效，安装时会弹一次授权。

发版后想在目标机上立刻自测：

```bash
aqua-shell --update check       # 应打印 available 165
aqua-shell --update download
sudo aqua-shell --update install
```

### 13.6 重发、撤回、回滚

| 场景 | 做法 |
|---|---|
| 同一版本内容改错了 | 重新跑 `publish-update.sh` 同版本号，资产被 `--clobber` 覆盖 |
| 版本号用错，想撤回 | `gh release delete v165 --repo qiliangkeji/aqua-de --cleanup-tag --yes`，再按正确版本号重发 |
| 用户装坏了 | 用户端设置页点「回滚」，或 `sudo aqua-shell --update rollback` |

### 13.7 发布失败排查

| 报错 | 原因 | 处理 |
|---|---|---|
| `没有 gh（GitHub CLI）` | 构建机没装 | 装 `gh` 后 `gh auth login` |
| `gh 还没登录` | 未登录或 token 失效 | `gh auth login` |
| `gh` 返回 `HTTP 422` | tag/资产名冲突 | `gh release view v165` 看现状，按 §13.6 处理 |
| `没有可打包的文件` | rootfs 里没有 `/usr/local/bin` 或 `/etc/aqua` | 确认先跑过 `mk-iso.sh` |
| `没找到更新包/清单` | 上一步打包失败 | 单独跑 `make-update-bundle.sh` 看具体报错 |
| 发布成功但用户收不到 | 版本号没递增 / 通道不符 / 旧镜像没地址 | 对照 §13.5 逐条核 |

### 13.8 为什么清单叫 `update.txt`

`releases/latest/download/<资产名>` 里的资产名是**固定的一段路径**。清单如果叫 `update-165.txt`，客户端就只能把版本号写死，每次发版都要改配置。包名仍带版本号——因为清单里是相对地址，补全后自然指向同一个 release。

### 13.9 `latest` 的语义

- GitHub 的 `latest` = 最新的**非 prerelease、非 draft** release；
- 稳定版清单地址永远不变，始终指向最后一条正式发布；
- 测试版用 `--prerelease`，稳定用户看不到；beta 用户可以把地址指到固定 tag：
  `https://github.com/qiliangkeji/aqua-de/releases/download/v165/update.txt`

---

## 14. 国内镜像

### 14.1 原理

客户端只做一件事：**把前缀拼在 `manifest_url` 前面**。

```ini
manifest_url=https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt
mirror=https://ghfast.top/
```

实际取的是：

```
https://ghfast.top/https://github.com/qiliangkeji/aqua-de/releases/latest/download/update.txt
```

清单里的 `rootfs_url` 是相对地址，按**套过前缀的清单地址**补全，于是包也自动从同一个前缀下载：

```
https://ghfast.top/https://github.com/qiliangkeji/aqua-de/releases/latest/download/rootfs-165.tar.gz
```

不需要给包的地址单独配镜像。

### 14.2 规则（`apply_mirror`）

- 只处理 `http(s)://`；本地路径、`file://` 原样返回；
- `mirror` 为空 → 原样返回；
- `mirror` 结尾没有 `/` 会自动补；
- 地址**已经带着同一前缀**时不再套第二遍（用户直接粘镜像地址也不会拼出双前缀）。

### 14.3 换镜像

改 `mirror=` 一行即可，`manifest_url` 保持 GitHub 原始地址。设置页里的「镜像前缀」输入框改的是同一项。

### 14.4 代理兼容性

- 部分代理不支持 Range：下载中途失败重试会拿到 curl `33`，客户端会自动丢掉半包从头下一次；
- 部分代理不认 `releases/latest/download/…`：这种时候把 `manifest_url` 改成固定 tag 地址（见 §13.4）。

---

## 15. 排错

| 现象 / 报错 | 原因 | 处理 |
|---|---|---|
| 「还没有配置更新服务器」 | `manifest_url` 为空（旧镜像常见） | 设置页填地址，或写 `update.conf` |
| 「取更新清单失败（curl 退出码 22）」 | 404：地址错，或仓库还没发过这一版 | 确认 release 资产里有 `update.txt` |
| 「取更新清单失败（curl 退出码 6/7）」 | DNS / 连不上 | 检查网络；国内可配 `mirror` |
| 「manifest 格式是 X，这个版本只认 1」 | 清单 `format` 不对 | 用本仓库脚本生成，不要手改 |
| 「manifest 缺少 version」/「version 看不懂」 | 字段缺失或非法 | 同上 |
| 「manifest 给了 rootfs_url 却没有 rootfs_sha256」 | 少哈希 | 不要手写清单 |
| 「manifest 的 rootfs_sha256 不是 64 位十六进制」 | 哈希带 `*`/`\` 前缀 | 用脚本自带的 `sha_of`，别手抄 |
| 「校验失败：清单写的是 …，下到的是 …」 | 包被替换 / 传输损坏 | 文件已自动删除，重试 |
| 「大小不对」 | 同上 | 同上 |
| 「下载失败（curl 退出码 33）」反复出现 | 代理完全不支持续传且不支持从头拉 | 换镜像或直连 |
| 「解包失败（tar 退出码 …）」 | 包不完整 | 删掉 `.part` / 已下载包后重下 |
| 「更新包里没有 aqua-update/manifest」 | 不是本仓库打的包 | 用 `make-update-bundle.sh` 重打 |
| 「写 … 失败（权限不足？）」 | 不是 root | 用设置页（自动 pkexec）或 `sudo` |
| 「没有可回滚的更新」 | 没装过 / 备份被清 | — |
| 装完版本没变 | 包内 manifest 的 `version` 和文件名不一致 | 检查打包参数 |
| 有更新但安装按钮不出现 | 盘上的包不是清单里这一版 | 重新「下载更新」 |

体检一把：

```bash
aqua-doctor          # curl/tar、/etc/aqua-build、更新服务器、回滚目录
```

---

## 16. 测试

```bash
cargo test -p aqua-shell update::
```

覆盖点（14 个用例）：

- sha256 标准向量与文件版本一致性；
- 版本按数值比较（`9 < 10`、`0.9.0 < 0.10.0`、`167rc1 < 167`）；
- 清单解析与校验（缺字段、错格式、哈希格式）；
- 通道过滤 + `min_version` 阻断；
- 安装 → 备份 → 覆盖 → 回滚（真打 tar.gz 跑整条链）；
- 下载校验失败删半包、不残留 `.part`；
- 版本号拼路径不能穿越目录；
- 镜像前缀只套一次、相对地址保留前缀、设置页草稿/配置都套前缀。

---

## 17. 已知边界

- **没有签名**：清单和 sha256 同源，完整性靠 HTTPS + 哈希；仓库被篡改则整条链失效。
- **不覆盖 apt 范围**：内核、initrd、Debian 包升级仍走 `apt` / 重装 ISO。
- **发布是手动一步**：仓库没有 CI（无 `.github`），发版要在构建机上跑 `publish-update.sh`。
- **旧镜像收不到**：本次改动之前构建的镜像 `manifest_url` 为空，需要手动填或重装。
- **没有自动安装**：检查到新版本只会在设置页显示，下载和安装都要用户点。
- **没有跨代校验**：发布脚本目前不写 `min_version`，任何旧版本都能在线升；需要拦截时手写该字段。
