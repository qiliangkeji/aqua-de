use smithay::desktop::{layer_map_for_output, LayerSurface, PopupKind, WindowSurfaceType};
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{add_pre_commit_hook, get_parent, with_states, HookId};
use smithay::wayland::shell::wlr_layer::{
    self, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceCachedState, LayerSurfaceData,
    WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::PopupSurface;

use crate::layer::{MappedLayer, ResolvedLayerRules};
use crate::niri::{CastTarget, State};
use crate::utils::{is_mapped, output_size, send_scale_transform};

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.niri.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        wl_output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let output = if let Some(wl_output) = &wl_output {
            self.niri.output_from_resource(wl_output)
        } else {
            self.niri.layout.active_output().cloned()
        };
        let Some(output) = output else {
            warn!("no output for new layer surface, closing");
            surface.send_close();
            return;
        };

        let wl_surface = surface.wl_surface().clone();
        let is_new = self.niri.unmapped_layer_surfaces.insert(wl_surface);
        assert!(is_new);

        let mut map = layer_map_for_output(&output);
        map.map_layer(&LayerSurface::new(surface, namespace))
            .unwrap();
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let wl_surface = surface.wl_surface();
        self.niri.unmapped_layer_surfaces.remove(wl_surface);

        let (output, namespace) = if let Some((output, mut map, layer)) =
            self.niri.layout.outputs().find_map(|o| {
                let map = layer_map_for_output(o);
                let layer = map
                    .layers()
                    .find(|&layer| layer.layer_surface() == &surface)
                    .cloned();
                layer.map(|layer| (o.clone(), map, layer))
            }) {
            let namespace = layer.namespace().to_owned();
            map.unmap_layer(&layer);
            self.niri.mapped_layer_surfaces.remove(&layer);
            (Some(output), Some(namespace))
        } else {
            (None, None)
        };

        if let (Some(output), Some(namespace)) = (&output, namespace) {
            self.niri
                .stop_casts_for_target(CastTarget::layer(output, namespace));
        }
        if let Some(output) = output {
            self.niri.output_resized(&output);
        }
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_popup(&PopupKind::Xdg(popup));
    }
}

impl State {
    pub fn layer_shell_handle_commit(&mut self, surface: &WlSurface) -> bool {
        let mut root_surface = surface.clone();
        while let Some(parent) = get_parent(&root_surface) {
            root_surface = parent;
        }

        let output = self
            .niri
            .layout
            .outputs()
            .find(|o| {
                let map = layer_map_for_output(o);
                map.layer_for_surface(&root_surface, WindowSurfaceType::TOPLEVEL)
                    .is_some()
            })
            .cloned();
        let Some(output) = output else {
            return false;
        };

        if surface != &root_surface {
            // This is an unsync layer-shell subsurface.
            self.niri.queue_redraw(&output);
            return true;
        }

        let mut map = layer_map_for_output(&output);

        // Arrange the layers before sending the initial configure to respect any size the
        // client may have sent.
        map.arrange();

        let layer = map
            .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            .unwrap();

        if is_mapped(surface) {
            let was_unmapped = self.niri.unmapped_layer_surfaces.remove(surface);

            // Resolve rules for newly mapped layer surfaces.
            if was_unmapped {
                let config = self.niri.config.borrow();

                let rules = &config.layer_rules;
                let rules = ResolvedLayerRules::compute(rules, layer, self.niri.is_at_startup);

                let output_size = output_size(&output);
                let scale = output.current_scale().fractional_scale();

                let hook = add_mapped_layer_pre_commit_hook(layer);
                let mapped = MappedLayer::new(
                    layer.clone(),
                    hook,
                    rules,
                    output_size,
                    scale,
                    self.niri.clock.clone(),
                    &config,
                );

                let prev = self
                    .niri
                    .mapped_layer_surfaces
                    .insert(layer.clone(), mapped);
                if prev.is_some() {
                    error!("MappedLayer was present for an unmapped surface");
                }
            } else {
                // The surface remains mapped.
                if let Some(mapped) = self.niri.mapped_layer_surfaces.get_mut(layer) {
                    // Check if the layer changed.
                    if mapped.take_recompute_rules_on_commit() {
                        let config = self.niri.config.borrow();
                        if mapped
                            .recompute_layer_rules(&config.layer_rules, self.niri.is_at_startup)
                        {
                            mapped.update_config(&config);
                        }
                    }
                } else {
                    error!("MappedLayer missing for a mapped surface");
                }
            }

            // Give focus to newly mapped on-demand surfaces. Some launchers like lxqt-runner rely
            // on this behavior. While this behavior doesn't make much sense for other clients like
            // panels, the consensus seems to be that it's not a big deal since panels generally
            // only open once at the start of the session.
            //
            // Note that:
            // 1) Exclusive layer surfaces already get focus automatically in
            //    update_keyboard_focus().
            // 2) Same-layer exclusive layer surfaces are already preferred to on-demand surfaces in
            //    update_keyboard_focus(), so we don't need to check for that here.
            //
            // https://github.com/niri-wm/niri/issues/641
            let on_demand = layer.cached_state().keyboard_interactivity
                == wlr_layer::KeyboardInteractivity::OnDemand;
            if was_unmapped && on_demand {
                // I guess it'd make sense to check that no higher-layer on-demand surface
                // has focus, but Smithay's Layer doesn't implement Ord so this would be a
                // little annoying.
                self.niri.layer_shell_on_demand_focus = Some(layer.clone());
            }

            // If a mapped surface switches from on-demand to none, drop its focus immediately,
            // because otherwise when a surface switches back and forth in a single event loop
            // cycle, the focus will never get dropped.
            let none = layer.cached_state().keyboard_interactivity
                == wlr_layer::KeyboardInteractivity::None;
            if none && self.niri.layer_shell_on_demand_focus.as_ref() == Some(layer) {
                self.niri.layer_shell_on_demand_focus = None;
            }
        } else {
            // The surface is unmapped.
            if self.niri.mapped_layer_surfaces.remove(layer).is_some() {
                // A mapped surface got unmapped via a null commit. Now it needs to do a new
                // initial commit again.
                self.niri.unmapped_layer_surfaces.insert(surface.clone());
            } else {
                // An unmapped surface remains unmapped. If we haven't sent an initial configure
                // yet, we should do so.
                let initial_configure_sent = with_states(surface, |states| {
                    states
                        .data_map
                        .get::<LayerSurfaceData>()
                        .unwrap()
                        .lock()
                        .unwrap()
                        .initial_configure_sent
                });
                if !initial_configure_sent {
                    let scale = output.current_scale();
                    let transform = output.current_transform();
                    with_states(surface, |data| {
                        send_scale_transform(surface, data, scale, transform);
                    });

                    layer.layer_surface().send_configure();
                }
                // If we already sent an initial configure, then map.arrange() above had just sent
                // it a new configure, if needed.
            }
        }

        drop(map);

        // This will call queue_redraw() inside.
        self.niri.output_resized(&output);

        true
    }
}

