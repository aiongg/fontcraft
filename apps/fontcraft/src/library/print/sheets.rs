//! The printed sheets: a family's specimen and a style's glyphs, laid out on the paper and written
//! as PDF with their fonts embedded (only the glyphs the pages use).
//!
//! Layout first makes each page a list of [`Item`]s, measured with the fonts' own advances, so the
//! page count is known before anything is written; the footers then name it.

use std::sync::Arc;

use craft::i18n::{Direction, Format, base_direction};
use craft::pdf::write::backend::color::rgb;
use craft::pdf::write::backend::geom::{PathBuilder, Point};
use craft::pdf::write::backend::page::PageSettings;
use craft::pdf::write::backend::paint::{Fill, Stroke};
use craft::pdf::write::backend::text::{Font, GlyphId, KrillaGlyph, TextDirection};
use craft::pdf::write::backend::{SerializeSettings, surface::Surface};
use craft::pdf::write::{self, Metadata, WriteError, Writer};
use craft::text::bidi;
use craft_font_library::coverage;
use skrifa::instance::{Location, LocationRef, Size};
use skrifa::outline::pen::ControlBoundsPen;
use skrifa::outline::{DrawSettings, OutlineGlyphCollection};
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider};

use crate::prefs::{DEFAULT_GLYPH_SIZE, GLYPH_SIZES, SheetPrefs};
use crate::words::LibraryWords;

/// The paper a sheet is laid out on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Paper {
    #[default]
    A4,
    Letter,
}

impl Paper {
    pub const ALL: [Paper; 2] = [Paper::A4, Paper::Letter];

    /// Width and height in points.
    pub fn size(self) -> (f32, f32) {
        match self {
            Paper::A4 => (595.28, 841.89),
            Paper::Letter => (612.0, 792.0),
        }
    }

    /// The key the dialog and the settings keep it under.
    pub fn key(self) -> &'static str {
        match self {
            Paper::A4 => "a4",
            Paper::Letter => "letter",
        }
    }

    pub fn from_key(key: &str) -> Option<Paper> {
        Paper::ALL.into_iter().find(|paper| paper.key() == key)
    }

    /// The usual paper where the language tag `tag` (such as `en-US`) is spoken: Letter in the
    /// Americas' Letter countries and the Philippines, A4 elsewhere and without a region.
    pub fn for_language(tag: &str) -> Paper {
        const LETTER: [&str; 9] = ["US", "CA", "MX", "PH", "CL", "CO", "VE", "GT", "PR"];
        let region = tag.split(['-', '_']).skip(1).find(|part| part.len() == 2 && part.chars().all(|c| c.is_ascii_alphabetic()));
        match region {
            Some(region) if LETTER.iter().any(|letter| letter.eq_ignore_ascii_case(region)) => Paper::Letter,
            _ => Paper::A4,
        }
    }
}

/// A font as read from its file.
#[derive(Clone)]
pub struct FaceData {
    pub style: String,
    pub data: Arc<[u8]>,
    pub index: u32,
    /// The variation coordinates it is drawn at; none draws its default instance.
    pub coords: Vec<([u8; 4], f32)>,
}

/// What a sheet shows.
pub enum Content {
    /// A family's specimen: the style at `shown` of `faces` on the first page, then, with
    /// `every_style` and more than one style, a section for each style.
    Specimen { faces: Vec<FaceData>, shown: usize, every_style: bool, sample: String, paragraph: String },
    /// Every character of one style in a grid of outlined cells, grouped by Unicode block, with
    /// its code point under it.
    Glyphs(FaceData, GlyphLook),
    /// One page of one style: its waterfall, sample text, characters and running text, as the Print
    /// tab chooses them, always on a single page.
    Page(FaceData, PageLook),
    /// The comparison: each member in a tile of a fixed grid of two columns and three rows, its
    /// text at [`COMPARE_SIZE`], on a single page.
    Compare(Vec<Compared>, GlyphLook),
}

/// A member of a printed comparison.
pub struct Compared {
    pub family: String,
    /// None when its file can't be read.
    pub face: Option<FaceData>,
    /// What its tile reads: the sample text or the preview sentence the comparison shows.
    pub text: String,
}

/// How a one-page sheet looks and what it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct PageLook {
    /// What the page shows, as the Print tab sets it.
    pub options: SheetPrefs,
    /// The sample text the waterfall and the sample line read.
    pub sample: String,
    /// The family's own sample, in a script it covers: the running text of a font that draws
    /// neither the placeholder nor `sample`.
    pub own: String,
    /// How many styles the family has.
    pub styles: usize,
    /// The font file's format, such as OTF; empty leaves it out.
    pub format: String,
    /// The colour of the headings and rules: see [`paper_accent`].
    pub accent: Rgb,
    /// The date in the top corner, written out; none leaves the corner empty.
    pub date: Option<String>,
}

impl Default for PageLook {
    fn default() -> Self {
        PageLook {
            options: SheetPrefs::default(),
            sample: String::new(),
            own: String::new(),
            styles: 1,
            format: String::new(),
            accent: DARK_GRAY,
            date: None,
        }
    }
}

/// How a glyph sheet looks.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphLook {
    /// The glyphs' size in points, within [`GLYPH_SIZES`].
    pub size: f32,
    /// The font file's format, such as OTF; empty leaves it out.
    pub format: String,
    /// The colour of the headings and the cells' outlines: see [`paper_accent`].
    pub accent: Rgb,
    /// The date in the top corner, written out; none leaves the corner empty.
    pub date: Option<String>,
}

impl Default for GlyphLook {
    fn default() -> Self {
        GlyphLook { size: DEFAULT_GLYPH_SIZE, format: String::new(), accent: DARK_GRAY, date: None }
    }
}

/// The headings' colour when the theme's accent is too pale for white paper.
const DARK_GRAY: Rgb = [64, 64, 64];

/// The theme's `accent` as the sheet's headings and outlines show it on white paper: itself when
/// text in it reads on white (4.5:1), else dark gray.
pub fn paper_accent(accent: Rgb) -> Rgb {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let luminance = 0.2126 * linear(accent[0]) + 0.7152 * linear(accent[1]) + 0.0722 * linear(accent[2]);
    if 1.05 / (luminance + 0.05) >= 4.5 { accent } else { DARK_GRAY }
}

/// `color` mixed with white paper: `part` of it, the rest white.
fn on_paper(color: Rgb, part: f32) -> Rgb {
    color.map(|c| (f32::from(c) * part + 255.0 * (1.0 - part)).round().clamp(0.0, 255.0) as u8)
}

/// A sheet to write.
pub struct Sheet {
    pub family: String,
    pub content: Content,
    pub paper: Paper,
    /// The interface's face, for the headings, notes and code points; none draws them in the
    /// sheet's own face.
    pub label: Option<FaceData>,
    pub words: LibraryWords,
    pub format: Format,
}

/// A written sheet.
#[derive(Debug)]
pub struct Written {
    pub pdf: Vec<u8>,
    pub pages: usize,
    /// The families of a comparison the sheet leaves out, as their fonts can't be read.
    pub left_out: Vec<String>,
}

/// Why a sheet could not be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The font of this style can't be read or embedded.
    Font(String),
    /// The PDF writer's message.
    Pdf(String),
}

impl From<WriteError> for Failure {
    fn from(e: WriteError) -> Self {
        Failure::Pdf(e.to_string())
    }
}

/// The margin round each page, in points.
const MARGIN: f32 = 48.0;
/// The width of a rule across the page, in points.
const RULE_WIDTH: f32 = 0.5;
/// The waterfall's sizes, smallest first; the page takes as many as fit.
const WATERFALL: [f32; 12] = [8.0, 9.0, 10.0, 12.0, 14.0, 18.0, 24.0, 30.0, 36.0, 48.0, 60.0, 72.0];
/// Room for the size beside each waterfall line.
const SIZE_COLUMN: f32 = 34.0;
/// The glyph grid's cells: the narrowest a cell may be, as a multiple of the glyphs' size and in
/// points; the height of a glyph's box, as a multiple of the glyphs' size; and the room between a
/// glyph's box and its cell's edges and code point.
const CELL_WIDTH_PER_SIZE: f32 = 2.2;
const CELL_MIN_WIDTH: f32 = 22.0;
const GLYPH_BOX: f32 = 1.4;
const GLYPH_GAP: f32 = 3.0;
/// The size of the footers, and the least room between a footer's title and what ends its line.
const FOOTER_SIZE: f32 = 7.0;
const FOOTER_GAP: f32 = 12.0;
/// The size of a cell's code point and of the section headings.
const CODE_SIZE: f32 = 5.5;
const HEADING_SIZE: f32 = 7.0;
/// The width of the rule under the glyph sheet's title.
const TITLE_RULE_WIDTH: f32 = 1.5;
/// The size of the glyph sheet's title.
const TITLE_SIZE: f32 = 26.0;
/// The most lines the character summary takes.
const CHARACTER_LINES: usize = 4;
/// The most lines a style's paragraph takes in the every-style sections.
const SECTION_LINES: usize = 3;

/// A colour on the page: red, green and blue.
pub type Rgb = [u8; 3];

const INK: Rgb = [0, 0, 0];
const MUTED: Rgb = [96, 96, 96];
const RULE: Rgb = [180, 180, 180];

/// A font ready to measure and to embed.
struct Face {
    data: Arc<[u8]>,
    index: u32,
    /// The instance it is measured at.
    location: Location,
    font: Font,
    /// What the shaper keeps of the face, read once.
    shaping: harfrust::ShaperData,
    /// The same instance, for the shaper.
    instance: harfrust::ShaperInstance,
    upem: f32,
    ascent: f32,
    descent: f32,
}

impl Face {
    fn load(face: &FaceData) -> Result<Face, Failure> {
        let unreadable = || Failure::Font(face.style.clone());
        let parsed = FontRef::from_index(&face.data, face.index).map_err(|_| unreadable())?;
        // Only the axes the face has: a family can hold variable and static files.
        let axes = parsed.axes();
        let coords: Vec<([u8; 4], f32)> =
            face.coords.iter().copied().filter(|(tag, value)| value.is_finite() && axes.get_by_tag(skrifa::Tag::new(tag)).is_some()).collect();
        let location = axes.location(coords.iter().map(|(tag, value)| (skrifa::Tag::new(tag), *value)));
        let metrics = parsed.metrics(Size::unscaled(), LocationRef::from(&location));
        let variations = (!coords.is_empty()).then_some(coords.as_slice());
        let font = write::font(&face.data, face.index, variations).map_err(|_| unreadable())?;
        let shaped = harfrust::FontRef::from_index(&face.data, face.index).map_err(|_| unreadable())?;
        let shaping = harfrust::ShaperData::new(&shaped);
        let instance = harfrust::ShaperInstance::from_variations(&shaped, coords.iter().map(|(tag, value)| (harfrust::Tag::new(tag), *value)));
        Ok(Face {
            data: Arc::clone(&face.data),
            index: face.index,
            location,
            font,
            shaping,
            instance,
            upem: f32::from(metrics.units_per_em.max(1)),
            ascent: metrics.ascent,
            descent: metrics.descent,
        })
    }

    fn parsed(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(&self.data, self.index).ok()
    }

    /// The width of `text` at `size` as the page draws it in a paragraph that reads right to left
    /// when `rtl`: each of its runs of one direction ([`runs`]) shaped, so joined letters and
    /// ligatures take their own advances.
    fn width(&self, text: &str, size: f32, rtl: bool) -> f32 {
        runs(text, rtl).iter().map(|(range, rtl)| self.run_width(&text[range.clone()], *rtl, size)).sum()
    }

    /// The width of `run`, all of one direction, shaped right to left when `rtl`.
    fn run_width(&self, run: &str, rtl: bool, size: f32) -> f32 {
        let Ok(font) = harfrust::FontRef::from_index(&self.data, self.index) else { return 0.0 };
        let shaper = self.shaping.shaper(&font).instance(Some(&self.instance)).build();
        let mut buffer = harfrust::UnicodeBuffer::new();
        buffer.push_str(run);
        buffer.guess_segment_properties();
        buffer.set_direction(if rtl { harfrust::Direction::RightToLeft } else { harfrust::Direction::LeftToRight });
        let shaped = shaper.shape(buffer, harfrust::ShapeOptions::new());
        let units: i32 = shaped.glyph_positions().iter().map(|at| at.x_advance).sum();
        units as f32 * size / self.upem
    }

    /// The distance between lines at `size`.
    fn line(&self, size: f32) -> f32 {
        ((self.ascent - self.descent) / self.upem).max(1.0) * size * 1.15
    }

    /// The height above the baseline at `size`.
    fn above(&self, size: f32) -> f32 {
        (self.ascent / self.upem).clamp(0.5, 1.5) * size
    }
}

