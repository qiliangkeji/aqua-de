//! 文件权限与属主：Finder「显示简介」里「共享与权限」那一块。
//!
//! 边界：
//! - **权限位可改**：`chmod` 的语义，走 `fs::set_permissions`；
//! - **属主只读**：`chown` 要 root，普通用户改了必然 EPERM；真能改的时候那是
//!   安装器 / 管理员工具的活，放在文件管理器里只会让人以为「已经换属主了」；
//! - **共享开关不做**：那要 Samba / AFP 守护进程，属于子系统，不是外壳里的事。
//!
//! 三档访问权限和 macOS 的「读与写 / 只读 / 只写 / 无访问」对齐：改的是
//! `rw` 两位，**执行位（x）原样保留**——不然「把目录从只读改成读与写」会顺手
//! 把 `+x` 抹掉，目录当场进不去。

use std::path::Path;

/// 权限里的「谁」。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Owner,
    Group,
    Other,
}

impl Class {
    /// 这一类权限在 mode 里的位偏移
    fn shift(self) -> u32 {
        match self {
            Class::Owner => 6,
            Class::Group => 3,
            Class::Other => 0,
        }
    }
}

/// 一类主体拿到的访问级别。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    ReadWrite,
    ReadOnly,
    /// 只写：`-w-`，macOS 叫「只写（投递箱）」
    WriteOnly,
    None,
}

impl Access {
    pub const ALL: [Access; 4] = [
        Access::ReadWrite,
        Access::ReadOnly,
        Access::WriteOnly,
        Access::None,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Access::ReadWrite => crate::i18n::t("读与写", "Read & Write"),
            Access::ReadOnly => crate::i18n::t("只读", "Read only"),
            Access::WriteOnly => crate::i18n::t("只写", "Write only"),
            Access::None => crate::i18n::t("无访问", "No access"),
        }
    }

    /// `rw` 两位（执行位不在里面）
    fn bits(self) -> u32 {
        match self {
            Access::ReadWrite => 0o6,
            Access::ReadOnly => 0o4,
            Access::WriteOnly => 0o2,
            Access::None => 0o0,
        }
    }
}

/// `mode` 里这一类主体的访问级别。
pub fn access_of(mode: u32, class: Class) -> Access {
    match (mode >> class.shift()) & 0o6 {
        0o6 => Access::ReadWrite,
        0o4 => Access::ReadOnly,
        0o2 => Access::WriteOnly,
        _ => Access::None,
    }
}

/// 改一类主体的访问级别，**其它位（含执行位、setuid/sticky）原样保留**。
pub fn with_access(mode: u32, class: Class, access: Access) -> u32 {
    let mask = 0o6 << class.shift();
    (mode & !mask) | (access.bits() << class.shift())
}

/// `rwxr-xr-x` 这样的九位串（不含文件类型那一位）。
pub fn rwx(mode: u32) -> String {
    let mut text = String::with_capacity(9);
    for (bit, letter) in [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ] {
        text.push(if mode & bit != 0 { letter } else { '-' });
    }
    text
}

/// 八进制权限：一般三位（`755`），带 setuid/sticky 时四位（`1777`）。
pub fn octal(mode: u32) -> String {
    if mode & 0o7000 != 0 {
        format!("{:04o}", mode & 0o7777)
    } else {
        format!("{:03o}", mode & 0o777)
    }
}

/// 文件类型那一位（`d` / `-` / `l` …）：简介里显示成 `drwxr-xr-x`。
pub fn type_char(mode: u32) -> char {
    match mode & 0o170000 {
        0o040000 => 'd',
        0o120000 => 'l',
        0o060000 => 'b',
        0o020000 => 'c',
        0o010000 => 'p',
        0o140000 => 's',
        _ => '-',
    }
}

