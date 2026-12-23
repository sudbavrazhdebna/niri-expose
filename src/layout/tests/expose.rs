use niri_config::animations::{Curve, EasingParams, Kind};
use smithay::backend::renderer::element::Element as _;

use super::*;

fn center(rect: Rectangle<f64, Logical>) -> Point<f64, Logical> {
    rect.loc + Point::from((rect.size.w / 2., rect.size.h / 2.))
}

fn overview_geometries(layout: &Layout<TestWindow>) -> Vec<(usize, Rectangle<f64, Logical>)> {
    layout
        .monitors()
        .flat_map(|mon| {
            let offset = mon.output.current_location().to_f64();
            let zoom = mon.overview_zoom();
            mon.workspaces_with_render_geo_cull(false)
                .flat_map(move |(ws, geo)| {
                    ws.tiles_with_render_positions().map(move |(tile, pos, _)| {
                        (
                            *tile.window().id(),
                            Rectangle::new(
                                offset + geo.loc + pos.upscale(zoom),
                                tile.tile_size().upscale(zoom),
                            ),
                        )
                    })
                })
        })
        .collect()
}

fn assert_geometries_eq(
    actual: &[(usize, Rectangle<f64, Logical>)],
    expected: &[(usize, Rectangle<f64, Logical>)],
) {
    assert_eq!(actual.len(), expected.len());
    for (id, actual) in actual {
        let expected = expected.iter().find(|(other, _)| other == id).unwrap().1;
        assert!((actual.loc.x - expected.loc.x).abs() < 0.001);
        assert!((actual.loc.y - expected.loc.y).abs() < 0.001);
        assert!(
            (actual.size.w - expected.size.w).abs() < 0.001,
            "window {id}: {actual:?} != {expected:?}"
        );
        assert!(
            (actual.size.h - expected.size.h).abs() < 0.001,
            "window {id}: {actual:?} != {expected:?}"
        );
    }
}

fn setup() -> Layout<TestWindow> {
    let mut options = Options::default();
    options.animations.expose_open_close.0.kind = Kind::Easing(EasingParams {
        duration_ms: 1000,
        curve: Curve::Linear,
    });
    check_ops_with_options(
        options,
        [
            Op::AddOutput(1),
            Op::AddWindow {
                params: TestWindowParams::new(1),
            },
            Op::AddWindow {
                params: TestWindowParams::new(2),
            },
            Op::MoveWindowToWorkspace {
                window_id: Some(1),
                workspace_idx: 1,
            },
            Op::CompleteAnimations,
        ],
    )
}

fn targets(layout: &Layout<TestWindow>) -> Vec<(usize, Rectangle<f64, Logical>)> {
    let mut tiles: Vec<_> = layout
        .active_monitor_ref()
        .unwrap()
        .workspaces
        .iter()
        .flat_map(|ws| ws.tiles())
        .collect();
    tiles.sort_by_key(|tile| tile.opening_order);
    let sizes: Vec<_> = tiles.iter().map(|tile| tile.tile_size()).collect();
    let rects = crate::layout::expose::arrange(
        &sizes,
        Rectangle::from_size(output_size(layout.active_output().unwrap())),
        16.,
        layout.options.expose.captions_enabled(),
    );
    tiles
        .into_iter()
        .zip(rects)
        .map(|(tile, rect)| (*tile.window().id(), rect))
        .collect()
}

fn setup_two_outputs() -> Layout<TestWindow> {
    let mut layout = setup();
    for op in [
        Op::AddOutput(2),
        Op::FocusOutput(2),
        Op::AddWindow {
            params: TestWindowParams::new(3),
        },
        Op::MoveWindowToWorkspace {
            window_id: Some(3),
            workspace_idx: 1,
        },
        Op::FocusOutput(1),
        Op::CompleteAnimations,
    ] {
        op.apply(&mut layout);
    }
    layout
}

#[test]
fn expose_focus_ring_can_override_window_rules_on_both_grids() {
    let mut config = Config::default();
    config.expose.show_icons = false;
    config.expose.show_titles = false;
    let mut params = TestWindowParams::new(1);
    let mut rules = ResolvedWindowRules::default();
    rules.focus_ring.off = true;
    params.rules = Some(rules);

    let mut backend = crate::backend::headless::Headless::new();
    backend.add_renderer().unwrap();
    backend
        .with_primary_renderer(|renderer| {
            for all_outputs in [false, true] {
                config.expose.show_focus_ring = None;
                let mut layout = check_ops_with_options(
                    Options::from_config(&config),
                    [Op::AddOutput(1), Op::AddWindow { params: params.clone() }],
                );
                let output = layout.active_output().unwrap().clone();
                if all_outputs {
                    layout.toggle_expose_all_outputs();
                } else {
                    layout.open_expose();
                }
                Op::CompleteAnimations.apply(&mut layout);

                let mut count_elements = |layout: &mut Layout<TestWindow>| {
                    layout.update_render_elements(Some(&output));
                    let mut count = 0;
                    layout.render_workspaces_for_output(
                        RenderCtx {
                            renderer,
                            target: crate::render_helpers::RenderTarget::Output,
                            xray: None,
                        },
                        &output,
                        true,
                        &mut |_| count += 1,
                    );
                    count
                };
                let default_count = count_elements(&mut layout);
                config.expose.show_focus_ring = Some(true);
                layout.update_config(&config);
                assert!(count_elements(&mut layout) > default_count);

                config.expose.show_focus_ring = Some(false);
                layout.update_config(&config);
                assert_eq!(count_elements(&mut layout), default_count);
            }
        })
        .unwrap();
}