/// How a line is set: its face and size, and whether the paragraph it belongs to reads right to
/// left. Every line a paragraph wraps into has the paragraph's direction, whatever the line itself
/// starts with.
#[derive(Clone, Copy, Debug)]
struct Setting {
    face: usize,
    size: f32,
    rtl: bool,
}

impl Setting {
    /// `face` at `size`, in the direction `paragraph` reads.
    fn of(face: usize, size: f32, paragraph: &str) -> Setting {
        Setting { face, size, rtl: reads_rtl(paragraph) }
    }
}

/// Whether the paragraph `text` reads right to left.
fn reads_rtl(text: &str) -> bool {
    base_direction(text) == Some(Direction::Rtl)
}

/// One thing drawn on a page; `face` indexes the sheet's faces.
enum Item {
    Text {
        face: usize,
        size: f32,
        /// Whether its paragraph reads right to left.
        rtl: bool,
        x: f32,
        y: f32,
        text: String,
        color: Rgb,
    },
    Glyph {
        face: usize,
        size: f32,
        x: f32,
        y: f32,
        glyph: u32,
        advance: f32,
        text: String,
    },
    Rule {
        x0: f32,
        x1: f32,
        y: f32,
        color: Rgb,
        width: f32,
    },
    /// A rule down the page, from `y0` to `y1`.
    Column {
        x: f32,
        y0: f32,
        y1: f32,
        color: Rgb,
    },
    /// A rectangle's outline: its top left corner and size.
    Frame {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Rgb,
    },
}

/// How the pages' footers read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Footer {
    /// The title and "Page 1 of 2".
    Pages,
    /// A rule in this colour, then the title and "1 / 2".
    Ruled(Rgb),
    /// A rule in this colour, then the title and the app's name: a sheet of one page.
    Named(Rgb),
}

/// The pages being laid out, and the faces they draw with: the sheet's styles first, then the label face.
struct Layout {
    faces: Vec<Face>,
    label: usize,
    width: f32,
    height: f32,
    pages: Vec<Vec<Item>>,
    /// The sheet's name: the PDF's title, and the start of each footer.
    title: String,
    footer: Footer,
    /// See [`Written::left_out`].
    left_out: Vec<String>,
}

impl Layout {
    fn right(&self) -> f32 {
        self.width - MARGIN
    }

    fn bottom(&self) -> f32 {
        // The footer's line sits in the margin.
        self.height - MARGIN
    }

    fn room(&self) -> f32 {
        self.right() - MARGIN
    }

    fn new_page(&mut self) {
        self.pages.push(Vec::new());
    }

    fn put(&mut self, item: Item) {
        if self.pages.is_empty() {
            self.new_page();
        }
        if let Some(page) = self.pages.last_mut() {
            page.push(item);
        }
    }

    /// The width of `text` as `set` sets it.
    fn measure(&self, set: Setting, text: &str) -> f32 {
        self.faces[set.face].width(text, set.size, set.rtl)
    }

    /// Draws `text`, all of a paragraph, in `face` with its baseline at `y`, from `x` to the right
    /// margin as [`Layout::line_in`] does.
    fn line(&mut self, face: usize, size: f32, y: f32, x: f32, text: &str, color: Rgb) {
        let span = (x, self.right() - x);
        self.line_in(Setting::of(face, size, text), y, span, text, color);
    }

    /// Draws `text` as `set` sets it with its baseline at `y`, in the `span` of a start and a width:
    /// from its start, or ending at its end when its paragraph reads right to left, as the reading
    /// start is on the right; cut to the width.
    fn line_in(&mut self, set: Setting, y: f32, (x, room): (f32, f32), text: &str, color: Rgb) {
        let text = self.cut(set, text, room);
        let x = if set.rtl { x + room - self.measure(set, &text) } else { x };
        self.put(Item::Text { face: set.face, size: set.size, rtl: set.rtl, x, y, text, color });
    }

    /// Draws `text` in `face` with its baseline at `y`, ending at the right margin.
    fn line_end(&mut self, face: usize, size: f32, y: f32, text: &str, color: Rgb) {
        let set = Setting::of(face, size, text);
        let x = self.right() - self.measure(set, text);
        self.put(Item::Text { face, size, rtl: set.rtl, x, y, text: text.to_owned(), color });
    }

    /// `text`, cut at the last character that fits in `room`.
    fn cut(&self, set: Setting, text: &str, room: f32) -> String {
        if self.measure(set, text) <= room {
            return text.to_owned();
        }
        let mut kept = String::new();
        for c in text.chars() {
            kept.push(c);
            if self.measure(set, &kept) > room {
                kept.pop();
                break;
            }
        }
        kept.trim_end().to_owned()
    }

    /// `text`, cut to `room` with "…" where it doesn't fit.
    fn elided(&self, set: Setting, text: &str, room: f32) -> String {
        if self.measure(set, text) <= room {
            return text.to_owned();
        }
        format!("{}\u{2026}", self.cut(set, text, room - self.measure(set, "\u{2026}")))
    }

    /// `text`, cut after the last whole word that fits in `room`; a first word too long for it is cut
    /// where it runs out.
    fn cut_words(&self, set: Setting, text: &str, room: f32) -> String {
        let fits = |s: &str| self.measure(set, s) <= room;
        if fits(text) {
            return text.to_owned();
        }
        let mut kept = String::new();
        for word in text.split_inclusive(char::is_whitespace) {
            let tried = format!("{kept}{word}");
            if !fits(tried.trim_end()) {
                break;
            }
            kept = tried;
        }
        if kept.trim().is_empty() { self.cut(set, text, room) } else { kept.trim_end().to_owned() }
    }

    /// `text` broken into lines of at most `room`: at spaces, and inside a word too long for a line.
    fn wrap(&self, set: Setting, text: &str, room: f32) -> Vec<String> {
        let measure = |s: &str| self.measure(set, s);
        let mut lines = Vec::new();
        let mut current = String::new();
        for word in text.split_inclusive(char::is_whitespace) {
            let tried = format!("{current}{word}");
            if measure(tried.trim_end()) <= room {
                current = tried;
                continue;
            }
            if !current.trim().is_empty() {
                lines.push(current.trim_end().to_owned());
            }
            current = String::new();
            for c in word.chars() {
                current.push(c);
                if measure(current.trim_end()) > room && current.chars().count() > 1 {
                    current.pop();
                    lines.push(current.trim_end().to_owned());
                    current = c.to_string();
                }
            }
        }
        if !current.trim().is_empty() {
            lines.push(current.trim_end().to_owned());
        }
        lines
    }

    /// The footer of page `at` of `count`, from 0: a rule where the sheet has one, the title, cut to
    /// the room, and what ends the line.
    fn footer(&self, at: usize, count: usize, words: &LibraryWords, format: &Format) -> Vec<Item> {
        let numbers = [("n", format.integer(at as u64 + 1)), ("count", format.integer(count as u64))];
        let numbers = numbers.iter().map(|(key, value)| (*key, value.as_str())).collect::<Vec<_>>();
        let (end, rule) = match self.footer {
            Footer::Pages => (words.print_page.fill(&numbers), None),
            Footer::Ruled(color) => (words.print_page_short.fill(&numbers), Some(color)),
            Footer::Named(color) => (crate::NAME.to_owned(), Some(color)),
        };
        let y = self.height - MARGIN / 2.0;
        let mut items = Vec::new();
        if let Some(color) = rule {
            items.push(Item::Rule { x0: MARGIN, x1: self.right(), y: y - 12.0, color, width: RULE_WIDTH });
        }
        let text = |set: Setting, x: f32, text: String| Item::Text { face: set.face, size: set.size, rtl: set.rtl, x, y, text, color: MUTED };
        let set = Setting::of(self.label, FOOTER_SIZE, &end);
        let end_x = self.right() - self.measure(set, &end);
        items.push(text(set, end_x, end));
        let set = Setting::of(self.label, FOOTER_SIZE, &self.title);
        let title = self.elided(set, &self.title, end_x - FOOTER_GAP - MARGIN);
        items.push(text(set, MARGIN, title));
        items
    }

    /// Writes the pages, each with its footer.
    fn finish(mut self, words: &LibraryWords, format: &Format) -> Result<Written, Failure> {
        if self.pages.is_empty() {
            self.new_page();
        }
        let count = self.pages.len();
        let footers: Vec<Vec<Item>> = (0..count).map(|at| self.footer(at, count, words, format)).collect();
        let Layout { faces, width, height, pages, title, left_out, .. } = self;
        let metadata = Metadata { creator: crate::NAME.to_owned(), producer: crate::NAME.to_owned(), title: Some(title), ..Metadata::default() };
        write::guard(|| {
            let mut writer = Writer::new(SerializeSettings::default(), metadata);
            for (items, footer) in pages.iter().zip(&footers) {
                let settings = PageSettings::from_wh(width, height).ok_or_else(|| Failure::Pdf("paper size".to_owned()))?;
                let mut page = writer.document_mut().start_page_with(settings);
                let mut surface = page.surface();
                for item in items.iter().chain(footer) {
                    draw(&mut surface, &faces, item);
                }
                surface.finish();
                page.finish();
            }
            Ok(Written { pdf: writer.finish()?, pages: count, left_out })
        })
    }
}

fn paint(color: Rgb) -> rgb::Color {
    rgb::Color::new(color[0], color[1], color[2])
}

/// Strokes `path` in `color`, `width` wide.
fn stroke(surface: &mut Surface<'_>, path: PathBuilder, color: Rgb, width: f32) {
    if let Some(path) = path.finish() {
        surface.set_fill(None);
        surface.set_stroke(Some(Stroke { paint: paint(color).into(), width, ..Stroke::default() }));
        surface.draw_path(&path);
        surface.set_stroke(None);
    }
}

/// The runs of one direction of a line of `text`, left to right as the line shows them, each with
/// whether it reads right to left: craft's bidirectional algorithm (UAX #9), so Latin words and
/// digits in an Arabic line keep their own order. `rtl` is the direction of the line's paragraph,
/// which orders the runs.
fn runs(text: &str, rtl: bool) -> Vec<(std::ops::Range<usize>, bool)> {
    let paragraph = bidi::Paragraph::new(text, if rtl { bidi::Direction::Rtl } else { bidi::Direction::Ltr });
    paragraph
        .visual_runs(0..text.len())
        .into_iter()
        .map(|run| {
            let rtl = run.is_rtl();
            (run.range, rtl)
        })
        .collect()
}

fn draw(surface: &mut Surface<'_>, faces: &[Face], item: &Item) {
    match item {
        Item::Text { face, size, rtl, x, y, text, color } => {
            surface.set_fill(Some(Fill { paint: paint(*color).into(), ..Fill::default() }));
            // The PDF writer shapes a text in one direction, so each run of one direction is drawn
            // on its own, left to right as the line shows them.
            let face = &faces[*face];
            let mut at = *x;
            for (range, rtl) in runs(text, *rtl) {
                let run = &text[range];
                let direction = if rtl { TextDirection::RightToLeft } else { TextDirection::LeftToRight };
                surface.draw_text(Point::from_xy(at, *y), face.font.clone(), *size, run, false, direction);
                at += face.run_width(run, rtl, *size);
            }
        }
        Item::Glyph { face, size, x, y, glyph, advance, text } => {
            surface.set_fill(Some(Fill { paint: paint(INK).into(), ..Fill::default() }));
            let glyphs = [KrillaGlyph::new(GlyphId::new(*glyph), *advance, 0.0, 0.0, 0.0, 0..text.len(), None)];
            surface.draw_glyphs(Point::from_xy(*x, *y), &glyphs, faces[*face].font.clone(), text, *size, false);
        }
        Item::Rule { x0, x1, y, color, width } => {
            let mut path = PathBuilder::new();
            path.move_to(*x0, *y);
            path.line_to(*x1, *y);
            stroke(surface, path, *color, *width);
        }
        Item::Column { x, y0, y1, color } => {
            let mut path = PathBuilder::new();
            path.move_to(*x, *y0);
            path.line_to(*x, *y1);
            stroke(surface, path, *color, RULE_WIDTH);
        }
        Item::Frame { x, y, w, h, color } => {
            let mut path = PathBuilder::new();
            path.move_to(*x, *y);
            path.line_to(*x + *w, *y);
            path.line_to(*x + *w, *y + *h);
            path.line_to(*x, *y + *h);
            path.close();
            stroke(surface, path, *color, RULE_WIDTH);
        }
    }
}

/// Every one of `styles` loaded; the first that can't be read fails.
fn load(styles: &[FaceData]) -> Result<Vec<Face>, Failure> {
    styles.iter().map(Face::load).collect()
}

