use std::time::Duration;

use niri_config::animations::{Curve, EasingParams, Kind as AnimationKind};
use niri_config::gestures::HotCorners;
use niri_config::output::Output as OutputConfig;
use niri_config::{Action, BlockOutFrom, Color, Config, WindowRule};
use smithay::backend::input::{InputTime, KeyState, Keycode};
use smithay::backend::renderer::element::{Element as _, Id};
use smithay::backend::renderer::Color32F;
use smithay::input::pointer::MotionEvent;
use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    Anchor, KeyboardInteractivity,
};
use smithay::utils::{Logical, Physical, Point, Rectangle, Size, SERIAL_COUNTER};
use wayland_client::protocol::wl_pointer::ButtonState;
use wayland_client::protocol::wl_surface::WlSurface;

use super::client::{ClientId, LayerConfigureProps};
use super::Fixture;
use crate::layout::focus_ring::FocusRingRenderElement;
use crate::layout::tile::TileRenderElement;
use crate::layout::{ExposeDirection, LayoutElement as _, SizingMode};
use crate::niri::{HotCornerAction, KeyboardFocus};
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::{RenderCtx, RenderTarget};

fn create_window(f: &mut Fixture, id: ClientId) -> WlSurface {
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.commit();
    f.roundtrip(id);
    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(100, 100);
    window.ack_last_and_commit();
    f.double_roundtrip(id);
    surface
}

#[test]
fn egl_expose_enlarges_the_thumbnail_under_the_pointer() {
    for all_outputs in [false, true] {
        let mut config = Config::default();
        config.animations.expose_open_close.0.off = true;
        let mut f = Fixture::with_config(config);
        f.niri_state().backend.headless().add_renderer().unwrap();
        f.add_output(1, (1280, 720));
        let output = f.niri_output(1);
        let client = f.add_client();
        create_window(&mut f, client);
        let window = f.niri().layout.windows().next().unwrap().1;
        let id = Id::from_wayland_resource(window.toplevel().wl_surface());

        if all_outputs {
            f.niri().layout.toggle_expose_all_outputs();
        } else {
            f.niri().layout.open_expose();
        }
        f.niri_complete_animations();

        let render = |f: &mut Fixture| {
            f.niri().update_render_elements(Some(&output));
            let state = f.niri_state();
            state
                .backend
                .with_primary_renderer(|renderer| {
                    state
                        .niri
                        .render_to_vec(
                            RenderCtx {
                                renderer,
                                target: RenderTarget::Output,
                                xray: None,
                            },
                            &output,
                            false,
                        )
                        .into_iter()
                        .find(|elem| *elem.id() == id)
                        .unwrap()
                        .geometry(1.0.into())
                })
                .unwrap()
        };
        let move_pointer = |f: &mut Fixture, location: Point<f64, Logical>| {
            let state = f.niri_state();
            let pointer = state.niri.seat.get_pointer().unwrap();
            pointer.motion(
                state,
                None,
                &MotionEvent {
                    location,
                    serial: SERIAL_COUNTER.next_serial(),
                    time: InputTime::from_millis(0),
                },
            );
        };
        move_pointer(&mut f, (0., 0.).into());
        let base = render(&mut f);
        let center = base.loc + base.size.downscale(2).to_point();
        let start = f.niri().clock.now_unadjusted();
        move_pointer(&mut f, center.to_f64().to_logical(1.));
        assert_eq!(render(&mut f), base);
        f.niri().clock.set_unadjusted(start + Duration::from_millis(90));
        let midway = render(&mut f);
        f.niri().clock.set_unadjusted(start + Duration::from_millis(200));
        let enlarged = render(&mut f);
        assert!(base.size.w < midway.size.w && midway.size.w < enlarged.size.w);
        assert!(base.size.h < midway.size.h && midway.size.h < enlarged.size.h);
        assert!(f64::from(enlarged.size.w) <= f64::from(base.size.w) * 1.02 + 1.);
        assert!(f64::from(enlarged.size.h) <= f64::from(base.size.h) * 1.02 + 1.);
        let enlarged_center = enlarged.loc + enlarged.size.downscale(2).to_point();
        assert!((center.x - enlarged_center.x).abs() <= 1);
        assert!((center.y - enlarged_center.y).abs() <= 1);

        // The extra pixels are interactive and keep the thumbnail hovered.
        assert!(enlarged.loc.x < base.loc.x);
        let edge = Point::from((f64::from(enlarged.loc.x) + 0.25, f64::from(center.y)));
        move_pointer(&mut f, edge);
        assert!(f.niri().window_under_cursor().is_some());
        assert_eq!(render(&mut f), enlarged);
        f.niri().clock.set_unadjusted(start + Duration::from_millis(400));
        assert_eq!(render(&mut f), enlarged);

        move_pointer(&mut f, (0., 0.).into());
        assert_eq!(render(&mut f), enlarged);
        f.niri().clock.set_unadjusted(start + Duration::from_millis(600));
        assert_eq!(render(&mut f), base);

        // A preview that lands under a stationary pointer finishes opening at its hovered size.
        f.niri().layout.close_expose();
        f.niri_complete_animations();
        let mut config = Config::default();
        config.animations.expose_open_close.0.kind = AnimationKind::Easing(EasingParams {
            duration_ms: 100,
            curve: Curve::Linear,
        });
        f.niri().layout.update_config(&config);
        move_pointer(&mut f, center.to_f64().to_logical(1.));
        let start = f.niri().clock.now_unadjusted();
        if all_outputs {
            f.niri().layout.toggle_expose_all_outputs();
        } else {
            f.niri().layout.open_expose();
        }
        render(&mut f);
        f.niri().clock.set_unadjusted(start + Duration::from_millis(100));
        assert_eq!(render(&mut f), enlarged);
        f.niri().clock.set_unadjusted(start + Duration::from_millis(300));
        assert_eq!(render(&mut f), enlarged);
        move_pointer(&mut f, (0., 0.).into());
        assert_eq!(render(&mut f), enlarged);
        f.niri().clock.set_unadjusted(start + Duration::from_millis(500));
        assert_eq!(render(&mut f), base);
    }
}

