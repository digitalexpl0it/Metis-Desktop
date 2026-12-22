//! Shaped text for compositor-drawn UI (lock screen, server-side titles).
//!
//! A line is split into bidi visual runs (`unicode-bidi`), each run into items
//! by font face and script, and each item is shaped with `harfrust` (Arabic
//! joining, ligatures, mark positioning, kerning). Glyph outlines come from
//! `skrifa` and are filled by `tiny-skia` into premultiplied RGBA. Both crates
//! read the same `read-fonts` model, so shaped glyph ids index the outlines
//! directly.
//!
//! Faces come from fontconfig's sorted fallback list for `sans`, queried once
//! with each face's charset so fallback picks a face from memory; a face file
//! is only read the first time a character needs it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use harfrust::{Buffer, Direction, ShapeOptions, ShaperFont};
use skrifa::{DrawMemory, Font, GlyphId, PathSink, ScalerFont};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, PixmapMut, Transform};
use unicode_bidi::BidiInfo;
use unicode_script::{Script, UnicodeScript};

/// Longest line (in chars) the compositor shapes; titles beyond this are cut.
const MAX_CHARS: usize = 256;
/// Fallback faces considered from fontconfig's sorted list.
const MAX_FACES: usize = 256;
/// Font files larger than this are skipped rather than read into memory.
const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;
/// Font sizes outside this range are rejected (nothing compositor-drawn needs more).
const MAX_FONT_PX: f32 = 512.0;

/// Used when fontconfig is unavailable; coverage is probed after loading.
const STATIC_FALLBACKS: &[&str] = &[
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
    "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
];

/// One candidate face: where it lives and, when fontconfig told us, which
/// code points it covers (sorted, non-overlapping inclusive ranges).
struct FaceEntry {
    path: PathBuf,
    index: u32,
    coverage: Option<Vec<(u32, u32)>>,
}

impl FaceEntry {
    fn may_cover(&self, c: char) -> bool {
        self.coverage
            .as_deref()
            .is_none_or(|ranges| ranges_contain(ranges, c as u32))
    }
}

enum FaceState {
    Unloaded,
    Ready(Font),
    Failed,
}

/// Ordered font fallback stack shared by every compositor text surface.
pub struct FontStack {
    entries: Vec<FaceEntry>,
    states: Mutex<Vec<FaceState>>,
    primary: usize,
    primary_font: Font,
}

impl FontStack {
    /// The process-wide stack, built on first use. `None` when no usable font
    /// exists; callers then skip text rather than fail.
    pub fn system() -> Option<Arc<FontStack>> {
        static SYSTEM: OnceLock<Option<Arc<FontStack>>> = OnceLock::new();
        SYSTEM
            .get_or_init(|| {
                let stack = FontStack::from_entries(discover_faces()).map(Arc::new);
                match &stack {
                    Some(s) => tracing::info!(
                        path = %s.entries[s.primary].path.display(),
                        fallbacks = s.entries.len().saturating_sub(1),
                        "text: loaded UI font stack"
                    ),
                    None => {
                        tracing::warn!("text: no usable UI font; compositor text will be blank")
                    }
                }
                stack
            })
            .clone()
    }

    /// Build a stack whose primary face is the first entry that loads.
    fn from_entries(entries: Vec<FaceEntry>) -> Option<Self> {
        let mut states: Vec<FaceState> = entries.iter().map(|_| FaceState::Unloaded).collect();
        let (primary, primary_font) = (0..entries.len())
            .find_map(|i| load_face(&entries, &mut states, i).map(|font| (i, font)))?;
        Some(Self {
            entries,
            states: Mutex::new(states),
            primary,
            primary_font,
        })
    }

    /// Shape one line of `text` at `font_px` into positioned glyphs in visual
    /// order. Control characters become spaces; text past [`MAX_CHARS`] is cut.
    pub fn shape(&self, text: &str, font_px: f32) -> ShapedLine {
        let mut line = ShapedLine {
            font_px,
            ..ShapedLine::default()
        };
        if !(font_px.is_finite() && font_px > 0.0 && font_px <= MAX_FONT_PX) {
            return line;
        }
        let text: String = text
            .chars()
            .take(MAX_CHARS)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if text.is_empty() {
            return line;
        }

        let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        let bidi = BidiInfo::new(&text, None);
        let mut pen = 0.0f32;
        for para in &bidi.paragraphs {
            let (levels, runs) = bidi.visual_runs(para, para.range.clone());
            for run in runs {
                let rtl = levels[run.start].is_rtl();
                let mut items = self.itemize(&mut states, &text, run);
                if rtl {
                    items.reverse();
                }
                for item in items {
                    pen = shape_item(&mut line, &text, &item, rtl, font_px, pen);
                }
            }
        }
        line.width = pen.max(0.0);
        line
    }