#[test]
fn expose_preserves_floating_window_stacking_during_transitions() {
    let mut config = Config::default();
    config.layout.border.off = false;
    config.expose.show_icons = false;
    config.expose.show_titles = false;
    config.animations.expose_open_close.0.kind = Kind::Easing(EasingParams {
        duration_ms: 1000,
        curve: Curve::Linear,
    });
    let mut floating = TestWindowParams::new(1);
    // The floating window opens first, so opening order disagrees with desktop stacking.
    floating.is_floating = true;
    let mut layout = check_ops_with_options(
        Options::from_config(&config),
        [
            Op::AddOutput(1),
            Op::AddWindow { params: floating },
            Op::AddWindow {
                params: TestWindowParams::new(2),
            },
            Op::CompleteAnimations,
        ],
    );
    layout.focus_tiling();
    let output = layout.active_output().unwrap().clone();
    let (_, tiled_pos, _) = layout
        .workspaces()
        .flat_map(|(_, _, ws)| ws.tiles_with_render_positions())
        .find(|(tile, _, _)| tile.window().id() == &2)
        .unwrap();
    layout.move_floating_window(
        Some(&1),
        PositionChange::SetFixed(tiled_pos.x + 10.),
        PositionChange::SetFixed(tiled_pos.y + 10.),
        false,
    );

    let mut backend = crate::backend::headless::Headless::new();
    backend.add_renderer().unwrap();
    backend
        .with_primary_renderer(|renderer| {
            // Test windows render only their borders. The element IDs identify the windows
            // even as the transition changes their positions and sizes.
            let mut render = |layout: &mut Layout<TestWindow>| {
                layout.update_render_elements(Some(&output));
                let mut elements = Vec::new();
                layout.render_workspaces_for_output(
                    RenderCtx {
                        renderer,
                        target: crate::render_helpers::RenderTarget::Output,
                        xray: None,
                    },
                    &output,
                    false,
                    &mut |elem| elements.push((elem.id().clone(), elem.geometry(1.0.into()))),
                );
                elements
            };
            let desktop = render(&mut layout);
            let [(floating, _), (tiled, _)] = desktop.as_slice() else {
                panic!("expected one border per window, got {desktop:?}");
            };

            let mut check_frame = |layout: &mut Layout<TestWindow>, check_hit: bool| {
                let elements = render(layout);
                let [(front, front_rect), (back, back_rect)] = elements.as_slice() else {
                    panic!("expected one border per window, got {elements:?}");
                };
                assert_eq!((front, back), (floating, tiled));
                let overlap = front_rect.intersection(*back_rect).unwrap();
                if check_hit {
                    let pos = center(overlap.to_f64().to_logical(1.));
                    let (window, _) = layout.window_under(&output, pos).unwrap();
                    assert_eq!(window.id(), &1);
                }
            };

            layout.open_expose();
            Op::AdvanceAnimations { msec_delta: 5 }.apply(&mut layout);
            check_frame(&mut layout, true);
            Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
            layout.close_expose();
            Op::AdvanceAnimations { msec_delta: 995 }.apply(&mut layout);
            check_frame(&mut layout, false);
            Op::CompleteAnimations.apply(&mut layout);

            assert!(layout.all_outputs_expose_gesture_begin(true));
            assert!(layout.all_outputs_expose_gesture_update(-0.5, Duration::ZERO));
            check_frame(&mut layout, true);
            assert!(layout.all_outputs_expose_gesture_update(-99.5, Duration::from_secs(1)));
            assert!(layout.all_outputs_expose_gesture_end(Duration::from_secs(2), false, None));
            Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
            assert!(layout.all_outputs_expose_gesture_begin(false));
            assert!(layout.all_outputs_expose_gesture_update(99.5, Duration::from_secs(3)));
            check_frame(&mut layout, true);
        })
        .unwrap();
}

#[test]
fn expose_is_local_to_its_host_output() {
    let mut layout = setup_two_outputs();
    let host = layout.active_output().unwrap().clone();
    let remote = layout.outputs().find(|output| **output != host).unwrap().clone();

    layout.open_expose();

    assert!(layout.is_expose_open_on_output(&host));
    assert!(!layout.is_expose_open_on_output(&remote));
    assert_eq!(layout.monitors().filter(|mon| mon.is_expose_open()).count(), 1);
    assert_eq!(layout.windows_rendered_on_output(&remote).count(), 1);
    layout.verify_invariants();
}

