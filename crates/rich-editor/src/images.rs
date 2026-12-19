//! Pictures a document shows: `data:` URIs and files next to it. Web addresses are not
//! fetched (the editor works offline); they show as placeholders with their alt text.

use egui::{ColorImage, TextureHandle, Vec2, vec2};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};

const MAX_TEXTURE: u32 = 2048;
/// Soft budget per document. Always keep images painted in the current pass.
const TEXTURE_BUDGET: usize = 64 << 20;
const MAX_BYTES: u64 = weave_text_editor::file::MAX_BYTES as u64;
const MAX_DECODED_BYTES: u64 = 256 << 20;

/// A local file and an inline image can share the same header and decode limits.
trait Source: BufRead + Seek {}
impl<T: BufRead + Seek> Source for T {}

fn source(base: Option<&Path>, src: &str) -> Option<Box<dyn Source>> {
    let src = src.trim();
    if src
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        // Only the metadata is case insensitive. Never lowercase the payload.
        let (meta, payload) = src[5..].split_once(',')?;
        if payload.len() as u64 > MAX_BYTES {
            return None;
        }
        let bytes = if meta.rsplit(';').next()?.eq_ignore_ascii_case("base64") {
            base64_decode(payload)?
        } else {
            percent_decode(payload)
        };
        return Some(Box::new(Cursor::new(bytes)));
    }
    if src.is_empty() || src.starts_with("//") {
        return None;
    }
    let src = match src.split_once("://") {
        Some((scheme, local)) if scheme.eq_ignore_ascii_case("file") => local,
        Some(_) => return None,
        None => src,
    };
    let path = String::from_utf8(percent_decode(src.split(['?', '#']).next()?)).ok()?;
    let path = base.unwrap_or(Path::new("")).join(path);
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    Some(Box::new(BufReader::new(std::fs::File::open(path).ok()?)))
}

fn reader(base: Option<&Path>, src: &str) -> Option<image::ImageReader<Box<dyn Source>>> {
    let mut reader = image::ImageReader::new(source(base, src)?)
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32_768);
    limits.max_image_height = Some(32_768);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits);
    Some(reader)
}

fn dimensions(base: Option<&Path>, src: &str) -> Option<Vec2> {
    let (width, height) = reader(base, src)?.into_dimensions().ok()?;
    (width > 0 && height > 0).then(|| vec2(width as f32, height as f32))
}

