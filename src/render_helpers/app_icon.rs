use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gio::glib::translate::{from_glib_full, ToGlibPtr as _};
use gio::glib::{self, KeyFile, KeyFileFlags};
use gio::prelude::*;
use pangocairo::cairo::{self, Format, ImageSurface};

thread_local! {
    static ICONS: RefCell<IconCache> = RefCell::new(IconCache::default());
}

#[derive(Default)]
struct IconCache {
    theme: Option<IconTheme>,
    surfaces: HashMap<(String, i32), Option<ImageSurface>>,
}

pub(super) fn load(app_id: &str, size: i32) -> Option<ImageSurface> {
    let app_id = if app_id.len() <= 255 && file_name(app_id) {
        app_id
    } else {
        ""
    };
    ICONS.with_borrow_mut(|cache| {
        let key = (app_id.to_owned(), size);
        if let Some(icon) = cache.surfaces.get(&key) {
            return icon.clone();
        }
        if cache.surfaces.len() >= 256 {
            cache.surfaces.clear();
        }
        let theme = cache.theme.get_or_insert_with(IconTheme::new);
        let icon = theme.app_icon(app_id, size);
        cache.surfaces.insert(key, icon.clone());
        icon
    })
}

struct IconTheme {
    roots: Vec<PathBuf>,
    themes: Vec<Vec<IconDirectory>>,
    pixmaps: Vec<PathBuf>,
}

struct IconDirectory {
    path: PathBuf,
    min_size: i32,
    max_size: i32,
}

impl IconTheme {
    fn new() -> Self {
        let data_dirs: Vec<_> = std::iter::once(glib::user_data_dir())
            .chain(glib::system_data_dirs())
            .collect();
        let roots: Vec<_> = std::iter::once(glib::home_dir().join(".icons"))
            .chain(data_dirs.iter().map(|dir| dir.join("icons")))
            .collect();
        let pixmaps = data_dirs.iter().map(|dir| dir.join("pixmaps")).collect();

        let interface = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup("org.gnome.desktop.interface", true))
            .filter(|schema| schema.has_key("icon-theme"));
        let theme = interface.map_or_else(
            || "Adwaita".into(),
            |schema| {
                gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None)
                    .string("icon-theme")
                    .to_string()
            },
        );

        let mut themes = Vec::new();
        let mut pending = VecDeque::from([theme]);
        let mut seen = HashSet::new();
        while let Some(theme) = pending.pop_front() {
            // Look up hicolor last, regardless of where a theme lists it in Inherits.
            if theme == "hicolor" || !file_name(&theme) || !seen.insert(theme.clone()) {
                continue;
            }
            if let Some((dirs, parents)) = read_theme(&roots, &theme) {
                themes.push(dirs);
                pending.extend(parents);
            }
        }
        if let Some((dirs, _)) = read_theme(&roots, "hicolor") {
            themes.push(dirs);
        }
        Self {
            roots,
            themes,
            pixmaps,
        }
    }

    fn app_icon(&self, app_id: &str, size: i32) -> Option<ImageSurface> {
        let stripped = app_id.strip_suffix(".desktop");
        let id = stripped.unwrap_or(app_id);
        let app = if app_id.is_empty() {
            None
        } else {
            // A Wayland app ID can itself end in .desktop, as Telegram's does.
            let lowercase = app_id.to_lowercase();
            let lowercase_id = lowercase.strip_suffix(".desktop").unwrap_or(&lowercase);
            let app = [app_id, id, lowercase.as_str(), lowercase_id]
                .into_iter()
                .find_map(|id| gio::DesktopAppInfo::new(&format!("{id}.desktop")));
            app.or_else(|| {
                gio::AppInfo::all()
                    .into_iter()
                    .filter_map(|app| app.downcast::<gio::DesktopAppInfo>().ok())
                    .find(|app| {
                        app.startup_wm_class().is_some_and(|class| {
                            class.eq_ignore_ascii_case(app_id) || class.eq_ignore_ascii_case(id)
                        })
                    })
            })
        };

        if let Some(icon) = app.and_then(|app| app.icon()) {
            if let Some(file) = icon.downcast_ref::<gio::FileIcon>() {
                if let Some(image) = file.file().path().and_then(|path| read_image(&path, size)) {
                    return Some(image);
                }
            }
            if let Some(themed) = icon.downcast_ref::<gio::ThemedIcon>() {
                for name in themed.names() {
                    if let Some(image) = self.find(&name, size) {
                        return Some(image);
                    }
                }
            }
        }

        self.find(app_id, size)
            .or_else(|| stripped.and_then(|id| self.find(id, size)))
            .or_else(|| self.find("application-x-executable", size))
            .or_else(|| generic_icon(size))
    }

    fn find(&self, name: &str, size: i32) -> Option<ImageSurface> {
        if !file_name(name) {
            return None;
        }

        let names = if [".png", ".svg"].iter().any(|ext| name.ends_with(ext)) {
            vec![name.to_owned()]
        } else {
            ["png", "svg"].map(|ext| format!("{name}.{ext}")).to_vec()
        };
        for theme in &self.themes {
            let mut dirs: Vec<_> = theme.iter().collect();
            dirs.sort_by_key(|dir| size.abs_diff(size.clamp(dir.min_size, dir.max_size)));
            let paths = dirs
                .iter()
                .flat_map(|dir| self.roots.iter().map(|root| root.join(&dir.path)));
            if let Some(image) = find_image(paths, &names, size) {
                return Some(image);
            }
        }
        find_image(self.roots.iter().chain(&self.pixmaps), &names, size)
    }
}

