//! Exposé geometry is computed once, before starting its transition.

use std::cell::RefCell;
use std::mem;
use std::time::Duration;

use smithay::backend::renderer::element::utils::{
    Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::output::Output;
use smithay::utils::{Logical, Point, Rectangle, Scale, Size};

use super::monitor::{MonitorInnerRenderElement, MonitorRenderElement};
use super::tile::Tile;
use super::workspace::Workspace;
use super::{Layout, LayoutElement};
use crate::animation::{Animation, Clock, Curve};
use crate::input::swipe_tracker::SwipeTracker;
use crate::render_helpers::primary_gpu_texture::PrimaryGpuTextureRenderElement;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::scale_override::ScaleOverrideRenderElement;
use crate::render_helpers::texture::TextureRenderElement;
use crate::render_helpers::window_title::{Caption, TitleTexture};
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::RenderCtx;
use crate::rubber_band::RubberBand;

const CAPTION_SPACE: f64 = 30.;
const CAPTION_GAP: f64 = 6.;
pub(super) const WINDOW_GAP: f64 = 16.;
const MAX_THUMBNAIL_SCALE: f64 = 1.;
const SINGLETON_ROW_PENALTY: f64 = 0.125;
const HOVER_SCALE: f64 = 0.02;
const HOVER_DURATION_MS: u64 = 180;
// Vertical touchpad movement for the full Exposé transition.
const EXPOSE_GESTURE_MOVEMENT: f64 = 100.;
const EXPOSE_GESTURE_RUBBER_BAND: RubberBand = RubberBand {
    stiffness: 0.12,
    limit: 0.01,
};

#[derive(Debug)]
pub(super) struct ExposeWindow<I> {
    pub(super) id: I,
    pub(super) origin: Point<f64, Logical>,
    pub(super) target: Rectangle<f64, Logical>,
    pub(super) size: Size<f64, Logical>,
    pub(super) origin_size: Size<f64, Logical>,
    pub(super) grid_center: Option<Point<f64, Logical>>,
    pub(super) caption: RefCell<TitleTexture>,
    pub(super) hover: ExposeHover,
}

#[derive(Debug)]
pub(super) enum ExposeHover {
    Pending,
    Opening,
    None,
    Animated(Animation),
}

impl<I> ExposeWindow<I> {
    pub(super) fn start_from(&mut self, previous: &mut Self, progress: f64, gap: f64) {
        let rect = previous.render_geometry(progress, gap);
        self.origin = rect.loc;
        self.origin_size = rect.size;
        self.caption = mem::take(&mut previous.caption);
    }

    pub(super) fn geometry(&self, progress: f64) -> Rectangle<f64, Logical> {
        self.geometry_toward(self.target, progress)
    }

    fn geometry_toward(
        &self,
        target: Rectangle<f64, Logical>,
        progress: f64,
    ) -> Rectangle<f64, Logical> {
        if progress < 0. {
            let size = self.origin_size.upscale(1. - progress);
            let loc = self.origin - (size - self.origin_size).to_point().downscale(2.);
            return Rectangle::new(loc, size);
        }
        if progress > 1. {
            let center = self
                .grid_center
                .unwrap_or_else(|| target.loc + target.size.to_point().downscale(2.));
            let scale = 2. - progress;
            return Rectangle::new(
                center + (target.loc - center).upscale(scale),
                target.size.upscale(scale),
            );
        }
        Rectangle::new(
            self.origin + (target.loc - self.origin).upscale(progress),
            Size::from((
                self.origin_size.w + (target.size.w - self.origin_size.w) * progress,
                self.origin_size.h + (target.size.h - self.origin_size.h) * progress,
            )),
        )
    }

    pub(super) fn render_geometry(
        &self,
        progress: f64,
        hover_growth: f64,
    ) -> Rectangle<f64, Logical> {
        match &self.hover {
            ExposeHover::Opening => {
                let target = hover_geometry(self.target, 1., hover_growth);
                self.geometry_toward(target, progress)
            }
            ExposeHover::Animated(animation) => hover_geometry(
                self.geometry(progress),
                animation.clamped_value(),
                hover_growth,
            ),
            ExposeHover::Pending | ExposeHover::None => self.geometry(progress),
        }
    }

    fn set_hovered(&mut self, clock: &Clock, hovered: bool) {
        let to = f64::from(hovered);
        let from = match &self.hover {
            ExposeHover::Opening if hovered => return,
            ExposeHover::Opening => 1.,
            ExposeHover::Animated(animation) if animation.to() == to => return,
            ExposeHover::Animated(animation) => animation.clamped_value(),
            ExposeHover::Pending | ExposeHover::None => 0.,
        };
        self.hover = if from == to {
            if hovered {
                ExposeHover::Opening
            } else {
                ExposeHover::None
            }
        } else {
            ExposeHover::Animated(Animation::ease(
                clock.clone(),
                from,
                to,
                0.,
                HOVER_DURATION_MS,
                Curve::EaseOutQuad,
            ))
        };
    }

    pub(super) fn hover_animating(&self) -> bool {
        matches!(&self.hover, ExposeHover::Animated(animation) if !animation.is_done())
    }

    pub(super) fn render_caption<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        window: &impl LayoutElement,
        rect: Rectangle<f64, Logical>,
        scale: f64,
        alpha: f32,
        settings: niri_config::Expose,
    ) -> Option<MonitorRenderElement<R>> {
        if alpha <= 0. || ctx.target.should_block_out(window.rules().block_out_from) {
            return None;
        }

        // Use the final width for ellipsizing so the texture stays cached during the transition.
        let width_limit = (self.target.size.w * scale).floor() as i32;
        if self.target.size.w < CAPTION_SPACE || rect.size.w < CAPTION_SPACE {
            return None;
        }
        let texture = window.with_title_and_app_id(|title, app_id| {
            let title = title
                .filter(|_| settings.show_titles)
                .unwrap_or_default()
                .trim();
            let app_id = settings.show_icons.then_some(app_id.unwrap_or_default());
            if title.is_empty() && app_id.is_none() {
                return None;
            }
            let caption = Caption {
                width: width_limit,
                app_id,
                background: true,
            };
            self.caption
                .borrow_mut()
                .get(ctx.as_gles().renderer, title, scale, caption)
        })?;
        let mut size = texture.logical_size();
        size.w = size.w.min(rect.size.w);
        size.h = size.h.min(CAPTION_SPACE - CAPTION_GAP);
        let location = rect.loc
            + Point::from(((rect.size.w - size.w) / 2., rect.size.h + CAPTION_GAP));
        let location = location.to_physical_precise_round(scale).to_logical(scale);
        let elem = TextureRenderElement::from_texture_buffer(
            texture,
            location,
            alpha,
            Some(Rectangle::from_size(size)),
            None,
            Kind::Unspecified,
        );
        let elem = MonitorInnerRenderElement::ExposeCaption(PrimaryGpuTextureRenderElement(elem));
        let elem = RescaleRenderElement::from_element(elem, Point::default(), 1.);
        Some(RelocateRenderElement::from_element(
            elem,
            Point::default(),
            Relocate::Relative,
        ))
    }
}

fn hover_geometry(
    rect: Rectangle<f64, Logical>,
    hover: f64,
    hover_growth: f64,
) -> Rectangle<f64, Logical> {
    let scale = 1. + hover * HOVER_SCALE.min(hover_growth / rect.size.w.max(rect.size.h).max(1.));
    let size = rect.size.upscale(scale);
    Rectangle::new(rect.loc - (size - rect.size).to_point().downscale(2.), size)
}

