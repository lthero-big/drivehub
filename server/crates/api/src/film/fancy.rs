//! In-process fancy text & decoration renderer matching `ref/fancy.py`:
//! - 4 gzip-embedded Google Fonts (SIL OFL 1.1) with `DRIVEHUB_FILM_FONTS_DIR` override
//! - System Noto CJK SC serif/sans loading & guaranteed non-tofu glyph fallback chain
//! - 6 styles (`serif`, `cute`, `pop`, `brush`, `hand`, `bubble`), 5 colors, 5 vector decorations
//! - Staggered per-character entrance animations, safe auto-shrinking/wrapping, and pixmap caching.
use crate::film::layout::{place_caption_and_deco_ex, PixelRect, ResolvedPlacement};
use crate::film::schema::{DecoKind, TextColor, TextStyle, FILM_HEIGHT, FILM_WIDTH};
use flate2::read::GzDecoder;
use std::collections::HashMap;
use std::f32::consts::PI;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform,
};

static EMBED_KUAILE_GZ: &[u8] = include_bytes!("../../assets/fonts/ZCOOLKuaiLe-Regular.ttf.gz");
static EMBED_HUANGYOU_GZ: &[u8] =
    include_bytes!("../../assets/fonts/ZCOOLQingKeHuangYou-Regular.ttf.gz");
static EMBED_MASHANZHENG_GZ: &[u8] =
    include_bytes!("../../assets/fonts/MaShanZheng-Regular.ttf.gz");
static EMBED_LONGCANG_GZ: &[u8] = include_bytes!("../../assets/fonts/LongCang-Regular.ttf.gz");

pub const INK_RGB: (u8, u8, u8) = (43, 38, 54);
pub const CREAM_RGB: (u8, u8, u8) = (255, 253, 247);

pub fn color_rgb(c: TextColor) -> (u8, u8, u8) {
    match c {
        TextColor::White => (255, 253, 247),
        TextColor::Yellow => (255, 214, 74),
        TextColor::Coral => (255, 122, 106),
        TextColor::Mint => (140, 232, 196),
        TextColor::Sky => (132, 206, 255),
    }
}

pub fn style_scale(st: TextStyle) -> f32 {
    match st {
        TextStyle::Serif => 0.86,
        TextStyle::Cute => 1.06,
        TextStyle::Pop => 1.12,
        TextStyle::Brush => 1.24,
        TextStyle::Hand => 1.18,
        TextStyle::Bubble => 0.86,
    }
}

fn letter_spacing(st: TextStyle, sz: f32) -> f32 {
    match st {
        TextStyle::Serif => sz * 0.10,
        TextStyle::Hand | TextStyle::Brush => sz * 0.02,
        _ => sz * 0.05,
    }
}

#[derive(Clone)]
struct FontBlob {
    #[allow(dead_code)]
    name: String,
    data: Arc<Vec<u8>>,
    face_index: u32,
}

impl FontBlob {
    fn face(&self) -> Option<ttf_parser::Face<'_>> {
        ttf_parser::Face::parse(&self.data, self.face_index).ok()
    }

    /// Returns true iff this font contains a genuine non-`.notdef` glyph with outline data for `ch`.
    fn has_glyph(&self, ch: char) -> bool {
        if ch.is_whitespace() {
            return true;
        }
        let Some(face) = self.face() else {
            return false;
        };
        let Some(gid) = face.glyph_index(ch) else {
            return false;
        };
        if gid.0 == 0 {
            return false;
        }
        // Verify the glyph actually has drawable outline curves (not a blank stub).
        struct HasCurve(bool);
        impl ttf_parser::OutlineBuilder for HasCurve {
            fn move_to(&mut self, _: f32, _: f32) {}
            fn line_to(&mut self, _: f32, _: f32) {
                self.0 = true;
            }
            fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
                self.0 = true;
            }
            fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
                self.0 = true;
            }
            fn close(&mut self) {}
        }
        let mut probe = HasCurve(false);
        let _ = face.outline_glyph(gid, &mut probe);
        probe.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FontSlot {
    Kuaile,
    Huangyou,
    Mashanzheng,
    Longcang,
    NotoSerif,
    NotoSans,
    NotoSansReg,
}

/// Thread-safe loaded font bank + glyph/decoration pixmap caches.
pub struct FontBank {
    fonts: HashMap<FontSlot, FontBlob>,
    fallback_order: Vec<FontSlot>,
    glyph_cache: Mutex<HashMap<GlyphKey, Arc<RenderedGlyph>>>,
    deco_cache: Mutex<HashMap<(DecoKind, TextColor, u32), Arc<Pixmap>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    ch: char,
    style: TextStyle,
    color: TextColor,
    size_px: u32,
    high_contrast: bool,
}

pub struct RenderedGlyph {
    pub pixmap: Pixmap,
    pub advance: f32,
    pub pad: f32,
    pub font_used_fallback: bool,
}

static GLOBAL_FONT_BANK: OnceLock<Arc<FontBank>> = OnceLock::new();

pub fn global_fonts() -> Arc<FontBank> {
    Arc::clone(GLOBAL_FONT_BANK.get_or_init(|| Arc::new(FontBank::load())))
}

fn gunzip(bytes: &[u8]) -> Vec<u8> {
    let mut dec = GzDecoder::new(bytes);
    let mut out = Vec::new();
    let _ = dec.read_to_end(&mut out);
    out
}

fn load_override_or_embed(dir: Option<&Path>, filename: &str, embedded_gz: &[u8]) -> Vec<u8> {
    if let Some(d) = dir {
        let raw_path = d.join(filename);
        if let Ok(b) = std::fs::read(&raw_path) {
            return b;
        }
        let gz_path = d.join(format!("{filename}.gz"));
        if let Ok(b) = std::fs::read(&gz_path) {
            let dec = gunzip(&b);
            if !dec.is_empty() {
                return dec;
            }
        }
    }
    gunzip(embedded_gz)
}

fn pick_sc_face_index(data: &[u8]) -> u32 {
    let count = ttf_parser::fonts_in_collection(data).unwrap_or(1);
    if count <= 1 {
        return 0;
    }
    // Prefer Simplified Chinese (SC) face inside Noto CJK `.ttc` collections.
    for idx in 0..count {
        if let Ok(face) = ttf_parser::Face::parse(data, idx) {
            for name in face.names() {
                if name.name_id == ttf_parser::name_id::FULL_NAME
                    || name.name_id == ttf_parser::name_id::FAMILY
                {
                    if let Some(s) = name.to_string() {
                        if s.contains("CJK SC") && !s.contains("Mono") {
                            return idx;
                        }
                    }
                }
            }
        }
    }
    // Standard Noto CJK TTC layout: index 2 is SC when count >= 3.
    if count > 2 {
        2
    } else {
        0
    }
}

fn load_system_font(candidates: &[PathBuf]) -> Option<FontBlob> {
    for path in candidates {
        if let Ok(data) = std::fs::read(path) {
            let idx = pick_sc_face_index(&data);
            if ttf_parser::Face::parse(&data, idx).is_ok() {
                return Some(FontBlob {
                    name: path.to_string_lossy().into_owned(),
                    data: Arc::new(data),
                    face_index: idx,
                });
            }
        }
    }
    None
}