fn upload(base: Option<&Path>, src: &str, ctx: &egui::Context) -> Option<TextureHandle> {
    let image = reader(base, src)?.decode().ok()?;
    let side = ctx.input(|i| i.max_texture_side.min(MAX_TEXTURE as usize)) as u32;
    if side == 0 {
        return None;
    }
    let image = if image.width() > side || image.height() > side {
        image.resize(side, side, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let rgba = image.into_rgba8();
    let image = ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    );
    Some(ctx.load_texture(
        format!("weave-rich-image-{src:.64}"),
        image,
        egui::TextureOptions::LINEAR,
    ))
}

struct Entry {
    size: Option<Vec2>,
    texture: Option<TextureHandle>,
    used: bool,
    last_paint: u64,
}

#[derive(Default)]
pub struct Images {
    base: Option<PathBuf>,
    entries: HashMap<String, Entry>,
    context: Option<egui::Context>,
    texture_bytes: usize,
    paint: u64,
}

impl Images {
    pub(crate) fn base(&self) -> Option<&Path> {
        self.base.as_deref()
    }

    /// Resolve relative paths against the document's folder.
    pub fn set_base(&mut self, base: Option<PathBuf>) {
        if self.base != base {
            *self = Self {
                base,
                ..Self::default()
            };
        }
    }

    /// The bytes named by a local source, including binary data URLs.
    pub fn bytes(&self, src: &str) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        source(self.base.as_deref(), src)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() as u64 <= MAX_BYTES).then_some(bytes)
    }

    /// Only the visible part of the page calls this. Decode pixels on first paint.
    pub fn texture(&mut self, ctx: &egui::Context, src: &str) -> Option<&TextureHandle> {
        // A texture ID is local to its egui context. Keep the dimensions
        // but request fresh uploads if the host recreates the renderer.
        if self.context.as_ref() != Some(ctx) {
            if self.texture_bytes != 0 {
                for entry in self.entries.values_mut() {
                    entry.texture = None;
                }
                self.texture_bytes = 0;
            }
            self.context = Some(ctx.clone());
        }
        if !self.entries.contains_key(src) {
            self.size(src)?;
        }
        let entry = self.entries.get_mut(src)?;
        entry.size?;
        entry.last_paint = self.paint;
        if entry.texture.is_none() {
            entry.texture = upload(self.base.as_deref(), src, ctx);
            if let Some(texture) = &entry.texture {
                self.texture_bytes += texture.byte_size();
            } else {
                entry.size = None;
            }
        }
        entry.texture.as_ref()
    }

    pub(crate) fn finish_paint(&mut self) {
        self.trim_to(TEXTURE_BUDGET);
        self.paint = self.paint.wrapping_add(1);
    }

    /// Long articles may have thousands of headers but only a few textures.
    /// Walk the cache only under pressure; scrolling back can reuse the header.
    fn trim_to(&mut self, budget: usize) {
        if self.texture_bytes <= budget {
            return;
        }
        let mut candidates: Vec<_> = self
            .entries
            .values_mut()
            .filter(|e| e.last_paint != self.paint && e.texture.is_some())
            .collect();
        candidates.sort_unstable_by_key(|e| e.last_paint);
        for entry in candidates {
            if self.texture_bytes <= budget {
                break;
            }
            if let Some(texture) = entry.texture.take() {
                self.texture_bytes -= texture.byte_size();
            }
        }
    }

    /// Layout needs only the intrinsic dimensions, even for an off-screen image.
    pub fn size(&mut self, src: &str) -> Option<Vec2> {
        if let Some(entry) = self.entries.get_mut(src) {
            entry.used = true;
            return entry.size;
        }
        let size = dimensions(self.base.as_deref(), src);
        self.entries.insert(
            src.to_owned(),
            Entry {
                size,
                texture: None,
                used: true,
                last_paint: self.paint,
            },
        );
        size
    }

    /// Drop removed image sources and their textures after the next layout.
    pub(crate) fn finish_layout(&mut self) {
        self.entries.retain(|_, entry| {
            let keep = std::mem::take(&mut entry.used);
            if !keep && let Some(texture) = &entry.texture {
                self.texture_bytes -= texture.byte_size();
            }
            keep
        });
    }
}

impl crate::layout::ImageSizes for Images {
    fn image_size(&mut self, src: &str) -> Option<Vec2> {
        self.size(src)
    }
}

pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        } as u32;
        buffer = buffer << 6 | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVs\nbG8").unwrap(), b"hello");
        assert_eq!(base64_decode("a$"), None);
    }

    #[test]
    fn data_uris_and_files() {
        let images = Images::default();
        assert_eq!(images.bytes("data:text/plain,a%20b").unwrap(), b"a b");
        assert_eq!(
            images.bytes("DATA:image/png,%89PNG%0D%0A%1A%0A").unwrap(),
            b"\x89PNG\r\n\x1a\n"
        );
        assert_eq!(images.bytes("data:image/png;base64,aGk=").unwrap(), b"hi");
        assert_eq!(images.bytes("DATA:image/png;BASE64,aGk=").unwrap(), b"hi");
        assert_eq!(images.bytes("https://example.com/a.png"), None);
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        std::fs::write(dir.join("图 1.png"), b"x").unwrap();
        let mut images = Images::default();
        images.set_base(Some(dir.to_owned()));
        assert_eq!(images.bytes("图%201.png").unwrap(), b"x");
        assert_eq!(images.bytes("./图 1.png?v=2").unwrap(), b"x");
        assert_eq!(images.bytes("."), None);
        let large = std::fs::File::create(dir.join("large.jpg")).unwrap();
        large.set_len(MAX_BYTES + 1).unwrap();
        drop(large);
        assert_eq!(images.bytes("large.jpg"), None);
    }

    #[test]
    fn decodes_png_size() {
        let mut png = Vec::new();
        image::RgbaImage::new(3, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let mut images = Images::default();
        let src = format!("data:image/png;base64,{}", encode(&png));
        assert_eq!(images.size(&src), Some(vec2(3.0, 2.0)));
        assert_eq!(images.size("missing.png"), None);
    }

    #[test]
    fn tall_and_wide_images_are_scaled_on_first_paint_then_released_when_removed() {
        let mut images = Images::default();
        for (w, h, limit, expected) in [(12, 4096, 1024, [3, 1024]), (4096, 12, 4096, [2048, 6])] {
            let ctx = egui::Context::default();
            let mut png = Vec::new();
            image::RgbaImage::new(w, h)
                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            let src = format!("data:image/png;base64,{}", encode(&png));
            assert_eq!(images.size(&src), Some(vec2(w as f32, h as f32)));
            assert!(images.entries[&src].texture.is_none());
            images.finish_layout();
            let raw = egui::RawInput {
                max_texture_side: Some(limit),
                ..Default::default()
            };
            ctx.run_ui(raw, |ui| {
                let texture = images.texture(ui.ctx(), &src).unwrap();
                assert_eq!(texture.size(), expected);
                let id = texture.id();
                assert_eq!(images.texture(ui.ctx(), &src).unwrap().id(), id);
            })
            .drop_without_applying_deltas();
            assert_eq!(images.size(&src), Some(vec2(w as f32, h as f32)));
            images.finish_layout();
            assert!(images.entries.contains_key(&src));
            images.finish_layout();
            assert!(images.entries.is_empty());
        }
    }

    #[test]
    fn scroll_evicts_old_pixels_but_keeps_dimensions_and_visible_images() {
        let mut png = Vec::new();
        image::RgbaImage::new(4, 3)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let [a, b, c] = ["a", "b", "c"]
            .map(|name| format!("data:image/png;name={name};base64,{}", encode(&png)));
        let mut images = Images::default();
        let ctx = egui::Context::default();
        let bytes = 4 * 3 * 4;
        let load = |images: &mut Images, src: &str| images.texture(&ctx, src).unwrap().id();
        let first = load(&mut images, &a);
        images.finish_paint();
        let second = load(&mut images, &b);
        images.finish_paint();
        assert_eq!(load(&mut images, &a), first);
        images.finish_paint();
        let third = load(&mut images, &c);
        assert_eq!(images.texture_bytes, 3 * bytes);
        images.trim_to(2 * bytes);
        assert_eq!(images.texture_bytes, 2 * bytes);
        assert!(ctx.tex_manager().read().meta(first).is_some());
        assert!(ctx.tex_manager().read().meta(second).is_none());
        assert_eq!(images.entries[&b].size, Some(vec2(4.0, 3.0)));
        images.trim_to(0);
        assert_eq!(images.texture_bytes, bytes);
        assert_eq!(load(&mut images, &c), third);
        images.finish_paint();

        let reloaded = load(&mut images, &b);
        assert!(ctx.tex_manager().read().meta(reloaded).is_some());
        let fresh = egui::Context::default();
        let id = images.texture(&fresh, &b).unwrap().id();
        assert!(fresh.tex_manager().read().meta(id).is_some());
        assert!(ctx.tex_manager().read().meta(reloaded).is_none());
        assert_eq!(images.texture_bytes, bytes);
        images.finish_layout();
        images.finish_layout();
        assert_eq!(images.texture_bytes, 0);
    }

    #[test]
    fn broken_pixel_data_is_not_decoded_again_on_every_paint() {
        let mut png = Vec::new();
        image::RgbaImage::new(20, 20)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        // Preserve the header and truncate the first image data chunk.
        let at = png.windows(4).position(|chunk| chunk == b"IDAT").unwrap();
        let src = format!("data:image/png;base64,{}", encode(&png[..at + 4]));
        let mut images = Images::default();
        assert_eq!(images.size(&src), Some(vec2(20.0, 20.0)));
        assert!(images.texture(&egui::Context::default(), &src).is_none());
        assert!(images.size(&src).is_none());
    }

    fn encode(bytes: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = (chunk[0] as u32) << 16
                | (*chunk.get(1).unwrap_or(&0) as u32) << 8
                | *chunk.get(2).unwrap_or(&0) as u32;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                T[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                T[n as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }
}