#[test]
fn egl_expose_titles_follow_window_metadata_and_capture_rules() {
    for all_outputs in [false, true] {
        let mut config = Config::default();
        config.layout.border.off = true;
        config.layout.focus_ring.off = true;
        config.expose.show_icons = false;
        config.window_rules.push(WindowRule {
            block_out_from: Some(BlockOutFrom::ScreenCapture),
            ..Default::default()
        });
        let mut f = Fixture::with_config(config);
        f.niri_state().backend.headless().add_renderer().unwrap();
        f.add_output(1, (1280, 720));
        let output = f.niri_output(1);
        let scale = 1.25;
        output.change_current_state(
            None,
            None,
            Some(smithay::output::Scale::Fractional(scale)),
            None,
        );
        f.niri().layout.update_output_size(&output);
        let client = f.add_client();
        let surface = create_window(&mut f, client);
        let window = f.niri().layout.windows().next().unwrap().1;
        let window_id = Id::from_wayland_resource(window.toplevel().wl_surface());

        if all_outputs {
            f.niri().layout.toggle_expose_all_outputs();
        } else {
            f.niri().layout.open_expose();
        }
        let now = f.niri().clock.now_unadjusted();
        f.niri().clock.set_unadjusted(now + Duration::from_secs(2));
        f.niri().advance_animations();
        // Keep any relayout caused by the resize at its first frame.
        f.niri().clock.set_rate(0.);

        let render = |f: &mut Fixture, target| {
            f.niri().update_render_elements(Some(&output));
            let state = f.niri_state();
            let mut elements = Vec::new();
            state
                .backend
                .with_primary_renderer(|renderer| {
                    state.niri.layout.render_workspaces_for_output(
                        RenderCtx {
                            renderer,
                            target,
                            xray: None,
                        },
                        &output,
                        false,
                        &mut |elem| elements.push((elem.id().clone(), elem.geometry(scale.into()))),
                    );
                })
                .unwrap();
            elements
        };

        let initial = render(&mut f, RenderTarget::Output);
        let preview = initial.iter().find(|(id, _)| *id == window_id).unwrap().1;
        let labels = |elements: Vec<(Id, Rectangle<i32, Physical>)>| {
            elements
                .into_iter()
                .filter(|(_, geo)| geo.loc.y >= preview.loc.y + preview.size.h)
                .collect::<Vec<_>>()
        };
        assert!(labels(initial).is_empty());

        let long = "Длинный заголовок окна · ".repeat(20);
        f.client(client).window(&surface).set_title(&long);
        f.roundtrip(client);
        let full = labels(render(&mut f, RenderTarget::Output));
        assert_eq!(full.len(), 1);
        let (_, full_geo) = &full[0];
        assert!(full_geo.loc.x >= preview.loc.x - 1);
        assert!(full_geo.loc.x + full_geo.size.w <= preview.loc.x + preview.size.w + 1);
        assert!(full_geo.loc.y + full_geo.size.h < 720);
        assert!(labels(render(&mut f, RenderTarget::ScreenCapture)).is_empty());

        f.client(client).window(&surface).set_title("Документ");
        f.roundtrip(client);
        let short = labels(render(&mut f, RenderTarget::Output));
        assert_eq!(short.len(), 1);
        assert_ne!(short[0].0, full[0].0);
        assert!(short[0].1.size.w < full_geo.size.w);

        let window = f.client(client).window(&surface);
        window.set_size(120, 100);
        window.ack_last_and_commit();
        f.double_roundtrip(client);
        assert_eq!(f.niri().layout.windows().next().unwrap().1.size().w, 120);
        assert_eq!(labels(render(&mut f, RenderTarget::Output)).len(), 1);

        f.client(client).window(&surface).set_title(" ");
        f.roundtrip(client);
        assert!(labels(render(&mut f, RenderTarget::Output)).is_empty());
    }
}