pub(super) fn update_window_hover<I>(
    windows: &mut [ExposeWindow<I>],
    clock: &Clock,
    pointer: Option<Point<f64, Logical>>,
    progress: f64,
    settled: bool,
    gap: f64,
) {
    let opening = windows
        .first()
        .is_some_and(|window| matches!(window.hover, ExposeHover::Pending));
    if !opening && !settled {
        return;
    }

    // At the start of the transition, pick the preview that will land under the pointer.
    let hovered = pointer.and_then(|pos| {
        windows.iter().rposition(|window| {
            let rect = if opening {
                window.target
            } else {
                window.render_geometry(progress, gap)
            };
            rect.contains(pos)
        })
    });
    for (idx, window) in windows.iter_mut().enumerate() {
        let hovered = Some(idx) == hovered;
        if opening {
            window.hover = if hovered {
                ExposeHover::Opening
            } else {
                ExposeHover::None
            };
        } else {
            window.set_hovered(clock, hovered);
        }
    }
}

pub(super) fn windows_in_render_order<'a, W: LayoutElement + 'a>(
    workspaces: impl Iterator<Item = &'a Workspace<W>>,
    windows: &'a [ExposeWindow<W::Id>],
) -> impl Iterator<Item = (usize, &'a ExposeWindow<W::Id>, &'a Tile<W>)> {
    // Keep the workspace stack while thumbnails overlap. Hidden tabs and floating windows
    // hidden by fullscreen still get previews, behind the windows that are visible on the desktop.
    workspaces
        .flat_map(|ws| {
            [true, false].into_iter().flat_map(move |visible| {
                ws.tiles_with_render_positions()
                    .filter(move |&(_, _, shown)| shown == visible)
            })
        })
        .filter_map(move |(tile, _, _)| {
            let (idx, window) = windows
                .iter()
                .enumerate()
                .find(|(_, window)| &window.id == tile.window().id())?;
            Some((idx, window, tile))
        })
}

#[derive(Debug)]
pub(super) struct AllOutputsExpose<I> {
    pub(super) output: Output,
    pub(super) open: bool,
    progress: ExposeProgress,
    windows: Vec<ExposeWindow<I>>,
    area: Rectangle<f64, Logical>,
    selected: usize,
    caption_from: f32,
    destination: AllOutputsExposeDestination,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AllOutputsExposeDestination {
    Layout,
    LocalExpose,
    Overview,
    GestureOrigin,
}

#[derive(Debug)]
enum ExposeProgress {
    Animation(Animation),
    Gesture(ExposeGesture),
}

#[derive(Debug)]
struct ExposeGesture {
    tracker: SwipeTracker,
    start: f64,
    was_open: bool,
}

impl ExposeGesture {
    fn position(&self) -> f64 {
        self.start + self.tracker.pos() / EXPOSE_GESTURE_MOVEMENT
    }

    fn limits(&self) -> (f64, f64) {
        // A swipe can start during the previous swipe's return from overtravel.
        (self.start.min(0.), self.start.max(1.))
    }
}

impl ExposeProgress {
    fn value(&self) -> f64 {
        let rubber_band = EXPOSE_GESTURE_RUBBER_BAND;
        let value = match self {
            Self::Animation(animation) => animation.clamped_value(),
            Self::Gesture(gesture) => {
                let (min, max) = gesture.limits();
                rubber_band.clamp(min, max, gesture.position())
            }
        };
        value.clamp(-rubber_band.limit, 1. + rubber_band.limit)
    }

    fn is_done(&self) -> bool {
        matches!(self, Self::Animation(animation) if animation.is_done())
    }

    fn is_animating(&self) -> bool {
        matches!(self, Self::Animation(animation) if !animation.is_done())
    }
}

impl<I> AllOutputsExpose<I> {
    pub(super) fn selected_window(&self) -> Option<&I> {
        self.windows.get(self.selected).map(|window| &window.id)
    }

    pub(super) fn contains_window(&self, id: &I) -> bool
    where
        I: PartialEq,
    {
        self.windows.iter().any(|window| &window.id == id)
    }
}

impl<W: LayoutElement> Layout<W> {
    #[cfg(test)]
    pub(super) fn expose_geometries_global(&self) -> Vec<(W::Id, Rectangle<f64, Logical>)> {
        if let Some(expose) = &self.all_outputs_expose {
            let offset = expose.output.current_location().to_f64();
            let progress = expose.progress.value();
            return expose
                .windows
                .iter()
                .map(|window| {
                    let rect = window.geometry(progress);
                    (
                        window.id.clone(),
                        Rectangle::new(offset + rect.loc, rect.size),
                    )
                })
                .collect();
        }

        self.monitors()
            .flat_map(|mon| {
                let offset = mon.output.current_location().to_f64();
                mon.workspaces.iter().flat_map(move |ws| {
                    ws.tiles().filter_map(move |tile| {
                        let rect = mon.expose_window_geometry(tile.window().id())?;
                        Some((
                            tile.window().id().clone(),
                            Rectangle::new(offset + rect.loc, rect.size),
                        ))
                    })
                })
            })
            .collect()
    }

    pub fn all_outputs_expose_output(&self) -> Option<&Output> {
        self.all_outputs_expose
            .as_ref()
            .map(|expose| &expose.output)
    }

    /// Includes remote thumbnails without changing a window's output ownership.
    pub fn windows_rendered_on_output<'a>(
        &'a self,
        output: &'a Output,
    ) -> impl Iterator<Item = &'a W> + 'a {
        let include_all = self.is_all_outputs_expose_on_output(output);
        let remote = self
            .monitors()
            .filter(move |mon| include_all && mon.output != *output)
            .flat_map(|mon| mon.workspaces.iter().flat_map(|ws| ws.windows()));
        self.windows_for_output(output).chain(remote)
    }

    pub fn is_all_outputs_expose_open(&self) -> bool {
        self.all_outputs_expose
            .as_ref()
            .is_some_and(|expose| expose.open)
    }

    pub fn is_all_outputs_expose_on_output(&self, output: &Output) -> bool {
        self.all_outputs_expose
            .as_ref()
            .is_some_and(|expose| expose.output == *output)
    }