impl FontBank {
    pub fn load() -> Self {
        let override_dir = std::env::var("DRIVEHUB_FILM_FONTS_DIR")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let mut fonts = HashMap::new();
        let insert_ttf =
            |map: &mut HashMap<FontSlot, FontBlob>, slot: FontSlot, name: &str, data: Vec<u8>| {
                if ttf_parser::Face::parse(&data, 0).is_ok() {
                    map.insert(
                        slot,
                        FontBlob {
                            name: name.into(),
                            data: Arc::new(data),
                            face_index: 0,
                        },
                    );
                }
            };

        insert_ttf(
            &mut fonts,
            FontSlot::Kuaile,
            "ZCOOLKuaiLe-Regular.ttf",
            load_override_or_embed(
                override_dir.as_deref(),
                "ZCOOLKuaiLe-Regular.ttf",
                EMBED_KUAILE_GZ,
            ),
        );
        insert_ttf(
            &mut fonts,
            FontSlot::Huangyou,
            "ZCOOLQingKeHuangYou-Regular.ttf",
            load_override_or_embed(
                override_dir.as_deref(),
                "ZCOOLQingKeHuangYou-Regular.ttf",
                EMBED_HUANGYOU_GZ,
            ),
        );
        insert_ttf(
            &mut fonts,
            FontSlot::Mashanzheng,
            "MaShanZheng-Regular.ttf",
            load_override_or_embed(
                override_dir.as_deref(),
                "MaShanZheng-Regular.ttf",
                EMBED_MASHANZHENG_GZ,
            ),
        );
        insert_ttf(
            &mut fonts,
            FontSlot::Longcang,
            "LongCang-Regular.ttf",
            load_override_or_embed(
                override_dir.as_deref(),
                "LongCang-Regular.ttf",
                EMBED_LONGCANG_GZ,
            ),
        );

        let mut serif_paths = Vec::new();
        let mut sans_paths = Vec::new();
        let mut sans_reg_paths = Vec::new();
        if let Some(ref d) = override_dir {
            serif_paths.push(d.join("NotoSerifCJK-Bold.ttc"));
            serif_paths.push(d.join("NotoSerifCJK-Regular.ttc"));
            sans_paths.push(d.join("NotoSansCJK-Bold.ttc"));
            sans_reg_paths.push(d.join("NotoSansCJK-Regular.ttc"));
        }
        serif_paths.extend([
            PathBuf::from("/usr/share/fonts/opentype/noto/NotoSerifCJK-Bold.ttc"),
            PathBuf::from("/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc"),
            PathBuf::from("/usr/share/fonts/noto-cjk/NotoSerifCJK-Bold.ttc"),
            PathBuf::from("/usr/share/fonts/truetype/noto/NotoSerifCJK-Bold.ttc"),
        ]);
        sans_paths.extend([
            PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc"),
            PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc"),
            PathBuf::from("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc"),
        ]);
        sans_reg_paths.extend([
            PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
            PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
        ]);

        if let Some(b) = load_system_font(&serif_paths) {
            fonts.insert(FontSlot::NotoSerif, b);
        }
        if let Some(b) = load_system_font(&sans_paths) {
            fonts.insert(FontSlot::NotoSans, b);
        }
        if let Some(b) = load_system_font(&sans_reg_paths) {
            fonts.insert(FontSlot::NotoSansReg, b);
        }

        let fallback_order = vec![
            FontSlot::NotoSerif,
            FontSlot::NotoSans,
            FontSlot::NotoSansReg,
            FontSlot::Huangyou,
            FontSlot::Kuaile,
            FontSlot::Mashanzheng,
            FontSlot::Longcang,
        ];

        Self {
            fonts,
            fallback_order,
            glyph_cache: Mutex::new(HashMap::new()),
            deco_cache: Mutex::new(HashMap::new()),
        }
    }

    fn primary_slot(style: TextStyle) -> FontSlot {
        match style {
            TextStyle::Cute | TextStyle::Bubble => FontSlot::Kuaile,
            TextStyle::Pop => FontSlot::Huangyou,
            TextStyle::Brush => FontSlot::Mashanzheng,
            TextStyle::Hand => FontSlot::Longcang,
            TextStyle::Serif => FontSlot::NotoSerif,
        }
    }

    fn resolve_font(&self, style: TextStyle, ch: char) -> Option<(&FontBlob, bool)> {
        let primary = Self::primary_slot(style);
        if let Some(blob) = self.fonts.get(&primary) {
            if blob.has_glyph(ch) {
                return Some((blob, false));
            }
        }
        for &slot in &self.fallback_order {
            if slot == primary {
                continue;
            }
            if let Some(blob) = self.fonts.get(&slot) {
                if blob.has_glyph(ch) {
                    return Some((blob, true));
                }
            }
        }
        // Final graceful fallback if only whitespace or symbol.
        self.fonts
            .get(&primary)
            .or_else(|| self.fonts.values().next())
            .map(|b| (b, true))
    }

    /// Returns true if `ch` can be rendered without missing-glyph tofu by the bank's fallback chain.
    pub fn can_render_char(&self, style: TextStyle, ch: char) -> bool {
        if ch.is_whitespace() {
            return true;
        }
        self.resolve_font(style, ch)
            .is_some_and(|(b, _)| b.has_glyph(ch))
    }

    pub fn char_advance(&self, style: TextStyle, sz: f32, ch: char) -> f32 {
        let Some((blob, _)) = self.resolve_font(style, ch) else {
            return sz * 0.6;
        };
        let Some(face) = blob.face() else {
            return sz * 0.6;
        };
        let upem = face.units_per_em().max(1) as f32;
        if let Some(gid) = face.glyph_index(ch) {
            if let Some(adv) = face.glyph_hor_advance(gid) {
                return (adv as f32 * sz / upem).max(sz * 0.25);
            }
        }
        if ch.is_whitespace() {
            sz * 0.35
        } else {
            sz * 0.7
        }
    }

    pub fn measure_line_width(&self, style: TextStyle, sz: f32, text: &str) -> f32 {
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            return 0.0;
        }
        let sp = letter_spacing(style, sz);
        let sum: f32 = chars.iter().map(|&c| self.char_advance(style, sz, c)).sum();
        sum + sp * (chars.len().saturating_sub(1)) as f32
    }

    /// Renders a single styled glyph (with vector outlines, strokes, and shadows) into a cached Pixmap.
    pub fn render_glyph(
        &self,
        ch: char,
        style: TextStyle,
        color: TextColor,
        sz: f32,
    ) -> Arc<RenderedGlyph> {
        self.render_glyph_contrast(ch, style, color, sz, false)
    }

    /// Renders a single styled glyph with optional strengthened stroke/shadow for bright backgrounds.
    pub fn render_glyph_contrast(
        &self,
        ch: char,
        style: TextStyle,
        color: TextColor,
        sz: f32,
        high_contrast: bool,
    ) -> Arc<RenderedGlyph> {
        let size_px = sz.round().clamp(16.0, 420.0) as u32;
        let key = GlyphKey {
            ch,
            style,
            color,
            size_px,
            high_contrast,
        };
        {
            let cache = self.glyph_cache.lock().unwrap();
            if let Some(hit) = cache.get(&key) {
                return Arc::clone(hit);
            }
        }

        let sz_f = size_px as f32;
        let pad = (sz_f * 0.42).ceil();
        let (blob, used_fallback) = match self.resolve_font(style, ch) {
            Some(pair) => pair,
            None => {
                let pm = Pixmap::new(4, 4).unwrap();
                return Arc::new(RenderedGlyph {
                    pixmap: pm,
                    advance: sz_f * 0.5,
                    pad,
                    font_used_fallback: true,
                });
            }
        };

        let face = blob.face().unwrap();
        let upem = face.units_per_em().max(1) as f32;
        let scale = sz_f / upem;
        let ascender = face.ascender() as f32 * scale;
        let advance = face
            .glyph_index(ch)
            .and_then(|gid| face.glyph_hor_advance(gid))
            .map(|a| (a as f32 * scale).max(sz_f * 0.25))
            .unwrap_or_else(|| {
                if ch.is_whitespace() {
                    sz_f * 0.35
                } else {
                    sz_f * 0.7
                }
            });

        let w = (advance.ceil() + 2.0 * pad).max(4.0) as u32;
        let h = ((sz_f * 1.32).ceil() + 2.0 * pad).max(4.0) as u32;
        let mut pixmap = Pixmap::new(w, h).unwrap();

        if !ch.is_whitespace() {
            if let Some(gid) = face.glyph_index(ch) {
                let baseline_y = pad + ascender.clamp(sz_f * 0.72, sz_f * 1.05);
                if let Some(path) = build_glyph_path(&face, gid, scale, pad, baseline_y) {
                    paint_styled_glyph(&mut pixmap, &path, style, color, sz_f, high_contrast);
                }
            }
        }

        let res = Arc::new(RenderedGlyph {
            pixmap,
            advance,
            pad,
            font_used_fallback: used_fallback,
        });
        let mut cache = self.glyph_cache.lock().unwrap();
        if cache.len() > 2048 {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&res));
        res
    }

    /// Renders a vector decoration (`sparkle`, `heart`, `wave`, `sun`, `moon`) at crisp anti-aliased
    /// resolution with ink outline and fill, matching `ref/fancy.py`.
    pub fn render_deco(
        &self,
        kind: DecoKind,
        color: TextColor,
        size_px: u32,
    ) -> Option<Arc<Pixmap>> {
        if kind == DecoKind::None {
            return None;
        }
        let sz = size_px.clamp(32, 220);
        let key = (kind, color, sz);
        {
            let cache = self.deco_cache.lock().unwrap();
            if let Some(hit) = cache.get(&key) {
                return Some(Arc::clone(hit));
            }
        }
        let pm = Arc::new(build_deco_pixmap(kind, color, sz));
        let mut cache = self.deco_cache.lock().unwrap();
        if cache.len() > 128 {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&pm));
        Some(pm)
    }
}

struct SkiaOutlineBuilder {
    pb: PathBuilder,
    scale: f32,
    ox: f32,
    baseline_y: f32,
}