#[test]
fn expose_hot_corners_resolve_actions_and_per_output_overrides() {
    let mut config = Config::default();
    config.gestures.hot_corners_expose = Some(HotCorners {
        top_right: true,
        ..Default::default()
    });
    config.gestures.hot_corners_expose_all_outputs = Some(HotCorners::default());
    config.outputs.0.push(OutputConfig {
        name: "headless-2".into(),
        hot_corners_expose: Some(HotCorners {
            bottom_left: true,
            ..Default::default()
        }),
        hot_corners_expose_all_outputs: Some(HotCorners {
            off: true,
            ..Default::default()
        }),
        ..Default::default()
    });

    let mut f = Fixture::with_config(config);
    f.add_output(1, (1280, 720));
    f.add_output(2, (1280, 720));
    let output1 = f.niri_output(1);
    let output2 = f.niri_output(2);
    let geo1 = f.niri().global_space.output_geometry(&output1).unwrap();
    let geo2 = f.niri().global_space.output_geometry(&output2).unwrap();

    assert_eq!(
        f.niri().contents_under(geo1.loc.to_f64()).hot_corner,
        Some(HotCornerAction::ExposeAllOutputs)
    );
    assert_eq!(
        f.niri()
            .contents_under((geo1.loc + Point::from((geo1.size.w - 1, 0))).to_f64())
            .hot_corner,
        Some(HotCornerAction::Expose)
    );
    assert_eq!(
        f.niri().contents_under(geo2.loc.to_f64()).hot_corner,
        Some(HotCornerAction::Overview)
    );
    assert_eq!(
        f.niri()
            .contents_under((geo2.loc + Point::from((0, geo2.size.h - 1))).to_f64())
            .hot_corner,
        Some(HotCornerAction::Expose)
    );
}

#[test]
fn close_action_targets_the_expose_selection() {
    let mut f = Fixture::new();
    f.add_output(1, (1280, 720));
    let id = f.add_client();
    let first = create_window(&mut f, id);
    let second = create_window(&mut f, id);
    f.niri().layout.open_expose();
    f.niri().layout.focus_expose(ExposeDirection::Left);
    f.niri_state().do_action(Action::CloseWindow, false);
    f.double_roundtrip(id);
    assert!(f.client(id).window(&first).close_requested);
    assert!(!f.client(id).window(&second).close_requested);
    assert!(f.niri().layout.is_expose_open());
}