    fn all_outputs_expose_windows_in_render_order<'a>(
        &'a self,
        expose: &'a AllOutputsExpose<W::Id>,
    ) -> impl Iterator<Item = (usize, &'a ExposeWindow<W::Id>, &'a Tile<W>)> {
        let workspaces = self.monitors().flat_map(|mon| mon.workspaces.iter());
        windows_in_render_order(workspaces, &expose.windows)
    }

    pub(super) fn all_outputs_expose_window_under<'a>(
        &'a self,
        expose: &'a AllOutputsExpose<W::Id>,
        pos: Point<f64, Logical>,
    ) -> Option<&'a W> {
        if !expose.open {
            return None;
        }
        let progress = expose.progress.value();
        let gap = window_gap(expose.area, expose.windows.len(), WINDOW_GAP);
        self.all_outputs_expose_windows_in_render_order(expose)
            .find(|(_, window, _)| window.render_geometry(progress, gap).contains(pos))
            .map(|(_, _, tile)| tile.window())
    }

    pub fn toggle_expose_all_outputs(&mut self) {
        if self.is_all_outputs_expose_open() {
            self.close_all_outputs_expose();
            return;
        }
        if self.interactive_move.is_some() {
            return;
        }
        let Some(output) = self.active_output().cloned() else {
            return;
        };
        self.open_all_outputs_expose(output);
        self.finish_opening_all_outputs_expose();
    }

    fn finish_opening_all_outputs_expose(&mut self) {
        for mon in self.monitors_mut() {
            mon.cancel_expose();
        }
        self.overview_open = false;
        self.overview_progress = None;
        self.set_monitors_overview_state();
    }

    pub(crate) fn all_outputs_expose_gesture_begin(&mut self, opening: bool) -> bool {
        let was_open = self.is_all_outputs_expose_open();
        if opening == was_open || self.interactive_move.is_some() {
            return false;
        }

        if opening {
            let Some(output) = self.active_output().cloned() else {
                return false;
            };
            self.open_all_outputs_expose(output);
        }

        let expose = self.all_outputs_expose.as_ref().unwrap();
        let start = if opening { 0. } else { expose.progress.value() };
        let settled = !opening && start >= 1.;
        let native = settled.then(|| self.all_outputs_expose_windows(&expose.output));
        let expose = self.all_outputs_expose.as_mut().unwrap();
        if let Some(native) = native {
            // A window may have moved while its thumbnail was stationary.
            expose.caption_from = 0.;
            for window in &mut expose.windows {
                if let Some(native) = native.iter().find(|native| native.id == window.id) {
                    window.origin = native.target.loc;
                    window.origin_size = native.target.size;
                }
                window.set_hovered(&self.clock, false);
            }
        }
        expose.progress = ExposeProgress::Gesture(ExposeGesture {
            tracker: SwipeTracker::new(),
            start,
            was_open,
        });
        true
    }

    pub(crate) fn all_outputs_expose_gesture_update(&mut self, dy: f64, timestamp: Duration) -> bool {
        let Some(ExposeProgress::Gesture(gesture)) = self
            .all_outputs_expose
            .as_mut()
            .map(|expose| &mut expose.progress)
        else {
            return false;
        };
        gesture.tracker.push(-dy, timestamp);
        true
    }

    pub(crate) fn all_outputs_expose_gesture_end(
        &mut self,
        timestamp: Duration,
        cancelled: bool,
        hovered: Option<&W::Id>,
    ) -> bool {
        let Some(expose) = self.all_outputs_expose.as_mut() else {
            return false;
        };
        let hovered = hovered.filter(|window| expose.contains_window(window));
        let progress = expose.progress.value();
        let ExposeProgress::Gesture(gesture) = &mut expose.progress else {
            return false;
        };
        gesture.tracker.push(0., timestamp);
        let projected = gesture.start + gesture.tracker.projected_end_pos() / EXPOSE_GESTURE_MOVEMENT;
        let open = if cancelled {
            gesture.was_open
        } else {
            projected >= 0.5
        };
        if !open && gesture.was_open && self.options.expose.focus_hovered_on_close {
            if let Some(window) = hovered {
                self.select_expose_window(window);
                return true;
            }
        }
        if !open && gesture.was_open && gesture.start < 1. {
            // An interrupted opening or relayout may have started from thumbnail positions.
            self.close_all_outputs_expose();
            return true;
        }
        let past_target = if open { progress >= 1. } else { progress <= 0. };
        let velocity = if cancelled || past_target {
            0.
        } else {
            let (min, max) = gesture.limits();
            gesture.tracker.velocity() / EXPOSE_GESTURE_MOVEMENT
                * EXPOSE_GESTURE_RUBBER_BAND.clamp_derivative(min, max, gesture.position())
        };
        expose.progress = ExposeProgress::Animation(Animation::new(
            self.clock.clone(),
            progress,
            f64::from(open),
            velocity,
            self.options.animations.expose_open_close.0,
        ));
        expose.open = open;
        if open {
            self.finish_opening_all_outputs_expose();
        } else {
            // Return to the geometry the gesture started from, including a previous overview.
            expose.destination = AllOutputsExposeDestination::GestureOrigin;
        }
        true
    }

    /// Native coordinates relative to the host output, including offscreen workspaces.
    fn all_outputs_expose_windows(&self, output: &Output) -> Vec<ExposeWindow<W::Id>> {
        let mut windows: Vec<_> = self
            .monitors()
            .flat_map(|mon| {
                let offset = (mon.output.current_location() - output.current_location()).to_f64();
                let zoom = mon.overview_zoom();
                mon.workspaces_with_render_geo_cull(false)
                    .flat_map(move |(ws, geo)| {
                        ws.tiles_with_render_positions().map(move |(tile, pos, _)| {
                            let size = tile.tile_size();
                            let native = Rectangle::new(
                                offset + geo.loc + pos.upscale(zoom),
                                size.upscale(zoom),
                            );
                            let origin = mon
                                .expose_window_geometry(tile.window().id())
                                .map(|rect| Rectangle::new(offset + rect.loc, rect.size))
                                .unwrap_or(native);
                            (
                                tile.opening_order,
                                ExposeWindow {
                                    id: tile.window().id().clone(),
                                    origin: origin.loc,
                                    origin_size: origin.size,
                                    grid_center: None,
                                    target: native,
                                    size,
                                    caption: Default::default(),
                                    hover: ExposeHover::Pending,
                                },
                            )
                        })
                    })
            })
            .collect();
        windows.sort_by_key(|(order, _)| *order);
        windows.into_iter().map(|(_, window)| window).collect()
    }

    pub(super) fn open_all_outputs_expose(&mut self, output: Output) {
        let Some(mon) = self.monitor_for_output(&output) else {
            return;
        };
        let area = mon.working_area;
        let mut windows = self.all_outputs_expose_windows(&output);
        let sizes: Vec<_> = windows.iter().map(|window| window.size).collect();
        let targets = arrange(
            &sizes,
            area,
            WINDOW_GAP,
            self.options.expose.captions_enabled(),
        );
        let mut caption_from = 0.;
        let window_index = |id: &W::Id| windows.iter().position(|window| &window.id == id);
        let selected = self
            .all_outputs_expose
            .as_ref()
            .filter(|expose| expose.open && expose.output == output)
            .and_then(|expose| expose.selected_window())
            .and_then(window_index)
            .or_else(|| self.focus().and_then(|focused| window_index(focused.id())))
            .or_else(|| {
                self.focus_with_output_raw()
                    .and_then(|(focused, _)| window_index(focused.id()))
            })
            .unwrap_or(0);
        if let Some(previous) = &mut self.all_outputs_expose {
            let offset = (previous.output.current_location() - output.current_location()).to_f64();
            let progress = previous.progress.value();
            if previous.open {
                caption_from = previous.caption_from.max(caption_fade(progress));
            }
            let gap = window_gap(previous.area, previous.windows.len(), WINDOW_GAP);
            for window in &mut windows {
                if let Some(old) = previous.windows.iter_mut().find(|old| old.id == window.id) {
                    window.start_from(old, progress, gap);
                    window.origin += offset;
                }
            }
        }
        let grid_center = area.loc + area.size.to_point().downscale(2.);
        for (window, target) in windows.iter_mut().zip(targets) {
            window.target = target;
            window.grid_center = Some(grid_center);
        }
        self.all_outputs_expose = Some(AllOutputsExpose {
            output,
            open: true,
            windows,
            area,
            selected,
            caption_from,
            destination: AllOutputsExposeDestination::Layout,
            progress: ExposeProgress::Animation(Animation::new(
                self.clock.clone(),
                0.,
                1.,
                0.,
                self.options.animations.expose_open_close.0,
            )),
        });
    }

    pub(super) fn refresh_all_outputs_expose(&mut self) {
        let Some(expose) = self
            .all_outputs_expose
            .as_ref()
            .filter(|expose| expose.open && !matches!(expose.progress, ExposeProgress::Gesture(_)))
        else {
            return;
        };
        let output = expose.output.clone();
        let Some(mon) = self.monitor_for_output(&output) else {
            self.all_outputs_expose = None;
            return;
        };
        let windows = self.all_outputs_expose_windows(&output);
        if expose.area != mon.working_area
            || windows.len() != expose.windows.len()
            || windows
                .iter()
                .zip(&expose.windows)
                .any(|(a, b)| a.id != b.id || a.size != b.size)
        {
            self.open_all_outputs_expose(output);
        }
    }

    pub(super) fn cycle_all_outputs_expose(&mut self, forward: bool) {
        self.refresh_all_outputs_expose();
        let Some(expose) = &mut self.all_outputs_expose else {
            return;
        };
        let count = expose.windows.len();
        if count == 0 {
            return;
        }
        expose.selected = if forward {
            (expose.selected + 1) % count
        } else {
            (expose.selected + count - 1) % count
        };
    }

    pub(super) fn focus_all_outputs_expose(&mut self, direction: ExposeDirection) {
        self.refresh_all_outputs_expose();
        let Some(expose) = &mut self.all_outputs_expose else {
            return;
        };
        let targets: Vec<_> = expose.windows.iter().map(|window| window.target).collect();
        if let Some(idx) = neighbor(&targets, expose.selected, direction) {
            expose.selected = idx;
        }
    }

    /// Keep the Exposé selection in step with a focus change initiated by a compositor action.
    pub(crate) fn sync_expose_selection(&mut self, previous_output: &Output) {
        let output = self.active_output().cloned();
        if output.as_ref() != Some(previous_output) {
            self.close_expose_on_output(previous_output);
        }
        let Some(output) = output.filter(|output| self.is_expose_open_on_output(output)) else {
            return;
        };
        let window = self
            .focus_with_output_raw()
            .map(|(win, _)| win.id().clone());
        let updated = window.is_some_and(|window| {
            if let Some(expose) = self
                .all_outputs_expose
                .as_mut()
                .filter(|expose| expose.open && expose.output == output)
            {
                if let Some(idx) = expose.windows.iter().position(|preview| preview.id == window) {
                    expose.selected = idx;
                    return true;
                }
                return false;
            }
            self.monitor_for_output_mut(&output)
                .is_some_and(|mon| mon.set_expose_selection(&window))
        });
        if !updated {
            self.close_expose_on_output(&output);
        }
    }

    pub(super) fn close_all_outputs_expose(&mut self) {
        let Some(expose) = self.all_outputs_expose.as_ref() else {
            return;
        };
        let native = self.all_outputs_expose_windows(&expose.output);
        let targets = native
            .into_iter()
            .map(|window| (window.id, window.target))
            .collect();
        self.close_all_outputs_expose_to(targets, AllOutputsExposeDestination::Layout);
    }

    fn close_all_outputs_expose_to(
        &mut self,
        targets: Vec<(W::Id, Rectangle<f64, Logical>)>,
        destination: AllOutputsExposeDestination,
    ) {
        let Some(expose) = self.all_outputs_expose.as_mut() else {
            return;
        };
        let progress = expose.progress.value();
        let gap = window_gap(expose.area, expose.windows.len(), WINDOW_GAP);
        for window in &mut expose.windows {
            let rect = window.render_geometry(progress, gap);
            window.origin = rect.loc;
            window.origin_size = rect.size;
            window.hover = ExposeHover::None;
            if let Some((_, target)) = targets.iter().find(|(id, _)| *id == window.id) {
                window.target = *target;
            }
        }
        expose.open = false;
        expose.destination = destination;
        expose.progress = ExposeProgress::Animation(Animation::new(
            self.clock.clone(),
            0.,
            1.,
            0.,
            self.options.animations.expose_open_close.0,
        ));
    }

    fn local_expose_targets(&self, host: &Output) -> Vec<(W::Id, Rectangle<f64, Logical>)> {
        self.monitors()
            .flat_map(|mon| {
                let offset = (mon.output.current_location() - host.current_location()).to_f64();
                mon.workspaces.iter().flat_map(move |ws| {
                    ws.tiles().filter_map(move |tile| {
                        let target = mon.expose_window_target(tile.window().id())?;
                        Some((
                            tile.window().id().clone(),
                            Rectangle::new(offset + target.loc, target.size),
                        ))
                    })
                })
            })
            .collect()
    }

    pub(super) fn transition_all_outputs_to_local_expose(&mut self) {
        let Some(host) = self
            .all_outputs_expose
            .as_ref()
            .map(|expose| expose.output.clone())
        else {
            return;
        };
        if let Some(mon) = self.monitor_for_output_mut(&host) {
            mon.open_expose();
        }
        let local = self.local_expose_targets(&host);
        let expose = self.all_outputs_expose.as_ref().unwrap();
        let progress = expose.progress.value();
        let targets = expose
            .windows
            .iter()
            .map(|window| {
                let current = window.geometry(progress);
                let target = local
                    .iter()
                    .find(|(id, _)| *id == window.id)
                    .map_or(current, |(_, target)| *target);
                (window.id.clone(), target)
            })
            .collect();
        self.close_all_outputs_expose_to(targets, AllOutputsExposeDestination::LocalExpose);
    }

    pub(super) fn transition_all_outputs_to_overview(&mut self) {
        let Some(expose) = self.all_outputs_expose.as_ref() else {
            return;
        };
        let host = expose.output.clone();
        let progress = expose.progress.value();
        let overview = self.all_outputs_expose_windows(&host);
        let targets = expose
            .windows
            .iter()
            .map(|window| {
                let current = window.geometry(progress);
                let is_host_window = self
                    .windows()
                    .find(|(_, candidate)| candidate.id() == &window.id)
                    .and_then(|(mon, _)| mon)
                    .is_some_and(|mon| mon.output == host);
                let target = if is_host_window {
                    overview
                        .iter()
                        .find(|candidate| candidate.id == window.id)
                        .map_or(current, |candidate| candidate.target)
                } else {
                    current
                };
                (window.id.clone(), target)
            })
            .collect();
        self.close_all_outputs_expose_to(targets, AllOutputsExposeDestination::Overview);
    }

    pub(super) fn advance_all_outputs_expose(&mut self) {
        let Some(expose) = &self.all_outputs_expose else {
            return;
        };
        if !expose.open {
            if expose.progress.is_done() {
                self.all_outputs_expose = None;
                return;
            }
            let destination = expose.destination;
            let native = match destination {
                AllOutputsExposeDestination::Layout => self
                    .all_outputs_expose_windows(&expose.output)
                    .into_iter()
                    .map(|window| (window.id, window.target))
                    .collect(),
                AllOutputsExposeDestination::Overview | AllOutputsExposeDestination::GestureOrigin => {
                    return;
                }
                AllOutputsExposeDestination::LocalExpose => {
                    self.local_expose_targets(&expose.output)
                }
            };
            for window in &mut self.all_outputs_expose.as_mut().unwrap().windows {
                if let Some((_, target)) = native.iter().find(|(id, _)| *id == window.id) {
                    window.target = *target;
                }
            }
        }
    }

    pub(super) fn all_outputs_expose_animating(&self, output: Option<&Output>) -> bool {
        self.all_outputs_expose.as_ref().is_some_and(|expose| {
            output.is_none_or(|output| expose.output == *output)
                && (expose.progress.is_animating()
                    || expose.windows.iter().any(ExposeWindow::hover_animating)
                    || self.monitors().any(|mon| mon.are_animations_ongoing()))
        })
    }

    pub(crate) fn update_expose_hover(&mut self, pointer: Option<(&Output, Point<f64, Logical>)>) {
        let pointer_on = |output: &Output| {
            pointer
                .filter(|(under, _)| *under == output)
                .map(|(_, pos)| pos)
        };
        if let Some(expose) = self
            .all_outputs_expose
            .as_mut()
            .filter(|expose| expose.open)
        {
            let gap = window_gap(expose.area, expose.windows.len(), WINDOW_GAP);
            update_window_hover(
                &mut expose.windows,
                &self.clock,
                pointer_on(&expose.output),
                expose.progress.value(),
                expose.progress.is_done(),
                gap,
            );
        }
        for mon in self.monitors_mut() {
            mon.update_expose_hover(pointer_on(&mon.output));
        }
    }

    pub fn render_workspaces_for_output<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        output: &Output,
        focus_ring: bool,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
        if let Some(expose) = self
            .all_outputs_expose
            .as_ref()
            .filter(|expose| expose.output == *output)
        {
            let scale = output.current_scale().fractional_scale();
            let progress = expose.progress.value();
            let settings = self.options.expose;
            let caption_alpha = caption_alpha(
                expose.open || expose.destination == AllOutputsExposeDestination::GestureOrigin,
                progress,
                if expose.open { expose.caption_from } else { 0. },
                expose.area,
                settings,
            );
            let gap = window_gap(expose.area, expose.windows.len(), WINDOW_GAP);
            for (idx, window, tile) in self.all_outputs_expose_windows_in_render_order(expose) {
                let rect = window.render_geometry(progress, gap);
                if let Some(caption) = window.render_caption(
                    ctx.r(),
                    tile.window(),
                    rect,
                    scale,
                    caption_alpha,
                    settings,
                ) {
                    push(caption);
                }
                let size = tile.animated_tile_size();
                let zoom_x = rect.size.w / size.w.max(1.);
                let zoom_y = rect.size.h / size.h.max(1.);
                tile.render_expose(
                    ctx.r(),
                    Point::default(),
                    XrayPos::new(rect.loc, zoom_x),
                    focus_ring && expose.open && idx == expose.selected,
                    &mut |elem| {
                        // Tile elements were prepared at the source output's physical scale.
                        let elem = ScaleOverrideRenderElement::from_element(elem, tile.scale());
                        let elem = MonitorInnerRenderElement::ExposeAtSourceScale(elem);
                        let elem = RescaleRenderElement::from_element(
                            elem,
                            Point::default(),
                            Scale::from((
                                zoom_x * scale / tile.scale(),
                                zoom_y * scale / tile.scale(),
                            )),
                        );
                        push(RelocateRenderElement::from_element(
                            elem,
                            rect.loc.to_physical_precise_round(scale),
                            Relocate::Relative,
                        ));
                    },
                );
            }
        } else if let Some(mon) = self.monitor_for_output(output) {
            mon.render_workspaces(ctx, focus_ring, push);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExposeDirection {
    Left,
    Right,
    Up,
    Down,
}

/// Navigate by the final thumbnail positions, including layouts with a side group.
pub(super) fn neighbor(
    rects: &[Rectangle<f64, Logical>],
    selected: usize,
    direction: ExposeDirection,
) -> Option<usize> {
    let horizontal = matches!(direction, ExposeDirection::Left | ExposeDirection::Right);
    let backwards = matches!(direction, ExposeDirection::Left | ExposeDirection::Up);
    let axes = |rect: &Rectangle<f64, Logical>| {
        if horizontal {
            (rect.loc.x, rect.size.w, rect.loc.y, rect.size.h)
        } else {
            (rect.loc.y, rect.size.h, rect.loc.x, rect.size.w)
        }
    };
    let (start, length, cross_start, cross_length) = axes(rects.get(selected)?);
    rects
        .iter()
        .enumerate()
        .filter_map(|(idx, rect)| {
            let (other, other_length, cross, other_cross_length) = axes(rect);
            let gap = if backwards {
                start - (other + other_length)
            } else {
                other - (start + length)
            };
            let crosses =
                cross < cross_start + cross_length && cross + other_cross_length > cross_start;
            if idx == selected || gap < 0. || (horizontal && !crosses) {
                return None;
            }
            // Top edges keep all thumbnails in a row equally close for Up and Down.
            let distance = if horizontal {
                gap
            } else {
                (other - start).abs()
            };
            let offset =
                (cross + other_cross_length / 2. - (cross_start + cross_length / 2.)).abs();
            Some((idx, (distance, offset)))
        })
        .min_by(|(_, (a_distance, a_offset)), (_, (b_distance, b_offset))| {
            a_distance
                .total_cmp(b_distance)
                .then(a_offset.total_cmp(b_offset))
        })
        .map(|(idx, _)| idx)
}

fn caption_space(area: Rectangle<f64, Logical>, captions_enabled: bool) -> f64 {
    if captions_enabled && area.size.h >= CAPTION_SPACE * 3. {
        CAPTION_SPACE
    } else {
        0.
    }
}

pub(super) fn window_gap(area: Rectangle<f64, Logical>, count: usize, gap: f64) -> f64 {
    gap.min(area.size.w / (count + 3) as f64)
        .min(area.size.w / 4.)
        .min(area.size.h / 4.)
        .max(0.)
}

pub(super) fn caption_alpha(
    open: bool,
    progress: f64,
    from: f32,
    area: Rectangle<f64, Logical>,
    settings: niri_config::Expose,
) -> f32 {
    if open && caption_space(area, settings.captions_enabled()) > 0. {
        from.max(caption_fade(progress))
    } else {
        0.
    }
}

pub(super) fn caption_fade(progress: f64) -> f32 {
    ((progress - 0.75) * 4.).clamp(0., 1.) as f32
}

#[derive(Clone, Copy, Default)]
struct RowPlan {
    start: usize,
    height: f64,
    penalty: f64,
}

fn row_penalty(width: f64, available_width: f64, count: usize) -> f64 {
    let unused = 1. - width / available_width;
    let singleton = if count == 1 { SINGLETON_ROW_PENALTY } else { 0. };
    unused * unused + singleton
}

fn plan_rows(
    sizes: &[Size<f64, Logical>],
    available: Size<f64, Logical>,
    gap: f64,
    caption_space: f64,
    scale: f64,
    balance: bool,
    plans: &mut [Option<RowPlan>],
) {
    plans[0] = Some(RowPlan {
        height: -gap,
        ..Default::default()
    });
    let key = |height, penalty| {
        if balance {
            (penalty, height)
        } else {
            (height, penalty)
        }
    };
    // For each prefix, try every possible last row that fits in the available width.
    for end in 1..=sizes.len() {
        let mut best: Option<RowPlan> = None;
        let mut width = -gap;
        let mut row_height = 0_f64;
        for (start, size) in sizes[..end].iter().enumerate().rev() {
            width += size.w * scale + gap;
            if width > available.w {
                break;
            }
            row_height = row_height.max(size.h * scale);
            let Some(previous) = plans[start] else {
                continue;
            };
            let height = previous.height + gap + row_height + caption_space;
            if height > available.h {
                continue;
            }
            let penalty = previous.penalty + row_penalty(width, available.w, end - start);
            if best.is_none_or(|best| key(height, penalty) < key(best.height, best.penalty)) {
                best = Some(RowPlan {
                    start,
                    height,
                    penalty,
                });
            }
        }
        plans[end] = best;
    }
}

fn collect_rows<'a>(
    sizes: &'a [Size<f64, Logical>],
    plans: &[Option<RowPlan>],
) -> Vec<&'a [Size<f64, Logical>]> {
    let mut rows = Vec::new();
    let mut end = sizes.len();
    while end > 0 {
        let start = plans[end].unwrap().start;
        rows.push(&sizes[start..end]);
        end = start;
    }
    rows.reverse();
    rows
}

