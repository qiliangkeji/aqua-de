//! 电源键：没有 acpid、也没有 logind，只能自己读 `/dev/input/event*`。
//!
//! 做法是最小的 evdev：找出名字叫 "Power Button" 的设备，按 24 字节一条的
//! `input_event` 读下去，只看 `EV_KEY` / `KEY_POWER`。
//!
//! 需要 root（`/dev/input/event*` 是 0660 root:input 或 0600 root）；读不到
//! 就返回 `None`，主循环安静地不做电源键处理，而不是起来一个空转的线程。

use std::io::Read;
use std::os::fd::AsRawFd;
use tokio::sync::mpsc;

/// `KEY_POWER`（`linux/input-event-codes.h`）。
const KEY_POWER: u16 = 116;
const EV_KEY: u16 = 1;
const KEY_PRESS: i32 = 1;

/// `struct input_event` 的长度：两个 `time_t` 加 u16 + u16 + i32。
const fn event_size() -> usize {
    2 * std::mem::size_of::<libc::time_t>() + 8
}

/// `_IOC(_IOC_READ, 'E', 0x06, len)`。
const fn eviocgname(len: usize) -> libc::c_ulong {
    const IOC_READ: libc::c_ulong = 2;
    const IOC_NRSHIFT: libc::c_ulong = 0;
    const IOC_TYPESHIFT: libc::c_ulong = 8;
    const IOC_SIZESHIFT: libc::c_ulong = 16;
    const IOC_DIRSHIFT: libc::c_ulong = 30;
    (IOC_READ << IOC_DIRSHIFT)
        | ((b'E' as libc::c_ulong) << IOC_TYPESHIFT)
        | (0x06 << IOC_NRSHIFT)
        | ((len as libc::c_ulong) << IOC_SIZESHIFT)
}

fn device_name(file: &std::fs::File) -> Option<String> {
    let mut buffer = [0u8; 256];
    let result = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            eviocgname(buffer.len()),
            buffer.as_mut_ptr(),
        )
    };
    if result < 0 {
        return None;
    }
    let end = buffer.iter().position(|byte| *byte == 0).unwrap_or(0);
    Some(String::from_utf8_lossy(&buffer[..end]).to_string())
}

/// 所有名字里带 "Power Button" 的事件设备。可以看到 `PNP0C0C` 之类的
/// 多个匹配（ACPI 电源键 + 某些键盘自带的），全都读。
fn power_devices() -> Vec<(std::fs::File, String)> {
    let mut devices = Vec::new();
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return devices;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("event") {
            continue;
        }
        let Ok(file) = std::fs::File::open(entry.path()) else {
            continue;
        };
        if let Some(device) = device_name(&file)
            && device.contains("Power Button")
        {
            devices.push((file, device));
        }
    }
    devices
}

/// 启动读键线程；`None` = 这台机器没有可读的电源键设备。
pub fn power_button() -> Option<mpsc::Receiver<bool>> {
    let devices = power_devices();
    if devices.is_empty() {
        eprintln!("aqua-logind: 没有找到 Power Button 设备，电源键交给内核处理");
        return None;
    }
    let (tx, rx) = mpsc::channel(8);
    for (mut file, name) in devices {
        eprintln!("aqua-logind: 监听电源键 {name}");
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 64];
            let size = event_size();
            loop {
                match file.read_exact(&mut buffer[..size]) {
                    Ok(()) => {}
                    // 设备被拔掉/挂起时 read 会返回错误；这种情况下线程退出，
                    // 别 busy-loop 把 CPU 烧了。
                    Err(_) => return,
                }
                let Some(event) = parse_event(&buffer[..size]) else {
                    continue;
                };
                if event {
                    if tx.blocking_send(true).is_err() {
                        return;
                    }
                }
            }
        });
    }
    Some(rx)
}

/// 一条 `input_event` → 是不是「电源键按下」。
fn parse_event(bytes: &[u8]) -> Option<bool> {
    let offset = bytes.len().checked_sub(8)?;
    let kind = u16::from_ne_bytes([bytes[offset], bytes[offset + 1]]);
    let code = u16::from_ne_bytes([bytes[offset + 2], bytes[offset + 3]]);
    let value = i32::from_ne_bytes([
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ]);
    if kind == EV_KEY && code == KEY_POWER {
        return Some(value == KEY_PRESS);
    }
    // 不是电源键的事件也要回到循环里继续读，用 false 表示「无关」。
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: u16, code: u16, value: i32) -> Vec<u8> {
        let mut bytes = vec![0u8; event_size()];
        let offset = event_size() - 8;
        bytes[offset..offset + 2].copy_from_slice(&kind.to_ne_bytes());
        bytes[offset + 2..offset + 4].copy_from_slice(&code.to_ne_bytes());
        bytes[offset + 4..offset + 8].copy_from_slice(&value.to_ne_bytes());
        bytes
    }

    #[test]
    fn recognises_power_key_press_only() {
        assert_eq!(parse_event(&event(EV_KEY, KEY_POWER, 1)), Some(true));
        assert_eq!(parse_event(&event(EV_KEY, KEY_POWER, 0)), Some(false));
    }

    #[test]
    fn ignores_other_keys_and_events() {
        assert_eq!(parse_event(&event(EV_KEY, 30, 1)), Some(false)); // KEY_A
        assert_eq!(parse_event(&event(0, 0, 0)), Some(false)); // EV_SYN
        assert_eq!(parse_event(&[0u8; 4]), None);
    }
}
