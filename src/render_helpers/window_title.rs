use anyhow::ensure;
use pango::{EllipsizeMode, FontDescription};
use pangocairo::cairo::{self, ImageSurface};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{ContextId, Renderer};
use smithay::utils::Transform;

use super::texture::TextureBuffer;
use crate::utils::to_physical_precise_round;

pub(crate) const FONT: &str = "sans 14px";

type TitleBuffer = TextureBuffer<GlesTexture>;

#[derive(Debug, Default)]
pub(crate) struct TitleTexture {
    title: String,
    scale: f64,
    width_limit: Option<i32>,
    context: Option<ContextId<GlesTexture>>,
    texture: Option<Option<TitleBuffer>>,
}

impl TitleTexture {
    /// With a width limit in physical pixels, ellipsize and outline the title for use over wallpaper.
    pub(crate) fn get(
        &mut self,
        renderer: &mut GlesRenderer,
        title: &str,
        scale: f64,
        width_limit: Option<i32>,
    ) -> Option<TitleBuffer> {
        let context = Some(renderer.context_id());
        if self.title != title
            || self.scale != scale
            || self.width_limit != width_limit
            || self.context != context
        {
            self.texture = None;
            self.title = title.to_owned();
            self.scale = scale;
            self.width_limit = width_limit;
            self.context = context;
        }

        self.texture
            .get_or_insert_with(|| generate(renderer, title, scale, width_limit).ok())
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
    width_limit: Option<i32>,
) -> anyhow::Result<TitleBuffer> {
    let _span = tracy_client::span!("window_title::generate");

    let mut font = FontDescription::from_string(FONT);
    font.set_absolute_size(to_physical_precise_round(scale, font.size()));

    let surface = ImageSurface::create(cairo::Format::ARgb32, 0, 0)?;
    let cr = cairo::Context::new(&surface)?;
    let layout = pangocairo::functions::create_layout(&cr);
    layout.context().set_round_glyph_positions(false);
    layout.set_single_paragraph_mode(true);
    layout.set_font_description(Some(&font));
    layout.set_text(title);

    let padding = if width_limit.is_some() {
        (2. * scale).ceil() as i32
    } else {
        0
    };
    let max_width = width_limit.unwrap_or(16383).min(16383) - padding * 2;
    ensure!(max_width > 0);
    if width_limit.is_some() && layout.size().0 > max_width * pango::SCALE {
        layout.set_width(max_width * pango::SCALE);
        layout.set_ellipsize(EllipsizeMode::End);
    }

    let (width, height) = layout.pixel_size();
    ensure!(width > 0 && height > 0);
    let width = width.min(max_width) + padding * 2;
    let height = (height + padding * 2).min(16383);

    let surface = ImageSurface::create(cairo::Format::ARgb32, width, height)?;
    let cr = cairo::Context::new(&surface)?;
    let offset = f64::from(padding);
    if padding > 0 {
        cr.move_to(offset, offset);
        pangocairo::functions::layout_path(&cr, &layout);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.set_line_width(2. * scale);
        cr.set_source_rgba(0., 0., 0., 0.9);
        cr.stroke()?;
    }
    cr.move_to(offset, offset);
    cr.set_source_rgb(1., 1., 1.);
    pangocairo::functions::show_layout(&cr, &layout);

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