impl ttf_parser::OutlineBuilder for SkiaOutlineBuilder {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb
            .move_to(self.ox + x * self.scale, self.baseline_y - y * self.scale);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb
            .line_to(self.ox + x * self.scale, self.baseline_y - y * self.scale);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.pb.quad_to(
            self.ox + x1 * self.scale,
            self.baseline_y - y1 * self.scale,
            self.ox + x * self.scale,
            self.baseline_y - y * self.scale,
        );
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.pb.cubic_to(
            self.ox + x1 * self.scale,
            self.baseline_y - y1 * self.scale,
            self.ox + x2 * self.scale,
            self.baseline_y - y2 * self.scale,
            self.ox + x * self.scale,
            self.baseline_y - y * self.scale,
        );
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

fn build_glyph_path(
    face: &ttf_parser::Face<'_>,
    gid: ttf_parser::GlyphId,
    scale: f32,
    ox: f32,
    baseline_y: f32,
) -> Option<tiny_skia::Path> {
    let mut builder = SkiaOutlineBuilder {
        pb: PathBuilder::new(),
        scale,
        ox,
        baseline_y,
    };
    face.outline_glyph(gid, &mut builder)?;
    builder.pb.finish()
}

fn stroke_path_round(
    pm: &mut Pixmap,
    path: &tiny_skia::Path,
    width: f32,
    rgb: (u8, u8, u8),
    alpha: u8,
    tx: Transform,
) {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb.0, rgb.1, rgb.2, alpha));
    paint.anti_alias = true;
    let stroke = Stroke {
        width: width.max(1.0),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pm.stroke_path(path, &paint, &stroke, tx, None);
}

fn fill_path_color(
    pm: &mut Pixmap,
    path: &tiny_skia::Path,
    rgb: (u8, u8, u8),
    alpha: u8,
    tx: Transform,
) {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb.0, rgb.1, rgb.2, alpha));
    paint.anti_alias = true;
    pm.fill_path(path, &paint, FillRule::Winding, tx, None);
}

/// Applies lightweight separable box blur to a Pixmap's RGBA bytes for soft drop shadows.
fn blur_pixmap_in_place(pm: &mut Pixmap, radius: usize) {
    if radius == 0 {
        return;
    }
    let w = pm.width() as usize;
    let h = pm.height() as usize;
    let data = pm.data_mut();
    let mut tmp = vec![0u8; data.len()];

    for _ in 0..2 {
        // Horizontal pass.
        for y in 0..h {
            let row = y * w * 4;
            for x in 0..w {
                let x0 = x.saturating_sub(radius);
                let x1 = (x + radius).min(w - 1);
                let cnt = (x1 - x0 + 1) as u32;
                let mut acc = [0u32; 4];
                for xx in x0..=x1 {
                    let p = row + xx * 4;
                    acc[0] += data[p] as u32;
                    acc[1] += data[p + 1] as u32;
                    acc[2] += data[p + 2] as u32;
                    acc[3] += data[p + 3] as u32;
                }
                let dst = row + x * 4;
                tmp[dst] = (acc[0] / cnt) as u8;
                tmp[dst + 1] = (acc[1] / cnt) as u8;
                tmp[dst + 2] = (acc[2] / cnt) as u8;
                tmp[dst + 3] = (acc[3] / cnt) as u8;
            }
        }
        // Vertical pass.
        for x in 0..w {
            for y in 0..h {
                let y0 = y.saturating_sub(radius);
                let y1 = (y + radius).min(h - 1);
                let cnt = (y1 - y0 + 1) as u32;
                let mut acc = [0u32; 4];
                for yy in y0..=y1 {
                    let p = (yy * w + x) * 4;
                    acc[0] += tmp[p] as u32;
                    acc[1] += tmp[p + 1] as u32;
                    acc[2] += tmp[p + 2] as u32;
                    acc[3] += tmp[p + 3] as u32;
                }
                let dst = (y * w + x) * 4;
                data[dst] = (acc[0] / cnt) as u8;
                data[dst + 1] = (acc[1] / cnt) as u8;
                data[dst + 2] = (acc[2] / cnt) as u8;
                data[dst + 3] = (acc[3] / cnt) as u8;
            }
        }
    }
}

fn paint_styled_glyph(
    pm: &mut Pixmap,
    path: &tiny_skia::Path,
    style: TextStyle,
    color: TextColor,
    sz: f32,
    high_contrast: bool,
) {
    let fc = color_rgb(color);
    let id = Transform::identity();
    match style {
        TextStyle::Cute => {
            // Layer 1: soft blurred drop shadow
            let mut sh = Pixmap::new(pm.width(), pm.height()).unwrap();
            stroke_path_round(
                &mut sh,
                path,
                sz * 0.28,
                (0, 0, 0),
                125,
                Transform::from_translate(0.0, sz * 0.03),
            );
            fill_path_color(
                &mut sh,
                path,
                (0, 0, 0),
                125,
                Transform::from_translate(0.0, sz * 0.03),
            );
            blur_pixmap_in_place(&mut sh, 4);
            pm.draw_pixmap(0, 0, sh.as_ref(), &PixmapPaint::default(), id, None);

            // Layer 2: dark outer ink/tinted outline
            let outer = if color == TextColor::White {
                INK_RGB
            } else {
                (
                    (fc.0 as f32 * 0.30) as u8,
                    (fc.1 as f32 * 0.30) as u8,
                    (fc.2 as f32 * 0.30) as u8,
                )
            };
            stroke_path_round(pm, path, sz * 0.25, outer, 255, id);
            fill_path_color(pm, path, outer, 255, id);

            // Layer 3: bright white (or warm coral-pink for white text) inner outline
            let inner = if color == TextColor::White {
                (255, 142, 150)
            } else {
                (255, 255, 255)
            };
            stroke_path_round(pm, path, sz * 0.145, inner, 255, id);
            fill_path_color(pm, path, inner, 255, id);

            // Layer 4: crisp color fill + subtle boost stroke
            stroke_path_round(pm, path, (sz * 0.022).max(1.0), fc, 255, id);
            fill_path_color(pm, path, fc, 255, id);
        }
        TextStyle::Pop => {
            let k = if sz > 200.0 { 1.0 } else { 0.68 };
            stroke_path_round(pm, path, sz * 0.28 * k, (255, 255, 255), 255, id);
            fill_path_color(pm, path, (255, 255, 255), 255, id);
            stroke_path_round(pm, path, sz * 0.18 * k, (22, 20, 26), 255, id);
            fill_path_color(pm, path, (22, 20, 26), 255, id);
            fill_path_color(pm, path, fc, 255, id);
        }
        TextStyle::Bubble => {
            fill_path_color(pm, path, INK_RGB, 255, id);
        }
        TextStyle::Serif | TextStyle::Brush | TextStyle::Hand => {
            // Soft outer halo shadow + tighter inner shadow (matching `ref/fancy.py`).
            // On bright backgrounds (beach/sky/snow), strengthen shadow & add crisp dark ink rim.
            let sh1_alpha = if high_contrast { 250 } else { 220 };
            let sh2_alpha = if high_contrast { 225 } else { 155 };
            let sh_w = if high_contrast {
                (sz * 0.08).clamp(5.0, 12.0)
            } else {
                4.0
            };

            let mut sh1 = Pixmap::new(pm.width(), pm.height()).unwrap();
            stroke_path_round(&mut sh1, path, sh_w, (0, 0, 0), sh1_alpha, id);
            fill_path_color(&mut sh1, path, (0, 0, 0), sh1_alpha, id);
            blur_pixmap_in_place(&mut sh1, if high_contrast { 9 } else { 8 });
            pm.draw_pixmap(0, 0, sh1.as_ref(), &PixmapPaint::default(), id, None);

            let mut sh2 = Pixmap::new(pm.width(), pm.height()).unwrap();
            stroke_path_round(&mut sh2, path, sh_w, (0, 0, 0), sh2_alpha, id);
            fill_path_color(&mut sh2, path, (0, 0, 0), sh2_alpha, id);
            blur_pixmap_in_place(&mut sh2, 3);
            pm.draw_pixmap(0, 0, sh2.as_ref(), &PixmapPaint::default(), id, None);

            if high_contrast {
                let rim_w = (sz * 0.085).clamp(4.0, 10.0);
                stroke_path_round(pm, path, rim_w, (20, 18, 26), 235, id);
            }
            if style == TextStyle::Brush && color != TextColor::White {
                stroke_path_round(pm, path, (sz * 0.09).max(5.0), CREAM_RGB, 255, id);
            }
            if style == TextStyle::Hand {
                stroke_path_round(pm, path, 2.0, fc, 255, id);
            }
            fill_path_color(pm, path, fc, 255, id);
        }
    }
}

