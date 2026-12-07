//! Exposé geometry is computed once, before starting its transition.

use std::cell::RefCell;

use smithay::backend::renderer::element::utils::{
    Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::output::Output;
use smithay::utils::{Logical, Point, Rectangle, Scale, Size};

use super::monitor::{MonitorInnerRenderElement, MonitorRenderElement};
use super::{Layout, LayoutElement};
use crate::animation::{Animation, Clock, Curve};
use crate::render_helpers::primary_gpu_texture::PrimaryGpuTextureRenderElement;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::scale_override::ScaleOverrideRenderElement;
use crate::render_helpers::texture::TextureRenderElement;
use crate::render_helpers::window_title::{Caption, TitleTexture};
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::RenderCtx;

const CAPTION_SPACE: f64 = 30.;
const CAPTION_GAP: f64 = 6.;
pub(super) const WINDOW_GAP: f64 = 16.;
const MAX_THUMBNAIL_SCALE: f64 = 1.;
const HOVER_SCALE: f64 = 0.02;
const HOVER_DURATION_MS: u64 = 180;

#[derive(Debug)]
pub(super) struct ExposeWindow<I> {
    pub(super) id: I,
    pub(super) origin: Point<f64, Logical>,
    pub(super) target: Rectangle<f64, Logical>,
    pub(super) size: Size<f64, Logical>,
    pub(super) origin_size: Size<f64, Logical>,
    pub(super) caption: RefCell<TitleTexture>,
    pub(super) hover_animation: Option<Animation>,
}

impl<I> ExposeWindow<I> {
    pub(super) fn geometry(&self, progress: f64) -> Rectangle<f64, Logical> {
        Rectangle::new(
            self.origin + (self.target.loc - self.origin).upscale(progress),
            Size::from((
                self.origin_size.w + (self.target.size.w - self.origin_size.w) * progress,
                self.origin_size.h + (self.target.size.h - self.origin_size.h) * progress,
            )),
        )
    }

    pub(super) fn render_geometry(
        &self,
        progress: f64,
        hover_growth: f64,
    ) -> Rectangle<f64, Logical> {
        let rect = self.geometry(progress);
        let hover = self
            .hover_animation
            .as_ref()
            .map_or(0., Animation::clamped_value);
        let scale = 1. + hover * HOVER_SCALE.min(hover_growth / rect.size.w.max(rect.size.h).max(1.));
        let size = rect.size.upscale(scale);
        Rectangle::new(rect.loc - (size - rect.size).to_point().downscale(2.), size)
    }

    pub(super) fn set_hovered(&mut self, clock: &Clock, hovered: bool) {
        let to = if hovered { 1. } else { 0. };
        let from = if let Some(animation) = &self.hover_animation {
            if animation.to() == to {
                return;
            }
            animation.clamped_value()
        } else {
            0.
        };
        self.hover_animation = (from != to).then(|| {
            Animation::ease(
                clock.clone(),
                from,
                to,
                0.,
                HOVER_DURATION_MS,
                Curve::EaseOutQuad,
            )
        });
    }

    pub(super) fn hover_animating(&self) -> bool {
        self.hover_animation
            .as_ref()
            .is_some_and(|animation| !animation.is_done())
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
            };
            self.caption
                .borrow_mut()
                .get(ctx.as_gles().renderer, title, scale, Some(caption))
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

#[derive(Debug)]
pub(super) struct AllOutputsExpose<I> {
    pub(super) output: Output,
    pub(super) open: bool,
    animation: Animation,
    windows: Vec<ExposeWindow<I>>,
    area: Rectangle<f64, Logical>,
    selected: usize,
    destination: AllOutputsExposeDestination,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AllOutputsExposeDestination {
    Layout,
    LocalExpose,
    Overview,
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

    pub(super) fn window_under(&self, pos: Point<f64, Logical>) -> Option<&I> {
        if !self.open {
            return None;
        }
        let progress = self.animation.clamped_value();
        self.windows
            .iter()
            .rev()
            .find(|window| window.geometry(progress).contains(pos))
            .map(|window| &window.id)
    }
}

impl<W: LayoutElement> Layout<W> {
    #[cfg(test)]
    pub(super) fn expose_geometries_global(&self) -> Vec<(W::Id, Rectangle<f64, Logical>)> {
        if let Some(expose) = &self.all_outputs_expose {
            let offset = expose.output.current_location().to_f64();
            let progress = expose.animation.clamped_value();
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
        for mon in self.monitors_mut() {
            mon.cancel_expose();
        }
        self.overview_open = false;
        self.overview_progress = None;
        self.set_monitors_overview_state();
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
                                    target: native,
                                    size,
                                    caption: Default::default(),
                                    hover_animation: None,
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
        if let Some(previous) = &self.all_outputs_expose {
            let offset = (previous.output.current_location() - output.current_location()).to_f64();
            let progress = previous.animation.clamped_value();
            let gap = window_gap(previous.area, previous.windows.len(), WINDOW_GAP);
            for window in &mut windows {
                if let Some(old) = previous.windows.iter().find(|old| old.id == window.id) {
                    let rect = old.render_geometry(progress, gap);
                    window.origin = offset + rect.loc;
                    window.origin_size = rect.size;
                }
            }
        }
        for (window, target) in windows.iter_mut().zip(targets) {
            window.target = target;
        }
        let selected = self
            .focus()
            .and_then(|focused| windows.iter().position(|window| window.id == *focused.id()))
            .unwrap_or(0);
        self.all_outputs_expose = Some(AllOutputsExpose {
            output,
            open: true,
            windows,
            area,
            selected,
            destination: AllOutputsExposeDestination::Layout,
            animation: Animation::new(
                self.clock.clone(),
                0.,
                1.,
                0.,
                self.options.animations.expose_open_close.0,
            ),
        });
    }

    pub(super) fn refresh_all_outputs_expose(&mut self) {
        let Some(expose) = self
            .all_outputs_expose
            .as_ref()
            .filter(|expose| expose.open)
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
        let progress = expose.animation.clamped_value();
        let gap = window_gap(expose.area, expose.windows.len(), WINDOW_GAP);
        for window in &mut expose.windows {
            let rect = window.render_geometry(progress, gap);
            window.origin = rect.loc;
            window.origin_size = rect.size;
            window.hover_animation = None;
            if let Some((_, target)) = targets.iter().find(|(id, _)| *id == window.id) {
                window.target = *target;
            }
        }
        expose.open = false;
        expose.destination = destination;
        expose.animation = Animation::new(
            self.clock.clone(),
            0.,
            1.,
            0.,
            self.options.animations.expose_open_close.0,
        );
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
        let progress = expose.animation.clamped_value();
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
        let progress = expose.animation.clamped_value();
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
            if expose.animation.is_done() {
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
                AllOutputsExposeDestination::Overview => return,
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
                && (!expose.animation.is_done()
                    || expose.windows.iter().any(ExposeWindow::hover_animating)
                    || self.monitors().any(|mon| mon.are_animations_ongoing()))
        })
    }

    pub(crate) fn update_expose_hover(&mut self, hovered: Option<(&Output, &W::Id)>) {
        let hovered_on = |output: &Output| {
            hovered
                .filter(|(under, _)| *under == output)
                .map(|(_, id)| id)
        };
        if let Some(expose) = self
            .all_outputs_expose
            .as_mut()
            .filter(|expose| expose.open && expose.animation.is_done())
        {
            let hovered = hovered_on(&expose.output);
            for window in &mut expose.windows {
                window.set_hovered(&self.clock, hovered == Some(&window.id));
            }
        }
        for mon in self.monitors_mut() {
            mon.update_expose_hover(hovered_on(&mon.output));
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
            let progress = expose.animation.clamped_value();
            let settings = self.options.expose;
            let caption_alpha = caption_alpha(expose.open, progress, expose.area, settings);
            let gap = window_gap(expose.area, expose.windows.len(), WINDOW_GAP);
            for (idx, window) in expose.windows.iter().enumerate().rev() {
                let Some(tile) = self
                    .workspaces()
                    .flat_map(|(_, _, ws)| ws.tiles())
                    .find(|tile| *tile.window().id() == window.id)
                else {
                    continue;
                };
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
                let zoom_x = rect.size.w / tile.tile_size().w.max(1.);
                let zoom_y = rect.size.h / tile.tile_size().h.max(1.);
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

/// Navigate the planned rows, not the intermediate positions during animation.
pub(super) fn neighbor(
    rects: &[Rectangle<f64, Logical>],
    selected: usize,
    direction: ExposeDirection,
) -> Option<usize> {
    let current = rects.get(selected)?;
    match direction {
        ExposeDirection::Left => selected
            .checked_sub(1)
            .filter(|&idx| rects[idx].loc.y == current.loc.y),
        ExposeDirection::Right => {
            let idx = selected + 1;
            rects
                .get(idx)
                .filter(|rect| rect.loc.y == current.loc.y)
                .map(|_| idx)
        }
        ExposeDirection::Up | ExposeDirection::Down => {
            let row_y = if direction == ExposeDirection::Up {
                rects[..selected]
                    .iter()
                    .rev()
                    .find(|rect| rect.loc.y < current.loc.y)?
                    .loc
                    .y
            } else {
                rects[selected + 1..]
                    .iter()
                    .find(|rect| rect.loc.y > current.loc.y)?
                    .loc
                    .y
            };
            let center_x = current.loc.x + current.size.w / 2.;
            rects
                .iter()
                .enumerate()
                .filter(|(_, rect)| rect.loc.y == row_y)
                .min_by(|(_, a), (_, b)| {
                    let distance = |rect: &Rectangle<f64, Logical>| {
                        (rect.loc.x + rect.size.w / 2. - center_x).abs()
                    };
                    distance(a).total_cmp(&distance(b))
                })
                .map(|(idx, _)| idx)
        }
    }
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
    area: Rectangle<f64, Logical>,
    settings: niri_config::Expose,
) -> f32 {
    if open && caption_space(area, settings.captions_enabled()) > 0. {
        ((progress - 0.75) * 4.).clamp(0., 1.) as f32
    } else {
        0.
    }
}

#[derive(Clone, Copy, Default)]
struct RowPlan {
    start: usize,
    height: f64,
    penalty: f64,
}

fn row_penalty(width: f64, available_width: f64, count: usize) -> f64 {
    let unused = 1. - width / available_width;
    let singleton = if count == 1 { 0.125 } else { 0. };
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

/// Pack windows in opening order. Fit the largest common scale up to the original
/// sizes, then look for more balanced rows within 5% of that scale.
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
    let mut plan = |scale, balance| {
        plan_rows(
            &sizes,
            available,
            gap,
            caption_space,
            scale,
            balance,
            &mut plans,
        );
        plans[sizes.len()].is_some()
    };
    let mut high = sizes.iter().fold(MAX_THUMBNAIL_SCALE, |scale, size| {
        scale
            .min(available.w / size.w)
            .min((available.h - caption_space) / size.h)
    });
    let max_scale = if plan(high, false) {
        high
    } else {
        let mut low = 0.;
        for _ in 0..24 {
            let mid = (low + high) / 2.;
            if plan(mid, false) {
                low = mid;
            } else {
                high = mid;
            }
        }
        plan(low, false);
        low
    };

    let mut rows = collect_rows(&sizes, &plans);
    let mut scale = max_scale;
    let row_size = |row: &[Size<f64, Logical>]| {
        let width: f64 = row.iter().map(|size| size.w).sum();
        let height = row.iter().map(|size| size.h).fold(0., f64::max);
        (width, height)
    };
    let score = |rows: &[&[Size<f64, Logical>]], scale| -> f64 {
        rows.iter()
            .map(|row| {
                let (width, _) = row_size(row);
                let width = width * scale + (row.len() - 1) as f64 * gap;
                row_penalty(width, available.w, row.len())
            })
            .sum()
    };

    if rows.len() > 1 {
        let mut best_score = score(&rows, scale);
        for trial_scale in [max_scale, max_scale * 0.95] {
            plan_rows(
                &sizes,
                available,
                gap,
                caption_space,
                trial_scale,
                true,
                &mut plans,
            );
            // Balancing may use more of the height budget on earlier rows.
            if plans[sizes.len()].is_none() {
                continue;
            }
            let candidate = collect_rows(&sizes, &plans);
            let mut candidate_scale = max_scale;
            let mut total_height = 0.;
            for row in &candidate {
                let (width, height) = row_size(row);
                let horizontal_spacing = (row.len() - 1) as f64 * gap;
                candidate_scale = candidate_scale.min((available.w - horizontal_spacing) / width);
                total_height += height;
            }
            let vertical_spacing =
                candidate.len() as f64 * caption_space + (candidate.len() - 1) as f64 * gap;
            candidate_scale = candidate_scale.min((available.h - vertical_spacing) / total_height);
            let candidate_score = score(&candidate, candidate_scale);
            if candidate_score + 1e-9 < best_score {
                rows = candidate;
                scale = candidate_scale;
                best_score = candidate_score;
            }
        }
    }

    let height = rows
        .iter()
        .map(|row| row_size(row).1 * scale + caption_space)
        .sum::<f64>()
        + (rows.len() - 1) as f64 * gap;
    let mut y = area.loc.y + gap + (available.h - height) / 2.;
    let mut rects = Vec::with_capacity(sizes.len());
    for row in rows {
        let (width, row_height) = row_size(row);
        let width = width * scale + (row.len() - 1) as f64 * gap;
        let mut x = area.loc.x + gap + (available.w - width) / 2.;
        for size in row {
            let size = size.upscale(scale);
            rects.push(Rectangle::new(Point::from((x, y)), size));
            x += size.w + gap;
        }
        y += row_height * scale + caption_space + gap;
    }
    rects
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
            for row in rects.chunk_by(|a, b| a.loc.y == b.loc.y) {
                let first = row.first().unwrap();
                let last = row.last().unwrap();
                let left_margin = first.loc.x - area.loc.x;
                let right_margin = area.loc.x + area.size.w - last.loc.x - last.size.w;
                assert!((left_margin - right_margin).abs() < 1e-9);
            }
            let with_caption_space = |mut rect: Rectangle<f64, Logical>| {
                rect.size.h += caption_space(area, true);
                rect
            };
            for (i, rect) in rects.iter().enumerate() {
                let card = with_caption_space(*rect);
                assert!(area.contains_rect(card));
                assert!((rect.size.w / rect.size.h - sizes[i].w / sizes[i].h).abs() < 1e-9);
                for other in &rects[..i] {
                    assert!(!card.overlaps(with_caption_space(*other)));
                }
                if i > 0 {
                    assert!(rect.loc.y >= rects[i - 1].loc.y);
                    if rect.loc.y == rects[i - 1].loc.y {
                        assert!(rect.loc.x > rects[i - 1].loc.x);
                    }
                }
            }
        }

        let short_area = Rectangle::from_size(Size::from((320., 60.)));
        let rects = arrange(&[Size::from((100., 100.))], short_area, 16., true);
        assert!(rects[0].size.h > 0.);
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