#[test]
fn expose_can_be_opened_and_closed_independently_on_each_output() {
    let mut layout = setup_two_outputs();
    let first = layout.active_output().unwrap().clone();
    layout.open_expose();
    Op::FocusOutput(2).apply(&mut layout);
    let second = layout.active_output().unwrap().clone();
    assert_ne!(first, second);
    layout.open_expose();

    assert!(layout.is_expose_open_on_output(&first));
    assert!(layout.is_expose_open_on_output(&second));
    layout.toggle_expose();
    assert!(layout.is_expose_open_on_output(&first));
    assert!(!layout.is_expose_open_on_output(&second));
    layout.verify_invariants();
}

fn all_targets(
    layout: &Layout<TestWindow>,
    output: &Output,
) -> Vec<(usize, Rectangle<f64, Logical>)> {
    let mut tiles: Vec<_> = layout
        .workspaces()
        .flat_map(|(_, _, ws)| ws.tiles())
        .collect();
    tiles.sort_by_key(|tile| tile.opening_order);
    let sizes: Vec<_> = tiles.iter().map(|tile| tile.tile_size()).collect();
    let rects = crate::layout::expose::arrange(
        &sizes,
        layout.monitor_for_output(output).unwrap().working_area,
        16.,
        layout.options.expose.captions_enabled(),
    );
    tiles
        .into_iter()
        .zip(rects)
        .map(|(tile, rect)| (*tile.window().id(), rect))
        .collect()
}

#[test]
fn all_outputs_expose_geometry_follows_the_swipe_until_release() {
    let mut layout = setup_two_outputs();
    let native = overview_geometries(&layout);

    assert!(layout.all_outputs_expose_gesture_begin(true));
    assert!(layout.all_outputs_expose_gesture_update(-50., Duration::ZERO));
    let halfway = layout.expose_geometries_global();
    assert_ne!(halfway, native);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    assert_geometries_eq(&layout.expose_geometries_global(), &halfway);
    assert!(layout.all_outputs_expose_gesture_update(50., Duration::from_secs(1)));
    assert_geometries_eq(&layout.expose_geometries_global(), &native);
    assert!(layout.all_outputs_expose_gesture_update(-75., Duration::from_secs(2)));
    let before_release = layout.expose_geometries_global();
    assert!(layout.all_outputs_expose_gesture_end(Duration::from_secs(3), false, None));
    assert_geometries_eq(&layout.expose_geometries_global(), &before_release);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    assert!(layout.is_all_outputs_expose_open());
    let open = layout.expose_geometries_global();

    assert!(layout.all_outputs_expose_gesture_begin(false));
    assert!(layout.all_outputs_expose_gesture_update(1.75, Duration::from_secs(4)));
    assert_ne!(layout.expose_geometries_global(), open);
    assert!(layout.all_outputs_expose_gesture_update(48.25, Duration::from_millis(4100)));
    assert_geometries_eq(&layout.expose_geometries_global(), &halfway);
    assert!(layout.all_outputs_expose_gesture_end(Duration::from_secs(5), true, None));
    assert_geometries_eq(&layout.expose_geometries_global(), &halfway);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    assert_geometries_eq(&layout.expose_geometries_global(), &open);

    assert!(layout.all_outputs_expose_gesture_begin(false));
    assert!(layout.all_outputs_expose_gesture_update(75., Duration::from_secs(6)));
    let before_release = layout.expose_geometries_global();
    assert!(layout.all_outputs_expose_gesture_end(Duration::from_secs(7), false, None));
    assert!(!layout.is_all_outputs_expose_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &before_release);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    assert!(layout.all_outputs_expose_output().is_none());
    layout.verify_invariants();
}

#[test]
fn opening_expose_swipe_scales_the_grid_together_past_full_travel() {
    let mut layout = setup_two_outputs();
    layout.update_config(&Config::default());
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    let output = layout.active_output().unwrap();
    let grid_center = center(layout.monitor_for_output(output).unwrap().working_area);
    let targets = all_targets(&layout, output);

    assert!(layout.all_outputs_expose_gesture_begin(true));
    assert!(layout.all_outputs_expose_gesture_update(-100., Duration::ZERO));
    assert_geometries_eq(&layout.expose_geometries_global(), &targets);
    assert!(layout.all_outputs_expose_gesture_update(-10., Duration::from_millis(25)));
    let slight = layout.expose_geometries_global();
    assert!(layout.all_outputs_expose_gesture_update(-180., Duration::from_millis(50)));
    let stretched = layout.expose_geometries_global();
    let scale = stretched[0].1.size.w / targets[0].1.size.w;
    assert!((0.99..1.).contains(&scale));
    assert!(stretched[0].1.size.w < slight[0].1.size.w);
    let expected: Vec<_> = targets
        .iter()
        .map(|&(id, rect)| {
            let loc = grid_center + (rect.loc - grid_center).upscale(scale);
            (id, Rectangle::new(loc, rect.size.upscale(scale)))
        })
        .collect();
    assert_geometries_eq(&stretched, &expected);

    assert!(layout.all_outputs_expose_gesture_end(Duration::from_millis(60), false, None));
    assert!(layout.is_all_outputs_expose_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &stretched);
    Op::AdvanceAnimations { msec_delta: 100 }.apply(&mut layout);
    let returning = layout.expose_geometries_global();
    assert!(returning[0].1.size.w > stretched[0].1.size.w);
    Op::AdvanceAnimations { msec_delta: 900 }.apply(&mut layout);
    assert_geometries_eq(&layout.expose_geometries_global(), &targets);
}