#[test]
fn keyboard_shortcuts_target_the_newly_focused_window_in_expose() {
    for (all_outputs, alt_tab, other_output) in [
        (false, false, false),
        (false, true, false),
        (false, true, true),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let config = Config::parse_mem(
            "
            binds {
                Super+Left { focus-column-left; }
                Super+Q { close-window; }
            }
            ",
        )
        .unwrap();
        let mut f = Fixture::with_config(config);
        f.add_output(1, (1280, 720));
        f.add_output(2, (1280, 720));
        let id = f.add_client();
        let target_output = if other_output { 2 } else { 1 };
        f.niri_focus_output(target_output);
        let first = create_window(&mut f, id);
        f.niri_focus_output(1);
        let second = create_window(&mut f, id);

        if all_outputs {
            f.niri().layout.toggle_expose_all_outputs();
        } else {
            f.niri().layout.open_expose();
        }
        f.double_roundtrip(id);

        let chord = |f: &mut Fixture, modifier, key| {
            for (code, state) in [
                (modifier, KeyState::Pressed),
                (key, KeyState::Pressed),
                (key, KeyState::Released),
                (modifier, KeyState::Released),
            ] {
                f.niri_state().on_keyboard(
                    Keycode::from(code + 8u32),
                    state,
                    InputTime::now(),
                    &mut false,
                );
            }
        };
        if alt_tab {
            chord(&mut f, 56, 15); // Alt+Tab
            if !other_output {
                // Alt+Tab continues to toggle between the two windows inside Exposé.
                let first_id = f.niri().layout.focus().unwrap().id();
                chord(&mut f, 56, 15);
                assert_ne!(f.niri().layout.focus().unwrap().id(), first_id);
                chord(&mut f, 56, 15);
                assert_eq!(f.niri().layout.focus().unwrap().id(), first_id);
            }
        } else {
            chord(&mut f, 125, 105); // Super+Left
        }
        chord(&mut f, 125, 16); // Super+Q
        f.double_roundtrip(id);

        assert!(f.client(id).window(&first).close_requested);
        assert!(!f.client(id).window(&second).close_requested);
        assert_eq!(f.niri().layout.is_expose_open(), !other_output);
    }
}

#[test]
fn closing_expose_restores_keyboard_focus_before_the_animation_finishes() {
    for all_outputs in [false, true] {
        let mut f = Fixture::new();
        f.add_output(1, (1280, 720));
        let id = f.add_client();
        create_window(&mut f, id);
        if all_outputs {
            f.niri().layout.toggle_expose_all_outputs();
            f.niri().suppressed_keys.insert(Keycode::from(42u32));
            f.niri_state()
                .do_action(Action::ToggleExposeAllOutputs, false);
        } else {
            f.niri().layout.open_expose();
            f.niri().suppressed_keys.insert(Keycode::from(42u32));
            f.niri_state().do_action(Action::ToggleExpose, false);
        }
        f.double_roundtrip(id);

        assert!(f.niri().keyboard_focus.is_expose());
        f.niri().suppressed_keys.clear();
        f.niri_state().update_keyboard_focus();
        f.double_roundtrip(id);
        assert!(matches!(
            &f.niri().keyboard_focus,
            KeyboardFocus::Layout {
                surface: Some(_)
            }
        ));
        let output = f.niri().layout.active_output().unwrap().clone();
        assert!(f.niri().layout.has_expose_on_output(&output));
        f.niri_complete_animations();
    }
}

#[test]
fn confirming_all_outputs_expose_moves_the_pointer_across_outputs() {
    for window_output in [1, 2] {
        for click in [true, false] {
            let mut config = Config::default();
            config.animations.expose_open_close.0.off = true;
            let mut f = Fixture::with_config(config);
            f.add_output(1, (1280, 720));
            f.add_output(2, (1280, 720));
            let id = f.add_client();
            f.niri_focus_output(window_output);
            create_window(&mut f, id);
            f.niri_focus_output(1);
            let output = f.niri_output(window_output);
            let location = Point::from((640., 340.));

            f.niri().layout.toggle_expose_all_outputs();
            f.niri_complete_animations();
            f.niri_state().move_cursor(location);
            f.double_roundtrip(id);
            assert!(f.niri().keyboard_focus.is_expose());

            if click {
                assert!(f.niri().window_under_cursor().is_some());
                let client = f.client(id);
                let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
                let pointer = manager.create_virtual_pointer(None, &client.qh, ());
                const BTN_LEFT: u32 = 0x110;
                pointer.button(0, BTN_LEFT, ButtonState::Pressed);
                pointer.button(1, BTN_LEFT, ButtonState::Released);
                pointer.frame();
            } else {
                let enter = Keycode::from(28u32 + 8);
                f.niri_state()
                    .on_keyboard(enter, KeyState::Pressed, InputTime::now(), &mut false);
                f.niri_state().on_keyboard(
                    enter,
                    KeyState::Released,
                    InputTime::now(),
                    &mut false,
                );
            }
            f.double_roundtrip(id);

            assert!(!f.niri().layout.is_expose_open());
            assert_eq!(f.niri().layout.active_output(), Some(&output));
            assert!(matches!(
                f.niri().keyboard_focus,
                KeyboardFocus::Layout { surface: Some(_) }
            ));
            assert_eq!(f.niri().output_under_cursor(), Some(output));
            if window_output == 1 {
                assert_eq!(
                    f.niri().seat.get_pointer().unwrap().current_location(),
                    location
                );
            }
        }
    }
}