    /// Split a logical byte range into items sharing one face and one script.
    /// Script-neutral characters (spaces, punctuation, combining marks) join
    /// the surrounding item so shaping context is not broken.
    fn itemize(
        &self,
        states: &mut [FaceState],
        text: &str,
        range: std::ops::Range<usize>,
    ) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        let mut cur: Option<Item> = None;
        for (off, c) in text[range.clone()].char_indices() {
            let at = range.start + off;
            let script = c.script();
            if let Some(item) = cur.as_mut() {
                let keeps_face = script == Script::Inherited || covers(&item.font, c);
                let keeps_script =
                    is_neutral(script) || is_neutral(item.script) || item.script == script;
                if keeps_face && keeps_script {
                    if is_neutral(item.script) && !is_neutral(script) {
                        item.script = script;
                    }
                    item.end = at + c.len_utf8();
                    continue;
                }
            }
            if let Some(done) = cur.take() {
                items.push(done);
            }
            let (face, font) = self.face_for(states, c);
            cur = Some(Item {
                start: at,
                end: at + c.len_utf8(),
                face,
                font,
                script,
            });
        }
        items.extend(cur);
        items
    }

    /// First face in fallback order that draws `c`; the primary face (which
    /// renders `.notdef`) when none does.
    fn face_for(&self, states: &mut [FaceState], c: char) -> (usize, Font) {
        for i in 0..self.entries.len() {
            if !self.entries[i].may_cover(c) {
                continue;
            }
            if let Some(font) = load_face(&self.entries, states, i)
                && covers(&font, c)
            {
                return (i, font);
            }
        }
        (self.primary, self.primary_font.clone())
    }
}

/// A run of text shaped with one face, one script and one direction.
struct Item {
    start: usize,
    end: usize,
    face: usize,
    font: Font,
    script: Script,
}

fn is_neutral(script: Script) -> bool {
    matches!(script, Script::Common | Script::Inherited | Script::Unknown)
}

fn covers(font: &Font, c: char) -> bool {
    font.charmap()
        .map_unicode(c)
        .is_some_and(|g| g != GlyphId::NOTDEF)
}

/// Load (once) and return entry `i`. Faces without scalable outlines (bitmap
/// emoji, for example) are rejected so fallback moves on to one that draws.
fn load_face(entries: &[FaceEntry], states: &mut [FaceState], i: usize) -> Option<Font> {
    match &states[i] {
        FaceState::Ready(font) => return Some(font.clone()),
        FaceState::Failed => return None,
        FaceState::Unloaded => {}
    }
    let entry = &entries[i];
    let loaded = read_face(&entry.path, entry.index);
    states[i] = match &loaded {
        Some(font) => {
            tracing::debug!(path = %entry.path.display(), index = entry.index, "text: loaded face");
            FaceState::Ready(font.clone())
        }
        None => FaceState::Failed,
    };
    loaded
}

fn read_face(path: &Path, index: u32) -> Option<Font> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FONT_BYTES {
        tracing::debug!(path = %path.display(), "text: skipping font file (missing or too large)");
        return None;
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::debug!(path = %path.display(), error = %e, "text: font read failed");
            return None;
        }
    };
    let Some(font) = Font::new(bytes, index) else {
        tracing::debug!(path = %path.display(), index, "text: unsupported font data");
        return None;
    };
    if ScalerFont::unhinted(font.clone(), None)
        .outline(GlyphId::NOTDEF)
        .is_none()
    {
        tracing::debug!(path = %path.display(), "text: face has no scalable outlines");
        return None;
    }
    Some(font)
}

