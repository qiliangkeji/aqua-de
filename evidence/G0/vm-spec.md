# G0 虚拟机规格

采集时间：2026-12-14（`vmrun -T ws list` 运行中 1 台：`C:\aqua-fbsd\aqua-fbsd.vmx`）

## 宿主

- Windows 10/11 桌面，VMware Workstation（`D:\VMware Workstation\vmrun.exe`）
- 虚拟机目录 `C:\aqua-fbsd`，串口日志 `C:\aqua-fbsd\serial0.log`

## 虚机配置（取自 .vmx）

| 项 | 值 |
| --- | --- |
| displayName | aqua-fbsd |
| guestOS | freebsd-64 |
| firmware | bios |
| memsize | 6144 MB |
| numvcpus | 4 |
| scsi0.virtualDev | lsilogic |
| ethernet0.virtualDev | e1000 |
| ethernet0.connectionType | nat（vmnet8） |
| ethernet0.address | 00:0c:29:4b:cd:74 |
| serial0 | file → `C:\aqua-fbsd\serial0.log` |

## 网络

- guest IPv4 `192.168.74.137/24`，网关 vmnet8，SSH 22 可达
- 安装介质：FreeBSD 15.1-RELEASE amd64 `disc1.iso`（安装后已删除以腾磁盘，可用 `patch_iso.py` 重新生成）

## 快照

- 现存：`g0-spec`、`g1-installed`、`g7-services`
- 已拍后删：`g5-niri`、`g6-shell`（C: 空间不足，删除事实记入 G5/G6 的 `snapshot.txt` 与 `REPORT.md`）