fn build_deco_pixmap(kind: DecoKind, color: TextColor, sz: u32) -> Pixmap {
    let mut pm = Pixmap::new(sz, sz).unwrap();
    let n = sz as f32;
    let c = n * 0.5;
    let fc = color_rgb(color);
    let id = Transform::identity();
    let outline_w = (n * 0.09).max(4.0);

    match kind {
        DecoKind::Sparkle => {
            for (ox, oy, rad) in [(0.0f32, 0.0f32, 0.36f32), (0.28, -0.28, 0.14)] {
                let mut pb = PathBuilder::new();
                for k in 0..8 {
                    let a = k as f32 * PI / 4.0;
                    let r = if k % 2 == 0 { rad * n } else { rad * n * 0.28 };
                    let x = c + ox * n + r * a.cos();
                    let y = c + oy * n + r * a.sin();
                    if k == 0 {
                        pb.move_to(x, y);
                    } else {
                        pb.line_to(x, y);
                    }
                }
                pb.close();
                if let Some(path) = pb.finish() {
                    stroke_path_round(&mut pm, &path, outline_w, INK_RGB, 200, id);
                    fill_path_color(&mut pm, &path, fc, 255, id);
                }
            }
        }
        DecoKind::Heart => {
            let mut pb = PathBuilder::new();
            for k in 0..120 {
                let t = k as f32 * PI / 60.0;
                let x = c + n * 0.022 * 16.0 * t.sin().powi(3);
                let y = c - n
                    * 0.022
                    * (13.0 * t.cos()
                        - 5.0 * (2.0 * t).cos()
                        - 2.0 * (3.0 * t).cos()
                        - (4.0 * t).cos());
                if k == 0 {
                    pb.move_to(x, y);
                } else {
                    pb.line_to(x, y);
                }
            }
            pb.close();
            if let Some(path) = pb.finish() {
                stroke_path_round(&mut pm, &path, outline_w, INK_RGB, 200, id);
                fill_path_color(&mut pm, &path, fc, 255, id);
            }
        }
        DecoKind::Wave => {
            for y_off in [-0.12f32, 0.12f32] {
                let mut pb = PathBuilder::new();
                for k in 0..=64 {
                    let u = k as f32 / 64.0;
                    let x = n * 0.10 + n * 0.80 * u;
                    let y = c + y_off * n + n * 0.07 * (u * 4.0 * PI).sin();
                    if k == 0 {
                        pb.move_to(x, y);
                    } else {
                        pb.line_to(x, y);
                    }
                }
                if let Some(path) = pb.finish() {
                    stroke_path_round(&mut pm, &path, n * 0.11, INK_RGB, 200, id);
                    stroke_path_round(&mut pm, &path, n * 0.055, fc, 255, id);
                }
            }
        }
        DecoKind::Sun => {
            if let Some(circ) = PathBuilder::from_circle(c, c, n * 0.18) {
                stroke_path_round(&mut pm, &circ, outline_w, INK_RGB, 200, id);
                fill_path_color(&mut pm, &circ, fc, 255, id);
            }
            let mut pb = PathBuilder::new();
            for k in 0..8 {
                let a = k as f32 * PI / 4.0;
                pb.move_to(c + n * 0.27 * a.cos(), c + n * 0.27 * a.sin());
                pb.line_to(c + n * 0.40 * a.cos(), c + n * 0.40 * a.sin());
            }
            if let Some(rays) = pb.finish() {
                stroke_path_round(&mut pm, &rays, n * 0.11, INK_RGB, 200, id);
                stroke_path_round(&mut pm, &rays, n * 0.055, fc, 255, id);
            }
        }
        DecoKind::Moon => {
            // Crescent moon built cleanly via raster mask difference + dilated ink outline.
            let cx1 = n * 0.50;
            let cy1 = n * 0.50;
            let r1 = n * 0.34;
            let cx2 = n * 0.65;
            let cy2 = n * 0.38;
            let r2 = n * 0.30;
            let mut m = Pixmap::new(sz, sz).unwrap();
            if let Some(outer) = PathBuilder::from_circle(cx1, cy1, r1) {
                fill_path_color(&mut m, &outer, (255, 255, 255), 255, id);
            }
            if let Some(cut) = PathBuilder::from_circle(cx2, cy2, r2) {
                let mut clear_paint = Paint {
                    blend_mode: tiny_skia::BlendMode::Clear,
                    anti_alias: true,
                    ..Paint::default()
                };
                clear_paint.set_color(Color::TRANSPARENT);
                m.fill_path(&cut, &clear_paint, FillRule::Winding, id, None);
            }
            // Stamp ink border by dilating moon mask slightly, then color fill.
            let data = m.data();
            let mut border = Pixmap::new(sz, sz).unwrap();
            let bdata = border.data_mut();
            let r_dil = (sz as i32 / 24).max(2);
            for y in 0..sz as i32 {
                for x in 0..sz as i32 {
                    let mut max_a = 0u8;
                    for dy in -r_dil..=r_dil {
                        for dx in -r_dil..=r_dil {
                            if dx * dx + dy * dy <= r_dil * r_dil {
                                let nx = (x + dx).clamp(0, sz as i32 - 1) as usize;
                                let ny = (y + dy).clamp(0, sz as i32 - 1) as usize;
                                max_a = max_a.max(data[(ny * sz as usize + nx) * 4 + 3]);
                            }
                        }
                    }
                    if max_a > 0 {
                        let a = ((max_a as u32 * 200) / 255) as u8;
                        let p = (y as usize * sz as usize + x as usize) * 4;
                        bdata[p] = ((INK_RGB.0 as u32 * a as u32) / 255) as u8;
                        bdata[p + 1] = ((INK_RGB.1 as u32 * a as u32) / 255) as u8;
                        bdata[p + 2] = ((INK_RGB.2 as u32 * a as u32) / 255) as u8;
                        bdata[p + 3] = a;
                    }
                }
            }
            pm.draw_pixmap(0, 0, border.as_ref(), &PixmapPaint::default(), id, None);
            // Tint moon interior with fc.
            let mut fill = Pixmap::new(sz, sz).unwrap();
            let fdata = fill.data_mut();
            for i in (0..data.len()).step_by(4) {
                let a = data[i + 3];
                if a > 0 {
                    fdata[i] = ((fc.0 as u32 * a as u32) / 255) as u8;
                    fdata[i + 1] = ((fc.1 as u32 * a as u32) / 255) as u8;
                    fdata[i + 2] = ((fc.2 as u32 * a as u32) / 255) as u8;
                    fdata[i + 3] = a;
                }
            }
            pm.draw_pixmap(0, 0, fill.as_ref(), &PixmapPaint::default(), id, None);
        }
        DecoKind::None => {}
    }

    pm
}

fn back_ease(u: f32, k: f32) -> f32 {
    let u = u.clamp(0.0, 1.0) - 1.0;
    1.0 + (k + 1.0) * u * u * u + k * u * u
}

fn ease_out_4(u: f32) -> f32 {
    1.0 - (1.0 - u.clamp(0.0, 1.0)).powi(4)
}

/// Breaks overly long text into at most 2 clean lines (preferring punctuation/space boundaries)
/// and auto-shrinks font size so the rendered block strictly fits within `max_width`.
pub fn fit_caption_lines(
    fonts: &FontBank,
    text: &str,
    style: TextStyle,
    base_sz: f32,
    max_width: f32,
) -> (Vec<String>, f32, f32, f32) {
    fit_caption_lines_mode(fonts, text, style, base_sz, max_width, false)
}

fn measure_caption_box(
    fonts: &FontBank,
    lines: &[String],
    style: TextStyle,
    mut sz: f32,
) -> (f32, f32, f32) {
    let mut max_line_w = lines
        .iter()
        .map(|l| fonts.measure_line_width(style, sz, l))
        .fold(0.0f32, f32::max);
    if style == TextStyle::Bubble {
        let safe_canvas_w = FILM_WIDTH as f32 - 88.0;
        while sz > 18.0 {
            let pad = (sz * 0.48).round();
            let cw = (max_line_w + 2.0 * pad).ceil().max(100.0) + 24.0;
            if cw <= safe_canvas_w {
                break;
            }
            sz -= 2.0;
            max_line_w = lines
                .iter()
                .map(|l| fonts.measure_line_width(style, sz, l))
                .fold(0.0f32, f32::max);
        }
    }
    let (total_w, total_h) = if style == TextStyle::Bubble {
        let pad = (sz * 0.48).round();
        let line_h = sz * 1.20;
        let bw = (max_line_w + 2.0 * pad).ceil().max(100.0);
        let bh = (lines.len() as f32 * line_h + 1.3 * pad).ceil().max(72.0);
        let tail_h = 46.0f32;
        (
            (bw + 24.0).min(FILM_WIDTH as f32 - 88.0),
            bh + tail_h + 16.0,
        )
    } else {
        let line_h = sz * 1.24;
        (
            (max_line_w + sz * 0.30).min(FILM_WIDTH as f32 - 88.0),
            lines.len() as f32 * line_h + sz * 0.25,
        )
    };
    (sz, total_w, total_h)
}

fn split_two_balanced_lines(chars: &[char], clean: &str) -> Vec<String> {
    if chars.len() < 4 {
        return vec![clean.to_string()];
    }
    let mid = chars.len() / 2;
    let mut split_at = mid;
    let mut best_dist = usize::MAX;
    for (i, &c) in chars
        .iter()
        .enumerate()
        .skip(2)
        .take(chars.len().saturating_sub(4))
    {
        if matches!(
            c,
            '，' | '。' | '！' | '？' | '、' | ',' | '.' | '!' | '?' | ' ' | '—' | '·'
        ) {
            let d = i.abs_diff(mid);
            if d < best_dist {
                best_dist = d;
                split_at = i + 1;
            }
        }
    }
    let l1: String = chars[..split_at]
        .iter()
        .collect::<String>()
        .trim()
        .to_string();
    let l2: String = chars[split_at..]
        .iter()
        .collect::<String>()
        .trim()
        .to_string();
    if l1.is_empty() || l2.is_empty() {
        vec![clean.to_string()]
    } else {
        vec![l1, l2]
    }
}