/// An empty layout of `sheet` in `faces`, its styles, with the label face after them, or the first
/// style in its place without one.
fn layout_for(sheet: &Sheet, mut faces: Vec<Face>, title: String) -> Layout {
    let label = match sheet.label.as_ref().and_then(|label| Face::load(label).ok()) {
        Some(face) => {
            faces.push(face);
            faces.len() - 1
        }
        None => 0,
    };
    let (width, height) = sheet.paper.size();
    Layout { faces, label, width, height, pages: Vec::new(), title, footer: Footer::Pages, left_out: Vec::new() }
}

/// The family and style as a sheet's title: the style left out when it is the regular one.
fn title(family: &str, style: &str) -> String {
    if style.trim().is_empty() || style.eq_ignore_ascii_case("regular") { family.to_owned() } else { format!("{family} {style}") }
}

/// `chars` as one text, a zero-width non-joiner after each right-to-left character, so a list of
/// Arabic letters shows each letter's own form rather than joining into a word.
fn apart(chars: impl Iterator<Item = char>) -> String {
    let mut text = String::new();
    for c in chars {
        text.push(c);
        if reads_rtl(c.encode_utf8(&mut [0; 4])) {
            text.push('\u{200c}');
        }
    }
    text
}

/// Whether `c` stands on its own in a line of characters: no controls, spaces, combining marks
/// or private-use characters.
fn shows_alone(c: char) -> bool {
    let code = u32::from(c);
    let combining = matches!(code, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F);
    !(c.is_control() || c.is_whitespace() || combining || (0xE000..=0xF8FF).contains(&code))
}

/// The characters `face` maps, in code point order, with their glyphs.
fn characters(face: &Face) -> Vec<(char, u32)> {
    let Some(font) = face.parsed() else { return Vec::new() };
    let mut mapped: Vec<(char, u32)> = font.charmap().mappings().filter_map(|(code, gid)| Some((char::from_u32(code)?, gid.to_u32()))).collect();
    mapped.sort_unstable();
    mapped.dedup_by_key(|(c, _)| *c);
    mapped
}

/// The facts line under a specimen's title: the style, designer, foundry and version.
fn facts(face: &Face, style: &str, words: &LibraryWords) -> String {
    let mut parts = vec![style.to_owned()];
    parts.extend(credits(face, words));
    parts.retain(|part| !part.trim().is_empty());
    parts.join(" \u{b7} ")
}

/// Writes `sheet` as PDF.
pub fn write(sheet: &Sheet) -> Result<Written, Failure> {
    let layout = match &sheet.content {
        Content::Specimen { faces, shown, every_style, sample, paragraph } => {
            specimen(sheet, faces, (*shown).min(faces.len().saturating_sub(1)), *every_style, sample, paragraph)?
        }
        Content::Glyphs(face, look) => glyph_sheet(sheet, face, look)?,
        Content::Page(face, look) => page_layout(sheet, face, look)?,
        Content::Compare(members, look) => compare_layout(sheet, members, look)?,
    };
    layout.finish(&sheet.words, &sheet.format)
}

fn specimen(sheet: &Sheet, styles: &[FaceData], shown: usize, every_style: bool, sample: &str, paragraph: &str) -> Result<Layout, Failure> {
    let Some(style) = styles.get(shown) else { return Err(Failure::Font(String::new())) };
    let name = title(&sheet.family, &style.style);
    let sections = every_style && styles.len() > 1;
    let mut out = layout_for(sheet, load(styles)?, if sections { sheet.family.clone() } else { name.clone() });
    let (words, format, label) = (&sheet.words, &sheet.format, out.label);
    out.new_page();

    // The title and the facts.
    let mut y = MARGIN + out.faces[label].above(22.0);
    out.line(label, 22.0, y, MARGIN, &name, INK);
    y += out.faces[label].line(9.0) + 4.0;
    let facts = facts(&out.faces[shown], &style.style, words);
    out.line(label, 9.0, y, MARGIN, &facts, MUTED);
    y += 10.0;
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: RULE, width: RULE_WIDTH });
    y += 18.0;

    // What goes under the waterfall, measured first so the waterfall takes the rest.
    let room = out.room();
    let running = Setting::of(shown, 10.0, paragraph);
    let paragraph_lines = out.wrap(running, paragraph, room);
    let mapped = characters(&out.faces[shown]);
    let shown_chars = apart(mapped.iter().map(|(c, _)| *c).filter(|c| shows_alone(*c)).take(400));
    let characters = Setting::of(shown, 14.0, &shown_chars);
    let mut char_lines = out.wrap(characters, &shown_chars, room);
    char_lines.truncate(CHARACTER_LINES);
    let heading = out.faces[label].line(10.0) + 4.0;
    let below = 2.0 * (heading + 14.0)
        + paragraph_lines.len() as f32 * out.faces[shown].line(10.0)
        + out.faces[label].line(9.0)
        + char_lines.len() as f32 * out.faces[shown].line(14.0);

    // The waterfall: each size on a line, as many sizes as fit.
    let mut used = 0.0;
    for size in WATERFALL {
        let step = out.faces[shown].line(size);
        if y + used + step + below > out.bottom() {
            break;
        }
        let baseline = y + used + out.faces[shown].above(size);
        let points = words.print_points.fill(&[("size", &format.integer(size as i64))]);
        out.line(label, 7.0, baseline, MARGIN, &points, MUTED);
        out.line(shown, size, baseline, MARGIN + SIZE_COLUMN, sample, INK);
        used += step;
    }
    y += used + 14.0;

    // The paragraph.
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y: y - 8.0, color: RULE, width: RULE_WIDTH });
    y += out.faces[label].above(10.0);
    out.line(label, 10.0, y, MARGIN, words.print_paragraph.as_str(), MUTED);
    y += heading - out.faces[label].above(10.0) + out.faces[shown].above(10.0);
    for line in &paragraph_lines {
        out.line_in(running, y, (MARGIN, room), line, INK);
        y += out.faces[shown].line(10.0);
    }
    y += 14.0;

    // The characters: how many, and the first of them.
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y: y - 8.0, color: RULE, width: RULE_WIDTH });
    y += out.faces[label].above(10.0);
    out.line(label, 10.0, y, MARGIN, words.print_characters.as_str(), MUTED);
    y += heading - out.faces[label].above(10.0) + out.faces[label].above(9.0);
    let count = mapped.len() as u64;
    out.line(label, 9.0, y, MARGIN, &words.glyphs_count.text(count, &format.integer(count)), MUTED);
    y += out.faces[label].line(9.0) - out.faces[label].above(9.0) + out.faces[shown].above(14.0);
    for line in &char_lines {
        out.line_in(characters, y, (MARGIN, room), line, INK);
        y += out.faces[shown].line(14.0);
    }

    // Every style: a section for each, as many pages as they take.
    if sections {
        out.new_page();
        let mut y = MARGIN;
        for (at, face) in styles.iter().enumerate() {
            let running = Setting::of(at, 9.0, paragraph);
            let mut lines = out.wrap(running, paragraph, room);
            lines.truncate(SECTION_LINES);
            let height = out.faces[label].line(11.0) + out.faces[at].line(20.0) + lines.len() as f32 * out.faces[at].line(9.0) + 16.0;
            if y + height > out.bottom() && y > MARGIN {
                out.new_page();
                y = MARGIN;
            }
            y += out.faces[label].above(11.0);
            out.line(label, 11.0, y, MARGIN, &face.style, MUTED);
            y += out.faces[label].line(11.0) - out.faces[label].above(11.0) + out.faces[at].above(20.0);
            out.line(at, 20.0, y, MARGIN, sample, INK);
            y += out.faces[at].line(20.0) - out.faces[at].above(20.0) + out.faces[at].above(9.0);
            for line in &lines {
                out.line_in(running, y, (MARGIN, room), line, INK);
                y += out.faces[at].line(9.0);
            }
            y += 8.0;
            out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: RULE, width: RULE_WIDTH });
            y += 12.0;
        }
    }
    Ok(out)
}

fn glyph_sheet(sheet: &Sheet, style: &FaceData, look: &GlyphLook) -> Result<Layout, Failure> {
    let name = title(&sheet.family, &style.style);
    let footer = sheet.words.print_glyphs_footer.fill(&[("name", &name)]);
    let mut out = layout_for(sheet, vec![Face::load(style)?], footer);
    let (words, format, label) = (&sheet.words, &sheet.format, out.label);
    let accent = look.accent;
    let outline = on_paper(accent, 0.3);
    out.footer = Footer::Ruled(outline);
    // Spaces and controls draw nothing, so they get no cell.
    let mapped: Vec<(char, u32)> = characters(&out.faces[0]).into_iter().filter(|(c, _)| !c.is_control() && !c.is_whitespace()).collect();
    let size = if look.size.is_finite() { look.size.clamp(*GLYPH_SIZES.start() as f32, *GLYPH_SIZES.end() as f32) } else { DEFAULT_GLYPH_SIZE };

    // The grid: as many columns as cells of the narrowest width fit, stretched to the room.
    let columns = ((out.room() / (size * CELL_WIDTH_PER_SIZE).max(CELL_MIN_WIDTH)).floor() as usize).max(1);
    let cell_width = out.room() / columns as f32;
    // Each cell: a glyph's box with the code point under it.
    let glyph_box = Area { width: cell_width - 2.0 * GLYPH_GAP, height: size * GLYPH_BOX };
    let code_above = out.faces[label].above(CODE_SIZE);
    let cell_height = GLYPH_GAP + glyph_box.height + GLYPH_GAP + out.faces[label].line(CODE_SIZE) + 1.0;
    let face = &out.faces[0];
    let (upem, ascent, descent) = (face.upem, face.ascent, face.descent);
    // The baseline the glyphs share in their boxes, as far down the box as the face's ascent
    // reaches down its height.
    let span = ascent - descent;
    let shared = if span > 0.0 { (ascent / span).clamp(0.5, 0.9) } else { 0.8 } * glyph_box.height;
    let (advances, inks) = match face.parsed() {
        Some(font) => {
            let location = LocationRef::from(&face.location);
            let metrics = font.glyph_metrics(Size::unscaled(), location);
            let outlines = font.outline_glyphs();
            mapped
                .iter()
                .map(|(_, gid)| {
                    let gid = skrifa::GlyphId::new(*gid);
                    let advance = metrics.advance_width(gid).unwrap_or(0.0);
                    (advance, ink(&outlines, gid, location).unwrap_or([0.0, descent, advance, ascent]))
                })
                .unzip()
        }
        None => (vec![0.0; mapped.len()], vec![[0.0, descent, 0.0, ascent]; mapped.len()]),
    };
    let sections = sections(mapped.iter().map(|(c, _)| *c), words.print_other_block.as_str());

    // The heading: the sheet's kind and the date, the name in the font itself when it can draw
    // it, the facts, and a strong rule.
    out.new_page();
    let mut y = MARGIN + out.faces[label].above(HEADING_SIZE);
    out.line(label, HEADING_SIZE, y, MARGIN, &words.print_glyph_overview.as_str().to_uppercase(), accent);
    if let Some(date) = &look.date {
        out.line_end(label, HEADING_SIZE, y, date, MUTED);
    }
    let title_face = if draws_all(&out.faces[0], &name) { 0 } else { label };
    y += out.faces[title_face].above(TITLE_SIZE) + 4.0;
    out.line(title_face, TITLE_SIZE, y, MARGIN, &name, INK);
    y += out.faces[label].line(9.0) + 8.0;
    let count = mapped.len() as u64;
    let facts: Vec<String> = [
        style.style.clone(),
        look.format.clone(),
        words.glyphs_count.text(count, &format.integer(count)).to_string(),
        words.print_points.fill(&[("size", &size_text(format, size))]),
    ]
    .into_iter()
    .filter(|fact| !fact.trim().is_empty())
    .collect();
    out.line(label, 9.0, y, MARGIN, &facts.join(" \u{b7} "), MUTED);
    y += 12.0;
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: INK, width: TITLE_RULE_WIDTH });
    y += 18.0;

    // Each block: its name and count over a rule, then its cells, a row at a time.
    let heading = out.faces[label].line(HEADING_SIZE) + 4.0;
    for (block, ats) in &sections {
        // A block's name stays with its first row.
        if y + heading + cell_height > out.bottom() {
            out.new_page();
            y = MARGIN;
        }
        let baseline = y + out.faces[label].above(HEADING_SIZE);
        let text = format!("{} \u{b7} {}", block.to_uppercase(), format.integer(ats.len() as u64));
        out.line(label, HEADING_SIZE, baseline, MARGIN, &text, accent);
        let after = MARGIN + out.measure(Setting::of(label, HEADING_SIZE, &text), &text) + 8.0;
        if after < out.right() {
            out.put(Item::Rule { x0: after, x1: out.right(), y: baseline - HEADING_SIZE * 0.3, color: outline, width: RULE_WIDTH });
        }
        y += heading;
        for row in ats.chunks(columns) {
            if y + cell_height > out.bottom() {
                out.new_page();
                y = MARGIN;
            }
            for column in 0..columns {
                let left = MARGIN + column as f32 * cell_width;
                out.put(Item::Frame { x: left, y, w: cell_width, h: cell_height, color: outline });
                let Some(&at) = row.get(column) else { continue };
                let (c, glyph) = mapped[at];
                let advance = advances[at] / upem;
                let ink = inks[at].map(|unit| unit / upem);
                let placed = glyph_box.fit(ink, size, shared);
                let (x, baseline) = (left + GLYPH_GAP + placed.x, y + GLYPH_GAP + placed.baseline);
                out.put(Item::Glyph { face: 0, size: placed.size, x, y: baseline, glyph, advance, text: c.to_string() });
                let code = format!("{:04X}", u32::from(c));
                let code_x = left + (cell_width - out.measure(Setting::of(label, CODE_SIZE, &code), &code)) / 2.0;
                let code_y = y + GLYPH_GAP + glyph_box.height + GLYPH_GAP + code_above;
                out.put(Item::Text { face: label, size: CODE_SIZE, rtl: false, x: code_x, y: code_y, text: code, color: MUTED });
            }
            y += cell_height;
        }
        y += 12.0;
    }
    Ok(out)
}

