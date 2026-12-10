//! `aqua-uinject` 的入口：Linux 上开 `/dev/uinput`，其它平台只打印用法。
//!
//! 设备建立后**必须等一会儿**再发事件：libinput 是在 udev 设备节点出现后
//! 异步枚举的，创建完立刻发按键，事件会落在「还没有客户端认领」的空档里，
//! 现象就是「命令返回 0，桌面毫无反应」。经验值 250ms 足够；验收脚本还会
//! 再等 600ms 读状态。

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match aqua_uinject::parse(&args) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };

    #[cfg(target_os = "linux")]
    {
        match linux::run(command) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("aqua-uinject: {err}");
                ExitCode::from(1)
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = command;
        eprintln!("aqua-uinject 只在 Linux 上可用（需要 /dev/uinput）");
        ExitCode::from(1)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::CString;
    use std::io;
    use std::os::unix::io::RawFd;
    use std::thread::sleep;
    use std::time::Duration;

    use aqua_uinject::{Command, Kind};

    // 这些数字来自 `<linux/uinput.h>`；构建机 chroot 里用 gcc 打印核对过：
    // EVBIT=0x40045564 KEYBIT=…65 RELBIT=…66 DEVSETUP=0x405c5503
    // CREATE=0x5501 DESTROY=0x5502 setup=92B event=24B。
    const UI_SET_EVBIT: u64 = 0x4004_5564;
    const UI_SET_KEYBIT: u64 = 0x4004_5565;
    const UI_SET_RELBIT: u64 = 0x4004_5566;
    const UI_DEV_SETUP: u64 = 0x405C_5503;
    const UI_DEV_CREATE: u64 = 0x5501;
    const UI_DEV_DESTROY: u64 = 0x5502;

    const EV_SYN: u16 = 0;
    const EV_KEY: u16 = 1;
    const EV_REL: u16 = 2;
    const SYN_REPORT: u16 = 0;
    const REL_X: u16 = 0;
    const REL_Y: u16 = 1;
    const BTN_LEFT: u16 = 0x110; // 272
    const BTN_RIGHT: u16 = 0x111; // 273

    const O_WRONLY: i32 = 1;
    const O_NONBLOCK: i32 = 0o4000;

    #[repr(C)]
    struct InputId {
        bustype: u16,
        vendor: u16,
        product: u16,
        version: u16,
    }

    #[repr(C)]
    struct UinputSetup {
        id: InputId,
        name: [u8; 80],
        ff_effects_max: u32,
    }

    // 用 `link_name` 另起 Rust 名字：直接声明成 `write` 会和 std 自带的
    // `write` 运行时符号重名，rustc 会报 suspicious_runtime_symbol_definitions。
    unsafe extern "C" {
        #[link_name = "open"]
        fn sys_open(path: *const std::os::raw::c_char, flags: i32, ...) -> i32;
        #[link_name = "ioctl"]
        fn sys_ioctl(fd: i32, request: u64, ...) -> i32;
        #[link_name = "write"]
        fn sys_write(fd: i32, buf: *const std::os::raw::c_void, count: usize) -> isize;
        #[link_name = "close"]
        fn sys_close(fd: i32) -> i32;
    }

    struct Device {
        fd: RawFd,
    }

    impl Drop for Device {
        fn drop(&mut self) {
            unsafe {
                let _ = sys_ioctl(self.fd, UI_DEV_DESTROY);
                let _ = sys_close(self.fd);
            }
        }
    }

    fn open_uinput() -> io::Result<RawFd> {
        let path = CString::new("/dev/uinput").expect("静态路径");
        let fd = unsafe { sys_open(path.as_ptr(), O_WRONLY | O_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }

    fn set_bit(fd: RawFd, request: u64, bit: u16) -> io::Result<()> {
        if unsafe { sys_ioctl(fd, request, bit as u64) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn create(kind: Kind) -> io::Result<Device> {
        let fd = open_uinput()?;
        let name = match kind {
            Kind::Keyboard => "aqua-verify virtual keyboard",
            Kind::Pointer => "aqua-verify virtual pointer",
        };

        let setup = UinputSetup {
            id: InputId {
                // BUS_USB：libinput 对 USB 设备走正常规则；BUS_VIRTUAL 会被
                // 部分桌面标成「虚拟机设备」并跳过加速/手势，反而不像物理键盘。
                bustype: 0x0003,
                vendor: 0x1d6b,
                product: 0x0104,
                version: 1,
            },
            name: {
                let mut bytes = [0u8; 80];
                let source = name.as_bytes();
                let len = source.len().min(bytes.len() - 1);
                bytes[..len].copy_from_slice(&source[..len]);
                bytes
            },
            ff_effects_max: 0,
        };

        set_bit(fd, UI_SET_EVBIT, EV_SYN)?;
        match kind {
            Kind::Keyboard => {
                set_bit(fd, UI_SET_EVBIT, EV_KEY)?;
                for code in [1u16, 15, 28, 57, 113, 114, 115, 224, 225] {
                    set_bit(fd, UI_SET_KEYBIT, code)?;
                }
            }
            Kind::Pointer => {
                set_bit(fd, UI_SET_EVBIT, EV_KEY)?;
                set_bit(fd, UI_SET_EVBIT, EV_REL)?;
                set_bit(fd, UI_SET_KEYBIT, BTN_LEFT)?;
                set_bit(fd, UI_SET_KEYBIT, BTN_RIGHT)?;
                set_bit(fd, UI_SET_RELBIT, REL_X)?;
                set_bit(fd, UI_SET_RELBIT, REL_Y)?;
            }
        }

        let setup_ptr = &setup as *const UinputSetup as *const std::ffi::c_void;
        if unsafe { sys_ioctl(fd, UI_DEV_SETUP, setup_ptr) } < 0 {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = sys_close(fd);
            }
            return Err(err);
        }
        if unsafe { sys_ioctl(fd, UI_DEV_CREATE) } < 0 {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = sys_close(fd);
            }
            return Err(err);
        }

        // 等 udev/libinput 枚举到这块设备；见文件头。
        sleep(Duration::from_millis(250));
        Ok(Device { fd })
    }

    fn emit(device: &Device, kind: u16, code: u16, value: i32) -> io::Result<()> {
        // struct input_event（x86_64）：timeval（两个 i64）+ type u16 + code u16 + value i32 = 24B。
        // 时间戳留 0 由内核补，正好省掉 clock_gettime。
        let mut raw = [0u8; 24];
        raw[16..18].copy_from_slice(&kind.to_ne_bytes());
        raw[18..20].copy_from_slice(&code.to_ne_bytes());
        raw[20..24].copy_from_slice(&value.to_ne_bytes());
        let written =
            unsafe { sys_write(device.fd, raw.as_ptr() as *const std::os::raw::c_void, raw.len()) };
        if written < 0 {
            return Err(io::Error::last_os_error());
        }
        if written as usize != raw.len() {
            return Err(io::Error::other(format!(
                "input_event 只写入 {written}/{} 字节",
                raw.len()
            )));
        }
        Ok(())
    }

    fn sync(device: &Device) -> io::Result<()> {
        emit(device, EV_SYN, SYN_REPORT, 0)
    }

    pub fn run(command: Command) -> io::Result<()> {
        match command {
            Command::Key(code) => {
                let device = create(Kind::Keyboard)?;
                emit(&device, EV_KEY, code, 1)?;
                sync(&device)?;
                sleep(Duration::from_millis(40));
                emit(&device, EV_KEY, code, 0)?;
                sync(&device)?;
                sleep(Duration::from_millis(120));
            }
            Command::Move(dx, dy) => {
                let device = create(Kind::Pointer)?;
                // 分小步发：一次发 1000px 会被 libinput 的取整/合并吞掉一部分，
                // 分步后与真实鼠标的移动序列形状一致。
                let steps = ((dx.unsigned_abs().max(dy.unsigned_abs()) / 12).max(1)) as i32;
                for _ in 0..steps {
                    let sx = dx / steps;
                    let sy = dy / steps;
                    if sx != 0 {
                        emit(&device, EV_REL, REL_X, sx)?;
                    }
                    if sy != 0 {
                        emit(&device, EV_REL, REL_Y, sy)?;
                    }
                    sync(&device)?;
                    sleep(Duration::from_millis(8));
                }
                // 余数补齐，保证总位移精确等于请求值。
                let rest_x = dx - (dx / steps) * steps;
                let rest_y = dy - (dy / steps) * steps;
                if rest_x != 0 {
                    emit(&device, EV_REL, REL_X, rest_x)?;
                }
                if rest_y != 0 {
                    emit(&device, EV_REL, REL_Y, rest_y)?;
                }
                sync(&device)?;
                sleep(Duration::from_millis(120));
            }
            Command::Click { right } => {
                let device = create(Kind::Pointer)?;
                let button = if right { BTN_RIGHT } else { BTN_LEFT };
                emit(&device, EV_KEY, button, 1)?;
                sync(&device)?;
                sleep(Duration::from_millis(45));
                emit(&device, EV_KEY, button, 0)?;
                sync(&device)?;
                sleep(Duration::from_millis(120));
            }
        }
        Ok(())
    }
}