fn fit_caption_lines_mode(
    fonts: &FontBank,
    text: &str,
    style: TextStyle,
    base_sz: f32,
    max_width: f32,
    force_two_lines: bool,
) -> (Vec<String>, f32, f32, f32) {
    let safe_maxw = max_width.min(FILM_WIDTH as f32 - 120.0);
    let mut sz = (base_sz * style_scale(style)).clamp(28.0, 360.0);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (vec![], sz, 0.0, 0.0);
    }
    // Hard defensive cap so pathological input never overflows canvas or stalls layout.
    let clean_owned: String = trimmed
        .chars()
        .filter(|c| !c.is_control())
        .take(crate::film::schema::MAX_CAPTION_CHARS)
        .collect();
    let clean = clean_owned.as_str();
    let chars: Vec<char> = clean.chars().collect();
    if chars.is_empty() {
        return (vec![], sz, 0.0, 0.0);
    }

    let lines = if force_two_lines && chars.len() >= 4 {
        let pair = split_two_balanced_lines(&chars, clean);
        while pair
            .iter()
            .map(|l| fonts.measure_line_width(style, sz, l))
            .fold(0.0f32, f32::max)
            > safe_maxw
            && sz > 18.0
        {
            sz -= 2.0;
        }
        pair
    } else {
        // Try single line first by shrinking down to 65% of base size.
        let min_single_sz = (sz * 0.65).max(36.0);
        let mut single_sz = sz;
        while fonts.measure_line_width(style, single_sz, clean) > safe_maxw
            && single_sz > min_single_sz
        {
            single_sz -= 2.0;
        }

        if fonts.measure_line_width(style, single_sz, clean) <= safe_maxw || chars.len() <= 6 {
            sz = single_sz;
            while fonts.measure_line_width(style, sz, clean) > safe_maxw && sz > 18.0 {
                sz -= 2.0;
            }
            vec![clean.to_string()]
        } else {
            let pair = split_two_balanced_lines(&chars, clean);
            sz = (sz * 0.88).max(26.0);
            while pair
                .iter()
                .map(|l| fonts.measure_line_width(style, sz, l))
                .fold(0.0f32, f32::max)
                > safe_maxw
                && sz > 18.0
            {
                sz -= 2.0;
            }
            pair
        }
    };

    let (sz, total_w, total_h) = measure_caption_box(fonts, &lines, style, sz);
    (lines, sz, total_w, total_h)
}

fn fit_single_line_at_fixed_size(
    fonts: &FontBank,
    text: &str,
    style: TextStyle,
    fixed_sz: f32,
) -> (Vec<String>, f32, f32, f32) {
    let clean: String = text
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(crate::film::schema::MAX_CAPTION_CHARS)
        .collect();
    if clean.is_empty() {
        return (vec![], fixed_sz, 0.0, 0.0);
    }
    let lines = vec![clean];
    let (sz, total_w, total_h) = measure_caption_box(fonts, &lines, style, fixed_sz);
    (lines, sz, total_w, total_h)
}

fn deco_color_for(kind: DecoKind) -> TextColor {
    match kind {
        DecoKind::Sun | DecoKind::Moon | DecoKind::Sparkle => TextColor::Yellow,
        DecoKind::Heart => TextColor::Coral,
        DecoKind::Wave | DecoKind::None => TextColor::Sky,
    }
}

/// Blits a premultiplied RGBA `tiny_skia::Pixmap` onto an RGB24 frame buffer with affine scale,
/// rotation (degrees), and opacity `alpha` centered at `(cx, cy)`.
#[allow(clippy::too_many_arguments)]
pub fn stamp_pixmap_on_rgb(
    frame: &mut [u8],
    fw: u32,
    fh: u32,
    pm: &Pixmap,
    cx: f32,
    cy: f32,
    scale: f32,
    rot_deg: f32,
    alpha: f32,
) {
    if scale <= 0.02 || alpha <= 0.01 {
        return;
    }
    let pw = pm.width() as f32;
    let ph = pm.height() as f32;
    let rad = rot_deg.to_radians();
    let cos = rad.cos();
    let sin = rad.sin();

    // Conservative axis-aligned destination bounding box.
    let half_w = pw * 0.5 * scale;
    let half_h = ph * 0.5 * scale;
    let ext_x = (half_w * cos.abs() + half_h * sin.abs()).ceil() as i32 + 1;
    let ext_y = (half_w * sin.abs() + half_h * cos.abs()).ceil() as i32 + 1;

    let x0 = ((cx.floor() as i32) - ext_x).max(0);
    let x1 = ((cx.ceil() as i32) + ext_x).min(fw as i32 - 1);
    let y0 = ((cy.floor() as i32) - ext_y).max(0);
    let y1 = ((cy.ceil() as i32) + ext_y).min(fh as i32 - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }

    let inv_s = 1.0 / scale;
    let src = pm.data();
    let sw = pm.width() as i32;
    let sh = pm.height() as i32;
    let fw_usize = fw as usize;

    for y in y0..=y1 {
        let dy = y as f32 + 0.5 - cy;
        let row_off = y as usize * fw_usize * 3;
        for x in x0..=x1 {
            let dx = x as f32 + 0.5 - cx;
            // Inverse rotate + scale into source pixmap coordinates.
            let sx = (dx * cos + dy * sin) * inv_s + pw * 0.5;
            let sy = (-dx * sin + dy * cos) * inv_s + ph * 0.5;
            let ix = sx.floor() as i32;
            let iy = sy.floor() as i32;
            if ix < 0 || iy < 0 || ix >= sw - 1 || iy >= sh - 1 {
                continue;
            }
            let fx = sx - ix as f32;
            let fy = sy - iy as f32;
            let p00 = ((iy * sw + ix) * 4) as usize;
            let p10 = p00 + 4;
            let p01 = p00 + (sw as usize * 4);
            let p11 = p01 + 4;

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let sa = src[p00 + 3] as f32 * w00
                + src[p10 + 3] as f32 * w10
                + src[p01 + 3] as f32 * w01
                + src[p11 + 3] as f32 * w11;
            if sa < 0.5 {
                continue;
            }
            let sr = src[p00] as f32 * w00
                + src[p10] as f32 * w10
                + src[p01] as f32 * w01
                + src[p11] as f32 * w11;
            let sg = src[p00 + 1] as f32 * w00
                + src[p10 + 1] as f32 * w10
                + src[p01 + 1] as f32 * w01
                + src[p11 + 1] as f32 * w11;
            let sb = src[p00 + 2] as f32 * w00
                + src[p10 + 2] as f32 * w10
                + src[p01 + 2] as f32 * w01
                + src[p11 + 2] as f32 * w11;

            // Source pixmap is premultiplied RGBA.
            let a_eff = (sa / 255.0) * alpha;
            let inv_a = 1.0 - a_eff;
            let dst = row_off + x as usize * 3;
            frame[dst] = (sr * alpha + frame[dst] as f32 * inv_a).clamp(0.0, 255.0) as u8;
            frame[dst + 1] = (sg * alpha + frame[dst + 1] as f32 * inv_a).clamp(0.0, 255.0) as u8;
            frame[dst + 2] = (sb * alpha + frame[dst + 2] as f32 * inv_a).clamp(0.0, 255.0) as u8;
        }
    }
}

/// Pre-resolved caption ready for fast per-frame rendering (placement, wrapping & bubble cached once).
#[derive(Clone)]
pub struct PreparedCaption {
    pub id: String,
    pub lines: Vec<String>,
    pub style: TextStyle,
    pub color: TextColor,
    pub deco: DecoKind,
    pub start_secs: f64,
    pub end_secs: f64,
    pub font_size: f32,
    pub tilt_deg: f32,
    pub stagger_speed: f32,
    pub placement: ResolvedPlacement,
    pub bubble_pixmap: Option<Arc<Pixmap>>,
    /// Strengthens dark stroke/shadow when placed over bright backgrounds (beach/sky/white).
    pub high_contrast: bool,
}

/// Rich obstacle breakdown for caption placement across a caption's visible time window.
#[derive(Debug, Clone, Default)]
pub struct WindowBoxes {
    /// Strictly protected subjects (people/faces, text subjects, or unclassified subjects).
    pub strict_subjects: Vec<PixelRect>,
    /// Coverable background subjects (landscape / architecture) that large burst words may
    /// overlap as a last resort instead of shrinking below 60% of original font size.
    pub soft_subjects: Vec<PixelRect>,
    /// Intact photo text / storefront signs (highest avoidance priority — never covered).
    pub photo_texts: Vec<PixelRect>,
    /// Structural layout boundaries (Polaroid cream borders, Duo/Stack3 cell divider strips).
    pub structural_avoid: Vec<PixelRect>,
    /// Preferred clean / least-text empty pockets (including cleanest Stack3 cell).
    pub empty_rects: Vec<PixelRect>,
}

