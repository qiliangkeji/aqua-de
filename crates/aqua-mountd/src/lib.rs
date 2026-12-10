//! 可移动介质的自动挂载策略。
//!
//! 这里只放**不碰系统调用**的纯逻辑：解析 `lsblk -P`、判断哪些设备该挂、
//! 挂到哪个目录、什么时候该卸。真正的 `mount(8)` / `umount(8)` 在
//! `main.rs` 的 Linux 分支里跑，单元测试在 Windows 上也能覆盖全部决策。
//!
//! 设计口径和 udisks2 一致：只碰**可移动**设备（U 盘、光盘、SD 卡），
//! 只挂有文件系统的分区，已经挂着的（live 介质、用户手工挂的）一律不动；
//! 用户主动卸掉之后不能下一轮又挂回去，要等设备拔掉再插。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 启动介质（ISO 的 `-V` 卷标）不是「外接盘」：它是这台机器自己的安装盘，
/// 挂出来只会在 Finder 侧栏多一个假的 AQUA_DE 卷。`mk-iso.sh` 里的 `-V` 必须一致。
pub const LIVE_MEDIUM_LABEL: &str = "AQUA_DE";

/// 这些文件系统不自动挂：挂上去也没法当普通目录用，或者根本不该由桌面碰。
pub const SKIP_FSTYPES: &[&str] = &[
    "",
    "swap",
    "crypto_LUKS",
    "LVM2_member",
    "linux_raid_member",
    "zfs_member",
    "bcache",
    "DM_snapshot",
    "squashfs",
];

/// `lsblk -P -b -o NAME,TYPE,FSTYPE,LABEL,UUID,RM,MOUNTPOINT,SIZE` 的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub kind: String,
    pub fstype: String,
    pub label: String,
    pub uuid: String,
    pub removable: bool,
    pub mountpoint: String,
    pub size: u64,
}

impl Device {
    /// 设备的稳定身份。用 UUID 而不是设备名：同一个 U 盘换口会从 `sdb1`
    /// 变成 `sdc1`，UUID 不变；反过来，同一个读卡器换卡时 UUID 变了，
    /// 应该当成一块新盘重新挂。
    pub fn key(&self) -> String {
        if !self.uuid.is_empty() {
            format!("uuid:{}", self.uuid)
        } else {
            format!("dev:{}:{}", self.name, self.size)
        }
    }

    /// 是不是「可移动、有文件系统、能挂」的设备。挂载点状态另算：
    /// live 介质也满足这里，但它已经挂在 `/run/live/medium`，由调用方跳过。
    pub fn is_mountable(&self) -> bool {
        matches!(self.kind.as_str(), "part" | "disk" | "rom")
            && self.removable
            && !SKIP_FSTYPES.contains(&self.fstype.as_str())
            && !(self.fstype == "iso9660" && self.label == LIVE_MEDIUM_LABEL)
    }

    /// 挂载点最后一段：优先卷标，没有卷标用 UUID 前 8 位，再没有用设备名。
    pub fn default_label(&self) -> String {
        let raw = if !self.label.trim().is_empty() {
            self.label.trim()
        } else if !self.uuid.is_empty() {
            &self.uuid[..self.uuid.len().min(8)]
        } else {
            &self.name
        };
        sanitize_label(raw, &self.name)
    }

    /// `mount -o` 的参数。`users` 让普通用户也能 `umount`（Finder 的「推出」
    /// 按钮就是普通用户身份跑的），后面再跟 `exec` 把 `users` 隐含的
    /// `noexec` 顶掉——U 盘上的 AppImage / 脚本仍然要能运行。
    pub fn mount_options(&self, uid: u32, gid: u32) -> String {
        let mut opts: Vec<String> = vec![
            "noatime".into(),
            "nosuid".into(),
            "nodev".into(),
            "users".into(),
            "exec".into(),
        ];
        match self.fstype.as_str() {
            "vfat" => {
                opts.push(format!("uid={uid}"));
                opts.push(format!("gid={gid}"));
                opts.push("umask=0022".into());
                opts.push("utf8".into());
            }
            "exfat" | "ntfs" | "ntfs3" => {
                opts.push(format!("uid={uid}"));
                opts.push(format!("gid={gid}"));
                opts.push("umask=0022".into());
            }
            // 光盘只能读；其余按读写挂，失败时 main 会退回只读再试一次。
            "iso9660" | "udf" => opts.push("ro".into()),
            _ => opts.push("rw".into()),
        }
        opts.join(",")
    }
}