/// `/etc/passwd` 里 uid 对应的用户名（找不到就 `None`）。
///
/// 不做完整 NSS：`getpwuid` 要 libc，而 rootfs 里的用户在 `/etc/passwd` 里
/// 一定有；LDAP / systemd-homed 这类场景本来也不在目标里。
#[cfg_attr(not(unix), allow(dead_code))] // Windows 上没有 detail() 的 unix 分支，只剩单测在用
pub fn name_in_passwd(text: &str, uid: u32) -> Option<String> {
    name_in_id_file(text, uid)
}

/// `/etc/group` 里 gid 对应的组名。
#[cfg_attr(not(unix), allow(dead_code))]
pub fn name_in_group(text: &str, gid: u32) -> Option<String> {
    name_in_id_file(text, gid)
}

/// passwd 与 group 的格式在「第 1 列名字、第 3 列数字 id」上是一致的。
fn name_in_id_file(text: &str, id: u32) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _password = fields.next();
        let number = fields.next()?;
        if number.parse::<u32>() == Ok(id) {
            return Some(name.to_string());
        }
    }
    None
}

/// 「显示简介」要的全部权限信息（一次读齐，别在出图时每帧 stat）。
#[derive(Clone, Debug, PartialEq)]
pub struct Detail {
    /// 完整 mode（含文件类型位）
    pub mode: u32,
    /// 硬链接数
    pub links: u64,
    pub owner: String,
    pub group: String,
}

impl Detail {
    /// `drwxr-xr-x`
    pub fn text(&self) -> String {
        let mut text = String::with_capacity(10);
        text.push(type_char(self.mode));
        text.push_str(&rwx(self.mode));
        text
    }

    /// `755`
    pub fn octal(&self) -> String {
        octal(self.mode)
    }
}

/// 读一项的权限 / 属主。非 Unix 平台没有 POSIX 权限位，见下面的说明。
#[cfg(unix)]
pub fn detail(path: &Path) -> Option<Detail> {
    use std::os::unix::fs::MetadataExt;

    let meta = std::fs::metadata(path).ok()?;
    let uid = meta.uid();
    let gid = meta.gid();
    let owner = std::fs::read_to_string("/etc/passwd")
        .ok()
        .and_then(|text| name_in_passwd(&text, uid))
        .unwrap_or_else(|| uid.to_string());
    let group = std::fs::read_to_string("/etc/group")
        .ok()
        .and_then(|text| name_in_group(&text, gid))
        .unwrap_or_else(|| gid.to_string());
    Some(Detail {
        mode: meta.mode(),
        links: meta.nlink(),
        owner,
        group,
    })
}

/// Windows（开发机出图）上没有 POSIX 权限位。这里按真实的只读属性凑一份
/// 「像样的」Detail，好让简介面板在开发机上也能画出来看布局；
/// 真正跑在 rootfs 里走上面的 `cfg(unix)` 分支。`set_mode` 在这个平台上
/// 会返回不支持，面板点下去只会出错误条，不会假装改成功。
#[cfg(not(unix))]
pub fn detail(path: &Path) -> Option<Detail> {
    let meta = std::fs::metadata(path).ok()?;
    let is_dir = meta.is_dir();
    let readonly = meta.permissions().readonly();
    let mode = match (is_dir, readonly) {
        (true, false) => 0o040_755,
        (true, true) => 0o040_555,
        (false, false) => 0o100_644,
        (false, true) => 0o100_444,
    };
    Some(Detail {
        mode,
        links: 1,
        owner: std::env::var("USERNAME").unwrap_or_else(|_| "—".to_string()),
        group: "—".to_string(),
    })
}

/// 改权限位，等价于 `chmod`。
#[cfg(unix)]
pub fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o7777))
}