fn find_image(
    mut dirs: impl Iterator<Item = impl AsRef<Path>>,
    names: &[String],
    size: i32,
) -> Option<ImageSurface> {
    dirs.find_map(|dir| {
        names.iter().find_map(|name| {
            let path = dir.as_ref().join(name);
            if path.is_file() {
                read_image(&path, size)
            } else {
                None
            }
        })
    })
}

fn file_name(name: &str) -> bool {
    Path::new(name).file_name().and_then(|part| part.to_str()) == Some(name)
}

fn read_theme(roots: &[PathBuf], theme: &str) -> Option<(Vec<IconDirectory>, Vec<String>)> {
    let file = KeyFile::new();
    roots.iter().find(|root| {
        file.load_from_file(root.join(theme).join("index.theme"), KeyFileFlags::NONE)
            .is_ok()
    })?;
    let names = |key| {
        file.string("Icon Theme", key)
            .ok()
            .into_iter()
            .flat_map(|names| {
                names
                    .split([',', ';'])
                    .map(str::trim)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
    };
    let dirs = names("Directories")
        .chain(names("ScaledDirectories"))
        .filter_map(|dir| {
            let size = file.integer(&dir, "Size").ok()?;
            let scale = file.integer(&dir, "Scale").unwrap_or(1).max(1);
            let (min, max) = match file.string(&dir, "Type").as_deref().unwrap_or("Threshold") {
                "Fixed" => (size, size),
                "Scalable" => (
                    file.integer(&dir, "MinSize").unwrap_or(size),
                    file.integer(&dir, "MaxSize").unwrap_or(size),
                ),
                _ => {
                    let threshold = file.integer(&dir, "Threshold").unwrap_or(2);
                    (size.saturating_sub(threshold), size.saturating_add(threshold))
                }
            };
            Some(IconDirectory {
                path: Path::new(theme).join(dir),
                min_size: min.max(0).saturating_mul(scale),
                max_size: max.max(min).max(0).saturating_mul(scale),
            })
        })
        .collect();
    Some((dirs, names("Inherits").collect()))
}

fn read_image(path: &Path, size: i32) -> Option<ImageSurface> {
    match path.extension()?.to_str()? {
        "png" => read_png(path, size),
        "svg" => read_svg(path, size),
        _ => None,
    }
}

fn read_png(path: &Path, size: i32) -> Option<ImageSurface> {
    let mut decoder = png::Decoder::new(BufReader::new(File::open(path).ok()?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let len = reader.output_buffer_size()?;
    if len > 4 * 1024 * 1024 {
        return None;
    }
    let mut data = vec![0; len];
    let info = reader.next_frame(&mut data).ok()?;
    let (width, height) = (info.width as i32, info.height as i32);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for pixel in data[..info.buffer_size()].chunks_exact(info.color_type.samples()) {
        let (r, g, b, a) = match *pixel {
            [gray] => (gray, gray, gray, 255),
            [gray, a] => (gray, gray, gray, a),
            [r, g, b] => (r, g, b, 255),
            [r, g, b, a] => (r, g, b, a),
            _ => return None,
        };
        let a = u32::from(a);
        let premultiply = |channel: u8| (u32::from(channel) * a + 127) / 255;
        let argb = (a << 24) | (premultiply(r) << 16) | (premultiply(g) << 8) | premultiply(b);
        pixels.extend_from_slice(&argb.to_ne_bytes());
    }

    let decoded = ImageSurface::create_for_data(pixels, Format::ARgb32, width, height, width * 4).ok()?;
    let surface = ImageSurface::create(Format::ARgb32, size, size).ok()?;
    let cr = cairo::Context::new(&surface).ok()?;
    let scale = f64::from(size) / f64::from(width.max(height));
    cr.translate(
        (f64::from(size) - f64::from(width) * scale) / 2.,
        (f64::from(size) - f64::from(height) * scale) / 2.,
    );
    cr.scale(scale, scale);
    cr.set_source_surface(&decoded, 0., 0.).ok()?;
    cr.paint().ok()?;
    Some(surface)
}

#[repr(C)]
struct SvgViewport {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn read_svg(path: &Path, size: i32) -> Option<ImageSurface> {
    static LIBRARY: OnceLock<Option<libloading::Library>> = OnceLock::new();
    // SAFETY: this is the system librsvg with a stable C ABI. Retain the library for all handles.
    let library = LIBRARY.get_or_init(|| unsafe { libloading::Library::new("librsvg-2.so.2").ok() });
    let library = library.as_ref()?;
    type Handle = *mut glib::gobject_ffi::GObject;
    type Error = *mut *mut glib::ffi::GError;
    type Open = unsafe extern "C" fn(*const u8, usize, Error) -> Handle;
    type Render = unsafe extern "C" fn(Handle, *mut cairo::ffi::cairo_t, *const SvgViewport, Error) -> i32;
    // SAFETY: these are the signatures of the two librsvg C symbols for this ABI.
    let (open, render) = unsafe {
        let open = library.get::<Open>(b"rsvg_handle_new_from_data\0").ok()?;
        let render = library
            .get::<Render>(b"rsvg_handle_render_document\0")
            .ok()?;
        (open, render)
    };
    // Load without a base URL so the SVG cannot resolve external relative resources.
    const LIMIT: u64 = 4 * 1024 * 1024;
    let mut data = Vec::new();
    File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.is_empty() || data.len() as u64 > LIMIT {
        return None;
    }
    // SAFETY: data is alive during the call and a non-null result is a full GObject reference.
    let ptr = unsafe { open(data.as_ptr(), data.len(), std::ptr::null_mut()) };
    if ptr.is_null() {
        return None;
    }
    let handle = unsafe { from_glib_full::<_, glib::Object>(ptr) };
    let surface = ImageSurface::create(Format::ARgb32, size, size).ok()?;
    let cr = cairo::Context::new(&surface).ok()?;
    let viewport = SvgViewport {
        x: 0.,
        y: 0.,
        width: f64::from(size),
        height: f64::from(size),
    };
    // SAFETY: the handle, Cairo context and viewport remain alive during rendering.
    let ok = unsafe {
        render(
            handle.to_glib_none().0,
            cr.to_raw_none(),
            &viewport,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(surface)
}

fn generic_icon(size: i32) -> Option<ImageSurface> {
    let surface = ImageSurface::create(Format::ARgb32, size, size).ok()?;
    let cr = cairo::Context::new(&surface).ok()?;
    let scale = f64::from(size) / 16.;
    cr.scale(scale, scale);
    cr.set_source_rgb(0.75, 0.78, 0.83);
    cr.set_line_width(1.25);
    cr.rectangle(2., 3., 12., 10.);
    cr.move_to(2., 6.);
    cr.line_to(14., 6.);
    cr.stroke().ok()?;
    Some(surface)
}