#[test]
fn closing_expose_can_focus_the_hovered_preview() {
    for (all_outputs, toggle) in [
        (false, Action::ToggleExpose),
        (true, Action::ToggleExposeAllOutputs),
    ] {
        for enabled in [false, true] {
            for close in [toggle.clone(), Action::CloseExpose] {
                let mut config = Config::default();
                config.expose.focus_hovered_on_close = enabled;
                let mut f = Fixture::with_config(config);
                f.add_output(1, (1280, 720));
                if all_outputs {
                    f.add_output(2, (1280, 720));
                    f.niri_focus_output(2);
                }
                let client = f.add_client();
                create_window(&mut f, client);
                let first = f.niri().layout.focus().unwrap().window.clone();
                if all_outputs {
                    f.niri_focus_output(1);
                } else {
                    f.niri().layout.switch_workspace(1);
                }
                create_window(&mut f, client);
                let second = f.niri().layout.focus().unwrap().window.clone();

                f.niri_state().do_action(toggle.clone(), false);
                f.niri_complete_animations();
                // Center of the first of two 100x100 previews with a 16 px gap.
                f.niri_state().move_cursor((582., 345.).into());
                assert_eq!(f.niri().window_under_cursor().unwrap().window, first);
                assert_eq!(f.niri().layout.focus().unwrap().window, second);

                f.niri_state().do_action(close, false);
                assert!(!f.niri().layout.is_expose_open());
                assert_eq!(
                    f.niri().layout.focus().unwrap().window,
                    if enabled { first } else { second }
                );
                let expected_output = f.niri_output(if all_outputs && enabled { 2 } else { 1 });
                assert_eq!(f.niri().output_under_cursor(), Some(expected_output));
            }
        }
    }
}

#[test]
fn right_click_closes_expose_on_the_output_under_the_cursor() {
    let mut f = Fixture::new();
    f.add_output(1, (1280, 720));
    f.add_output(2, (1280, 720));
    let first = f.niri_output(1);
    let second = f.niri_output(2);
    for number in [2, 1] {
        f.niri_focus_output(number);
        f.niri().layout.open_expose();
    }
    f.niri_complete_animations();
    let location = second.current_location().to_f64() + Point::from((640., 340.));
    f.niri_state().move_cursor(location);
    assert_eq!(f.niri().layout.active_output(), Some(&first));
    assert_eq!(f.niri().output_under_cursor(), Some(second.clone()));

    let id = f.add_client();
    let client = f.client(id);
    let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
    let pointer = manager.create_virtual_pointer(None, &client.qh, ());
    const BTN_RIGHT: u32 = 0x111;
    pointer.button(0, BTN_RIGHT, ButtonState::Pressed);
    pointer.button(1, BTN_RIGHT, ButtonState::Released);
    pointer.frame();
    f.double_roundtrip(id);

    assert!(!f.niri().layout.is_expose_open_on_output(&second));
    assert!(f.niri().layout.is_expose_open_on_output(&first));
    assert_eq!(f.niri().layout.active_output(), Some(&first));
}

#[test]
fn top_layer_launcher_receives_focus_and_pointer_input_in_expose() {
    let mut f = Fixture::new();
    f.add_output(1, (1280, 720));
    let id = f.add_client();
    create_window(&mut f, id);
    f.niri().layout.open_expose();
    f.double_roundtrip(id);
    assert!(f.niri().keyboard_focus.is_expose());

    let client = f.client(id);
    let _keyboard = client
        .state
        .seat
        .as_ref()
        .unwrap()
        .get_keyboard(&client.qh, ());
    // Hold Super while the launcher maps, as when opening it via a shortcut.
    let super_key = Keycode::from(125u32 + 8);
    f.niri_state()
        .on_keyboard(super_key, KeyState::Pressed, InputTime::now(), &mut false);

    let layer = f.client(id).create_layer(None, Layer::Top, "launcher");
    let surface = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Top),
        size: Some((200, 200)),
        kb_interactivity: Some(KeyboardInteractivity::Exclusive),
        ..Default::default()
    });
    layer.commit();
    f.roundtrip(id);
    let layer = f.client(id).layer(&surface);
    layer.attach_new_buffer();
    layer.set_size(200, 200);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);
    assert!(f.niri().layout.is_expose_open());
    assert!(matches!(
        f.niri().keyboard_focus,
        KeyboardFocus::LayerShell { .. }
    ));
    assert_ne!(f.client(id).state.depressed_modifiers, 0);
    f.niri_state().on_keyboard(
        super_key,
        KeyState::Released,
        InputTime::now(),
        &mut false,
    );
    f.double_roundtrip(id);
    assert_eq!(f.client(id).state.depressed_modifiers, 0);

    let under = f.niri().contents_under(Point::from((50., 50.)));
    assert!(under.layer.is_some());
    assert!(under.window.is_none());
}

