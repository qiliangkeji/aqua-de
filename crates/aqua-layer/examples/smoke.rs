//! 真机冒烟：连一个真实（可以是 headless）合成器，把菜单栏表面挂上去，
//! 等到首个 configure，检查尺寸与生命周期状态，然后按正确顺序销毁。
//!
//! 跑法（sway headless）：
//! ```sh
//! export XDG_RUNTIME_DIR=/tmp/xdg
//! sway -d & sleep 3
//! cargo run --example smoke
//! ```

// 这个例子只在 Linux 上跑：需要真实的 wayland 合成器（sway/wlroots 支持 layer-shell）。
// Windows 上只保留一个空壳，免得 `cargo test` 因为示例编不过而红。
#[cfg(not(target_os = "linux"))]
fn main() {
    println!("aqua-layer smoke 需要 Linux + wayland 合成器，见 crates/aqua-layer/README.md");
}

#[cfg(target_os = "linux")]
fn main() {
    use aqua_layer::lifecycle::SurfaceLifecycle;
    use aqua_layer::spec::SurfaceSpec;
    use aqua_layer::wayland::LayerHost;

    println!("== aqua-layer smoke ==");

    let mut host = match LayerHost::connect() {
        Ok(host) => host,
        Err(err) => {
            println!("SKIP: {err}");
            std::process::exit(2);
        }
    };

    // 菜单栏：贴顶通栏、高 34、独占 34
    let spec = SurfaceSpec::top_bar(aqua_layer::namespaces::MENUBAR, 34);
    let index = host.create(spec);

    // 等首个 configure：最多转 200 轮，每轮 10ms
    let mut configured = None;
    for _ in 0..200 {
        let _ = host.dispatch();
        let surface = &host.surfaces()[index];
        if surface.lifecycle.is_mapped() && surface.size != (0, 0) {
            configured = Some(surface.size);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let Some((width, height)) = configured else {
        println!("FAIL: 200 轮内没等到 configure");
        std::process::exit(1);
    };

    println!("configured size = {width}x{height}");
    assert_eq!(height, 34, "菜单栏高度应保持 34");
    assert!(width > 0, "通栏宽度应由合成器给出");

    // Dock：贴底、固定宽高、独占「高 + 底边留白」
    let dock = SurfaceSpec::bottom_dock(aqua_layer::namespaces::DOCK, 1152, 55, 4);
    let dock_index = host.create(dock);
    for _ in 0..200 {
        let _ = host.dispatch();
        if host.surfaces()[dock_index].lifecycle.is_mapped() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    println!("dock size = {:?}", host.surfaces()[dock_index].size);

    // 键盘交互切换：应触发 remap（新表面拿到新的 configure）
    host.set_keyboard_interactivity(dock_index, aqua_layer::KeyboardInteractivity::Exclusive);
    for _ in 0..200 {
        let _ = host.dispatch();
        if host.surfaces()[dock_index].lifecycle.is_mapped() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    println!(
        "after remap: mapped={} size={:?}",
        host.surfaces()[dock_index].lifecycle.is_mapped(),
        host.surfaces()[dock_index].size
    );

    // 销毁顺序：先 layer surface 再 wl_surface（由 SCTK 的 Drop 保证）
    assert!(host.destroy(dock_index));
    assert!(host.destroy(0));

    // 确认状态机在销毁后拒绝再画
    let mut life = SurfaceLifecycle::new();
    life.destroy();
    assert!(life.commit_frame().is_err());

    println!("PASS");
}