/// `size`, in points, as the sheets write it: a whole number, or with one decimal.
fn size_text(format: &Format, size: f32) -> String {
    if size.fract() == 0.0 { format.integer(size as i64) } else { format.number(f64::from(size), 1) }
}

/// The largest size the one-page sheet sets beside its running text; larger ones take the width.
const SMALL_SIZE: f32 = 24.0;
/// The room between the small sizes and the running text.
const COLUMN_GAP: f32 = 18.0;
/// The room after each section of the one-page sheet.
const SECTION_GAP: f32 = 14.0;
/// The most lines the one-page sheet's sample text takes.
const SAMPLE_LINES: usize = 3;
/// The characters the one-page sheet shows, a line each: those the font maps.
const CHARACTER_ROWS: [&str; 3] = [
    "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    "abcdefghijklmnopqrstuvwxyz",
    "0123456789 .,:;!?\u{a1}\u{bf}'\"\u{2018}\u{2019}\u{201c}\u{201d}\u{ab}\u{bb}-\u{2013}\u{2014}()[]{}/&@#%*+=<>$\u{20ac}\u{a3}",
];
/// The one-page sheet's characters of the right-to-left scripts, for a sheet whose sample reads
/// right to left: the Arabic letters with the Persian and Urdu ones, a space apart so they show
/// their own forms rather than join; the Arabic-Indic digits; the Hebrew letters.
const RTL_CHARACTER_ROWS: [&str; 3] = [
    "\u{627} \u{628} \u{67e} \u{62a} \u{62b} \u{62c} \u{686} \u{62d} \u{62e} \u{62f} \u{630} \u{631} \u{632} \u{698} \u{633} \u{634} \u{635} \u{636} \u{637} \u{638} \u{639} \u{63a} \u{641} \u{642} \u{643} \u{6a9} \u{6af} \u{644} \u{645} \u{646} \u{647} \u{648} \u{64a} \u{6cc}",
    "\u{660}\u{661}\u{662}\u{663}\u{664}\u{665}\u{666}\u{667}\u{668}\u{669}",
    "\u{5d0}\u{5d1}\u{5d2}\u{5d3}\u{5d4}\u{5d5}\u{5d6}\u{5d7}\u{5d8}\u{5d9}\u{5da}\u{5db}\u{5dc}\u{5dd}\u{5de}\u{5df}\u{5e0}\u{5e1}\u{5e2}\u{5e3}\u{5e4}\u{5e5}\u{5e6}\u{5e7}\u{5e8}\u{5e9}\u{5ea}",
];
/// The running text: the printers' placeholder, which reads as text without being read.
const LOREM: [&str; 5] = [
    "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat.",
    "Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur. Excepteur sint occaecat cupidatat non proident, sunt in culpa qui officia deserunt mollit anim id est laborum.",
    "Sed ut perspiciatis unde omnis iste natus error sit voluptatem accusantium doloremque laudantium, totam rem aperiam, eaque ipsa quae ab illo inventore veritatis et quasi architecto beatae vitae dicta sunt explicabo.",
    "Nemo enim ipsam voluptatem quia voluptas sit aspernatur aut odit aut fugit, sed quia consequuntur magni dolores eos qui ratione voluptatem sequi nesciunt. Neque porro quisquam est, qui dolorem ipsum quia dolor sit amet.",
    "Ut enim ad minima veniam, quis nostrum exercitationem ullam corporis suscipit laboriosam, nisi ut aliquid ex ea commodi consequatur. Quis autem vel eum iure reprehenderit qui in ea voluptate velit esse quam nihil molestiae consequatur.",
];

/// The facts of a font's `name` table: its designer, foundry and version, as the sheets write them.
fn credits(face: &Face, words: &LibraryWords) -> Vec<String> {
    let Some(font) = face.parsed() else { return Vec::new() };
    let text = |id: StringId| font.localized_strings(id).english_or_first().map(|s| s.to_string().trim().to_owned()).filter(|s| !s.is_empty());
    let mut parts = Vec::new();
    if let Some(name) = text(StringId::DESIGNER) {
        parts.push(words.print_designer.fill(&[("name", &name)]));
    }
    if let Some(name) = text(StringId::MANUFACTURER) {
        parts.push(words.print_foundry.fill(&[("name", &name)]));
    }
    if let Some(version) = text(StringId::VERSION_STRING) {
        // What follows a semicolon is the build's own notes.
        let version = version.split(';').next().unwrap_or_default();
        let version = version.strip_prefix("Version ").unwrap_or(version).trim().to_owned();
        if !version.is_empty() {
            parts.push(words.print_version.fill(&[("version", &version)]));
        }
    }
    parts
}

impl Layout {
    /// A section's heading at `y`: its name in the accent, then a rule to the right margin. Returns
    /// where the section's content starts.
    fn section(&mut self, y: f32, name: &str, accent: Rgb, outline: Rgb) -> f32 {
        let label = self.label;
        let baseline = y + self.faces[label].above(HEADING_SIZE);
        let text = name.to_uppercase();
        self.line(label, HEADING_SIZE, baseline, MARGIN, &text, accent);
        let after = MARGIN + self.measure(Setting::of(label, HEADING_SIZE, &text), &text) + 8.0;
        if after < self.right() {
            self.put(Item::Rule { x0: after, x1: self.right(), y: baseline - HEADING_SIZE * 0.3, color: outline, width: RULE_WIDTH });
        }
        y + self.heading_height()
    }

    fn heading_height(&self) -> f32 {
        self.faces[self.label].line(HEADING_SIZE) + 4.0
    }
}

/// Lays out the one-page sheet of `style`. Whatever `look` asks for, it fits one page: the sample
/// text and the characters are measured first and cut to the page, the waterfall then takes its
/// sizes, smallest first, while they fit, and the running text fills the column beside the small
/// sizes, or the rest of the page when there are none.
fn page_layout(sheet: &Sheet, style: &FaceData, look: &PageLook) -> Result<Layout, Failure> {
    let name = title(&sheet.family, &style.style);
    let mut out = layout_for(sheet, vec![Face::load(style)?], name.clone());
    let (words, format, label) = (&sheet.words, &sheet.format, out.label);
    let options = &look.options;
    let accent = look.accent;
    let outline = on_paper(accent, 0.3);
    out.footer = Footer::Named(outline);
    let room = out.room();

    // The heading, as the glyph sheet's: the kind and the date, the name in the font itself when
    // it can draw it, the facts, and a strong rule.
    out.new_page();
    let mut y = MARGIN + out.faces[label].above(HEADING_SIZE);
    out.line(label, HEADING_SIZE, y, MARGIN, &words.print_sheet_heading.as_str().to_uppercase(), accent);
    if let Some(date) = &look.date {
        out.line_end(label, HEADING_SIZE, y, date, MUTED);
    }
    let title_face = if draws_all(&out.faces[0], &name) { 0 } else { label };
    y += out.faces[title_face].above(TITLE_SIZE) + 4.0;
    out.line(title_face, TITLE_SIZE, y, MARGIN, &name, INK);
    y += out.faces[label].line(9.0) + 8.0;
    let styles = look.styles.max(1) as u64;
    let mut facts = vec![style.style.clone(), words.styles.text(styles, &format.integer(styles)).to_string(), look.format.clone()];
    facts.extend(credits(&out.faces[0], words));
    facts.retain(|fact| !fact.trim().is_empty());
    out.line(label, 9.0, y, MARGIN, &facts.join(" \u{b7} "), MUTED);
    y += 12.0;
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: INK, width: TITLE_RULE_WIDTH });
    y += 18.0;
    let bottom = out.bottom();
    let heading = out.heading_height();

    // The sample text and the characters, cut to the page.
    let size = SheetPrefs::points(options.sample_size, 18.0);
    let sample = Setting::of(0, size, &look.sample);
    let mut sample_lines = if options.sample { out.wrap(sample, &look.sample, room) } else { Vec::new() };
    sample_lines.truncate(SAMPLE_LINES);
    let mut char_lines: Vec<(Setting, String)> = Vec::new();
    if options.characters
        && let Some(font) = out.faces[0].parsed()
    {
        let charmap = font.charmap();
        let latin = CHARACTER_ROWS.iter().map(|row| (Setting { rtl: false, ..sample }, row));
        let own = RTL_CHARACTER_ROWS.iter().filter(|_| sample.rtl).map(|row| (sample, row));
        for (set, row) in latin.chain(own) {
            let mapped: String = row.chars().filter(|c| *c == ' ' || charmap.map(*c).is_some()).collect();
            if !mapped.trim().is_empty() {
                char_lines.extend(out.wrap(set, mapped.trim(), room).into_iter().map(|line| (set, line)));
            }
        }
    }
    let step = out.faces[0].line(size);
    let samples_height = |lines: usize| if lines == 0 { 0.0 } else { heading + lines as f32 * step + SECTION_GAP };
    while y + samples_height(sample_lines.len() + char_lines.len()) > bottom {
        if char_lines.pop().is_none() && sample_lines.pop().is_none() {
            break;
        }
    }
    let samples = samples_height(sample_lines.len() + char_lines.len());

    // The waterfall: its sizes, smallest first, while they fit above the samples. With running
    // text, the small sizes take the left column and the text the right one.
    let running_size = SheetPrefs::points(options.running_size, 9.0);
    let column = (room - COLUMN_GAP) / 2.0;
    let sizes = if options.waterfall { options.sizes() } else { Vec::new() };
    let mut kept = Vec::new();
    let mut used = heading;
    for size in sizes {
        let step = out.faces[0].line(size);
        if y + used + step + SECTION_GAP + samples > bottom {
            break;
        }
        kept.push(size);
        used += step;
    }
    let paragraphs = if options.running { running_text(&out.faces[0], look) } else { Vec::new() };
    let beside = !paragraphs.is_empty() && kept.iter().any(|size| *size <= SMALL_SIZE);
    if !kept.is_empty() {
        y = out.section(y, words.print_waterfall.as_str(), accent, outline);
        let top = y;
        // A font that can't draw its own name shows the sample.
        let by_name = !options.waterfall_sample && draws_all(&out.faces[0], &name);
        for size in &kept {
            let width = if beside && *size <= SMALL_SIZE { column } else { room };
            let baseline = y + out.faces[0].above(*size);
            let points = size_text(format, *size);
            let named = format!("{name} {}", words.print_points.fill(&[("size", &points)]).replace(' ', ""));
            if by_name && draws_all(&out.faces[0], &named) && out.measure(Setting::of(0, *size, &named), &named) <= width {
                out.line_in(Setting::of(0, *size, &named), baseline, (MARGIN, width), &named, INK);
            } else {
                // The size beside the line, which reads the sample or as much of the name as fits.
                let text = if by_name { name.as_str() } else { look.sample.as_str() };
                let set = Setting::of(0, *size, text);
                let span = (MARGIN + SIZE_COLUMN, width - SIZE_COLUMN);
                let text = out.cut_words(set, text, span.1);
                out.line(label, 7.0, baseline, MARGIN, &points, MUTED);
                out.line_in(set, baseline, span, &text, INK);
            }
            y += out.faces[0].line(*size);
            if beside && *size <= SMALL_SIZE && kept.iter().all(|next| next <= size || *next > SMALL_SIZE) {
                // The running text beside the small sizes, as much of it as their height holds.
                let x = MARGIN + column + COLUMN_GAP;
                out.put(Item::Column { x: x - COLUMN_GAP / 2.0, y0: top, y1: y, color: RULE });
                running(&mut out, &paragraphs, running_size, (x, column), (top, y));
            }
        }
        y += SECTION_GAP;
    }

    // The sample text and the characters.
    if !sample_lines.is_empty() || !char_lines.is_empty() {
        y = out.section(y, words.print_sample_text.as_str(), accent, outline);
        for (set, line) in sample_lines.iter().map(|line| (sample, line)).chain(char_lines.iter().map(|(set, line)| (*set, line))) {
            out.line_in(set, y + out.faces[0].above(size), (MARGIN, room), line, INK);
            y += step;
        }
        y += SECTION_GAP;
    }

    // Without small sizes to stand beside, the running text takes the rest of the page.
    if !paragraphs.is_empty() && !beside && y + heading + out.faces[0].line(running_size) <= bottom {
        let top = out.section(y, words.print_running_text.as_str(), accent, outline);
        running(&mut out, &paragraphs, running_size, (MARGIN, room), (top, bottom));
    }
    Ok(out)
}