fn row_size(row: &[Size<f64, Logical>]) -> Size<f64, Logical> {
    Size::from((
        row.iter().map(|size| size.w).sum(),
        row.iter().map(|size| size.h).fold(0., f64::max),
    ))
}

fn scale_for_rows(
    rows: &[&[Size<f64, Logical>]],
    available: Size<f64, Logical>,
    gap: f64,
    caption_space: f64,
) -> f64 {
    let mut scale = MAX_THUMBNAIL_SCALE;
    let mut height = 0.;
    for row in rows {
        let size = row_size(row);
        scale = scale.min((available.w - (row.len() - 1) as f64 * gap) / size.w);
        height += size.h;
    }
    let spacing = rows.len() as f64 * caption_space + (rows.len() - 1) as f64 * gap;
    scale.min((available.h - spacing) / height)
}

struct Arrangement {
    rects: Vec<Rectangle<f64, Logical>>,
    size: Size<f64, Logical>,
    scale: f64,
    singleton_rows: usize,
}

impl Arrangement {
    fn rows(rows: &[&[Size<f64, Logical>]], scale: f64, gap: f64, caption_space: f64) -> Self {
        let row_widths: Vec<_> = rows
            .iter()
            .map(|row| row_size(row).w * scale + (row.len() - 1) as f64 * gap)
            .collect();
        let width_max = row_widths.iter().copied().fold(0., f64::max);
        let mut y = 0.;
        let mut rects = Vec::with_capacity(rows.iter().map(|row| row.len()).sum());
        for (row, width) in rows.iter().zip(row_widths) {
            let mut x = (width_max - width) / 2.;
            for size in *row {
                let size = size.upscale(scale);
                rects.push(Rectangle::new(Point::from((x, y)), size));
                x += size.w + gap;
            }
            y += row_size(row).h * scale + caption_space + gap;
        }
        Self {
            rects,
            size: Size::from((width_max, y - gap)),
            scale,
            singleton_rows: rows.iter().filter(|row| row.len() == 1).count(),
        }
    }