fn placement_obstacle_overlap(
    placement: &ResolvedPlacement,
    strict_subj_rects: &[PixelRect],
    photo_text_rects: &[PixelRect],
    structural_avoid_rects: &[PixelRect],
    occupied: &[PixelRect],
) -> f32 {
    let rect = placement.text_rect;
    let area = rect.area().max(1.0);
    let mut ov = 0.0f32;
    for occ in occupied {
        ov += rect.expanded(4.0).intersection_area(*occ) * 3.0;
    }
    for tr in photo_text_rects {
        ov += rect.expanded(6.0).intersection_area(*tr) * 3.0;
    }
    for av in structural_avoid_rects {
        ov += rect.expanded(4.0).intersection_area(*av) * 2.0;
    }
    for sr in strict_subj_rects {
        ov += rect.expanded(2.0).intersection_area(*sr);
    }
    if let Some(dr) = placement.deco_rect {
        for occ in occupied {
            ov += dr.intersection_area(*occ) * 2.0;
        }
        for tr in photo_text_rects {
            ov += dr.intersection_area(*tr) * 2.0;
        }
        for av in structural_avoid_rects {
            ov += dr.intersection_area(*av);
        }
    }
    ov / area
}

fn is_burst_word_slot(cap: &crate::film::schema::PlanCaption) -> bool {
    cap.font_size >= 200.0
        && cap.id.starts_with('q')
        && cap.id.len() >= 2
        && cap.id[1..].bytes().all(|b| b.is_ascii_digit())
}

#[allow(clippy::too_many_arguments)]
fn eval_caption_placement_rich(
    fonts: &FontBank,
    cap: &crate::film::schema::PlanCaption,
    lines: Vec<String>,
    sz: f32,
    total_w: f32,
    total_h: f32,
    boxes: &WindowBoxes,
    allow_soft_overlap: bool,
    occupied: &[PixelRect],
) -> (
    f32,
    Vec<String>,
    f32,
    ResolvedPlacement,
    Option<Arc<Pixmap>>,
) {
    let deco_sz = if cap.deco != DecoKind::None {
        Some((sz * 1.05).clamp(64.0, 124.0))
    } else {
        None
    };
    let bubble_pixmap = if cap.style == TextStyle::Bubble {
        Some(Arc::new(build_bubble_pixmap(fonts, &lines, sz)))
    } else {
        None
    };
    let (place_w, place_h) = if let Some(ref pm) = bubble_pixmap {
        let rw = pm.width() as f32;
        let rh = pm.height() as f32;
        let rad = (cap.tilt_deg.abs() + 1.5).to_radians();
        let c = rad.cos().abs();
        let s = rad.sin().abs();
        (
            (rw * c + rh * s).min(FILM_WIDTH as f32 - 88.0),
            (rw * s + rh * c).min(FILM_HEIGHT as f32 - 192.0),
        )
    } else {
        let rad = cap.tilt_deg.abs().to_radians();
        let c = rad.cos().abs();
        let s = rad.sin().abs();
        (
            (total_w * c + total_h * s).min(FILM_WIDTH as f32 - 88.0),
            (total_w * s + total_h * c).min(FILM_HEIGHT as f32 - 192.0),
        )
    };

    let (hard_subjects, soft_subjects): (Vec<PixelRect>, Vec<PixelRect>) = if allow_soft_overlap {
        (boxes.strict_subjects.clone(), boxes.soft_subjects.clone())
    } else {
        let mut all = Vec::with_capacity(boxes.strict_subjects.len() + boxes.soft_subjects.len());
        all.extend_from_slice(&boxes.strict_subjects);
        all.extend_from_slice(&boxes.soft_subjects);
        (all, Vec::new())
    };

    let placement = place_caption_and_deco_ex(
        cap.anchor_x,
        cap.anchor_y,
        place_w,
        place_h,
        deco_sz,
        &hard_subjects,
        &soft_subjects,
        &boxes.photo_texts,
        &boxes.structural_avoid,
        &boxes.empty_rects,
        occupied,
    );
    let ov = placement_obstacle_overlap(
        &placement,
        &hard_subjects,
        &boxes.photo_texts,
        &boxes.structural_avoid,
        occupied,
    );
    (ov, lines, sz, placement, bubble_pixmap)
}

/// Minimum relative scale for burst-word slots (`q0..q3`): never shrink below 60% of original size.
pub const BURST_MIN_SCALE: f32 = 0.60;

/// Prepares all captions with geometric avoidance against EVERY shot visible during each
/// caption's `[start_secs, end_secs)` window and against concurrent captions.
pub fn prepare_captions(
    fonts: &FontBank,
    captions: &[crate::film::schema::PlanCaption],
    cancel_flag: Option<&AtomicBool>,
    shot_boxes_in_window: &dyn Fn(f64, f64) -> (Vec<PixelRect>, Vec<PixelRect>, Vec<PixelRect>),
) -> Option<Vec<PreparedCaption>> {
    prepare_captions_rich(fonts, captions, cancel_flag, &|a, b| {
        let (sr, tr, er) = shot_boxes_in_window(a, b);
        WindowBoxes {
            strict_subjects: sr,
            soft_subjects: Vec::new(),
            photo_texts: tr,
            structural_avoid: Vec::new(),
            empty_rects: er,
        }
    })
}