#[test]
fn egl_all_outputs_expose_preserves_geometry_across_output_scales() {
    let mut config = Config::default();
    config.layout.border.off = true;
    config.layout.focus_ring.off = true;
    config.animations.expose_open_close.0.off = true;
    let mut f = Fixture::with_config(config);
    f.niri_state().backend.headless().add_renderer().unwrap();
    f.add_output(1, (1280, 720));
    f.add_output(2, (1280, 720));
    let host = f.niri_output(1);
    let remote = f.niri_output(2);
    remote.change_current_state(
        None,
        None,
        Some(smithay::output::Scale::Fractional(2.)),
        Some((1280, 0).into()),
    );
    f.niri().layout.update_output_size(&remote);
    let id = f.add_client();
    create_window(&mut f, id);
    f.niri_focus_output(2);
    create_window(&mut f, id);
    f.niri_focus_output(1);
    f.niri_complete_animations();
    f.niri().layout.toggle_expose_all_outputs();
    f.niri_complete_animations();
    f.niri().update_render_elements(Some(&host));
    let mut tiles: Vec<_> = f
        .niri()
        .layout
        .workspaces()
        .flat_map(|(_, _, ws)| ws.tiles())
        .collect();
    tiles.sort_by_key(|tile| tile.window().id().get());
    assert_eq!(
        tiles.iter().map(|tile| tile.scale()).collect::<Vec<_>>(),
        [1., 2.]
    );
    let sizes: Vec<_> = tiles.iter().map(|tile| tile.tile_size()).collect();
    let ids: Vec<_> = tiles
        .iter()
        .map(|tile| Id::from_wayland_resource(tile.window().toplevel().wl_surface()))
        .collect();
    assert_eq!(sizes, [Size::from((100., 100.)), Size::from((100., 100.))]);
    // The windows keep their original logical sizes in a centered row with a 16 px gap.
    let rects: [Rectangle<f64, smithay::utils::Logical>; 2] = [
        Rectangle::new((532., 295.).into(), Size::from((100., 100.))),
        Rectangle::new((648., 295.).into(), Size::from((100., 100.))),
    ];
    let expected: Vec<_> = ids.into_iter().zip(rects).collect();
    let state = f.niri_state();
    let mut seen = Vec::new();
    state
        .backend
        .with_primary_renderer(|renderer| {
            state.niri.layout.render_workspaces_for_output(
                RenderCtx {
                    renderer,
                    target: RenderTarget::Output,
                    xray: None,
                },
                &host,
                false,
                &mut |elem| {
                    if let Some((id, rect)) = expected.iter().find(|(id, _)| *id == *elem.id()) {
                        let actual = elem.geometry(1.0.into());
                        let planned = rect.to_i32_round::<i32>();
                        seen.push((id.clone(), actual, planned));
                    }
                },
            );
        })
        .unwrap();
    assert_eq!(seen.len(), 2);
    for (_, actual, planned) in seen {
        assert!(
            (actual.loc.x - planned.loc.x).abs() <= 1,
            "{actual:?} != {planned:?}"
        );
        assert!(
            (actual.loc.y - planned.loc.y).abs() <= 1,
            "{actual:?} != {planned:?}"
        );
        assert!(
            (actual.size.w - planned.size.w).abs() <= 1,
            "{actual:?} != {planned:?}"
        );
        assert!(
            (actual.size.h - planned.size.h).abs() <= 1,
            "{actual:?} != {planned:?}"
        );
    }
    assert_eq!(f.niri().layout.windows_for_output(&host).count(), 1);
    assert_eq!(f.niri().layout.windows_for_output(&remote).count(), 1);

    // Both Exposé variants are local to their host output. The remote output keeps rendering its
    // regular workspace throughout the transition.
    f.niri().layout.toggle_expose();
    assert!(!f.niri().layout.is_all_outputs_expose_on_output(&remote));
    assert_eq!(f.niri().layout.windows_rendered_on_output(&remote).count(), 1);
    f.niri_complete_animations();
    assert!(f.niri().layout.all_outputs_expose_output().is_none());
    assert!(f.niri().layout.is_expose_open());
}

