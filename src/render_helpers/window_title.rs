use std::f64::consts::FRAC_PI_2;

use anyhow::ensure;
use pango::{EllipsizeMode, FontDescription};
use pangocairo::cairo::{self, ImageSurface};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{ContextId, Renderer};
use smithay::utils::Transform;

use super::{app_icon, texture::TextureBuffer};
use crate::utils::to_physical_precise_round;

pub(crate) const FONT: &str = "sans 14px";

type TitleBuffer = TextureBuffer<GlesTexture>;

#[derive(Clone, Copy)]
pub(crate) struct Caption<'a> {
    pub width: i32,
    /// An empty ID requests the generic application icon.
    pub app_id: Option<&'a str>,
}

#[derive(Debug, Default)]
pub(crate) struct TitleTexture {
    title: String,
    scale: f64,
    width_limit: Option<i32>,
    app_id: Option<String>,
    context: Option<ContextId<GlesTexture>>,
    texture: Option<Option<TitleBuffer>>,
}

impl TitleTexture {
    pub(crate) fn get(
        &mut self,
        renderer: &mut GlesRenderer,
        title: &str,
        scale: f64,
        caption: Option<Caption<'_>>,
    ) -> Option<TitleBuffer> {
        let context = Some(renderer.context_id());
        let width_limit = caption.map(|caption| caption.width);
        let app_id = caption.and_then(|caption| caption.app_id);
        if self.title != title
            || self.scale != scale
            || self.width_limit != width_limit
            || self.app_id.as_deref() != app_id
            || self.context != context
        {
            self.texture = None;
            self.title = title.to_owned();
            self.scale = scale;
            self.width_limit = width_limit;
            self.app_id = app_id.map(str::to_owned);
            self.context = context;
        }

        self.texture
            .get_or_insert_with(|| generate(renderer, title, scale, caption).ok())
            .clone()
    }

    pub(crate) fn get_stale(&self) -> Option<&TitleBuffer> {
        self.texture.as_ref()?.as_ref()
    }
}

fn generate(
    renderer: &mut GlesRenderer,
    title: &str,
    scale: f64,
    caption: Option<Caption<'_>>,
) -> anyhow::Result<TitleBuffer> {
    let _span = tracy_client::span!("window_title::generate");

    let mut font = FontDescription::from_string(FONT);
    font.set_absolute_size(to_physical_precise_round(scale, font.size()));

    let surface = ImageSurface::create(cairo::Format::ARgb32, 0, 0)?;
    let cr = cairo::Context::new(&surface)?;
    let layout = pangocairo::functions::create_layout(&cr);
    layout.context().set_round_glyph_positions(false);
    if caption.is_some() {
        // The caption is composited over wallpaper and may land on a rotated output.
        let mut options = cairo::FontOptions::new()?;
        options.set_antialias(cairo::Antialias::Gray);
        pangocairo::functions::context_set_font_options(&layout.context(), Some(&options));
    }
    layout.set_single_paragraph_mode(true);
    layout.set_font_description(Some(&font));
    layout.set_text(title);

    let (pad_x, pad_y) = if caption.is_some() {
        ((6. * scale).round() as i32, (2. * scale).round() as i32)
    } else {
        (0, 0)
    };
    let inner_width = caption.map_or(16383, |caption| caption.width.min(16383)) - pad_x * 2;
    ensure!(inner_width > 0);
    let icon = caption
        .and_then(|caption| caption.app_id)
        .and_then(|id| app_icon::load(id, (16. * scale).round() as i32))
        .filter(|icon| icon.width() <= inner_width);
    let (icon_width, icon_height) = icon
        .as_ref()
        .map_or((0, 0), |icon| (icon.width(), icon.height()));
    let gap = if icon.is_some() {
        (5. * scale).round() as i32
    } else {
        0
    };
    let max_text_width = inner_width - icon_width - gap;
    let (text_width, text_height) = if title.is_empty() || max_text_width <= 0 {
        (0, 0)
    } else {
        if caption.is_some() && layout.size().0 > max_text_width * pango::SCALE {
            layout.set_width(max_text_width * pango::SCALE);
            layout.set_ellipsize(EllipsizeMode::End);
        }
        let (width, height) = layout.pixel_size();
        (width.min(max_text_width), height)
    };
    ensure!(text_width > 0 || icon_width > 0);
    let gap = if text_width > 0 { gap } else { 0 };
    let width = text_width + icon_width + gap + pad_x * 2;
    let height = (text_height.max(icon_height) + pad_y * 2).min(16383);
    ensure!(height > 0);

    let surface = ImageSurface::create(cairo::Format::ARgb32, width, height)?;
    let cr = cairo::Context::new(&surface)?;
    if caption.is_some() {
        let radius = f64::from(width.min(height)) / 2.;
        let center_y = f64::from(height) / 2.;
        cr.arc(radius, center_y, radius, FRAC_PI_2, 3. * FRAC_PI_2);
        cr.arc(
            f64::from(width) - radius,
            center_y,
            radius,
            -FRAC_PI_2,
            FRAC_PI_2,
        );
        cr.close_path();
        cr.set_source_rgba(0.055, 0.06, 0.072, 0.8);
        cr.fill()?;
    }
    if let Some(icon) = icon {
        cr.set_source_surface(
            &icon,
            f64::from(pad_x),
            f64::from((height - icon_height) / 2),
        )?;
        cr.paint()?;
    }
    if text_width > 0 {
        cr.move_to(
            f64::from(pad_x + icon_width + gap),
            f64::from((height - text_height) / 2),
        );
        cr.set_source_rgb(1., 1., 1.);
        pangocairo::functions::show_layout(&cr, &layout);
    }

    drop(cr);
    let data = surface.take_data().unwrap();
    let buffer = TextureBuffer::from_memory(
        renderer,
        &data,
        Fourcc::Argb8888,
        (width, height),
        false,
        scale,
        Transform::Normal,
        Vec::new(),
    )?;

    Ok(buffer)
}