    fn beside(
        featured: Size<f64, Logical>,
        featured_idx: usize,
        rows: &[&[Size<f64, Logical>]],
        available: Size<f64, Logical>,
        gap: f64,
        caption_space: f64,
    ) -> Option<Self> {
        // Fit each row with the featured thumbnail and the gap beside it.
        let mut scale = scale_for_rows(rows, available, gap, caption_space)
            .min((available.h - caption_space) / featured.h);
        for row in rows {
            scale =
                scale.min((available.w - row.len() as f64 * gap) / (featured.w + row_size(row).w));
        }
        if scale <= 0. {
            return None;
        }
        let mut group = Self::rows(rows, scale, gap, caption_space);
        let featured = featured.upscale(scale);
        let featured_height = featured.h + caption_space;
        let height = featured_height.max(group.size.h);
        let dx = featured.w + gap;
        let dy = (height - group.size.h) / 2.;
        // If the group contains a second large window, align the large pair at
        // the top and tuck the smaller card underneath.
        let align_top = group.rects.len() == 2
            && group.rects.iter().any(|rect| rect.size.h >= featured.h * 0.75);
        if align_top && group.rects[0].size.h < group.rects[1].size.h {
            group.rects[0].loc.y = group.rects[1].size.h + caption_space + gap;
            group.rects[1].loc.y = 0.;
        }
        for rect in &mut group.rects {
            rect.loc += Point::from((dx, dy));
        }
        let featured_y = if align_top {
            dy
        } else {
            (height - featured_height) / 2.
        };
        group.rects.insert(
            featured_idx,
            Rectangle::new(Point::from((0., featured_y)), featured),
        );
        group.size = Size::from((dx + group.size.w, height));
        group.singleton_rows = 0;
        Some(group)
    }