/// Rich caption preparation separating strict subjects (faces/people/text) from soft subjects
/// (landscape/architecture) and photo text from structural dividers:
/// - Burst-word groups (`q0..q3`) share one unified font size at `>= 60%` of original size; if a
///   photo cannot fit cleanly at `>= 60%`, falls back to allowing landscape/architecture overlap
///   while STILL strictly protecting faces/people and photo text.
/// - Standard captions prefer least-text cells (e.g. Stack3) and try 2-line wrapping + progressive
///   shrinking before accepting any overlap with subjects, photo text, frame borders, or dividers.
pub fn prepare_captions_rich(
    fonts: &FontBank,
    captions: &[crate::film::schema::PlanCaption],
    cancel_flag: Option<&AtomicBool>,
    shot_boxes_in_window: &dyn Fn(f64, f64) -> WindowBoxes,
) -> Option<Vec<PreparedCaption>> {
    // Pre-fetch shot obstacle boxes once per caption.
    let mut cap_boxes: Vec<WindowBoxes> = Vec::with_capacity(captions.len());
    for cap in captions {
        if cancel_flag.is_some_and(|f| f.load(Ordering::Relaxed)) {
            return None;
        }
        if cap.text.trim().is_empty() {
            cap_boxes.push(WindowBoxes::default());
        } else {
            cap_boxes.push(shot_boxes_in_window(cap.start_secs, cap.end_secs));
        }
    }

    // Compute unified font size for multi-word burst group (`q0..q3`) so all 4 burst words
    // stay bold (`>= 60%` of original size) and visually consistent.
    let burst_indices: Vec<usize> = captions
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.text.trim().is_empty() && is_burst_word_slot(c))
        .map(|(i, _)| i)
        .collect();
    let unified_burst_plan: Option<(f32, bool)> = if burst_indices.len() >= 2 {
        const BURST_SCALES: &[f32] = &[1.0, 0.90, 0.80, 0.72, 0.65, BURST_MIN_SCALE];
        let eval_burst_pass = |allow_soft: bool| -> Option<(f32, f32)> {
            let mut best: Option<(f32, f32)> = None; // (max_ov, shared_sz)
            for &sc in BURST_SCALES {
                if cancel_flag.is_some_and(|f| f.load(Ordering::Relaxed)) {
                    return None;
                }
                let mut shared_sz = f32::INFINITY;
                for &bi in &burst_indices {
                    let c = &captions[bi];
                    let min_base = (c.font_size * BURST_MIN_SCALE).max(120.0);
                    let try_base = (c.font_size * sc).max(min_base);
                    let (_, sz, _, _) = fit_caption_lines_mode(
                        fonts,
                        &c.text,
                        c.style,
                        try_base,
                        c.max_width,
                        false,
                    );
                    shared_sz = shared_sz.min(sz);
                }
                if !shared_sz.is_finite() {
                    continue;
                }
                let mut max_ov = 0.0f32;
                for &bi in &burst_indices {
                    let c = &captions[bi];
                    let (lines, sz, tw, th) =
                        fit_single_line_at_fixed_size(fonts, &c.text, c.style, shared_sz);
                    if lines.is_empty() {
                        continue;
                    }
                    let (ov, _, _, _, _) = eval_caption_placement_rich(
                        fonts,
                        c,
                        lines,
                        sz,
                        tw,
                        th,
                        &cap_boxes[bi],
                        allow_soft,
                        &[],
                    );
                    max_ov = max_ov.max(ov);
                }
                if max_ov <= 0.005 {
                    return Some((max_ov, shared_sz));
                }
                if best.is_none_or(|(b_ov, _)| max_ov + 0.02 < b_ov) {
                    best = Some((max_ov, shared_sz));
                }
            }
            best
        };

        // Pass 1: try keeping >= 60% size while avoiding ALL subjects (including landscape/building).
        let strict_res = eval_burst_pass(false)?;
        if strict_res.0 <= 0.005 {
            Some((strict_res.1, false))
        } else {
            // Pass 2: allow covering landscape/architecture while STILL protecting faces & photo text!
            let soft_res = eval_burst_pass(true)?;
            if soft_res.0 + 0.005 < strict_res.0
                || (soft_res.0 <= 0.005 && soft_res.1 >= strict_res.1)
            {
                Some((soft_res.1, true))
            } else {
                Some((strict_res.1, false))
            }
        }
    } else {
        None
    };

    let mut prepared: Vec<PreparedCaption> = Vec::with_capacity(captions.len());
    for (idx, cap) in captions.iter().enumerate() {
        if cancel_flag.is_some_and(|f| f.load(Ordering::Relaxed)) {
            return None;
        }
        if cap.text.trim().is_empty() {
            continue;
        }
        let boxes = &cap_boxes[idx];

        // Gather bounding boxes of already-prepared captions whose time windows overlap this one.
        let mut occupied: Vec<PixelRect> = Vec::new();
        for prev in &prepared {
            if prev.start_secs < cap.end_secs && cap.start_secs < prev.end_secs {
                occupied.push(prev.placement.text_rect);
                if let Some(dr) = prev.placement.deco_rect {
                    occupied.push(dr);
                }
            }
        }

        // If this caption belongs to the unified burst group (`q0..q3`), place it using the
        // group's shared font size (`>= 60%` of original) and soft-overlap policy.
        // Never stamp over faces (`strict_subjects`) or photo signage/text (`photo_texts`):
        // if the default anchor collides with either, search alternative frame positions first,
        // and skip this individual burst word if no clean position exists at `>= 60%` size.
        if let Some((shared_sz, allow_soft)) =
            unified_burst_plan.filter(|_| is_burst_word_slot(cap))
        {
            let (lines, sz, total_w, total_h) =
                fit_single_line_at_fixed_size(fonts, &cap.text, cap.style, shared_sz);
            if !lines.is_empty() {
                let (_, lines, sz, mut placement, bubble_pixmap) = eval_caption_placement_rich(
                    fonts, cap, lines, sz, total_w, total_h, boxes, allow_soft, &occupied,
                );
                let mut hard_ov = placement_obstacle_overlap(
                    &placement,
                    &boxes.strict_subjects,
                    &boxes.photo_texts,
                    &[],
                    &occupied,
                );
                if hard_ov > 0.01 {
                    // Search alternative anchor positions across the frame + detected empty pockets.
                    let mut alt_anchors: Vec<(f32, f32)> = Vec::new();
                    for er in &boxes.empty_rects {
                        alt_anchors.push(((er.x0 + er.x1) * 0.5, (er.y0 + er.y1) * 0.5));
                    }
                    for &ay in &[220.0f32, 420.0, 960.0, 1480.0, 1680.0] {
                        for &ax in &[270.0f32, 540.0, 810.0] {
                            alt_anchors.push((ax, ay));
                        }
                    }
                    let mut best_alt = (hard_ov, placement);
                    for (ax, ay) in alt_anchors {
                        let mut alt_cap = cap.clone();
                        alt_cap.anchor_x = ax;
                        alt_cap.anchor_y = ay;
                        let (_, _, _, alt_place, _) = eval_caption_placement_rich(
                            fonts,
                            &alt_cap,
                            lines.clone(),
                            sz,
                            total_w,
                            total_h,
                            boxes,
                            true,
                            &occupied,
                        );
                        let ov = placement_obstacle_overlap(
                            &alt_place,
                            &boxes.strict_subjects,
                            &boxes.photo_texts,
                            &[],
                            &occupied,
                        );
                        if ov + 0.001 < best_alt.0 {
                            best_alt = (ov, alt_place);
                            if ov <= 0.01 {
                                break;
                            }
                        }
                    }
                    hard_ov = best_alt.0;
                    placement = best_alt.1;
                }
                if hard_ov > 0.01 {
                    // Still colliding with a face or photo signage at >= 60% size: skip this word cleanly.
                    continue;
                }
                prepared.push(PreparedCaption {
                    id: cap.id.clone(),
                    lines,
                    style: cap.style,
                    color: cap.color,
                    deco: cap.deco,
                    start_secs: cap.start_secs,
                    end_secs: cap.end_secs,
                    font_size: sz,
                    tilt_deg: cap.tilt_deg,
                    stagger_speed: cap.stagger_speed,
                    placement,
                    bubble_pixmap,
                    high_contrast: false,
                });
                continue;
            }
        }

        // Try default single-line size first; if overlapping any subject/text/border/divider/occupied
        // box, try wrapping into 2 balanced lines AND progressive font shrinking down to a readable
        // minimum before accepting any overlap. Burst-sized captions stay `>= 60%` of original size.
        let is_big_burst = cap.font_size >= 200.0;
        let min_base_sz: f32 = if is_big_burst {
            (cap.font_size * BURST_MIN_SCALE).max(120.0)
        } else if cap.is_side_note {
            40.0
        } else {
            (cap.font_size * 0.48).max(42.0)
        };
        let char_count = cap.text.trim().chars().count();
        let candidates: &[(f32, bool)] = if is_big_burst {
            &[
                (1.0, false),
                (0.90, false),
                (0.80, false),
                (0.72, false),
                (0.65, false),
                (BURST_MIN_SCALE, false),
            ]
        } else {
            &[
                (1.0, false),
                (0.95, true),
                (0.88, false),
                (0.85, true),
                (0.78, false),
                (0.74, true),
                (0.68, false),
                (0.64, true),
                (0.58, false),
                (0.58, true),
                (0.50, true),
            ]
        };

        struct CaptionChoice {
            ov: f32,
            lines: Vec<String>,
            sz: f32,
            placement: ResolvedPlacement,
            bubble_pixmap: Option<Arc<Pixmap>>,
        }

        let eval_standard = |allow_soft: bool| -> Option<CaptionChoice> {
            let mut best_choice: Option<CaptionChoice> = None;
            for &(sc, two_lines) in candidates {
                if cancel_flag.is_some_and(|f| f.load(Ordering::Relaxed)) {
                    return None;
                }
                if two_lines && char_count < 4 {
                    continue;
                }
                let try_base = (cap.font_size * sc).max(min_base_sz);
                let (lines, sz, total_w, total_h) = fit_caption_lines_mode(
                    fonts,
                    &cap.text,
                    cap.style,
                    try_base,
                    cap.max_width,
                    two_lines,
                );
                if lines.is_empty() {
                    continue;
                }
                let (ov, lines, sz, placement, bubble_pixmap) = eval_caption_placement_rich(
                    fonts, cap, lines, sz, total_w, total_h, boxes, allow_soft, &occupied,
                );
                if ov <= 0.005 {
                    return Some(CaptionChoice {
                        ov,
                        lines,
                        sz,
                        placement,
                        bubble_pixmap,
                    });
                }
                if best_choice.as_ref().is_none_or(|b| ov + 0.02 < b.ov) {
                    best_choice = Some(CaptionChoice {
                        ov,
                        lines,
                        sz,
                        placement,
                        bubble_pixmap,
                    });
                }
            }
            best_choice
        };

        let mut best_choice = eval_standard(false);
        if is_big_burst
            && !boxes.soft_subjects.is_empty()
            && best_choice.as_ref().is_some_and(|c| c.ov > 0.005)
        {
            if let Some(soft_choice) = eval_standard(true) {
                if best_choice
                    .as_ref()
                    .is_none_or(|b| soft_choice.ov + 0.005 < b.ov)
                {
                    best_choice = Some(soft_choice);
                }
            }
        }

        let Some(CaptionChoice {
            lines,
            sz,
            placement,
            bubble_pixmap,
            ..
        }) = best_choice
        else {
            continue;
        };

        prepared.push(PreparedCaption {
            id: cap.id.clone(),
            lines,
            style: cap.style,
            color: cap.color,
            deco: cap.deco,
            start_secs: cap.start_secs,
            end_secs: cap.end_secs,
            font_size: sz,
            tilt_deg: cap.tilt_deg,
            stagger_speed: cap.stagger_speed,
            placement,
            bubble_pixmap,
            high_contrast: false,
        });
    }
    Some(prepared)
}