#[test]
fn egl_expose_decorations_follow_border_and_focus_ring_settings() {
    let border_active = Color::new_unpremul(0., 1., 0., 1.);
    let border_inactive = Color::new_unpremul(0., 0., 1., 1.);
    let ring_active = Color::new_unpremul(1., 0., 0., 1.);
    for (border_on, ring_on) in [(false, false), (false, true), (true, false), (true, true)] {
        for mode in [
            SizingMode::Normal,
            SizingMode::Fullscreen,
            SizingMode::Maximized,
        ] {
            let mut config = Config::default();
            config.layout.border.off = !border_on;
            config.layout.border.active_color = border_active;
            config.layout.border.inactive_color = border_inactive;
            config.layout.focus_ring.off = !ring_on;
            config.layout.focus_ring.active_color = ring_active;
            let mut f = Fixture::with_config(config);
            f.niri_state().backend.headless().add_renderer().unwrap();
            f.add_output(1, (1280, 720));
            let id = f.add_client();
            create_window(&mut f, id);
            let second = create_window(&mut f, id);
            let selected = f.niri().layout.focus().unwrap().window.clone();
            match mode {
                SizingMode::Normal => (),
                SizingMode::Fullscreen => f.niri().layout.set_fullscreen(&selected, true),
                SizingMode::Maximized => f.niri().layout.set_maximized(&selected, true),
            }
            f.double_roundtrip(id);
            let window = f.client(id).window(&second);
            let (_, configure) = window.configures_received.last().unwrap();
            window.set_size(configure.size.0 as u16, configure.size.1 as u16);
            window.ack_last_and_commit();
            f.double_roundtrip(id);
            f.niri_complete_animations();
            assert_eq!(f.niri().layout.focus().unwrap().sizing_mode(), mode);
            f.niri().layout.open_expose();
            f.niri_complete_animations();
            f.niri().update_render_elements(None);

            let state = f.niri_state();
            state
                .backend
                .with_primary_renderer(|renderer| {
                    let tiles: Vec<_> = state
                        .niri
                        .layout
                        .workspaces()
                        .flat_map(|(_, _, ws)| ws.tiles())
                        .collect();
                    assert_eq!(tiles.len(), 2);
                    for tile in tiles {
                        let is_selected = tile.window().window == selected;
                        let expected_border: Color32F = if is_selected {
                            border_active
                        } else {
                            border_inactive
                        }
                        .into();
                        let mut rings = 0;
                        let mut borders = 0;
                        let mut ring_left = f64::INFINITY;
                        let mut saw_contents = false;
                        tile.render_expose(
                            RenderCtx {
                                renderer,
                                target: RenderTarget::Output,
                                xray: None,
                            },
                            Point::default(),
                            XrayPos::default(),
                            is_selected,
                            &mut |elem| {
                                if let TileRenderElement::FocusRing(
                                    FocusRingRenderElement::SolidColor(elem),
                                ) = elem
                                {
                                    // The background of the ring must be behind, not over, the contents.
                                    assert!(saw_contents);
                                    assert_eq!(elem.alpha(), 1.);
                                    if elem.color() == Color32F::from(ring_active) {
                                        assert!(is_selected && ring_on);
                                        ring_left = ring_left.min(elem.geo().loc.x);
                                        rings += 1;
                                    } else {
                                        assert!(border_on);
                                        assert_eq!(elem.color(), expected_border);
                                        borders += 1;
                                    }
                                } else {
                                    saw_contents = true;
                                }
                            },
                        );
                        assert_eq!(
                            rings > 0,
                            is_selected && ring_on,
                            "incorrect focus ring for {mode:?}"
                        );
                        assert_eq!(borders > 0, border_on, "incorrect border for {mode:?}");
                        if is_selected && border_on && ring_on && !mode.is_normal() {
                            assert_eq!(ring_left, -8., "focus ring must surround the border");
                        }
                    }
                })
                .unwrap();
        }
    }
}