    fn penalty(&self, available: Size<f64, Logical>, caption_space: f64) -> f64 {
        // Compare the shape of the whole arrangement with the working area, and
        // prefer arrangements with less empty space between thumbnails.
        let width = self.size.w / available.w;
        let height = self.size.h / available.h;
        let shape = 1. - width.min(height) / width.max(height);
        let occupied: f64 = self
            .rects
            .iter()
            .map(|rect| rect.size.w * (rect.size.h + caption_space))
            .sum();
        let empty = 1. - occupied / (self.size.w * self.size.h);
        shape * shape + empty + self.singleton_rows as f64 * SINGLETON_ROW_PENALTY
    }
}

fn mixed_pair_rows(
    sizes: &[Size<f64, Logical>],
    available: Size<f64, Logical>,
    gap: f64,
    caption_space: f64,
) -> Option<Arrangement> {
    let &[first, _, last] = sizes else {
        return None;
    };
    let mut by_area = [0, 1, 2];
    let window_area = |idx: usize| sizes[idx].w * sizes[idx].h;
    by_area.sort_by(|&a, &b| window_area(a).total_cmp(&window_area(b)));
    let [small, medium, large] = by_area;
    if window_area(medium) < 2. * window_area(small)
        || window_area(large) > 2. * window_area(medium)
    {
        return None;
    }

    // Pair the small window with the narrower large window to balance the row widths.
    // Keep opening order when the widths are equal.
    let outer_pair = [first, last];
    let (single, rows) = [
        (0, [&sizes[..1], &sizes[1..]]),
        (2, [&sizes[..2], &sizes[2..]]),
        (1, [&outer_pair[..], &sizes[1..2]]),
    ]
    .into_iter()
    .filter(|(single, _)| *single != small)
    .min_by(|(a, _), (b, _)| sizes[*b].w.total_cmp(&sizes[*a].w))?;

    let scale = scale_for_rows(&rows, available, gap, caption_space);
    if scale <= 0. {
        return None;
    }
    let mut arrangement = Arrangement::rows(&rows, scale, gap, caption_space);
    if single == 1 {
        // Return targets in opening order even when the first and last windows share a row.
        arrangement.rects.swap(1, 2);
    }
    Some(arrangement)
}

