//! 假鼠标：用 `zwlr_virtual_pointer_v1` 把光标挪到指定位置（可选点一下）。
//!
//! headless sway 没有真实输入设备，`wl_seat` 的能力是空的，客户端根本拿不到
//! `wl_pointer`；所以做输入测试时得自己当一次「输入设备」。
//!
//! ```sh
//! vcursor move 100 20 # 光标移到 (100,20)
//! vcursor click 640 160 # 移过去并点一下左键
//! ```
//!
//! 每次调用是一个独立客户端，光标位置存在合成器里，会跨进程保持。

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("vcursor 只在 Linux 上有意义");
}

#[cfg(target_os = "linux")]
fn main() {
    run();
}

#[cfg(target_os = "linux")]
fn run() {
    use std::time::{Duration, Instant};

    use smithay_client_toolkit::{
        globals::GlobalData,
        registry::{ProvidesRegistryState, RegistryState},
        registry_handlers,
    };
    use wayland_client::{
        Connection, Dispatch, Proxy, QueueHandle, globals::registry_queue_init,
        protocol::wl_pointer,
    };
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
        zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };

    struct State {
        registry: RegistryState,
    }

    impl ProvidesRegistryState for State {
        fn registry(&mut self) -> &mut RegistryState {
            &mut self.registry
        }

        registry_handlers![,];
    }

    impl Dispatch<ZwlrVirtualPointerManagerV1, GlobalData, State> for State {
        fn event(
            _state: &mut State,
            _proxy: &ZwlrVirtualPointerManagerV1,
            _event: <ZwlrVirtualPointerManagerV1 as Proxy>::Event,
            _data: &GlobalData,
            _conn: &Connection,
            _qh: &QueueHandle<State>,
        ) {
            unreachable!("manager 没有事件")
        }
    }

    impl Dispatch<ZwlrVirtualPointerV1, GlobalData, State> for State {
        fn event(
            _state: &mut State,
            _proxy: &ZwlrVirtualPointerV1,
            _event: <ZwlrVirtualPointerV1 as Proxy>::Event,
            _data: &GlobalData,
            _conn: &Connection,
            _qh: &QueueHandle<State>,
        ) {
            unreachable!("virtual pointer 没有事件")
        }
    }

    smithay_client_toolkit::delegate_registry!(State);

    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("");

    // 一条命令里做完整个序列：虚拟指针一旦断开，sway 会把光标收回，
    // 所以「多次调用」和「一次调用多个动作」的语义并不一样。
    let steps: Vec<(&str, u32, u32)> = match command {
        "script" => vec![
            ("move", 100, 20),
            ("move", 600, 20),
            ("move", 640, 160),
            ("click", 640, 160),
        ],
        "move" | "click" => {
            let x = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            let y = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
            vec![(command, x, y)]
        }
        _ => {
            println!("用法: vcursor <move|click|script> [x y]");
            std::process::exit(2);
        }
    };

    // 绝对坐标的「量程」：必须等于输出尺寸，否则 sway 会按比例缩放
    // （给 4096 的话，移到 x=100 会被换算成 100/4096*1280 = 31.25）
    let extent = std::env::var("VCURSOR_EXTENT")
        .ok()
        .and_then(|value| {
            let (w, h) = value.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1280, 720));

    let conn = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(err) => {
            println!("连不上合成器: {err}");
            std::process::exit(2);
        }
    };
    let (globals, mut queue) = registry_queue_init::<State>(&conn).expect("初始化 globals");
    let qh = queue.handle();

    let registry = RegistryState::new(&globals);
    let mut state = State { registry };

    let manager: ZwlrVirtualPointerManagerV1 = match globals.bind(&qh, 1..=2, GlobalData) {
        Ok(manager) => manager,
        Err(err) => {
            println!("这个合成器不支持 zwlr_virtual_pointer: {err}");
            std::process::exit(2);
        }
    };

    let pointer = manager.create_virtual_pointer(None, &qh, GlobalData);

    // 时间戳只要单调递增就行，合成器只是转发
    let start = Instant::now();
    let now = || start.elapsed().as_millis() as u32;

    for (action, x, y) in &steps {
        pointer.motion_absolute(now(), *x, *y, extent.0, extent.1);
        pointer.frame();
        conn.flush().expect("flush");
        println!("{action} → ({x}, {y})");
        std::thread::sleep(Duration::from_millis(300));

        if *action == "click" {
            pointer.button(now(), 0x110, wl_pointer::ButtonState::Pressed);
            pointer.frame();
            conn.flush().expect("flush");
            std::thread::sleep(Duration::from_millis(60));
            pointer.button(now(), 0x110, wl_pointer::ButtonState::Released);
            pointer.frame();
            conn.flush().expect("flush");
        }
    }

    // 多留一会儿：光标位置和虚拟指针都还活着，事件才有机会派发到目标客户端
    std::thread::sleep(Duration::from_millis(800));
    let _ = queue.dispatch_pending(&mut state);
    println!("done");
}