fn add_mapped_layer_pre_commit_hook(layer: &LayerSurface) -> HookId {
    // 外壳靠「把窗口的 keyboard-interactivity 在 None / OnDemand 之间翻」来表达
    // 「现在哪扇在最前面」：layer-shell 没有 raise 请求，同一层里的先后又在 map
    // 时定死（建得早的反而在上面），唯一能在运行期改、合成器又认作「最前一扇」
    // 的只有 on-demand 焦点——`focused_aqua_window()` 拿它把窗口提到真实窗口
    // 之上，连命中测试一起改（见 `render()` / `surface_under()`）。
    //
    // 上游 niri 只在**新 map** 的表面上抢焦点（见上面 commit handler 的
    // `was_unmapped && on_demand`），后续从 None 翻回 OnDemand 不管，所以外壳
    // 换焦点时窗口既不上浮也不下沉。这里补上「翻到 OnDemand 就拿走焦点」。
    //
    // 必须在 pre-commit 里判：只有这里同时看得到 `current`（这次提交前）与
    // `pending`（这次提交后），才能区分「一直是 OnDemand 的重绘」和「刚翻上来」。
    // 判错方向很致命——若按「is OnDemand」抢，任何一次重绘都会把焦点从用户刚
    // 点开的菜单 / 刚点中的真实窗口手里抢回来。
    let hooked = layer.clone();
    add_pre_commit_hook::<State, _>(layer.wl_surface(), move |state, _dh, surface| {
        let (layer_changed, became_on_demand) = with_states(surface, |states| {
            let mut guard = states.cached_state.get::<LayerSurfaceCachedState>();
            let (pending_layer, pending_kb) = {
                let pending = guard.pending();
                (pending.layer, pending.keyboard_interactivity)
            };
            let (current_layer, current_kb) = {
                let current = guard.current();
                (current.layer, current.keyboard_interactivity)
            };
            let on_demand = |kb: wlr_layer::KeyboardInteractivity| {
                kb == wlr_layer::KeyboardInteractivity::OnDemand
            };
            (
                pending_layer != current_layer,
                on_demand(pending_kb) && !on_demand(current_kb),
            )
        });

        if layer_changed {
            for mapped in state.niri.mapped_layer_surfaces.values_mut() {
                if mapped.surface().wl_surface() == surface {
                    mapped.set_recompute_rules_on_commit();
                    break;
                }
            }
        }

        // 只认 aqua 的内置窗口。别的 layer 客户端（面板、启动器）也会在运行期
        // 重提交，对它们按「翻到 OnDemand」抢焦点会把用户的焦点抢走。
        if became_on_demand && hooked.namespace().starts_with("aqua-window") {
            state.niri.layer_shell_on_demand_focus = Some(hooked.clone());
        }
    })
}