#[test]
fn all_outputs_expose_gesture_rubber_bands_at_the_closed_end() {
    let mut layout = setup_two_outputs();
    layout.update_config(&Config::default());
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    let native = overview_geometries(&layout);
    layout.toggle_expose_all_outputs();
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    let remote = |geometries: &[(usize, Rectangle<f64, Logical>)]| {
        geometries.iter().find(|(id, _)| *id == 3).unwrap().1
    };

    let original = remote(&native);

    assert!(layout.all_outputs_expose_gesture_begin(false));
    assert!(layout.all_outputs_expose_gesture_update(118., Duration::ZERO));
    let slight = remote(&layout.expose_geometries_global());
    assert!(slight.size.w > original.size.w);
    assert!(layout.all_outputs_expose_gesture_update(1800., Duration::from_millis(100)));
    let stretched = layout.expose_geometries_global();
    let enlarged = remote(&stretched);
    assert!(enlarged.size.w > slight.size.w);
    assert!(enlarged.size.w < original.size.w * 1.01);
    assert!((center(enlarged).x - center(original).x).abs() < 0.001);
    assert!((center(enlarged).y - center(original).y).abs() < 0.001);

    assert!(layout.all_outputs_expose_gesture_end(Duration::from_millis(300), false, None));
    assert!(!layout.is_all_outputs_expose_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &stretched);
    Op::AdvanceAnimations { msec_delta: 100 }.apply(&mut layout);
    let returning = remote(&layout.expose_geometries_global());
    assert!(original.size.w < returning.size.w && returning.size.w < enlarged.size.w);
    Op::AdvanceAnimations { msec_delta: 900 }.apply(&mut layout);
    assert!(layout.all_outputs_expose_output().is_none());
    assert_geometries_eq(&overview_geometries(&layout), &native);
    layout.verify_invariants();
}

#[test]
fn closing_expose_swipe_confirms_hover_only_when_completed() {
    let mut layout = setup_two_outputs();
    let mut config = Config::default();
    config.expose.focus_hovered_on_close = true;
    layout.update_config(&config);
    layout.toggle_expose_all_outputs();
    Op::CompleteAnimations.apply(&mut layout);
    let selected = *layout.focus().unwrap().id();
    let hovered = layout
        .windows()
        .map(|(_, win)| *win.id())
        .find(|id| *id != selected)
        .unwrap();

    assert!(layout.all_outputs_expose_gesture_begin(false));
    assert!(layout.all_outputs_expose_gesture_update(120., Duration::ZERO));
    assert!(layout.all_outputs_expose_gesture_end(Duration::from_secs(1), true, Some(&hovered)));
    assert!(layout.is_all_outputs_expose_open());
    assert_eq!(*layout.focus().unwrap().id(), selected);
    Op::CompleteAnimations.apply(&mut layout);

    assert!(layout.all_outputs_expose_gesture_begin(false));
    assert!(layout.all_outputs_expose_gesture_update(120., Duration::from_secs(2)));
    assert!(layout.all_outputs_expose_gesture_end(Duration::from_secs(3), false, Some(&hovered)));
    assert!(!layout.is_all_outputs_expose_open());
    assert_eq!(*layout.focus().unwrap().id(), hovered);
}

#[test]
fn cancelling_an_expose_swipe_restores_overview() {
    let mut layout = setup_two_outputs();
    layout.open_overview();
    Op::CompleteAnimations.apply(&mut layout);
    let overview = overview_geometries(&layout);

    assert!(layout.all_outputs_expose_gesture_begin(true));
    assert!(layout.all_outputs_expose_gesture_update(-100., Duration::ZERO));
    assert!(layout.all_outputs_expose_gesture_end(Duration::from_millis(200), true, None));
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    assert!(layout.all_outputs_expose_output().is_none());
    assert!(layout.is_overview_open());
    assert_geometries_eq(&overview_geometries(&layout), &overview);
}