fn build_bubble_pixmap(fonts: &FontBank, lines: &[String], sz: f32) -> Pixmap {
    let sp = letter_spacing(TextStyle::Bubble, sz);
    let line_widths: Vec<f32> = lines
        .iter()
        .map(|l| fonts.measure_line_width(TextStyle::Bubble, sz, l))
        .collect();
    let max_w = line_widths.iter().copied().fold(0.0f32, f32::max);
    let pad = (sz * 0.48).round();
    let line_h = sz * 1.20;
    let bw = (max_w + 2.0 * pad).ceil().max(100.0);
    let bh = (lines.len() as f32 * line_h + 1.3 * pad).ceil().max(72.0);
    let tail_h = 46.0f32;
    let cw = (bw + 24.0) as u32;
    let ch = (bh + tail_h + 16.0) as u32;
    let mut pm = Pixmap::new(cw, ch).unwrap();
    let ox = 12.0f32;
    let oy = 8.0f32;
    let id = Transform::identity();

    // Outer ink speech tail + rounded pill.
    let mut tail_out = PathBuilder::new();
    tail_out.move_to(ox + bw * 0.18, oy + bh - 8.0);
    tail_out.line_to(ox + bw * 0.18 + 54.0, oy + bh - 8.0);
    tail_out.line_to(ox + bw * 0.14, oy + bh + 44.0);
    tail_out.close();
    if let Some(p) = tail_out.finish() {
        fill_path_color(&mut pm, &p, INK_RGB, 255, id);
    }
    if let Some(r_out) = rounded_rect_path(ox, oy, bw, bh, (bh * 0.40).min(46.0)) {
        fill_path_color(&mut pm, &r_out, INK_RGB, 255, id);
    }

    // Inner cream tail + rounded pill.
    let mut tail_in = PathBuilder::new();
    tail_in.move_to(ox + bw * 0.18 + 8.0, oy + bh - 14.0);
    tail_in.line_to(ox + bw * 0.18 + 42.0, oy + bh - 14.0);
    tail_in.line_to(ox + bw * 0.14 + 9.0, oy + bh + 28.0);
    tail_in.close();
    if let Some(p) = tail_in.finish() {
        fill_path_color(&mut pm, &p, CREAM_RGB, 255, id);
    }
    if let Some(r_in) = rounded_rect_path(
        ox + 7.0,
        oy + 7.0,
        bw - 14.0,
        bh - 14.0,
        (bh * 0.36).min(39.0),
    ) {
        fill_path_color(&mut pm, &r_in, CREAM_RGB, 255, id);
    }

    // Composite glyphs centered per line inside the bubble.
    let total_text_h = lines.len() as f32 * line_h;
    let start_y = oy + (bh - total_text_h) * 0.5;
    for (li, line) in lines.iter().enumerate() {
        let lw = line_widths[li];
        let mut x = ox + (bw - lw) * 0.5;
        let line_cy = start_y + (li as f32 + 0.5) * line_h;
        for ch in line.chars() {
            let g = fonts.render_glyph(ch, TextStyle::Bubble, TextColor::White, sz);
            let gx = (x - g.pad).round() as i32;
            let gy = (line_cy - g.pixmap.height() as f32 * 0.5).round() as i32;
            pm.draw_pixmap(gx, gy, g.pixmap.as_ref(), &PixmapPaint::default(), id, None);
            x += g.advance + sp;
        }
    }
    pm
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w * 0.5).min(h * 0.5).max(1.0);
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Draws a prepared caption (with its style-specific entrance animation and optional decoration)
/// onto the RGB24 frame buffer at time `t` seconds.
pub fn render_prepared_caption(fonts: &FontBank, frame: &mut [u8], cap: &PreparedCaption, t: f64) {
    if t < cap.start_secs || t >= cap.end_secs {
        return;
    }
    let v = (t - cap.start_secs) as f32;
    let out = (((cap.end_secs - t) / 0.14) as f32).clamp(0.0, 1.0);
    let cx = cap.placement.cx;
    let cy = cap.placement.cy;
    let sz = cap.font_size;
    let tilt = cap.tilt_deg;

    if cap.style == TextStyle::Bubble {
        let fallback_pm;
        let pm: &Pixmap = match cap.bubble_pixmap.as_deref() {
            Some(cached) => cached,
            None => {
                fallback_pm = build_bubble_pixmap(fonts, &cap.lines, sz);
                &fallback_pm
            }
        };
        let sc = back_ease(v / 0.32, 2.2);
        let rot = tilt + 1.2 * ((t as f32) * 5.0).sin();
        stamp_pixmap_on_rgb(frame, FILM_WIDTH, FILM_HEIGHT, pm, cx, cy, sc, rot, out);
    } else {
        let sp = letter_spacing(cap.style, sz);
        let line_h = sz * 1.22;
        let total_h = cap.lines.len() as f32 * line_h;
        let tr = tilt.to_radians();
        let cos_t = tr.cos();
        let sin_t = tr.sin();
        let step_delay = match cap.style {
            TextStyle::Cute => 0.055,
            TextStyle::Pop => 0.0,
            TextStyle::Brush => 0.05,
            TextStyle::Hand => 0.06,
            TextStyle::Serif => 0.045,
            TextStyle::Bubble => 0.0,
        } * cap.stagger_speed;

        let mut global_char_idx = 0usize;
        for (li, line) in cap.lines.iter().enumerate() {
            let lw = fonts.measure_line_width(cap.style, sz, line);
            let mut x = cx - lw * 0.5;
            let line_cy = cy - total_h * 0.5 + (li as f32 + 0.5) * line_h;

            for ch in line.chars() {
                let g =
                    fonts.render_glyph_contrast(ch, cap.style, cap.color, sz, cap.high_contrast);
                let rel_x = x + g.advance * 0.5 - cx;
                let rel_y = line_cy - cy;
                x += g.advance + sp;

                let n = global_char_idx;
                global_char_idx += 1;

                let k = v - n as f32 * step_delay;
                if k < 0.0 {
                    continue;
                }
                let px = cx + rel_x * cos_t - rel_y * sin_t;
                let py = cy + rel_x * sin_t + rel_y * cos_t;

                match cap.style {
                    TextStyle::Cute => {
                        let hop = ((k / 0.40).min(1.0) * PI).sin().abs() * sz * 0.35;
                        let bob = ((t as f32) * 6.0 + n as f32 * 0.9).sin() * 3.0;
                        let sc = back_ease(k / 0.30, 2.8);
                        let rot = tilt
                            + if n % 2 == 1 { -5.0 } else { 5.0 }
                            + 2.0 * ((t as f32) * 5.0 + n as f32).sin();
                        stamp_pixmap_on_rgb(
                            frame,
                            FILM_WIDTH,
                            FILM_HEIGHT,
                            &g.pixmap,
                            px,
                            py - hop + bob,
                            sc,
                            rot,
                            out,
                        );
                    }
                    TextStyle::Pop => {
                        let e = ease_out_4(k / 0.22);
                        let sc = 1.0 + 0.8 * (1.0 - e);
                        let px_exp = cx + (px - cx) * sc;
                        let al = (k / 0.08).min(1.0) * out;
                        stamp_pixmap_on_rgb(
                            frame,
                            FILM_WIDTH,
                            FILM_HEIGHT,
                            &g.pixmap,
                            px_exp,
                            py,
                            sc,
                            tilt,
                            al,
                        );
                    }
                    TextStyle::Brush => {
                        let e = ease_out_4(k / 0.30);
                        let sc = 1.35 - 0.35 * e;
                        let al = (k / 0.15).min(1.0) * out;
                        stamp_pixmap_on_rgb(
                            frame,
                            FILM_WIDTH,
                            FILM_HEIGHT,
                            &g.pixmap,
                            px,
                            py,
                            sc,
                            tilt,
                            al,
                        );
                    }
                    TextStyle::Hand => {
                        let jitter_y = if n % 2 == 1 { sz * 0.05 } else { 0.0 };
                        let al = (k / 0.08).min(1.0) * out;
                        stamp_pixmap_on_rgb(
                            frame,
                            FILM_WIDTH,
                            FILM_HEIGHT,
                            &g.pixmap,
                            px,
                            py + jitter_y,
                            1.0,
                            tilt,
                            al,
                        );
                    }
                    TextStyle::Serif => {
                        let e = ease_out_4(k / 0.45);
                        let rise = (1.0 - e) * sz * 0.50;
                        stamp_pixmap_on_rgb(
                            frame,
                            FILM_WIDTH,
                            FILM_HEIGHT,
                            &g.pixmap,
                            px,
                            py + rise,
                            1.0,
                            tilt,
                            e * out,
                        );
                    }
                    TextStyle::Bubble => {}
                }
            }
        }
    }

    // Draw optional vector decoration after 0.28s entrance delay.
    if cap.deco != DecoKind::None && v > 0.28 {
        if let (Some((dx, dy)), Some(dr)) = (cap.placement.deco_center, cap.placement.deco_rect) {
            let dsz = dr.width().round() as u32;
            if let Some(dpm) = fonts.render_deco(cap.deco, deco_color_for(cap.deco), dsz) {
                let sc = back_ease((v - 0.28) / 0.30, 2.2);
                let rot = 10.0 * ((t as f32) * 5.0).sin();
                stamp_pixmap_on_rgb(frame, FILM_WIDTH, FILM_HEIGHT, &dpm, dx, dy, sc, rot, out);
            }
        }
    }
}