/// 卷标 → 目录名。只挡路径分隔符和控制字符；空格、中文都保留
/// （macOS 的 `/Volumes/我的 U 盘` 就是这样）。
pub fn sanitize_label(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '/' || ch == '\\' || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let out = out.trim().trim_matches('.').trim();
    // 文件系统名上限 255 字节，这里留足余量，也避免超长卷标撑爆路径。
    let mut out: String = out.chars().take(64).collect();
    if out.is_empty() || out == "." || out == ".." {
        out = sanitize_label(fallback, "volume");
    }
    out
}

/// 解析 `lsblk -P`。值里可能有空格（卷标），`lsblk` 用 `\x20` 之类转义。
pub fn parse_lsblk(text: &str) -> Vec<Device> {
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<Device> {
    let pairs = parse_pairs(line);
    let get = |key: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    let name = get("NAME");
    if name.is_empty() {
        return None;
    }
    Some(Device {
        name: name.to_string(),
        kind: get("TYPE").to_string(),
        fstype: get("FSTYPE").to_string(),
        label: get("LABEL").to_string(),
        uuid: get("UUID").to_string(),
        removable: matches!(get("RM"), "1" | "true" | "yes"),
        mountpoint: get("MOUNTPOINT").to_string(),
        size: get("SIZE").parse().unwrap_or(0),
    })
}

/// `KEY="value" KEY2="value2"` → 键值对。只处理 `lsblk -P` 会吐的转义。
fn parse_pairs(line: &str) -> Vec<(String, String)> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key = line[key_start..i].to_string();
        i += 1; // '='
        if i >= bytes.len() || bytes[i] != b'"' {
            break;
        }
        i += 1;
        let mut value = String::new();
        while i < bytes.len() {
            match bytes[i] {
                b'"' => {
                    i += 1;
                    break;
                }
                b'\\' => {
                    i += 1;
                    if i >= bytes.len() {
                        break;
                    }
                    match bytes[i] {
                        b'x' if i + 2 < bytes.len() => {
                            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                                value.push(byte as char);
                                i += 3;
                            } else {
                                value.push('x');
                                i += 1;
                            }
                        }
                        b'n' => {
                            value.push('\n');
                            i += 1;
                        }
                        b't' => {
                            value.push('\t');
                            i += 1;
                        }
                        b'r' => {
                            value.push('\r');
                            i += 1;
                        }
                        other => {
                            value.push(other as char);
                            i += 1;
                        }
                    }
                }
                _ => {
                    let Some(ch) = line[i..].chars().next() else {
                        break;
                    };
                    value.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
        out.push((key, value));
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountRequest {
    pub device: Device,
    pub dir: PathBuf,
}

#[derive(Debug, Default, Clone)]
pub struct Plan {
    pub mounts: Vec<MountRequest>,
    pub unmounts: Vec<PathBuf>,
    /// 用户主动卸掉后留下的空目录，顺手收掉，Finder 侧栏才不会继续列着
    pub cleanup: Vec<PathBuf>,
}

/// 守护进程的决策状态：挂过谁、用户主动卸过谁。
#[derive(Debug, Default)]
pub struct Mounter {
    tracked: BTreeMap<String, PathBuf>,
    ignored: BTreeSet<String>,
}

impl Mounter {
    pub fn tracked(&self) -> &BTreeMap<String, PathBuf> {
        &self.tracked
    }

    /// 挂载失败时把设备从「已挂」里摘掉，下一轮还会再试。
    pub fn forget(&mut self, key: &str) {
        self.tracked.remove(key);
    }

    /// 比较「上一轮挂的」和「这一轮看到的」，给出要挂 / 要卸的清单。
    ///
    /// `mounted` 是 `/proc/mounts` 里的挂载点全集。没有它分不清
    /// 「设备还在、用户主动卸了」和「设备已经拔了」：前者不能重挂，
    /// 后者要把残留目录收掉。
    pub fn observe(&mut self, devices: &[Device], mounted: &[String], base: &Path) -> Plan {
        let mounted_set: BTreeSet<PathBuf> = mounted.iter().map(PathBuf::from).collect();
        let present: BTreeMap<String, &Device> = devices
            .iter()
            .filter(|device| device.is_mountable())
            .map(|device| (device.key(), device))
            .collect();

        // 设备拔掉之后，同一个 UUID 再插回来应该重新挂：忽略名单里只保留仍在场的。
        self.ignored.retain(|key| present.contains_key(key));

        // 守护进程重启 / 上一版挂的盘：lsblk 已经告诉我们它挂在哪，接管即可。
        for (key, device) in &present {
            let mountpoint = device.mountpoint.trim();
            if mountpoint.is_empty() {
                continue;
            }
            let path = PathBuf::from(mountpoint);
            if path.starts_with(base) {
                self.tracked.entry(key.clone()).or_insert(path);
            }
        }

        let mut unmounts = Vec::new();
        let mut cleanup = Vec::new();
        let snapshot: Vec<(String, PathBuf)> = self
            .tracked
            .iter()
            .map(|(key, dir)| (key.clone(), dir.clone()))
            .collect();
        for (key, dir) in snapshot {
            if !present.contains_key(&key) {
                // 设备没了：还挂着就卸，目录里的内容只可能是已经失效的句柄。
                if mounted_set.contains(&dir) {
                    unmounts.push(dir);
                }
                self.tracked.remove(&key);
            } else if !mounted_set.contains(&dir) {
                // 设备还在、挂载点没了 = 用户自己卸的（Finder / umount）。
                // 记下来，别下一轮又挂回去；拔掉重插时 key 会从忽略名单里清掉。
                self.tracked.remove(&key);
                self.ignored.insert(key);
                cleanup.push(dir);
            }
        }

        let mut reserved = mounted_set;
        let mut mounts = Vec::new();
        for (key, device) in &present {
            if self.tracked.contains_key(key) || self.ignored.contains(key) {
                continue;
            }
            // 已经挂在别处（live 介质 / 用户手工 mount）就不碰。
            if !device.mountpoint.trim().is_empty() {
                continue;
            }
            let dir = unique_dir(base, &device.default_label(), &reserved);
            reserved.insert(dir.clone());
            self.tracked.insert(key.clone(), dir.clone());
            mounts.push(MountRequest {
                device: (*device).clone(),
                dir,
            });
        }

        Plan {
            mounts,
            unmounts,
            cleanup,
        }
    }
}

/// 同名卷标（两个都叫 `USB`）不能挂到同一个目录里：后挂的会把前一个盖住。
fn unique_dir(base: &Path, label: &str, reserved: &BTreeSet<PathBuf>) -> PathBuf {
    let first = base.join(label);
    if !reserved.contains(&first) {
        return first;
    }
    for n in 1..1000 {
        let candidate = base.join(format!("{label}-{n}"));
        if !reserved.contains(&candidate) {
            return candidate;
        }
    }
    base.join(format!("{label}-{}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, kind: &str, fstype: &str, label: &str, rm: bool) -> Device {
        Device {
            name: name.into(),
            kind: kind.into(),
            fstype: fstype.into(),
            label: label.into(),
            uuid: format!("uuid-{name}"),
            removable: rm,
            mountpoint: String::new(),
            size: 1024,
        }
    }

    #[test]
    fn parses_lsblk_pairs_with_spaces_and_escapes() {
        let text = r#"NAME="sdb1" TYPE="part" FSTYPE="vfat" LABEL="My\x20Disk" UUID="1234-ABCD" RM="1" MOUNTPOINT="" SIZE="15728640"
NAME="sr0" TYPE="rom" FSTYPE="iso9660" LABEL="AQUA_DE" UUID="" RM="1" MOUNTPOINT="/run/live/medium" SIZE="1395523584"
"#;
        let devices = parse_lsblk(text);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].label, "My Disk");
        assert!(devices[0].removable);
        assert_eq!(devices[0].size, 15_728_640);
        assert_eq!(devices[1].mountpoint, "/run/live/medium");
        assert!(!devices[1].uuid.contains(' '));
    }

    #[test]
    fn skips_internal_disks_and_luks() {
        let devices = vec![
            dev("sda1", "part", "ext4", "root", false),
            dev("sdb1", "part", "crypto_LUKS", "secret", true),
            dev("sdc1", "part", "vfat", "USB", true),
        ];
        assert!(!devices[0].is_mountable());
        assert!(!devices[1].is_mountable());
        assert!(devices[2].is_mountable());
    }

    #[test]
    fn skips_the_live_medium() {
        let mut live = dev("sr0", "rom", "iso9660", "AQUA_DE", true);
        live.uuid.clear();
        assert!(!live.is_mountable());
        let data = dev("sr1", "rom", "iso9660", "AQUA_DATA", true);
        assert!(data.is_mountable());
    }

    #[test]
    fn mounts_removable_partition_at_its_label() {
        let mut mounter = Mounter::default();
        let plan = mounter.observe(
            &[dev("sdb1", "part", "vfat", "USB", true)],
            &[],
            Path::new("/run/media/aqua"),
        );
        assert_eq!(plan.mounts.len(), 1);
        assert_eq!(plan.mounts[0].dir, Path::new("/run/media/aqua/USB"));
        assert!(plan.mounts[0].device.mount_options(1000, 1000).contains("uid=1000"));
        assert!(plan.unmounts.is_empty());
    }

    #[test]
    fn leaves_already_mounted_media_alone() {
        let mut live = dev("sr0", "rom", "iso9660", "AQUA_DE", true);
        live.mountpoint = "/run/live/medium".into();
        let mut mounter = Mounter::default();
        let plan = mounter.observe(&[live], &["/run/live/medium".into()], Path::new("/run/media/aqua"));
        assert!(plan.mounts.is_empty());
        assert!(plan.unmounts.is_empty());
    }

    #[test]
    fn does_not_remount_after_the_user_unmounts() {
        let usb = dev("sdb1", "part", "vfat", "USB", true);
        let mut mounter = Mounter::default();
        let first = mounter.observe(&[usb.clone()], &[], Path::new("/run/media/aqua"));
        assert_eq!(first.mounts.len(), 1);
        let dir = first.mounts[0].dir.clone();

        // 第二轮：挂载点出现在 /proc/mounts，什么都不做。
        let quiet = mounter.observe(
            &[usb.clone()],
            &[dir.to_string_lossy().into_owned()],
            Path::new("/run/media/aqua"),
        );
        assert!(quiet.mounts.is_empty() && quiet.unmounts.is_empty());

        // 用户 umount 了：设备还在、挂载点没了。不能重挂。
        let ejected = mounter.observe(&[usb.clone()], &[], Path::new("/run/media/aqua"));
        assert!(ejected.mounts.is_empty());
        assert!(ejected.unmounts.is_empty());
        assert_eq!(ejected.cleanup, vec![dir.clone()]);

        // 再插一次（设备消失一轮）之后才允许重挂。
        mounter.observe(&[], &[], Path::new("/run/media/aqua"));
        let again = mounter.observe(&[usb], &[], Path::new("/run/media/aqua"));
        assert_eq!(again.mounts.len(), 1);
    }

    #[test]
    fn unmounts_when_the_device_disappears() {
        let usb = dev("sdb1", "part", "vfat", "USB", true);
        let mut mounter = Mounter::default();
        let first = mounter.observe(&[usb], &[], Path::new("/run/media/aqua"));
        let dir = first.mounts[0].dir.clone();
        let gone = mounter.observe(&[], &[dir.to_string_lossy().into_owned()], Path::new("/run/media/aqua"));
        assert_eq!(gone.unmounts, vec![dir]);
    }

    #[test]
    fn dedupes_two_volumes_with_the_same_label() {
        let mut a = dev("sdb1", "part", "vfat", "USB", true);
        a.uuid = "A".into();
        let mut b = dev("sdc1", "part", "vfat", "USB", true);
        b.uuid = "B".into();
        let mut mounter = Mounter::default();
        let plan = mounter.observe(&[a, b], &[], Path::new("/run/media/aqua"));
        assert_eq!(plan.mounts.len(), 2);
        assert_eq!(plan.mounts[0].dir, Path::new("/run/media/aqua/USB"));
        assert_eq!(plan.mounts[1].dir, Path::new("/run/media/aqua/USB-1"));
    }

    #[test]
    fn label_falls_back_to_uuid_then_device_name() {
        let mut no_label = dev("sdb1", "part", "vfat", "", true);
        no_label.uuid = "1234-ABCD-9999".into();
        assert_eq!(no_label.default_label(), "1234-ABC");

        let mut nothing = dev("sdd1", "part", "vfat", "", true);
        nothing.uuid.clear();
        assert_eq!(nothing.default_label(), "sdd1");

        let mut slash = dev("sde1", "part", "vfat", "a/b", true);
        slash.uuid.clear();
        assert_eq!(slash.default_label(), "a_b");
    }
}