/// The size every member of a printed comparison is set in, in points: the same on paper for each,
/// so the faces compare at a reading size.
pub const COMPARE_SIZE: f32 = 12.0;
/// The columns and rows of a printed comparison's grid: room for the comparison's most members.
const COMPARE_COLUMNS: usize = 2;
const COMPARE_ROWS: usize = 3;
/// The most members a printed comparison holds: its grid's tiles.
const MOST_COMPARED: usize = COMPARE_COLUMNS * COMPARE_ROWS;
/// The room inside a comparison tile's outline.
const TILE_PAD: f32 = 10.0;
/// The most times a tile doubles its text to fill itself: thousands of repeats, past what a tile
/// holds of any text wide enough to see.
const MOST_DOUBLINGS: usize = 12;

/// Lays out the comparison: the heading as the one-page sheet's, then a grid of two columns and
/// three rows filling the rest of the page. The members take its tiles in order, left to right and
/// top to bottom, and the tiles past the last member stay empty. Each tile names its member and
/// reads its text at [`COMPARE_SIZE`], repeated until the tile is full. A member whose font can't
/// be read is left out and named in [`Layout::left_out`]; with none left the sheet fails.
fn compare_layout(sheet: &Sheet, members: &[Compared], look: &GlyphLook) -> Result<Layout, Failure> {
    let (mut drawn, mut faces, mut left_out) = (Vec::new(), Vec::new(), Vec::new());
    for member in members.iter().take(MOST_COMPARED) {
        match member.face.as_ref().and_then(|face| Face::load(face).ok()) {
            Some(face) => {
                drawn.push(member);
                faces.push(face);
            }
            None => left_out.push(member.family.clone()),
        }
    }
    if drawn.is_empty() {
        return Err(Failure::Font(left_out.join(", ")));
    }
    let names: Vec<&str> = drawn.iter().map(|member| member.family.as_str()).collect();
    let mut out = layout_for(sheet, faces, sheet.words.print_compare_name.fill(&[("families", &names.join(", "))]));
    out.left_out = left_out;
    let (words, format, label) = (&sheet.words, &sheet.format, out.label);
    let accent = look.accent;
    let outline = on_paper(accent, 0.3);
    out.footer = Footer::Named(outline);

    out.new_page();
    let mut y = MARGIN + out.faces[label].above(HEADING_SIZE);
    out.line(label, HEADING_SIZE, y, MARGIN, &words.print_compare_heading.as_str().to_uppercase(), accent);
    if let Some(date) = &look.date {
        out.line_end(label, HEADING_SIZE, y, date, MUTED);
    }
    y += out.faces[label].above(TITLE_SIZE) + 4.0;
    // The members are named on the line under the title, which a long list of names would overrun.
    out.line(label, TITLE_SIZE, y, MARGIN, words.comparison.as_str(), INK);
    y += out.faces[label].line(9.0) + 8.0;
    let points = words.print_points.fill(&[("size", &size_text(format, COMPARE_SIZE))]);
    // The size comes first, as a long list of names is cut at the line's end.
    let facts: Vec<&str> = [points.as_str()].into_iter().chain(names).collect();
    out.line(label, 9.0, y, MARGIN, &facts.join(" \u{b7} "), MUTED);
    y += 12.0;
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: INK, width: TITLE_RULE_WIDTH });
    y += 18.0;

    let (columns, rows) = (COMPARE_COLUMNS as f32, COMPARE_ROWS as f32);
    let width = (out.room() - (columns - 1.0) * COLUMN_GAP) / columns;
    let height = ((out.bottom() - y) - (rows - 1.0) * COLUMN_GAP) / rows;
    for (at, member) in drawn.into_iter().enumerate() {
        let left = MARGIN + (at % COMPARE_COLUMNS) as f32 * (width + COLUMN_GAP);
        let top = y + (at / COMPARE_COLUMNS) as f32 * (height + COLUMN_GAP);
        out.put(Item::Frame { x: left, y: top, w: width, h: height, color: outline });
        let (x, room, bottom) = (left + TILE_PAD, width - 2.0 * TILE_PAD, top + height - TILE_PAD);

        // The member's name, and its style and credits under it.
        let mut baseline = top + TILE_PAD + out.faces[label].above(9.0);
        out.line_in(Setting::of(label, 9.0, &member.family), baseline, (x, room), &member.family, INK);
        baseline += out.faces[label].line(7.0) + 2.0;
        let mut about: Vec<String> = member.face.iter().map(|face| face.style.clone()).collect();
        about.extend(credits(&out.faces[at], words));
        about.retain(|part| !part.trim().is_empty());
        let about = about.join(" \u{b7} ");
        out.line_in(Setting::of(label, 7.0, &about), baseline, (x, room), &about, MUTED);
        baseline += 6.0;
        out.put(Item::Rule { x0: x, x1: x + room, y: baseline, color: outline, width: RULE_WIDTH });

        // The text, as many whole lines as the tile holds.
        let step = out.faces[at].line(COMPARE_SIZE);
        let start = baseline + 6.0;
        let fits = ((bottom - start) / step).floor().max(0.0) as usize;
        let text = member.text.trim();
        if fits == 0 || text.is_empty() {
            continue;
        }
        let set = Setting::of(at, COMPARE_SIZE, text);
        let mut filled = text.to_owned();
        let mut lines = out.wrap(set, &filled, room);
        // Twice as long each time, until it is longer than the tile; a text without a width never is.
        let doublings = if out.measure(set, text) > 0.0 { MOST_DOUBLINGS } else { 0 };
        for _ in 0..doublings {
            if lines.len() > fits {
                break;
            }
            filled = format!("{filled} {filled}");
            lines = out.wrap(set, &filled, room);
        }
        for (row, line) in lines.iter().take(fits).enumerate() {
            let baseline = start + row as f32 * step + out.faces[at].above(COMPARE_SIZE);
            out.line_in(set, baseline, (x, room), line, INK);
        }
    }
    Ok(out)
}

/// The paragraphs of a one-page sheet's running text in `face`: the placeholder where the sample
/// reads left to right and the face draws the placeholder's letters. Otherwise the sample repeated,
/// as a font for another script is read in its own; the family's own sample where the face draws
/// that one and not the sample. Empty without a sample.
fn running_text(face: &Face, look: &PageLook) -> Vec<String> {
    let count = usize::from(look.options.paragraph_count());
    if !reads_rtl(&look.sample) && LOREM.iter().all(|paragraph| draws_letters(face, paragraph)) {
        return LOREM.iter().take(count).map(|paragraph| (*paragraph).to_owned()).collect();
    }
    let text = if draws_letters(face, &look.own) && !draws_letters(face, &look.sample) { &look.own } else { &look.sample };
    if text.trim().is_empty() { Vec::new() } else { vec![[text.trim(); 4].join(" "); count] }
}

/// Draws the running text `paragraphs` at `size`, `width` wide from `x`, from `top` down to
/// `bottom`: as many of their lines as fit, a half line between paragraphs. A paragraph that reads
/// right to left is set from the right.
fn running(out: &mut Layout, paragraphs: &[String], size: f32, (x, width): (f32, f32), (top, bottom): (f32, f32)) {
    let step = out.faces[0].line(size);
    let mut y = top;
    for paragraph in paragraphs {
        let set = Setting::of(0, size, paragraph);
        for line in out.wrap(set, paragraph, width) {
            if y + step > bottom {
                return;
            }
            out.line_in(set, y + out.faces[0].above(size), (x, width), &line, INK);
            y += step;
        }
        y += step / 2.0;
    }
}

/// The characters `chars`, in code point order, as sections: each Unicode block's run of them
/// under its name, then those in no block under `other`. Each section holds the characters'
/// places in `chars`. Block names are Unicode's own and stay in English, as code point names do.
fn sections(chars: impl Iterator<Item = char>, other: &str) -> Vec<(String, Vec<usize>)> {
    let mut sections: Vec<(String, Vec<usize>)> = Vec::new();
    let mut outside = Vec::new();
    for (at, c) in chars.enumerate() {
        let Some(block) = unicode_blocks::find_unicode_block(c) else {
            outside.push(at);
            continue;
        };
        match sections.last_mut() {
            Some((name, ats)) if name == block.name() => ats.push(at),
            _ => sections.push((block.name().to_owned(), vec![at])),
        }
    }
    if !outside.is_empty() {
        sections.push((other.to_owned(), outside));
    }
    sections
}

/// The control box of glyph `gid`'s outline at `location` in font units, `[x_min, y_min, x_max,
/// y_max]` with y up: it holds the ink. None for a glyph without an outline, such as a bitmap or an
/// empty glyph.
fn ink(outlines: &OutlineGlyphCollection<'_>, gid: skrifa::GlyphId, location: LocationRef<'_>) -> Option<[f32; 4]> {
    let mut pen = ControlBoundsPen::new();
    outlines.get(gid)?.draw(DrawSettings::unhinted(Size::unscaled(), location), &mut pen).ok()?;
    let bounds = pen.bounding_box()?;
    Some([bounds.x_min, bounds.y_min, bounds.x_max, bounds.y_max])
}

/// A glyph's box in a cell, in points.
#[derive(Clone, Copy, Debug)]
struct Area {
    width: f32,
    height: f32,
}

/// Where a glyph is drawn in its box: its size, and its origin and baseline from the box's left
/// and top.
#[derive(Clone, Copy, Debug)]
struct Placed {
    size: f32,
    x: f32,
    baseline: f32,
}

impl Area {
    /// Places a glyph whose ink spans `ink` (`[x_min, y_min, x_max, y_max]` in ems, y up) at
    /// `size`, centred across the box. It sits on the baseline the glyphs share, `shared` below
    /// the box's top, while its ink fits there; otherwise it is centred in the box, drawn smaller
    /// when it is wider or taller than the box.
    fn fit(self, ink: [f32; 4], size: f32, shared: f32) -> Placed {
        let [x_min, y_min, x_max, y_max] = ink;
        let (wide, tall) = (x_max - x_min, y_max - y_min);
        let fits = |scale: f32| wide * scale <= self.width && tall * scale <= self.height;
        let on_shared = fits(size) && y_max * size <= shared && shared - y_min * size <= self.height;
        let size = if fits(size) {
            size
        } else {
            let room = |have: f32, ink: f32| if ink > 0.0 { have / ink } else { f32::INFINITY };
            size.min(room(self.width, wide)).min(room(self.height, tall))
        };
        let baseline = if on_shared { shared } else { self.height / 2.0 + (y_max + y_min) / 2.0 * size };
        Placed { size, x: self.width / 2.0 - (x_min + x_max) / 2.0 * size, baseline }
    }
}

/// Whether `face` draws every character of `text` but its spaces.
fn draws_all(face: &Face, text: &str) -> bool {
    let Some(font) = face.parsed() else { return false };
    let charmap = font.charmap();
    text.chars().filter(|c| !c.is_whitespace()).all(|c| charmap.map(c).is_some())
}

/// Whether `face` draws every letter, digit and symbol of `text`, which has some; spaces, common
/// punctuation and format characters don't count.
fn draws_letters(face: &Face, text: &str) -> bool {
    let Some(font) = face.parsed() else { return false };
    let charmap = font.charmap();
    let letters = coverage::text_chars(text);
    !letters.is_empty() && letters.into_iter().all(|c| charmap.map(c).is_some())
}

#[cfg(test)]
mod tests {
    use craft::theme::variant::Tone;
    use epaint_default_fonts::{HACK_REGULAR, NOTO_EMOJI_REGULAR, UBUNTU_LIGHT};

    use super::*;
    use crate::library::print::{Done, Outcome, outcome_text};

    /// A line that reads right to left with Latin and digits in it is drawn as runs of one
    /// direction each, in the order the line shows them, so neither part comes out reversed.
    #[test]
    fn a_mixed_line_is_drawn_as_runs_of_one_direction_in_display_order() {
        let text = "\u{645}\u{631}\u{62d}\u{628}\u{627} Hello 123";
        let shown = runs(text, true);
        let latin = shown.iter().position(|(range, _)| text[range.clone()].contains("Hello")).expect("a run holds the Latin word");
        let arabic = shown.iter().position(|(range, _)| text[range.clone()].contains('\u{645}')).expect("a run holds the Arabic word");
        assert!(!shown[latin].1 && shown[arabic].1, "each part keeps its own direction: {shown:?}");
        assert!(latin < arabic, "in a right-to-left line the Latin part shows left of the Arabic one");
        let whole: usize = shown.iter().map(|(range, _)| range.len()).sum();
        assert_eq!(whole, text.len(), "the runs cover the line once");
        assert_eq!(runs("Hello", false).len(), 1, "a line of one direction is one run");
    }