#[test]
fn all_outputs_expose_shows_remote_windows_without_moving_them() {
    let mut layout = setup_two_outputs();
    let host = layout.active_output().unwrap().clone();
    let targets = all_targets(&layout, &host);
    assert_eq!(
        targets.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    layout.toggle_expose_all_outputs();
    assert!(layout.is_all_outputs_expose_open());
    assert!(layout.monitors().all(|mon| !mon.is_expose_open()));
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    for (id, rect) in targets {
        let (window, hit) = layout.window_under(&host, center(rect)).unwrap();
        assert_eq!(*window.id(), id);
        assert!(matches!(hit, HitType::Activate { .. }));
    }
    assert_eq!(
        layout
            .windows_for_output(&host)
            .map(|win| *win.id())
            .collect::<Vec<_>>()
            .len(),
        2
    );
    assert_eq!(layout.windows_rendered_on_output(&host).count(), 3);
    let remote = layout
        .windows()
        .find(|(_, win)| *win.id() == 3)
        .unwrap()
        .0
        .unwrap()
        .output
        .clone();
    assert_ne!(remote, host);
    assert!(layout.is_all_outputs_expose_on_output(&host));
    assert!(!layout.is_all_outputs_expose_on_output(&remote));
    assert_eq!(layout.windows_rendered_on_output(&remote).count(), 1);
    layout.select_expose_window(&3);
    assert!(!layout.is_expose_open());
    assert_eq!(*layout.focus().unwrap().id(), 3);
    assert_eq!(layout.active_output(), Some(&remote));
    Op::CompleteAnimations.apply(&mut layout);
    assert!(layout.all_outputs_expose_output().is_none());
    layout.verify_invariants();
}

#[test]
fn remote_thumbnails_fly_towards_their_output_when_all_outputs_expose_closes() {
    let mut layout = setup_two_outputs();
    let host = layout.active_output().unwrap().clone();
    let remote = layout.outputs().find(|output| **output != host).unwrap().clone();
    remote.change_current_state(None, None, None, Some((1920, 0).into()));
    layout.toggle_expose_all_outputs();
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    let before = layout
        .expose_geometries_global()
        .into_iter()
        .find(|(id, _)| *id == 3)
        .unwrap()
        .1;

    layout.close_expose();
    Op::AdvanceAnimations { msec_delta: 500 }.apply(&mut layout);
    let during = layout
        .expose_geometries_global()
        .into_iter()
        .find(|(id, _)| *id == 3)
        .unwrap()
        .1;

    assert!(during.loc.x > before.loc.x, "{during:?} did not move right from {before:?}");
    Op::AdvanceAnimations { msec_delta: 500 }.apply(&mut layout);
    assert!(layout.all_outputs_expose_output().is_none());
    layout.verify_invariants();
}

#[test]
fn resizing_a_window_restarts_expose_from_its_current_rectangle() {
    for all_outputs in [false, true] {
        let mut layout = if all_outputs { setup_two_outputs() } else { setup() };
        if all_outputs {
            layout.toggle_expose_all_outputs();
        } else {
            layout.open_expose();
        }
        Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
        let before = layout
            .expose_geometries_global()
            .into_iter()
            .find(|(id, _)| *id == 1)
            .unwrap()
            .1;

        Op::SetForcedSize {
            id: 1,
            size: Some(Size::from((300, 100))),
        }
        .apply(&mut layout);
        Op::Communicate(1).apply(&mut layout);
        layout.update_render_elements(None);
        let after = layout
            .expose_geometries_global()
            .into_iter()
            .find(|(id, _)| *id == 1)
            .unwrap()
            .1;

        assert_eq!(after, before);
        layout.verify_invariants();
    }
}

#[test]
fn all_outputs_keyboard_navigation_keeps_the_original_host() {
    let mut layout = setup_two_outputs();
    let host = layout.active_output().unwrap().clone();
    layout.toggle_expose_all_outputs();
    for expected in [3, 1, 2] {
        layout.cycle_expose(true);
        assert_eq!(*layout.focus().unwrap().id(), expected);
        assert_eq!(layout.active_output(), Some(&host));
        assert_eq!(layout.all_outputs_expose_output(), Some(&host));
        assert!(layout.is_expose_open());
    }
    layout.confirm_expose();
    assert_eq!(*layout.focus().unwrap().id(), 2);
    assert!(!layout.is_expose_open());
    layout.verify_invariants();
}

#[test]
fn all_outputs_actions_apply_to_selection_without_changing_real_focus() {
    let mut layout = setup_two_outputs();
    let host = layout.active_output().unwrap().clone();
    let real_focus = *layout.active_monitor_ref().unwrap().active_window().unwrap().id();
    layout.toggle_expose_all_outputs();
    layout.cycle_expose(true);
    assert_eq!(*layout.focus().unwrap().id(), 3);

    layout.set_column_width(SizeChange::SetFixed(300));

    let remote = layout
        .windows()
        .find(|(_, window)| *window.id() == 3)
        .unwrap()
        .1;
    assert_eq!(remote.requested_size().unwrap().w, 300);
    layout.toggle_window_floating(None);
    let (_, _, remote_workspace) = layout
        .workspaces()
        .find(|(_, _, ws)| ws.has_window(&3))
        .unwrap();
    assert!(remote_workspace.is_floating(&3));
    layout.set_window_floating(None, false);
    let (_, _, remote_workspace) = layout
        .workspaces()
        .find(|(_, _, ws)| ws.has_window(&3))
        .unwrap();
    assert!(!remote_workspace.is_floating(&3));
    assert_eq!(layout.active_output(), Some(&host));
    assert_eq!(
        *layout.active_monitor_ref().unwrap().active_window().unwrap().id(),
        real_focus
    );
    assert!(layout.is_all_outputs_expose_open());
    layout.verify_invariants();
}

#[test]
fn floating_actions_ignore_closed_expose_selection_during_swipe() {
    let mut layout = setup();
    assert!(layout.all_outputs_expose_gesture_begin(true));
    assert!(layout.all_outputs_expose_gesture_update(-120., Duration::ZERO));
    assert_eq!(layout.focus().unwrap().id(), &2);

    Op::CloseWindow(2).apply(&mut layout);
    layout.update_render_elements(None);
    layout.toggle_window_floating(None);
    layout.set_window_floating(None, true);
    let (_, _, workspace) = layout
        .workspaces()
        .find(|(_, _, ws)| ws.has_window(&1))
        .unwrap();
    assert!(!workspace.is_floating(&1));

    assert!(layout.all_outputs_expose_gesture_end(Duration::from_millis(100), false, None));
    layout.update_render_elements(None);
    assert_eq!(layout.focus().unwrap().id(), &1);
    layout.toggle_window_floating(None);
    let (_, _, workspace) = layout
        .workspaces()
        .find(|(_, _, ws)| ws.has_window(&1))
        .unwrap();
    assert!(workspace.is_floating(&1));
    layout.verify_invariants();
}

#[test]
fn closing_expose_selection_follows_layout_focus() {
    for all_outputs in [false, true] {
        let mut layout = check_ops([
            Op::AddOutput(1),
            Op::AddWindow {
                params: TestWindowParams::new(1),
            },
            Op::AddWindow {
                params: TestWindowParams::new(2),
            },
            Op::AddWindow {
                params: TestWindowParams::new(3),
            },
        ]);
        if all_outputs {
            layout.toggle_expose_all_outputs();
        } else {
            layout.open_expose();
        }

        for id in [3, 2, 1] {
            assert_eq!(layout.focus_with_output_raw().unwrap().0.id(), &id);
            assert_eq!(layout.focus().unwrap().id(), &id, "all_outputs={all_outputs}");
            Op::CloseWindow(id).apply(&mut layout);
            layout.update_render_elements(None);
            assert!(layout.is_expose_open());
        }
        assert!(layout.focus().is_none());
    }
}

#[test]
fn all_outputs_grid_updates_after_windows_and_outputs_change() {
    let mut layout = setup_two_outputs();
    let host = layout.active_output().unwrap().clone();
    layout.toggle_expose_all_outputs();
    Op::FocusOutput(2).apply(&mut layout);
    Op::AddWindow {
        params: TestWindowParams::new(4),
    }
    .apply(&mut layout);
    Op::CloseWindow(3).apply(&mut layout);
    Op::AddOutput(3).apply(&mut layout);
    layout.update_render_elements(Some(&host));
    assert_eq!(layout.all_outputs_expose_output(), Some(&host));
    assert!(layout.monitors().all(|mon| !mon.is_expose_open()));
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    for (id, rect) in all_targets(&layout, &host) {
        assert_eq!(
            *layout.window_under(&host, center(rect)).unwrap().0.id(),
            id
        );
    }
    Op::RemoveOutput(2).apply(&mut layout);
    layout.update_render_elements(None);
    assert!(layout.is_all_outputs_expose_open());
    Op::RemoveOutput(1).apply(&mut layout);
    assert!(!layout.is_all_outputs_expose_open());
    layout.verify_invariants();
}

#[test]
fn all_outputs_mode_switching_and_reopening_are_mutually_exclusive() {
    let mut layout = setup_two_outputs();
    layout.open_expose();
    layout.toggle_expose_all_outputs();
    assert!(layout.is_all_outputs_expose_open());
    assert!(layout.monitors().all(|mon| !mon.is_expose_open()));
    layout.toggle_expose_all_outputs();
    assert!(!layout.is_expose_open());
    layout.toggle_expose_all_outputs();
    assert!(layout.is_all_outputs_expose_open());
    layout.toggle_overview();
    assert!(layout.is_overview_open());
    assert!(layout.all_outputs_expose_output().is_some());
    Op::CompleteAnimations.apply(&mut layout);
    assert!(layout.all_outputs_expose_output().is_none());
    layout.toggle_expose_all_outputs();
    assert!(!layout.is_overview_open());
    layout.close_expose();
    layout.open_expose();
    assert!(layout.is_expose_open());
    assert!(layout.all_outputs_expose_output().is_some());
    Op::CompleteAnimations.apply(&mut layout);
    assert!(layout.all_outputs_expose_output().is_none());
    layout.verify_invariants();
}

#[test]
fn expose_and_overview_transitions_preserve_window_geometry() {
    let mut layout = setup();
    layout.open_expose();
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    let expose = layout.expose_geometries_global();
    let overview = {
        layout.overview_open = true;
        layout.overview_progress = Some(OverviewProgress::Open);
        layout.set_monitors_overview_state();
        let geometries = overview_geometries(&layout);
        layout.overview_open = false;
        layout.overview_progress = None;
        layout.set_monitors_overview_state();
        geometries
    };

    layout.toggle_overview();
    assert!(layout.is_overview_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &expose);
    Op::AdvanceAnimations { msec_delta: 500 }.apply(&mut layout);
    let midpoint: Vec<_> = expose
        .iter()
        .map(|(id, from)| {
            let to = overview.iter().find(|(other, _)| other == id).unwrap().1;
            (
                *id,
                Rectangle::new(
                    from.loc + (to.loc - from.loc).upscale(0.5),
                    Size::from((
                        (from.size.w + to.size.w) / 2.,
                        (from.size.h + to.size.h) / 2.,
                    )),
                ),
            )
        })
        .collect();
    assert_geometries_eq(&layout.expose_geometries_global(), &midpoint);
    Op::AdvanceAnimations { msec_delta: 500 }.apply(&mut layout);
    assert!(layout.expose_geometries_global().is_empty());

    let overview = overview_geometries(&layout);
    layout.toggle_expose();
    assert!(!layout.is_overview_open());
    assert!(layout.is_expose_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &overview);
    layout.verify_invariants();
}

#[test]
fn local_and_all_outputs_expose_transition_without_normal_layout() {
    let mut layout = setup_two_outputs();
    layout.open_expose();
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    let local = layout.expose_geometries_global();

    layout.toggle_expose_all_outputs();
    assert!(layout.is_all_outputs_expose_open());
    let transition = layout.expose_geometries_global();
    let host_windows: Vec<_> = transition
        .into_iter()
        .filter(|(id, _)| local.iter().any(|(local_id, _)| local_id == id))
        .collect();
    assert_geometries_eq(&host_windows, &local);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    let all_outputs = layout.expose_geometries_global();

    layout.toggle_expose();
    assert!(!layout.is_all_outputs_expose_open());
    assert_eq!(layout.monitors().filter(|mon| mon.is_expose_open()).count(), 1);
    assert_geometries_eq(&layout.expose_geometries_global(), &all_outputs);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    assert!(layout.all_outputs_expose_output().is_none());
    assert_eq!(layout.monitors().filter(|mon| mon.is_expose_open()).count(), 1);
    assert_geometries_eq(&layout.expose_geometries_global(), &local);
    layout.verify_invariants();
}

#[test]
fn overview_and_all_outputs_expose_transition_without_normal_layout() {
    let mut layout = setup_two_outputs();
    layout.toggle_overview();
    Op::CompleteAnimations.apply(&mut layout);
    let overview = overview_geometries(&layout);

    layout.toggle_expose_all_outputs();
    assert!(!layout.is_overview_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &overview);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    let all_outputs = layout.expose_geometries_global();

    layout.toggle_overview();
    assert!(layout.is_overview_open());
    assert!(!layout.is_all_outputs_expose_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &all_outputs);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    assert!(layout.all_outputs_expose_output().is_none());
    assert_geometries_eq(&overview_geometries(&layout), &overview);
    layout.verify_invariants();
}

#[test]
fn interrupted_mode_transitions_restart_from_current_geometry() {
    let mut layout = setup_two_outputs();

    layout.toggle_expose_all_outputs();
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    layout.toggle_expose();
    Op::AdvanceAnimations { msec_delta: 500 }.apply(&mut layout);
    let all_to_local = layout.expose_geometries_global();
    layout.toggle_expose_all_outputs();
    assert!(layout.is_all_outputs_expose_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &all_to_local);

    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    layout.toggle_overview();
    Op::AdvanceAnimations { msec_delta: 500 }.apply(&mut layout);
    let all_to_overview = layout.expose_geometries_global();
    layout.toggle_expose_all_outputs();
    assert!(!layout.is_overview_open());
    assert!(layout.is_all_outputs_expose_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &all_to_overview);

    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    layout.toggle_expose();
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    layout.toggle_overview();
    Op::AdvanceAnimations { msec_delta: 500 }.apply(&mut layout);
    let local_to_overview = layout.expose_geometries_global();
    layout.toggle_expose();
    assert!(!layout.is_overview_open());
    assert!(layout.is_expose_open());
    assert_geometries_eq(&layout.expose_geometries_global(), &local_to_overview);
    layout.verify_invariants();
}

#[test]
fn selecting_a_window_switches_workspace_and_focus() {
    let mut layout = setup();
    let targets = targets(&layout);
    assert_eq!(
        targets.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        [1, 2]
    );
    layout.open_expose();
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    let output = layout.active_output().unwrap();
    for (id, rect) in targets {
        let pos = rect.loc + Point::from((rect.size.w / 2., rect.size.h / 2.));
        let (win, hit) = layout.window_under(output, pos).unwrap();
        assert_eq!(*win.id(), id);
        assert!(matches!(hit, HitType::Activate { .. }));
    }
    layout.select_expose_window(&1);
    assert!(!layout.is_expose_open());
    assert_eq!(layout.focus().unwrap().id(), &1);
    assert!(layout.active_workspace().unwrap().has_window(&1));
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    layout.verify_invariants();
}

#[test]
fn visible_windows_move_directly_to_their_planned_positions() {
    let mut layout = setup();
    Op::MoveWindowToWorkspace {
        window_id: Some(1),
        workspace_idx: 0,
    }
    .apply(&mut layout);
    Op::FocusWorkspace(0).apply(&mut layout);
    Op::CompleteAnimations.apply(&mut layout);
    let (tile, origin, _) = layout
        .active_workspace()
        .unwrap()
        .tiles_with_render_positions()
        .find(|(tile, _, _)| tile.window().id() == &2)
        .unwrap();
    let original = Rectangle::new(origin, tile.tile_size());
    let target = targets(&layout)
        .into_iter()
        .find(|(id, _)| *id == 2)
        .unwrap()
        .1;
    let output = layout.active_output().unwrap().clone();
    layout.open_expose();
    let center = |rect: Rectangle<f64, Logical>| {
        rect.loc + Point::from((rect.size.w / 2., rect.size.h / 2.))
    };
    assert_eq!(
        layout
            .window_under(&output, center(original))
            .unwrap()
            .0
            .id(),
        &2
    );
    Op::AdvanceAnimations { msec_delta: 500 }.apply(&mut layout);
    let midpoint = Rectangle::new(
        original.loc + (target.loc - original.loc).upscale(0.5),
        Size::from((
            (original.size.w + target.size.w) / 2.,
            (original.size.h + target.size.h) / 2.,
        )),
    );
    assert_eq!(
        layout
            .window_under(&output, center(midpoint))
            .unwrap()
            .0
            .id(),
        &2
    );
    // Reopening during the transition must retain the current position and size.
    layout.close_expose();
    layout.open_expose();
    assert_eq!(
        layout
            .window_under(&output, center(midpoint))
            .unwrap()
            .0
            .id(),
        &2
    );
    layout.verify_invariants();
}

#[test]
fn keyboard_selection_does_not_change_focus_until_confirmed() {
    let mut layout = setup();
    let focus = *layout.focus().unwrap().id();
    layout.open_expose();
    layout.cycle_expose(true);
    let selected = *layout.focus().unwrap().id();
    assert_ne!(selected, focus);
    Op::AdvanceAnimations { msec_delta: 500 }.apply(&mut layout);
    layout.close_expose();
    assert_eq!(*layout.focus().unwrap().id(), focus);
    // Catch the closing transition and reverse it.
    layout.open_expose();
    assert!(layout.is_expose_open());
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    layout.confirm_expose();
    assert_eq!(*layout.focus().unwrap().id(), focus);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    layout.verify_invariants();
}

#[test]
fn external_focus_changes_do_not_replace_the_expose_selection() {
    let mut layout = setup();
    layout.open_expose();
    layout.activate_window(&1);
    layout.confirm_expose();
    assert_eq!(*layout.focus().unwrap().id(), 2);
    assert!(!layout.is_expose_open());
    layout.verify_invariants();
}

#[test]
fn expose_selection_follows_layout_focus_after_a_focus_action() {
    for all_outputs in [false, true] {
        let mut layout = setup_two_outputs();
        let host = layout.active_output().unwrap().clone();
        if all_outputs {
            layout.toggle_expose_all_outputs();
        } else {
            layout.open_expose();
        }

        layout.activate_window(&1);
        layout.sync_expose_selection(&host);
        assert_eq!(*layout.focus().unwrap().id(), 1);
        assert!(layout.is_expose_open_on_output(&host));

        layout.activate_window(&3);
        layout.sync_expose_selection(&host);
        assert_eq!(*layout.focus().unwrap().id(), 3);
        assert!(!layout.is_expose_open());
        layout.verify_invariants();
    }
}

#[test]
fn arrow_selection_changes_expose_target_without_changing_real_focus() {
    let mut layout = setup();
    layout.activate_window(&1);
    let real_focus = *layout.active_monitor_ref().unwrap().active_window().unwrap().id();
    layout.open_expose();
    layout.focus_expose(ExposeDirection::Right);
    assert_eq!(*layout.focus().unwrap().id(), 2);
    assert_eq!(
        *layout.active_monitor_ref().unwrap().active_window().unwrap().id(),
        real_focus
    );
    assert!(layout.is_expose_open());
    layout.focus_expose(ExposeDirection::Right);
    assert_eq!(*layout.focus().unwrap().id(), 2);
    assert_eq!(
        *layout.active_monitor_ref().unwrap().active_window().unwrap().id(),
        real_focus
    );
    layout.focus_expose(ExposeDirection::Left);
    assert_eq!(*layout.focus().unwrap().id(), 1);
    assert_eq!(
        *layout.active_monitor_ref().unwrap().active_window().unwrap().id(),
        real_focus
    );
    layout.verify_invariants();
}

#[test]
fn opening_overview_leaves_expose() {
    let mut layout = setup();
    layout.open_expose();
    layout.toggle_overview();
    assert!(!layout.is_expose_open());
    assert!(layout.is_overview_open());
    layout.open_expose();
    assert!(layout.is_expose_open());
    assert!(!layout.is_overview_open());
    layout.overview_gesture_begin();
    assert!(!layout.is_expose_open());
    assert!(layout.is_overview_open());
    layout.verify_invariants();
}

#[test]
fn windows_and_outputs_can_change_while_expose_is_open() {
    let mut layout = setup();
    layout.open_expose();
    Op::AddOutput(2).apply(&mut layout);
    assert_eq!(layout.monitors().filter(|mon| mon.is_expose_open()).count(), 1);
    Op::AddWindow {
        params: TestWindowParams::new(3),
    }
    .apply(&mut layout);
    Op::CloseWindow(2).apply(&mut layout);
    layout.update_render_elements(None);
    Op::AdvanceAnimations { msec_delta: 1000 }.apply(&mut layout);
    for (id, rect) in targets(&layout) {
        let pos = rect.loc + Point::from((rect.size.w / 2., rect.size.h / 2.));
        let (win, _) = layout
            .window_under(layout.active_output().unwrap(), pos)
            .unwrap();
        assert_eq!(*win.id(), id);
    }
    layout.verify_invariants();
}