/// Compare ordered rows and small side groups at a common scale capped at native size.
/// Allow a scale tradeoff below that cap for a more compact arrangement or to pair
/// a small window with one of two similarly sized large windows.
pub(super) fn arrange(
    sizes: &[Size<f64, Logical>],
    area: Rectangle<f64, Logical>,
    gap: f64,
    captions_enabled: bool,
) -> Vec<Rectangle<f64, Logical>> {
    if sizes.is_empty() {
        return Vec::new();
    }

    let gap = window_gap(area, sizes.len(), gap);
    let available: Size<f64, Logical> = Size::from((
        (area.size.w - 2. * gap).max(1.),
        (area.size.h - 2. * gap).max(1.),
    ));
    let caption_space = caption_space(area, captions_enabled);
    let sizes: Vec<_> = sizes
        .iter()
        .map(|size| Size::from((size.w.max(1.), size.h.max(1.))))
        .collect();
    let mut plans = vec![None; sizes.len() + 1];
    let mut plan = |scale| {
        plan_rows(
            &sizes,
            available,
            gap,
            caption_space,
            scale,
            false,
            &mut plans,
        );
        plans[sizes.len()].is_some()
    };
    let mut high = sizes.iter().fold(MAX_THUMBNAIL_SCALE, |scale, size| {
        scale
            .min(available.w / size.w)
            .min((available.h - caption_space) / size.h)
    });
    let row_scale = if plan(high) {
        high
    } else {
        let mut low = 0.;
        for _ in 0..24 {
            let mid = (low + high) / 2.;
            if plan(mid) {
                low = mid;
            } else {
                high = mid;
            }
        }
        plan(low);
        low
    };

    let mut candidates = Vec::new();
    if matches!(sizes.len(), 3 | 4) {
        let area = |size: &Size<f64, Logical>| size.w * size.h;
        let (featured_idx, featured) = sizes
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| area(b).total_cmp(&area(a)))
            .unwrap();
        if sizes.iter().any(|size| area(featured) >= 2. * area(size)) {
            let mut group = sizes.clone();
            group.remove(featured_idx);
            let stack: Vec<_> = group.chunks(1).collect();
            candidates.extend(Arrangement::beside(
                *featured,
                featured_idx,
                &stack,
                available,
                gap,
                caption_space,
            ));
            if group.len() == 3 {
                // Compare both orientations of a pair and a centered singleton.
                for split in [1, 2] {
                    let (top, bottom) = group.split_at(split);
                    candidates.extend(Arrangement::beside(
                        *featured,
                        featured_idx,
                        &[top, bottom],
                        available,
                        gap,
                        caption_space,
                    ));
                }
            }
        }
    }

    let rows = collect_rows(&sizes, &plans);
    let row_count = rows.len();
    candidates.push(Arrangement::rows(&rows, row_scale, gap, caption_space));
    let mut add_rows = |rows: &[&[Size<f64, Logical>]]| {
        let scale = scale_for_rows(rows, available, gap, caption_space);
        if scale > 0. {
            candidates.push(Arrangement::rows(rows, scale, gap, caption_space));
        }
    };
    if row_count > 1 {
        for scale in [row_scale, row_scale * 0.95] {
            plan_rows(
                &sizes,
                available,
                gap,
                caption_space,
                scale,
                true,
                &mut plans,
            );
            if plans[sizes.len()].is_some() {
                add_rows(&collect_rows(&sizes, &plans));
            }
        }
    }
    // The tightest fit can be a single strip of small windows. Also try rows
    // with even counts, including one more row than the tightest fit.
    if sizes.len() >= 4 {
        for count in row_count.max(2)..=(row_count + 1).min(sizes.len()) {
            let short = sizes.len() / count;
            let extra = sizes.len() % count;
            for longer_rows_first in [true, false] {
                let mut remaining = sizes.as_slice();
                let rows: Vec<_> = (0..count)
                    .map(|i| {
                        let longer = if longer_rows_first {
                            i < extra
                        } else {
                            i >= count - extra
                        };
                        let (row, rest) = remaining.split_at(short + usize::from(longer));
                        remaining = rest;
                        row
                    })
                    .collect();
                add_rows(&rows);
            }
        }
    }

    let mixed_pair = mixed_pair_rows(&sizes, available, gap, caption_space);
    let max_scale = candidates
        .iter()
        .chain(&mixed_pair)
        .map(|candidate| candidate.scale)
        .fold(row_scale, f64::max);
    let min_scale = if max_scale == MAX_THUMBNAIL_SCALE {
        max_scale
    } else {
        max_scale * 0.95
    };
    let mut best = mixed_pair
        // Keep thumbnails at native size when a layout can fit them at that size.
        .filter(|candidate| max_scale < MAX_THUMBNAIL_SCALE || candidate.scale == max_scale)
        .unwrap_or_else(|| {
            candidates
                .into_iter()
                .filter(|candidate| candidate.scale >= min_scale)
                .min_by(|a, b| {
                    a.penalty(available, caption_space)
                        .total_cmp(&b.penalty(available, caption_space))
                })
                .unwrap()
        });
    let offset =
        area.loc + Point::from((gap, gap)) + (available - best.size).to_point().downscale(2.);
    for rect in &mut best.rects {
        rect.loc += offset;
    }
    best.rects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_stays_in_rows_and_uses_nearest_center_in_adjacent_row() {
        use ExposeDirection::*;
        let rects = [
            Rectangle::new((0., 0.).into(), (80., 60.).into()),
            Rectangle::new((100., 0.).into(), (80., 40.).into()),
            Rectangle::new((200., 0.).into(), (80., 60.).into()),
            Rectangle::new((50., 100.).into(), (80., 60.).into()),
            Rectangle::new((150., 100.).into(), (80., 60.).into()),
            Rectangle::new((100., 200.).into(), (80., 60.).into()),
        ];
        assert_eq!(neighbor(&rects, 1, Left), Some(0));
        assert_eq!(neighbor(&rects, 1, Right), Some(2));
        assert_eq!(neighbor(&rects, 0, Left), None);
        assert_eq!(neighbor(&rects, 2, Right), None);
        assert_eq!(neighbor(&rects, 3, Left), None);
        assert_eq!(neighbor(&rects, 4, Right), None);
        assert_eq!(neighbor(&rects, 0, Down), Some(3));
        assert_eq!(neighbor(&rects, 2, Down), Some(4));
        assert_eq!(neighbor(&rects, 4, Up), Some(1));
        assert_eq!(neighbor(&rects, 4, Down), Some(5));
        assert_eq!(neighbor(&rects, 0, Up), None);
        assert_eq!(neighbor(&rects, 5, Down), None);
        assert_eq!(neighbor(&[], 0, Down), None);
    }

    #[test]
    fn windows_fit_without_overlap_and_keep_their_shape() {
        let area = Rectangle::from_size(Size::from((1920., 1080.)));
        for count in [1, 2, 4, 5, 6, 20, 100] {
            let sizes: Vec<_> = (0..count)
                .map(|i| Size::from((300. + (i % 5) as f64 * 200., 200. + (i % 3) as f64 * 300.)))
                .collect();
            let rects = arrange(&sizes, area, 16., true);
            let with_caption_space = |mut rect: Rectangle<f64, Logical>| {
                rect.size.h += caption_space(area, true);
                rect
            };
            let bounds = rects
                .iter()
                .copied()
                .map(with_caption_space)
                .reduce(|a, b| a.merge(b))
                .unwrap();
            let center = |rect: Rectangle<f64, Logical>| {
                rect.loc + rect.size.to_point().downscale(2.)
            };
            let offset = center(bounds) - center(area);
            assert!(offset.x.abs() < 1e-9 && offset.y.abs() < 1e-9);
            for (i, rect) in rects.iter().enumerate() {
                let card = with_caption_space(*rect);
                assert!(area.contains_rect(card));
                assert!((rect.size.w / rect.size.h - sizes[i].w / sizes[i].h).abs() < 1e-9);
                for other in &rects[..i] {
                    assert!(!card.overlaps(with_caption_space(*other)));
                }
            }
        }

        let short_area = Rectangle::from_size(Size::from((320., 60.)));
        let rects = arrange(&[Size::from((100., 100.))], short_area, 16., true);
        assert!(rects[0].size.h > 0.);
    }

    #[test]
    fn five_or_six_small_windows_use_two_rows_at_native_size() {
        let area = Rectangle::from_size((1280., 720.).into());
        let size = Size::from((180., 150.));
        for count in [5, 6] {
            let sizes = vec![size; count];
            let rects = arrange(&sizes, area, WINDOW_GAP, true);
            let mut rows: Vec<_> = rects
                .chunk_by(|a, b| a.loc.y == b.loc.y)
                .map(|row| row.len())
                .collect();
            rows.sort_unstable();
            assert_eq!(rows, [count - 3, 3]);
            assert!(rects.iter().all(|rect| rect.size == size));
        }
    }

    #[test]
    fn mixing_a_pair_does_not_shrink_windows_that_fit_at_native_size() {
        let area = Rectangle::from_size((1280., 720.).into());
        let sizes = [(100., 100.).into(), (300., 400.).into(), (300., 400.).into()];
        let rects = arrange(&sizes, area, WINDOW_GAP, true);
        for (rect, size) in rects.iter().zip(sizes) {
            assert_eq!(rect.size, size);
        }
    }

    #[test]
    fn small_window_shares_a_row_with_one_of_two_nearly_full_size_windows() {
        use ExposeDirection::*;

        for area_size in [(1280., 720.), (1920., 1080.), (3440., 1440.)] {
            let area = Rectangle::from_size(area_size.into());
            let wide = Size::from((area.size.w * 0.9, area.size.h * 0.99));
            let small = area.size.upscale(0.2);
            for small_idx in 0..3 {
                let mut sizes = [wide; 3];
                sizes[small_idx] = small;
                for captions_enabled in [false, true] {
                    let rects = arrange(&sizes, area, WINDOW_GAP, captions_enabled);
                    let small_rect = rects[small_idx];
                    let (paired_idx, paired_rect) = rects
                        .iter()
                        .enumerate()
                        .find(|&(idx, rect)| idx != small_idx && rect.loc.y == small_rect.loc.y)
                        .expect("the small window should share a row with a large window");
                    let lone_idx = 3 - small_idx - paired_idx;
                    let lone_rect = rects[lone_idx];
                    assert_ne!(lone_rect.loc.y, paired_rect.loc.y);
                    let toward_pair = if small_idx < paired_idx {
                        Right
                    } else {
                        Left
                    };
                    assert_eq!(neighbor(&rects, small_idx, toward_pair), Some(paired_idx));
                    let toward_lone = if small_rect.loc.y < lone_rect.loc.y {
                        Down
                    } else {
                        Up
                    };
                    assert_eq!(neighbor(&rects, small_idx, toward_lone), Some(lone_idx));
                    let scale = paired_rect.size.w / wide.w;
                    for (rect, size) in rects.iter().zip(sizes) {
                        assert!((rect.size.w - size.w * scale).abs() < 1e-9);
                        assert!((rect.size.h - size.h * scale).abs() < 1e-9);
                    }
                }
            }
        }
    }

    #[test]
    fn mixing_a_pair_across_opening_order_preserves_window_identity() {
        let area = Rectangle::from_size((1280., 720.).into());
        let sizes = [(400., 130.).into(), (3000., 700.).into(), (1700., 760.).into()];
        let rects = arrange(&sizes, area, WINDOW_GAP, true);
        assert_eq!(rects[0].loc.y, rects[2].loc.y);
        assert_ne!(rects[0].loc.y, rects[1].loc.y);
        let scale = rects[1].size.w / sizes[1].w;
        for (rect, size) in rects.iter().zip(sizes) {
            assert!((rect.size.w - size.w * scale).abs() < 1e-9);
            assert!((rect.size.h - size.h * scale).abs() < 1e-9);
        }
    }

    #[test]
    fn arrow_navigation_through_a_stack_or_triangle_beside_a_large_window() {
        use ExposeDirection::*;
        let area = Rectangle::from_size((1280., 720.).into());
        for (small, use_stack) in [((240., 160.), true), ((300., 250.), false)] {
            let sizes = [small.into(), (800., 620.).into(), small.into(), small.into()];
            let rects = arrange(&sizes, area, WINDOW_GAP, true);
            for idx in [0, 2, 3] {
                assert!(rects[idx].loc.x >= rects[1].loc.x + rects[1].size.w + WINDOW_GAP);
                let left = neighbor(&rects, idx, Left).unwrap();
                if left != 1 {
                    assert!(!use_stack);
                    assert_eq!(neighbor(&rects, left, Left), Some(1));
                }
            }
            if use_stack {
                assert_eq!(neighbor(&rects, 1, Right), Some(2));
                assert_eq!(neighbor(&rects, 0, Down), Some(2));
                assert_eq!(neighbor(&rects, 2, Down), Some(3));
            } else {
                let (upper, lower) = if rects[0].loc.y == rects[2].loc.y {
                    (0, 3)
                } else {
                    assert_eq!(rects[2].loc.y, rects[3].loc.y);
                    (0, 2)
                };
                assert!(neighbor(&rects, 1, Right).is_some());
                assert!(neighbor(&rects, upper, Down).is_some());
                assert!(neighbor(&rects, lower, Up).is_some());
            }
        }
    }

    #[test]
    fn four_windows_use_two_pairs_when_the_scale_is_close() {
        let area = Rectangle::from_size(Size::from((1280., 720.)));
        for (last_width, expected_rows) in [(1000., [2, 2]), (1680., [2, 2]), (1850., [3, 1])] {
            let sizes = [
                Size::from((700., 500.)),
                Size::from((700., 500.)),
                Size::from((400., 350.)),
                Size::from((last_width, 500.)),
            ];
            let rects = arrange(&sizes, area, WINDOW_GAP, true);
            let row_lengths: Vec<_> = rects
                .chunk_by(|a, b| a.loc.y == b.loc.y)
                .map(|row| row.len())
                .collect();
            assert_eq!(row_lengths, expected_rows);
        }
    }

    #[test]
    fn rows_can_move_a_wide_window_to_the_next_row() {
        let area = Rectangle::from_size(Size::from((1280., 720.)));
        let sizes = [
            Size::from((190., 160.)),
            Size::from((190., 150.)),
            Size::from((190., 155.)),
            Size::from((480., 460.)),
            Size::from((1000., 620.)),
            Size::from((1000., 620.)),
        ];
        let rects = arrange(&sizes, area, WINDOW_GAP, true);
        let row_lengths: Vec<_> = rects
            .chunk_by(|a, b| a.loc.y == b.loc.y)
            .map(|row| row.len())
            .collect();
        assert_eq!(row_lengths, [4, 2]);
        assert!(rects[0].size.w / sizes[0].w > 0.55);
    }

    #[test]
    fn thumbnails_are_not_enlarged() {
        let area = Rectangle::from_size(Size::from((1280., 720.)));
        let sizes = [
            Size::from((360., 180.)),
            Size::from((350., 180.)),
            Size::from((240., 160.)),
            Size::from((600., 180.)),
        ];
        for count in 1..=sizes.len() {
            for captions_enabled in [false, true] {
                let rects = arrange(&sizes[..count], area, WINDOW_GAP, captions_enabled);
                for (rect, size) in rects.iter().zip(&sizes[..count]) {
                    assert!((rect.size.w - size.w).abs() < 1e-9);
                    assert!((rect.size.h - size.h).abs() < 1e-9);
                }
            }
        }
    }

    #[test]
    fn disabling_captions_gives_the_space_back_to_thumbnails() {
        let area = Rectangle::from_size(Size::from((1280., 720.)));
        let sizes = [Size::from((800., 800.))];
        let with_captions = arrange(&sizes, area, 16., true);
        let without_captions = arrange(&sizes, area, 16., false);
        let extra_height = without_captions[0].size.h - with_captions[0].size.h;
        assert!((extra_height - CAPTION_SPACE).abs() < 1e-9);
    }
}