    /// The lines of `layout` set in `face`, each with where it starts and ends.
    fn placed(layout: &Layout, face: usize) -> Vec<(String, f32, f32)> {
        let lines = layout.pages.iter().flatten().filter_map(|item| match item {
            Item::Text { face: at, size, rtl, x, text, .. } if *at == face => {
                Some((text.clone(), *x, *x + layout.faces[*at].width(text, *size, *rtl)))
            }
            _ => None,
        });
        lines.collect()
    }

    /// Every line of a paragraph that reads right to left ends at the right of its room, also one
    /// that starts with a Latin word or holds only Latin; and those of a Latin paragraph start at
    /// the left whatever they start with.
    #[test]
    fn the_lines_a_paragraph_wraps_into_keep_its_direction() {
        let arabic = "\u{645}\u{631}\u{62d}\u{628}\u{627}";
        let latin = "Hello, world of letters";
        let near = |a: f32, b: f32| (a - b).abs() < 0.1;
        for (sample, rtl) in
            [(format!("{arabic} {latin} {latin} {arabic} {latin}"), true), (format!("{latin} {arabic} {arabic} {arabic} {latin}"), false)]
        {
            let options = SheetPrefs { sample: true, sample_size: 60.0, waterfall: false, characters: false, ..SheetPrefs::default() };
            let look = PageLook { options, sample: sample.clone(), ..PageLook::default() };
            let mut sheet = sheet(Content::Page(face("Regular", HACK_REGULAR), look.clone()));
            sheet.label = Some(face("", HACK_REGULAR));
            let layout = page_layout(&sheet, &face("Regular", HACK_REGULAR), &look).expect("the sheet is laid out");
            let lines: Vec<_> = placed(&layout, 0).into_iter().skip(1).filter(|(text, ..)| sample.contains(text.as_str())).collect();
            assert!(lines.iter().any(|(text, ..)| reads_rtl(text) != rtl), "a line starts the other way: {lines:?}");
            for (text, left, right) in &lines {
                assert!(if rtl { near(*right, layout.right()) } else { near(*left, MARGIN) }, "{text:?} is set from its paragraph's side");
            }

            let member = Compared { family: "Hack".to_owned(), face: Some(face("Regular", HACK_REGULAR)), text: sample };
            let layout = compare_layout(&sheet, &[member], &GlyphLook::default()).expect("the comparison is laid out");
            let lines = placed(&layout, 0);
            assert!(lines.iter().any(|(text, ..)| reads_rtl(text) != rtl), "a line starts the other way: {lines:?}");
            let edge = |line: &(String, f32, f32)| if rtl { line.2 } else { line.1 };
            assert!(lines.iter().all(|line| near(edge(line), edge(&lines[0]))), "the tile's lines share the paragraph's side: {lines:?}");
        }
    }

    /// A label in a language that reads right to left stands where every other language's does: at
    /// its line's start, clear of the sample beside it and of the rule after a heading.
    #[test]
    fn right_to_left_interface_labels_keep_their_place() {
        let hebrew = |word: &str| craft::ui::runtime::env::Label::from(format!("\u{5e7}\u{5d5} {word}"));
        let mut sheet = sheet(specimen(vec![face("Regular", HACK_REGULAR)], false));
        sheet.label = Some(face("", HACK_REGULAR));
        sheet.words = LibraryWords {
            print_points: craft::i18n::WordTemplate::new("{size} \u{5e0}\u{5e7}\u{5f3}"),
            print_paragraph: hebrew("1"),
            print_characters: hebrew("2"),
            print_glyph_overview: hebrew("3"),
            print_sheet_heading: hebrew("4"),
            print_waterfall: hebrew("5"),
            print_sample_text: hebrew("6"),
            ..LibraryWords::default()
        };
        let style = face("Regular", HACK_REGULAR);
        let sample = crate::library::samples::RightToLeft::Hebrew.text();
        let look = PageLook { sample: sample.to_owned(), ..PageLook::default() };
        let layouts = [
            super::specimen(&sheet, std::slice::from_ref(&style), 0, false, sample, sample).expect("the specimen is laid out"),
            glyph_sheet(&sheet, &style, &GlyphLook::default()).expect("the glyph sheet is laid out"),
            page_layout(&sheet, &style, &look).expect("the sheet is laid out"),
        ];
        for layout in layouts {
            let labels: Vec<_> = placed(&layout, layout.label).into_iter().filter(|(text, ..)| text.contains('\u{5e7}')).collect();
            assert!(!labels.is_empty(), "the sheet has labels in the language");
            assert!(labels.iter().all(|(_, left, _)| (left - MARGIN).abs() < 0.1), "each starts at the margin: {labels:?}");
            let sizes = labels.iter().filter(|(text, ..)| text.contains('\u{5f3}') && !text.contains('\u{b7}'));
            assert!(sizes.clone().all(|(_, _, right)| *right <= MARGIN + SIZE_COLUMN), "a size stays in its column: {labels:?}");
            for item in layout.pages.iter().flatten() {
                let Item::Text { face, y: baseline, text, .. } = item else { continue };
                let Some((_, _, end)) = labels.iter().find(|(label, ..)| *face == layout.label && label == text) else { continue };
                let crossed = layout
                    .pages
                    .iter()
                    .flatten()
                    .any(|item| matches!(item, Item::Rule { x0, y, .. } if x0 < end && *y < *baseline && *y > baseline - HEADING_SIZE * 0.6));
                assert!(!crossed, "no rule runs through {text:?}");
            }
        }
    }

    /// Listed Arabic letters are kept from joining; Latin ones are left as they are.
    #[test]
    fn listed_right_to_left_letters_are_kept_apart() {
        let arabic = apart("\u{628}\u{62a}".chars());
        assert!(arabic.contains('\u{200c}'), "the letters are kept apart: {arabic:?}");
        assert_eq!(arabic.chars().filter(|c| *c != '\u{200c}').collect::<String>(), "\u{628}\u{62a}", "and none is lost");
        assert_eq!(apart("AB".chars()), "AB");
    }

    /// A tiny font of a few glyphs.
    const SLIDER: &[u8] = include_bytes!("../testdata/SliderTest-Variable.ttf");

    fn face(style: &str, data: &[u8]) -> FaceData {
        FaceData { style: style.to_owned(), data: Arc::from(data), index: 0, coords: Vec::new() }
    }

    fn sheet(content: Content) -> Sheet {
        Sheet { family: "Hack".to_owned(), content, paper: Paper::A4, label: None, words: LibraryWords::default(), format: Format::from_tag("en") }
    }

    fn specimen(faces: Vec<FaceData>, every_style: bool) -> Content {
        let sample = crate::library::samples::PANGRAM.to_owned();
        Content::Specimen { faces, shown: 0, every_style, sample: sample.clone(), paragraph: [sample.as_str(); 4].join(" ") }
    }

    fn pages(written: &Written) -> usize {
        craft::pdf::open_slice(&written.pdf, None).expect("the PDF opens").pages().len()
    }

    #[test]
    fn a_specimen_takes_one_page_and_every_style_of_a_large_family_takes_more() {
        let one = write(&sheet(specimen(vec![face("Regular", HACK_REGULAR)], false))).expect("the specimen is written");
        assert_eq!((one.pages, pages(&one)), (1, 1), "one style fits on one page");
        let styles: Vec<FaceData> = (0..24).map(|at| face(&format!("Style {at}"), HACK_REGULAR)).collect();
        let all = write(&sheet(specimen(styles, true))).expect("the family's specimen is written");
        assert!(pages(&all) > 1, "a family of many styles runs over more pages");
        assert_eq!(all.pages, pages(&all), "the footers count the pages the PDF has");
    }

    /// However long the sample, the first page holds the waterfall, the paragraph and the characters.
    #[test]
    fn a_long_sample_keeps_the_specimen_on_its_page() {
        let faces = [face("Regular", HACK_REGULAR)];
        for repeats in [1, 12, 40, 400] {
            let sample = [crate::library::samples::PANGRAM; 400][..repeats].join(" ");
            let paragraph = [sample.as_str(); 4].join(" ");
            let layout = super::specimen(&sheet(specimen(faces.to_vec(), false)), &faces, 0, false, &sample, &paragraph).expect("laid out");
            let bottom = layout.bottom();
            let mut sizes = Vec::new();
            for item in layout.pages.iter().flatten() {
                if let Item::Text { y, text, size, .. } = item {
                    assert!(*y <= bottom + 0.5, "{repeats} times: {text:?} runs below the page");
                    sizes.push(*size);
                }
            }
            assert!(sizes.contains(&WATERFALL[0]) && sizes.contains(&24.0), "{repeats} times: the waterfall keeps its room: {sizes:?}");
            assert!(placed(&layout, 0).iter().any(|(text, ..)| text.starts_with("!\"#")), "{repeats} times: the characters show");
        }
    }

    /// What a reader sees as one character stays whole where a word is broken over lines.
    #[test]
    fn a_long_word_breaks_between_whole_characters() {
        let technologist = "\u{1f469}\u{200d}\u{1f4bb}";
        let options = SheetPrefs { sample: true, sample_size: 60.0, waterfall: false, characters: false, running: false, ..SheetPrefs::default() };
        let look = PageLook { options, sample: technologist.repeat(30), ..PageLook::default() };
        let style = face("Regular", HACK_REGULAR);
        let lines = set_in_font(&page_layout(&sheet(Content::Page(style.clone(), look.clone())), &style, &look).expect("the sheet is laid out"));
        let lines: Vec<&String> = lines.iter().filter(|(size, _)| *size == 60.0).map(|(_, text)| text).collect();
        assert!(lines.len() > 1, "the word takes several lines: {lines:?}");
        assert!(lines.iter().all(|line| line.replace(technologist, "").is_empty()), "each line holds whole ones: {lines:?}");
    }

    #[test]
    fn a_glyph_sheet_has_more_pages_for_a_font_of_more_characters() {
        let small = write(&sheet(Content::Glyphs(face("Regular", SLIDER), GlyphLook::default()))).expect("the glyph sheet is written");
        let large = write(&sheet(Content::Glyphs(face("Regular", HACK_REGULAR), GlyphLook::default()))).expect("the glyph sheet is written");
        assert_eq!(pages(&small), 1, "a few characters fit on one page");
        assert!(pages(&large) > pages(&small), "a font of many characters takes more pages");
    }

    /// The heaviest, narrowest instance of the variable font.
    const CONDENSED_BLACK: [([u8; 4], f32); 2] = [(*b"wght", 900.0), (*b"wdth", 75.0)];

    #[test]
    fn a_glyph_sheet_measures_the_glyphs_at_the_instance_it_draws() {
        let at = |coords: &[([u8; 4], f32)]| {
            let style = FaceData { coords: coords.to_vec(), ..face("Regular", SLIDER) };
            let layout = glyph_sheet(&sheet(Content::Glyphs(style.clone(), GlyphLook::default())), &style, &GlyphLook::default());
            let layout = layout.expect("the glyph sheet is laid out");
            let glyphs = layout.pages.iter().flatten().filter_map(|item| match item {
                Item::Glyph { text, advance, x, .. } => {
                    assert!((advance - layout.faces[0].width(text, 1.0, false)).abs() < 0.01, "{text} takes the advance the shaper gives it");
                    Some((*advance, *x))
                }
                _ => None,
            });
            glyphs.collect::<Vec<_>>()
        };
        assert_ne!(at(&[]), at(&CONDENSED_BLACK), "the instance has its own widths");
    }

    #[test]
    fn larger_glyphs_take_more_pages_and_the_footers_count_them() {
        let at = |size: f32| {
            let look = GlyphLook { size, ..GlyphLook::default() };
            write(&sheet(Content::Glyphs(face("Regular", HACK_REGULAR), look))).expect("the glyph sheet is written")
        };
        let (small, large) = (at(8.0), at(36.0));
        assert!(pages(&large) > pages(&small), "bigger cells hold fewer glyphs a page");
        assert_eq!(large.pages, pages(&large), "the footers count the pages the PDF has");
    }

    /// The one-page sheet of Hack with `options`, laid out.
    fn page(options: SheetPrefs) -> Layout {
        let look = PageLook { options, sample: crate::library::samples::PANGRAM.to_owned(), ..PageLook::default() };
        page_layout(&sheet(Content::Page(face("Regular", HACK_REGULAR), look.clone())), &face("Regular", HACK_REGULAR), &look)
            .expect("the sheet is laid out")
    }