/// fontconfig's sorted `sans` fallback list with charsets, then static paths.
fn discover_faces() -> Vec<FaceEntry> {
    let mut entries: Vec<FaceEntry> = Vec::new();
    match std::process::Command::new("fc-match")
        .args(["-s", "-f", "%{file}\t%{index}\t%{charset}\n", "sans"])
        .output()
    {
        Ok(out) if out.status.success() => {
            entries.extend(parse_fc_sorted(&String::from_utf8_lossy(&out.stdout)));
        }
        Ok(out) => {
            tracing::warn!(status = %out.status, "text: fc-match failed; using static font paths")
        }
        Err(e) => tracing::warn!(error = %e, "text: fc-match unavailable; using static font paths"),
    }
    for path in STATIC_FALLBACKS {
        let path = PathBuf::from(path);
        if !entries.iter().any(|e| e.path == path && e.index == 0) {
            entries.push(FaceEntry {
                path,
                index: 0,
                coverage: None,
            });
        }
    }
    entries.truncate(MAX_FACES);
    entries
}

/// Parse `fc-match -s -f '%{file}\t%{index}\t%{charset}\n'` output. Lines
/// without a charset keep `coverage: None` (probed after loading).
fn parse_fc_sorted(out: &str) -> Vec<FaceEntry> {
    let mut entries: Vec<FaceEntry> = Vec::new();
    for line in out.lines() {
        let mut fields = line.split('\t');
        let Some(path) = fields.next().map(str::trim).filter(|p| !p.is_empty()) else {
            continue;
        };
        let index = fields
            .next()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let coverage = fields.next().map(parse_charset).filter(|r| !r.is_empty());
        let path = PathBuf::from(path);
        if entries.iter().any(|e| e.path == path && e.index == index) {
            continue;
        }
        entries.push(FaceEntry {
            path,
            index,
            coverage,
        });
    }
    entries
}

/// Parse a fontconfig charset (`"20-7e a0 4e00-9fff"`, hex) into sorted,
/// merged inclusive ranges. Malformed tokens are ignored.
fn parse_charset(s: &str) -> Vec<(u32, u32)> {
    let mut ranges: Vec<(u32, u32)> = s
        .split_ascii_whitespace()
        .filter_map(|tok| {
            let (lo, hi) = tok.split_once('-').unwrap_or((tok, tok));
            let lo = u32::from_str_radix(lo, 16).ok()?;
            let hi = u32::from_str_radix(hi, 16).ok()?;
            (lo <= hi).then_some((lo, hi))
        })
        .collect();
    ranges.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
    for (lo, hi) in ranges {
        match merged.last_mut() {
            Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
            _ => merged.push((lo, hi)),
        }
    }
    merged
}

fn ranges_contain(ranges: &[(u32, u32)], cp: u32) -> bool {
    let i = ranges.partition_point(|&(_, hi)| hi < cp);
    ranges.get(i).is_some_and(|&(lo, _)| lo <= cp)
}

/// Shape one item and append its glyphs at `pen`; returns the advanced pen.
fn shape_item(
    line: &mut ShapedLine,
    text: &str,
    item: &Item,
    rtl: bool,
    font_px: f32,
    pen: f32,
) -> f32 {
    let mut buffer = Buffer::new();
    buffer.push_str(&text[item.start..item.end]);
    buffer.set_direction(if rtl {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    });
    buffer.guess_segment_properties();
    let shaper = ShaperFont::new(&item.font);
    if let Err(e) = harfrust::shape(&shaper, &mut buffer, ShapeOptions::new()) {
        tracing::debug!(error = ?e, "text: shaping failed; item skipped");
        return pen;
    }
    let upem = f32::from(item.font.units_per_em().max(1));
    let scale = font_px / upem;
    let face = line.face_slot(item.face, &item.font);
    let mut pen = pen;
    for (info, pos) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
        line.glyphs.push(PlacedGlyph {
            face,
            id: GlyphId::new(info.glyph_id),
            x: pen + pos.x_offset as f32 * scale,
            y: pos.y_offset as f32 * scale,
        });
        pen += pos.x_advance as f32 * scale;
    }
    pen
}

/// Glyphs positioned in pixels: `x` from the line origin, `y` up from the baseline.
struct PlacedGlyph {
    face: usize,
    id: GlyphId,
    x: f32,
    y: f32,
}

/// A shaped line in visual order, ready to measure and draw.
#[derive(Default)]
pub struct ShapedLine {
    /// Distinct faces used, as `(stack entry, font)`.
    faces: Vec<(usize, Font)>,
    glyphs: Vec<PlacedGlyph>,
    width: f32,
    font_px: f32,
}

impl ShapedLine {
    /// Total advance in pixels.
    pub fn width(&self) -> f32 {
        self.width
    }

    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    fn face_slot(&mut self, entry: usize, font: &Font) -> usize {
        if let Some(i) = self.faces.iter().position(|(e, _)| *e == entry) {
            return i;
        }
        self.faces.push((entry, font.clone()));
        self.faces.len() - 1
    }

