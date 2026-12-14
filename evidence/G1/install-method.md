# G1 安装方法与结果

## 方法：改写 ISO 数据块做无人值守安装

VMware 的 FreeBSD 客户机用 `disc1.iso` 启动后，`bsdinstall` 会在介质根目录读取 `/etc/installerconfig`。宿主侧用 Python 脚本 `C:\aqua-fbsd\tools\patch_iso.py`（幂等重写版 `repatch.py`）直接在 ISO9660 数据区定点写入一个 `installerconfig`，内容包含：

- 整盘 GPT + `freebsd-zfs`（`/` 35G，剩余留给 swap）
- 从同一介质解包 `base/kernel` sets
- `root` 口令、`aqua` 用户（uid 1000，`wheel`）、`sshd_enable=YES`
- 主机名 `aqua-fbsd`、`vtnet`/`em0` 走 DHCP
- 安装完成自动 `reboot`

脚本只替换数据块、不改 ISO 目录结构，因此 VMware 仍按原引导记录启动；重复执行结果一致（幂等），便于重装。安装过程输出同时写串口文件 `C:\aqua-fbsd\serial0.log`，作为无 GUI 交互的旁证。

## 结果

| 项 | 值 |
| --- | --- |
| 版本 | FreeBSD 15.1-RELEASE amd64（`freebsd-version` 输出见 `system.txt`） |
| 磁盘 | 35G，ZFS 根 |
| 账号 | `root/root`、`aqua/aqua`（uid 1000） |
| 网络 | `em0` DHCP → 192.168.74.137（vmnet8 NAT） |
| 远程 | sshd 22/tcp 可用，后续所有门禁经 SSH 执行 |
| 快照 | `g1-installed` |

## 备注

- 安装介质 `C:\aqua-fbsd\aqua-install.iso`（4.29 GB）在 G6 拍快照前因 C: 空间不足删除；安装已完成，需要时用 `patch_iso.py` 重新生成。
- 无 GUI 交互路径：安装全程只依赖串口日志与 SSH，未使用 VMware 控制台点击（该路径在本机 `SetCursorPos failed`，不可用）。