    /// The sizes the sheet's own font is set in below the heading, each with what it reads.
    fn set_in_font(layout: &Layout) -> Vec<(f32, String)> {
        let below = layout
            .pages
            .iter()
            .flatten()
            .find_map(|item| match item {
                Item::Rule { y, width, .. } if *width == TITLE_RULE_WIDTH => Some(*y),
                _ => None,
            })
            .expect("the heading ends in a rule");
        layout
            .pages
            .iter()
            .flatten()
            .filter_map(|item| match item {
                Item::Text { face: 0, size, text, y, .. } if *y > below => Some((*size, text.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_one_page_sheet_stays_on_one_page_whatever_it_is_asked_to_hold() {
        let crowded = SheetPrefs {
            sizes: (1..=40).map(|at| at as f32 * 5.0).collect(),
            sample: true,
            sample_size: 120.0,
            paragraphs: 5,
            running_size: 4.0,
            ..SheetPrefs::default()
        };
        let written = write(&sheet(Content::Page(
            face("Regular", HACK_REGULAR),
            PageLook { options: crowded.clone(), sample: crate::library::samples::PANGRAM.to_owned(), ..PageLook::default() },
        )))
        .expect("the sheet is written");
        assert_eq!((written.pages, pages(&written)), (1, 1), "a crowded sheet still takes one page");
        let layout = page(crowded);
        let bottom = layout.bottom();
        for item in layout.pages.iter().flatten() {
            if let Item::Text { y, size, .. } = item {
                assert!(*y <= bottom + 0.5, "a line at {size} pt runs below the page's text area");
            }
        }
        let shown: Vec<f32> = set_in_font(&layout).iter().map(|(size, _)| *size).collect();
        assert!(shown.contains(&5.0) && !shown.contains(&200.0), "the waterfall keeps its small sizes and drops the ones that don't fit");
    }

    #[test]
    fn the_sheet_shows_what_its_options_ask_for() {
        let sizes = vec![7.0, 31.0];
        let on = set_in_font(&page(SheetPrefs {
            sizes: sizes.clone(),
            waterfall_sample: false,
            sample: false,
            characters: false,
            running: false,
            ..SheetPrefs::default()
        }));
        for size in &sizes {
            assert!(on.iter().any(|(at, text)| at == size && text.contains("Hack")), "the waterfall names the font at {size} pt");
        }
        let off =
            set_in_font(&page(SheetPrefs { waterfall: false, sizes, sample: false, characters: false, running: false, ..SheetPrefs::default() }));
        assert!(off.is_empty(), "with everything off the page has nothing below its heading: {off:?}");

        let running =
            set_in_font(&page(SheetPrefs { waterfall: false, sample: false, characters: false, running_size: 9.5, ..SheetPrefs::default() }));
        assert!(running.iter().any(|(size, text)| *size == 9.5 && text.contains("Lorem")), "the running text is set at its size");
        let more = set_in_font(&page(SheetPrefs {
            waterfall: false,
            sample: false,
            characters: false,
            paragraphs: 5,
            running_size: 9.5,
            ..SheetPrefs::default()
        }));
        assert!(more.len() > running.len(), "more paragraphs take more lines");

        let sample = set_in_font(&page(SheetPrefs {
            waterfall: false,
            sample: true,
            sample_size: 21.0,
            characters: true,
            running: false,
            ..SheetPrefs::default()
        }));
        assert!(sample.iter().any(|(size, text)| *size == 21.0 && text.contains("quick")), "the sample text is set at its size");
        assert!(sample.iter().any(|(size, text)| *size == 21.0 && text.contains("ABC")), "the characters are set at the sample's size");
    }

    /// A font without the letters of its own name or of the placeholder shows its sample instead,
    /// and reads its own sample where it can't draw the typed one either.
    #[test]
    fn a_font_that_lacks_the_placeholder_s_letters_reads_its_sample() {
        let style = face("Regular", NOTO_EMOJI_REGULAR);
        let own = "\u{2600}\u{2601}\u{2660}\u{2663}";
        for sample in [own, "\u{416}\u{416}\u{416}"] {
            let options = SheetPrefs { sizes: vec![8.0, 30.0], waterfall_sample: false, characters: false, ..SheetPrefs::default() };
            let look = PageLook { options, sample: sample.to_owned(), own: own.to_owned(), ..PageLook::default() };
            let mut sheet = sheet(Content::Page(style.clone(), look.clone()));
            sheet.label = Some(face("", HACK_REGULAR));
            let shown = set_in_font(&page_layout(&sheet, &style, &look).expect("the sheet is laid out"));
            assert!(shown.iter().any(|(size, text)| *size == 30.0 && text == sample), "the waterfall shows the sample: {shown:?}");
            assert!(shown.iter().all(|(_, text)| !text.contains("Hack") && !text.contains("Lorem")), "no name or placeholder: {shown:?}");
            assert!(shown.iter().any(|(size, text)| *size == 9.0 && text.contains(own)), "the running text is one the font draws: {shown:?}");
        }
    }

    /// Running text too large for a line beside the small sizes takes the page's width under them.
    #[test]
    fn running_text_with_no_room_beside_the_small_sizes_stands_under_them() {
        let options = SheetPrefs { sizes: vec![6.0, 8.0], running_size: 40.0, sample: false, characters: false, ..SheetPrefs::default() };
        let shown = set_in_font(&page(options));
        assert!(shown.iter().any(|(size, text)| *size == 40.0 && text.contains("Lorem")), "the running text shows: {shown:?}");
    }

    #[test]
    fn a_size_between_two_points_is_labelled_as_it_is() {
        for waterfall_sample in [true, false] {
            let layout =
                page(SheetPrefs { sizes: vec![10.5], waterfall_sample, sample: false, characters: false, running: false, ..SheetPrefs::default() });
            assert!(placed(&layout, 0).iter().any(|(text, ..)| text.contains("10.5")), "the waterfall says 10.5: {:?}", placed(&layout, 0));
        }
    }

    #[test]
    fn small_sizes_share_their_rows_with_the_running_text() {
        let layout = page(SheetPrefs { sizes: vec![8.0, 10.0], sample: false, characters: false, ..SheetPrefs::default() });
        let x_of = |wanted: &str| {
            layout.pages.iter().flatten().find_map(|item| match item {
                Item::Text { face: 0, x, text, .. } if text.contains(wanted) => Some(*x),
                _ => None,
            })
        };
        let (line, lorem) = (x_of("quick").expect("a waterfall line"), x_of("Lorem").expect("the running text"));
        assert!(lorem > line + 100.0, "the running text stands in its own column right of the small sizes");
        assert!(layout.pages.iter().flatten().any(|item| matches!(item, Item::Column { .. })), "a rule parts the columns");
    }

    #[test]
    fn a_pale_accent_prints_dark_gray_and_a_deep_one_as_itself() {
        let deep = [40, 60, 160];
        assert_eq!(paper_accent(deep), deep, "a deep accent reads on white paper");
        assert_ne!(paper_accent([250, 230, 120]), [250, 230, 120], "a pale accent would not read on white paper");
    }

    /// Characters that draw nothing stay out of the specimen's list; a direction override would
    /// turn the rest of its line round.
    #[test]
    fn characters_without_a_shape_stay_out_of_the_list() {
        for c in ['\u{61c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}', '\u{200d}', '\u{301}', '\n', ' '] {
            assert!(!shows_alone(c), "{c:?}");
        }
        for c in ['A', '\u{5d0}', '\u{627}', '\u{2014}', '\u{1f600}'] {
            assert!(shows_alone(c), "{c:?}");
        }
    }

    #[test]
    fn characters_in_no_block_share_one_section_after_the_blocks() {
        // U+2FE0 and U+2FFFD lie between blocks; the others are in blocks.
        let chars = ['A', 'B', '\u{2FE0}', '\u{3042}', '\u{1F600}', '\u{2FFFD}'];
        let sections = sections(chars.into_iter(), "Other");
        let others: Vec<usize> = sections.iter().enumerate().filter(|(_, (name, _))| name == "Other").map(|(at, _)| at).collect();
        assert_eq!(others, [sections.len() - 1], "one section of characters in no block, after the blocks");
        assert_eq!(sections[sections.len() - 1].1, [2, 5], "it holds every character in no block");
        let mut names: Vec<&str> = sections.iter().map(|(name, _)| name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), sections.len(), "each block is one section");
    }

    #[test]
    fn a_glyph_stays_inside_its_box() {
        let area = Area { width: 20.0, height: 14.0 };
        let (size, shared) = (10.0, 11.0);
        let inside = |ink: [f32; 4]| {
            let placed = area.fit(ink, size, shared);
            let [x_min, y_min, x_max, y_max] = ink.map(|em| em * placed.size);
            let (left, right) = (placed.x + x_min, placed.x + x_max);
            let (top, bottom) = (placed.baseline - y_max, placed.baseline - y_min);
            assert!(left >= 0.0 && right <= area.width && top >= 0.0 && bottom <= area.height, "{ink:?} drawn inside its box: {placed:?}");
            placed
        };
        let plain = inside([0.05, 0.0, 0.6, 0.7]);
        assert!(plain.size == size && plain.baseline == shared, "a glyph that fits keeps its size and the shared baseline");
        assert!(inside([0.0, -0.2, 0.6, 1.8]).size < size, "a glyph taller than its box is drawn smaller");
        assert!(inside([0.0, 0.0, 2.6, 0.7]).size < size, "a glyph wider than its box is drawn smaller");
        inside([0.0, -0.6, 0.5, 0.5]);
        inside([-0.3, 0.6, -0.05, 0.8]);
    }

    /// The comparison of `count` members of Hack, laid out.
    fn comparison(count: usize) -> Layout {
        let members: Vec<Compared> = (0..count)
            .map(|at| Compared {
                family: format!("Family {at}"),
                face: Some(face("Regular", HACK_REGULAR)),
                text: crate::library::samples::PANGRAM.to_owned(),
            })
            .collect();
        let look = GlyphLook::default();
        let mut sheet = sheet(Content::Compare(Vec::new(), look.clone()));
        sheet.label = Some(face("", HACK_REGULAR));
        compare_layout(&sheet, &members, &look).expect("the comparison is laid out")
    }

    #[test]
    fn a_comparison_is_one_page_of_a_tile_per_member_each_filled_with_its_text_at_one_size() {
        for count in 1..=MOST_COMPARED + 2 {
            let layout = comparison(count);
            assert_eq!(layout.pages.len(), 1, "{count} members fit on one page");
            let tiles: Vec<(f32, f32, f32, f32)> = layout
                .pages
                .iter()
                .flatten()
                .filter_map(|item| match item {
                    Item::Frame { x, y, w, h, .. } => Some((*x, *y, *w, *h)),
                    _ => None,
                })
                .collect();
            assert_eq!(tiles.len(), count.min(MOST_COMPARED), "a tile for each member, and no more than the grid holds");
            assert!(tiles.windows(2).all(|pair| pair[0].2 == pair[1].2 && pair[0].3 == pair[1].3), "the tiles are equal");
            let set: Vec<(usize, f32, f32, f32)> = layout
                .pages
                .iter()
                .flatten()
                .filter_map(|item| match item {
                    Item::Text { face, size, x, y, .. } if *face < tiles.len() => Some((*face, *size, *x, *y)),
                    _ => None,
                })
                .collect();
            for (at, tile) in tiles.iter().enumerate() {
                let lines: Vec<_> = set.iter().filter(|(face, ..)| *face == at).collect();
                assert!(lines.len() > 2, "member {at}'s text is repeated to fill its tile");
                assert!(lines.iter().all(|(_, size, ..)| *size == COMPARE_SIZE), "every member is set at the one size");
                assert!(
                    lines.iter().all(|(_, _, x, y)| *x >= tile.0 && *x < tile.0 + tile.2 && *y > tile.1 && *y < tile.1 + tile.3),
                    "member {at}'s text stays in its own tile"
                );
            }
        }
        let (one, six) = (comparison(1), comparison(MOST_COMPARED));
        let frame = |layout: &Layout| {
            layout.pages.iter().flatten().find_map(|item| match item {
                Item::Frame { w, h, .. } => Some((*w, *h)),
                _ => None,
            })
        };
        assert_eq!(frame(&one), frame(&six), "the grid is fixed: one member takes the first tile, not the page");
    }
    /// A short text fills its tile as a long one does, on either paper.
    #[test]
    fn a_short_text_fills_its_tile() {
        for paper in Paper::ALL {
            let mut sheet = sheet(Content::Compare(Vec::new(), GlyphLook::default()));
            sheet.label = Some(face("", HACK_REGULAR));
            sheet.paper = paper;
            let lines = |text: &str| {
                let member = Compared { family: "Hack".to_owned(), face: Some(face("Regular", HACK_REGULAR)), text: text.to_owned() };
                placed(&compare_layout(&sheet, &[member], &GlyphLook::default()).expect("the comparison is laid out"), 0).len()
            };
            assert_eq!(lines("i"), lines(crate::library::samples::PANGRAM), "every line the tile holds");
        }
    }

    #[test]
    fn a_member_whose_font_can_t_be_read_is_left_out_and_with_none_left_the_comparison_fails() {
        let member = |family: &str, face: Option<FaceData>| Compared { family: family.to_owned(), face, text: "Text".to_owned() };
        let unread = || vec![member("Gone", None), member("Broken", Some(face("Regular", b"not a font")))];
        let content = |members| sheet(Content::Compare(members, GlyphLook::default()));
        let mut members = unread();
        members.push(member("Hack", Some(face("Regular", HACK_REGULAR))));
        let layout = compare_layout(&content(Vec::new()), &members, &GlyphLook::default()).expect("the others are laid out");
        assert_eq!(layout.pages.iter().flatten().filter(|item| matches!(item, Item::Frame { .. })).count(), 1, "one tile");
        assert!(layout.title.contains("Hack") && !layout.title.contains("Gone"), "the sheet names what it shows: {}", layout.title);
        assert!(placed(&layout, 0).iter().all(|(text, ..)| !text.contains("Gone") && !text.contains("Broken")), "and only that");

        let written = write(&content(members)).expect("the others are written");
        let done = Ok(Done::Saved("Comparison.pdf".into()));
        let (said, tone) = outcome_text(&Outcome { pages: written.pages, left_out: written.left_out, done }, &LibraryWords::default());
        assert!(said.contains("Gone") && said.contains("Broken") && !said.contains("Hack"), "the notice names those left out: {said}");
        assert_eq!(tone, Tone::Warn, "and is a warning");

        let Err(Failure::Font(named)) = write(&content(unread())) else { panic!("with nothing to compare the sheet fails") };
        assert!(named.contains("Gone") && named.contains("Broken"), "the failure names the families: {named}");
    }

    /// `font` with its table `tag` under a name no reader looks for.
    fn without_table(font: &[u8], tag: &[u8; 4]) -> Vec<u8> {
        let mut damaged = font.to_vec();
        let count = usize::from(u16::from_be_bytes([damaged[4], damaged[5]]));
        let at = (0..count).map(|n| 12 + n * 16).find(|&at| &damaged[at..at + 4] == tag).expect("the font has the table");
        damaged[at + 3] = b'?';
        damaged
    }

    /// A damaged font never fails the others of a comparison, and fails a sheet of its own as a font
    /// that can't be read, whichever table it lacks and whenever that shows.
    #[test]
    fn a_damaged_font_is_left_out_of_a_comparison_and_named_by_a_sheet_of_its_own() {
        for tag in [b"head", b"hhea", b"hmtx", b"maxp", b"loca", b"glyf", b"cmap", b"name", b"post", b"OS/2"] {
            let table = String::from_utf8_lossy(tag);
            let damaged = face("Damaged", &without_table(HACK_REGULAR, tag));
            let member = |family: &str, face: FaceData| Compared { family: family.to_owned(), face: Some(face), text: "Text".to_owned() };
            let members = vec![member("Broken", damaged.clone()), member("Ubuntu", face("Light", UBUNTU_LIGHT))];
            let mut compared = sheet(Content::Compare(members, GlyphLook::default()));
            compared.label = Some(face("", UBUNTU_LIGHT));
            let written = write(&compared).unwrap_or_else(|e| panic!("without {table}: the other member is written: {e:?}"));
            assert!(!written.left_out.contains(&"Ubuntu".to_owned()), "without {table}: the whole font stays");
            if tag == b"loca" {
                assert!(Face::load(&damaged).is_ok(), "a font without loca opens");
                assert_eq!(written.left_out, ["Broken"], "and is left out as it can't be embedded");
            }
            let look = PageLook { sample: "Text".to_owned(), ..PageLook::default() };
            for content in [
                specimen(vec![damaged.clone()], false),
                specimen(vec![face("Regular", HACK_REGULAR), damaged.clone()], true),
                Content::Glyphs(damaged.clone(), GlyphLook::default()),
                Content::Page(damaged.clone(), look.clone()),
            ] {
                let mut alone = sheet(content);
                alone.label = Some(face("", UBUNTU_LIGHT));
                match write(&alone) {
                    Ok(_) => assert_ne!(tag, b"loca", "a font without loca can't be embedded"),
                    Err(failure) => assert_eq!(failure, Failure::Font("Damaged".to_owned()), "without {table}: the style is named"),
                }
            }
        }
    }

    /// A family whose name the interface's face can't draw is named in its own.
    #[test]
    fn a_name_the_label_face_lacks_is_set_in_the_member_s_own() {
        let member = Compared { family: "Hack".to_owned(), face: Some(face("Regular", HACK_REGULAR)), text: "Text".to_owned() };
        let mut sheet = sheet(Content::Compare(Vec::new(), GlyphLook::default()));
        sheet.label = Some(face("", NOTO_EMOJI_REGULAR));
        let layout = compare_layout(&sheet, &[member], &GlyphLook::default()).expect("the comparison is laid out");
        assert!(placed(&layout, 0).iter().any(|(text, ..)| text == "Hack"), "{:?}", placed(&layout, 0));
    }

    /// The tile's name and the line of names under the title end in an ellipsis where they are cut.
    #[test]
    fn a_long_name_in_a_comparison_ends_in_an_ellipsis() {
        let long = "Quite a Long Name for a Family ".repeat(8);
        let member = Compared { family: long.trim().to_owned(), face: Some(face("Regular", HACK_REGULAR)), text: "Text".to_owned() };
        let mut sheet = sheet(Content::Compare(Vec::new(), GlyphLook::default()));
        sheet.label = Some(face("", HACK_REGULAR));
        let layout = compare_layout(&sheet, &[member], &GlyphLook::default()).expect("the comparison is laid out");
        let names: Vec<_> = placed(&layout, layout.label).into_iter().filter(|(text, ..)| text.contains("Quite a Long")).collect();
        assert_eq!(names.len(), 2, "the name shows twice: {names:?}");
        assert!(names.iter().all(|(text, _, right)| text.ends_with('\u{2026}') && *right <= layout.right() + 0.1), "{names:?}");
    }

    /// A line break in a font's own names reads as a space, so its facts stay one line.
    #[test]
    fn the_facts_read_a_font_s_names_on_one_line() {
        let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
        let (plain, broken) = (utf16("Source Foundry"), utf16("Source\nFoundry"));
        let mut font = HACK_REGULAR.to_vec();
        let places: Vec<usize> = (0..font.len() - plain.len()).filter(|&at| font[at..].starts_with(&plain)).collect();
        assert!(!places.is_empty(), "Hack names its foundry");
        for at in places {
            font[at..at + broken.len()].copy_from_slice(&broken);
        }
        let named = credits(&Face::load(&face("Regular", &font)).expect("the font opens"), &LibraryWords::default());
        assert!(named.iter().any(|fact| fact.contains("Source Foundry")) && named.iter().all(|fact| !fact.contains('\n')), "{named:?}");
    }

    #[test]
    fn a_long_title_stops_short_of_what_ends_the_footer() {
        let mut layout = comparison(1);
        layout.title = "Comparison of a family with a long name, ".repeat(6);
        let footer = layout.footer(0, 1, &LibraryWords::default(), &Format::from_tag("en"));
        layout.pages = vec![footer];
        let texts = placed(&layout, layout.label);
        let (end, title) = (&texts[0], &texts[1]);
        assert!(end.0 == crate::NAME && title.0.starts_with("Comparison"), "{texts:?}");
        assert!(title.2 < end.1 && title.2 > layout.width / 2.0, "the title takes the room up to it: {texts:?}");
    }
    /// Writes sheets to look over to the folder `FONTCRAFT_SHEETS_DIR` names, and does nothing
    /// without it. Each font file in its folder `fonts` adds a sheet in that font's own script, named
    /// after the file, and one of mixed Arabic and Latin text where the font draws Arabic.
    #[test]
    fn sheets_to_look_over_are_written_to_the_folder_the_environment_names() {
        use crate::library::samples::{self, PANGRAM, RightToLeft, SENTENCES};

        let Some(folder) = std::env::var_os("FONTCRAFT_SHEETS_DIR").map(std::path::PathBuf::from) else { return };
        std::fs::create_dir_all(&folder).expect("the folder is made");
        let save = |name: &str, family: &str, paper: Paper, content: Content| {
            let sheet = Sheet { family: family.to_owned(), paper, label: Some(face("", UBUNTU_LIGHT)), ..sheet(content) };
            let written = write(&sheet).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            std::fs::write(folder.join(format!("{name}.pdf")), written.pdf).expect("the sheet is saved");
        };
        let accent = [40, 60, 160];
        let date = Some("22 December 2026".to_owned());
        let look = || GlyphLook { format: "TTF".to_owned(), accent, date: date.clone(), ..GlyphLook::default() };
        let page = |sample: &str, sample_size: f32, waterfall_sample: bool| {
            let sizes = vec![6.0, 8.0, 10.5, 14.0, 18.0, 24.0, 36.0];
            let options = SheetPrefs { sizes, sample: true, sample_size, waterfall_sample, ..SheetPrefs::default() };
            let (sample, own) = (sample.to_owned(), sample.to_owned());
            PageLook { options, own, sample, styles: 3, format: "TTF".to_owned(), accent, date: date.clone() }
        };
        let at = |style: &str, data: &[u8], coords: &[([u8; 4], f32)]| FaceData { coords: coords.to_vec(), ..face(style, data) };
        let bold = [(*b"wght", 700.0)];

        let two_lines = samples::one_line("First line of two\nand the second line");
        save("bold-page-a4", "Slider Test", Paper::A4, Content::Page(at("Bold", SLIDER, &bold), page(&two_lines, 18.0, false)));
        save("bold-page-letter", "Slider Test", Paper::Letter, Content::Page(at("Bold", SLIDER, &bold), page(&two_lines, 18.0, true)));
        save("condensed-black-glyphs", "Slider Test", Paper::A4, Content::Glyphs(at("Condensed Black", SLIDER, &CONDENSED_BLACK), look()));
        let faces = vec![at("Regular", SLIDER, &[]), at("Bold", SLIDER, &bold), at("Condensed Black", SLIDER, &CONDENSED_BLACK)];
        let (sample, paragraph) = (PANGRAM.to_owned(), SENTENCES[..4].join(" "));
        save("instances-specimen", "Slider Test", Paper::A4, Content::Specimen { faces, shown: 1, every_style: true, sample, paragraph });
        let symbols = page("\u{2600} \u{2601} \u{2660} \u{2663}", 18.0, false);
        save("symbols-page", "Noto Emoji", Paper::A4, Content::Page(face("Regular", NOTO_EMOJI_REGULAR), symbols));
        let mixed = [RightToLeft::ArabicLatin.text(); 2].join(" ");
        save("mixed-page", "Hack", Paper::A4, Content::Page(face("Regular", HACK_REGULAR), page(&mixed, 40.0, true)));
        for (name, paper) in [("comparison-a4", Paper::A4), ("comparison-letter", Paper::Letter)] {
            let texts = [PANGRAM, "Aa", mixed.as_str(), PANGRAM, "Aa", mixed.as_str()];
            let fonts = [HACK_REGULAR, UBUNTU_LIGHT, HACK_REGULAR, SLIDER, SLIDER, UBUNTU_LIGHT];
            let members = texts.into_iter().zip(fonts).enumerate().map(|(n, (text, font))| Compared {
                family: format!("A Family With Quite a Long Name {}", n + 1),
                face: Some(at("Bold", font, &bold)),
                text: text.to_owned(),
            });
            save(name, "Comparison", paper, Content::Compare(members.collect(), look()));
        }

        let Ok(more) = std::fs::read_dir(folder.join("fonts")) else { return };
        for path in more.filter_map(|entry| Some(entry.ok()?.path())) {
            let (Ok(data), Some(name)) = (std::fs::read(&path), path.file_stem().map(|stem| stem.to_string_lossy().into_owned())) else { continue };
            let style = at("Bold", &data, &bold);
            let Ok(loaded) = Face::load(&style) else { continue };
            let own = samples::SCRIPTS.into_iter().chain(["Zsye"]).filter_map(samples::for_script);
            let own = [PANGRAM].into_iter().chain(own).find(|text| draws_letters(&loaded, text)).unwrap_or(PANGRAM);
            save(&name, &name, Paper::A4, Content::Page(style.clone(), page(own, 18.0, false)));
            if draws_letters(&loaded, RightToLeft::Arabic.text()) {
                save(&format!("{name}-mixed"), &name, Paper::A4, Content::Page(style, page(&mixed, 40.0, true)));
            }
        }
    }
}