    /// Fill the glyphs (source-over) into a premultiplied RGBA8 buffer of
    /// `width × height`, with the line origin at `(origin_x, baseline)`.
    /// Glyphs falling outside the buffer are clipped. Returns `false` when the
    /// buffer or colour is unusable.
    pub fn draw(
        &self,
        pixels: &mut [u8],
        width: i32,
        height: i32,
        origin_x: f32,
        baseline: f32,
        color: [f32; 4],
    ) -> bool {
        let (Ok(w), Ok(h)) = (u32::try_from(width), u32::try_from(height)) else {
            return false;
        };
        let Some(mut pixmap) = PixmapMut::from_bytes(pixels, w, h) else {
            return false;
        };
        let Some(color) = Color::from_rgba(
            color[0].clamp(0.0, 1.0),
            color[1].clamp(0.0, 1.0),
            color[2].clamp(0.0, 1.0),
            color[3].clamp(0.0, 1.0),
        ) else {
            return false;
        };
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;

        let scalers: Vec<ScalerFont> = self
            .faces
            .iter()
            .map(|(_, font)| ScalerFont::unhinted(font.clone(), Some(self.font_px)))
            .collect();
        for glyph in &self.glyphs {
            let Some(outline) = scalers.get(glyph.face).and_then(|s| s.outline(glyph.id)) else {
                continue;
            };
            let mut sink = FlipSink {
                path: PathBuilder::new(),
                ox: origin_x + glyph.x,
                oy: baseline - glyph.y,
            };
            if let Err(e) = outline.draw(DrawMemory::Scratch, &mut sink) {
                tracing::debug!(error = ?e, glyph = glyph.id.to_u32(), "text: outline draw failed");
                continue;
            }
            if let Some(path) = sink.path.finish() {
                pixmap.fill_path(
                    &path,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
        true
    }
}

/// Converts y-up outline coordinates into a y-down pixmap path at an offset.
struct FlipSink {
    path: PathBuilder,
    ox: f32,
    oy: f32,
}

impl PathSink for FlipSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(self.ox + x, self.oy - y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(self.ox + x, self.oy - y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.path
            .quad_to(self.ox + cx0, self.oy - cy0, self.ox + x, self.oy - y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.path.cubic_to(
            self.ox + cx0,
            self.oy - cy0,
            self.ox + cx1,
            self.oy - cy1,
            self.ox + x,
            self.oy - y,
        );
    }
    fn close(&mut self) {
        self.path.close();
    }
}

/// Shape and rasterize `text` onto a transparent premultiplied RGBA buffer with
/// `0.3 × font_px` padding. Returns `(pixels, width, height)`, or `None` for
/// empty text.
pub fn rasterize_text(
    fonts: &FontStack,
    text: &str,
    font_px: f32,
    color: [f32; 4],
) -> Option<(Vec<u8>, i32, i32)> {
    if text.is_empty() || !(font_px.is_finite() && font_px > 0.0 && font_px <= MAX_FONT_PX) {
        return None;
    }
    let line = fonts.shape(text, font_px);
    let pad = (font_px * 0.3).ceil() as i32;
    let width = (line.width().ceil() as i32 + 2 * pad).clamp(1, 8192);
    let height = ((font_px * 1.5).ceil() as i32 + 2 * pad).clamp(1, 512);
    let baseline = pad + font_px.round() as i32;
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    line.draw(
        &mut pixels,
        width,
        height,
        pad as f32,
        baseline as f32,
        color,
    );
    Some((pixels, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph_ids(line: &ShapedLine) -> Vec<u32> {
        line.glyphs.iter().map(|g| g.id.to_u32()).collect()
    }

    /// A stack whose first face covers every char in `sample`, for tests that
    /// need specific script support (skipped on machines without such fonts).
    fn stack_covering(sample: &str) -> Option<Arc<FontStack>> {
        let stack = FontStack::system()?;
        let mut states = stack.states.lock().unwrap_or_else(PoisonError::into_inner);
        let ok = sample.chars().all(|c| {
            let (_, font) = stack.face_for(&mut states, c);
            covers(&font, c)
        });
        drop(states);
        ok.then_some(stack)
    }

    #[test]
    fn charset_parse_merges_and_sorts() {
        let r = parse_charset("4e00-9fff 20-7e a0 7f-9f zz 30-10");
        assert_eq!(r, vec![(0x20, 0xa0), (0x4e00, 0x9fff)]);
        assert!(ranges_contain(&r, 'A' as u32));
        assert!(ranges_contain(&r, 0x4e2d));
        assert!(!ranges_contain(&r, 0x1f));
        assert!(!ranges_contain(&r, 0xa1));
        assert!(!ranges_contain(&[], 0x41));
    }

    #[test]
    fn fc_sorted_parse_dedupes_and_keeps_index() {
        let out = "/a.ttf\t0\t20-7e\n/b.ttc\t2\t4e00-9fff\n/a.ttf\t0\t20-7e\n\n/c.ttf\t\n";
        let e = parse_fc_sorted(out);
        assert_eq!(e.len(), 3);
        assert_eq!(e[1].index, 2);
        assert!(e[1].may_cover('中'));
        assert!(!e[1].may_cover('A'));
        assert!(e[2].coverage.is_none());
        assert!(e[2].may_cover('A'));
    }

    #[test]
    fn stack_without_loadable_faces_is_none() {
        let entries = vec![FaceEntry {
            path: PathBuf::from("/nonexistent/metis-test-font.ttf"),
            index: 0,
            coverage: None,
        }];
        assert!(FontStack::from_entries(entries).is_none());
    }

    #[test]
    fn empty_and_invalid_input_produce_nothing() {
        let Some(stack) = FontStack::system() else {
            return;
        };
        assert!(stack.shape("", 16.0).is_empty());
        assert!(stack.shape("abc", f32::NAN).is_empty());
        assert!(stack.shape("abc", 0.0).is_empty());
        assert!(rasterize_text(&stack, "", 16.0, [1.0; 4]).is_none());
        assert!(rasterize_text(&stack, "abc", 4096.0, [1.0; 4]).is_none());
    }

    #[test]
    fn latin_rasterizes_visible_pixels() {
        let Some(stack) = FontStack::system() else {
            return;
        };
        let (px, w, h) = rasterize_text(&stack, "Metis", 18.0, [1.0, 1.0, 1.0, 1.0])
            .expect("non-empty text rasterizes");
        assert_eq!(px.len(), (w * h * 4) as usize);
        assert!(
            px.as_chunks::<4>().0.iter().any(|p| p[3] > 200),
            "glyphs should be opaque somewhere"
        );
        // Premultiplied: no channel may exceed alpha.
        assert!(
            px.as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3])
        );
    }

    #[test]
    fn arabic_letters_join() {
        let Some(stack) = stack_covering("ب") else {
            return;
        };
        let isolated = glyph_ids(&stack.shape("ب", 20.0));
        let joined = glyph_ids(&stack.shape("ببب", 20.0));
        assert_eq!(isolated.len(), 1);
        assert_eq!(joined.len(), 3);
        // Contextual forms (init/medi/fina) differ from the isolated glyph.
        assert!(
            joined.iter().all(|g| *g != isolated[0]),
            "expected joined forms, got {joined:?} vs isolated {isolated:?}"
        );
    }

    #[test]
    fn rtl_run_is_laid_out_in_visual_order() {
        let Some(stack) = stack_covering("אב") else {
            return;
        };
        let line = stack.shape("אב", 20.0);
        let alef = glyph_ids(&stack.shape("א", 20.0));
        let bet = glyph_ids(&stack.shape("ב", 20.0));
        // Leftmost glyph of the RTL word is its last letter.
        assert_eq!(glyph_ids(&line), [bet[0], alef[0]]);
        assert!(line.glyphs[0].x < line.glyphs[1].x);
    }

    #[test]
    fn mixed_direction_line_advances_left_to_right() {
        let Some(stack) = stack_covering("aא") else {
            return;
        };
        let line = stack.shape("abc אבג 123", 16.0);
        assert!(line.width() > 0.0);
        let xs: Vec<f32> = line.glyphs.iter().map(|g| g.x).collect();
        assert!(
            xs.windows(2).all(|w| w[0] <= w[1] + 0.01),
            "x not monotonic: {xs:?}"
        );
    }

    #[test]
    fn missing_glyphs_fall_back_to_another_face() {
        let Some(stack) = stack_covering("中") else {
            return;
        };
        let line = stack.shape("A中", 16.0);
        assert_eq!(line.glyphs.len(), 2);
        assert!(line.glyphs.iter().all(|g| g.id != GlyphId::NOTDEF));
    }
}