#[cfg(not(unix))]
pub fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "这个平台没有 POSIX 权限位",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rwx_and_octal_agree_on_a_regular_file() {
        let mode = 0o100_644;
        assert_eq!(rwx(mode), "rw-r--r--");
        assert_eq!(octal(mode), "644");
        assert_eq!(type_char(mode), '-');
        assert_eq!(type_char(0o040_755), 'd');
        assert_eq!(type_char(0o120_777), 'l');
    }

    #[test]
    fn access_reads_the_right_class() {
        let mode = 0o644;
        assert_eq!(access_of(mode, Class::Owner), Access::ReadWrite);
        assert_eq!(access_of(mode, Class::Group), Access::ReadOnly);
        assert_eq!(access_of(mode, Class::Other), Access::ReadOnly);
        assert_eq!(access_of(0o200, Class::Owner), Access::WriteOnly);
        assert_eq!(access_of(0o000, Class::Owner), Access::None);
    }

    #[test]
    fn changing_access_keeps_the_execute_bits() {
        // 目录 755 去掉「其他人读」→ 751（r-x 只剩 --x，执行位不能被顺手删掉）
        let mode = 0o040_755;
        let next = with_access(mode, Class::Other, Access::None);
        assert_eq!(next & 0o777, 0o751);
        assert_eq!(access_of(next, Class::Other), Access::None);
        // 改群组不动所有者 / 其他人
        let next = with_access(mode, Class::Group, Access::ReadWrite);
        assert_eq!(next & 0o777, 0o775);
        // setuid 这类高位也不能被抹掉（0o104755 = 普通文件 + 4755）
        let next = with_access(0o104_755, Class::Other, Access::ReadOnly);
        assert_eq!(next & 0o7000, 0o4000);
    }

    #[test]
    fn passwd_and_group_lookup_skip_comments_and_match_ids() {
        let passwd =
            "# comment\nroot:x:0:0:root:/root:/bin/sh\naqua:x:1000:1000::/home/aqua:/bin/sh\n";
        assert_eq!(name_in_passwd(passwd, 0).as_deref(), Some("root"));
        assert_eq!(name_in_passwd(passwd, 1000).as_deref(), Some("aqua"));
        assert_eq!(name_in_passwd(passwd, 4242), None);

        let group = "root:x:0:\naqua:x:1000:\nstaff:x:50:aqua\n";
        assert_eq!(name_in_group(group, 50).as_deref(), Some("staff"));
        assert_eq!(name_in_group(group, 1000).as_deref(), Some("aqua"));
        assert_eq!(name_in_group(group, 7), None);
    }

    #[test]
    fn sticky_bit_shows_up_as_four_digits() {
        assert_eq!(octal(0o041_777), "1777");
        assert_eq!(rwx(0o041_777), "rwxrwxrwx");
    }

    /// 真读真写一遍：只有 Linux（构建机）会跑，Windows 开发机没有 POSIX 位。
    #[cfg(unix)]
    #[test]
    fn detail_and_set_mode_round_trip_on_a_real_file() {
        use std::os::unix::fs::PermissionsExt;

        let path = std::env::temp_dir().join(format!("aqua-perm-{}.txt", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let before = detail(&path).expect("detail");
        assert_eq!(before.mode & 0o777, 0o644);
        assert_eq!(before.octal(), "644");
        assert_eq!(before.text(), "-rw-r--r--");
        assert!(!before.owner.is_empty(), "属主名不该是空的");

        set_mode(&path, 0o600).unwrap();
        let after = detail(&path).unwrap();
        assert_eq!(after.mode & 0o777, 0o600);
        assert_eq!(access_of(after.mode, Class::Other), Access::None);

        // 目录也要认得出来（类型位不能被当成权限位）
        let dir = std::env::temp_dir().join(format!("aqua-perm-dir-{}", std::process::id()));
        let _ = std::fs::create_dir(&dir);
        let dir_detail = detail(&dir).unwrap();
        assert_eq!(dir_detail.text().chars().next(), Some('d'));
        let _ = std::fs::remove_dir(&dir);
        let _ = std::fs::remove_file(&path);
    }
}
