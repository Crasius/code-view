//! Lays out the block tree with the app's type scale, spacing tokens and palette, close to how
//! Azure DevOps and GitHub render a pull request description. This module walks the blocks and
//! spaces them; each kind of block that is more than a line lives in its own module: paragraphs
//! (`paragraph`), lists (`list`), quotes (`quote`), code frames (`code`) and tables (`table`).
//! Every paragraph is one galley, its sections bottom-aligned; code spans and keys sit on the
//! prose baseline because `typeset` gives them the line height measured from both fonts that puts
//! them there, and `chips` paints their fills balanced around the letters.

pub(super) mod chips;
pub(super) mod code;
pub(super) mod links;
mod list;
mod overflow;
mod paragraph;
mod quote;
mod table;
pub(super) mod typeset;

use std::ops::Range;

use cv_base::theme::{Palette, style as tokens};
use egui::{Color32, Id, Sense, Stroke, TextWrapMode, Ui, pos2, vec2};

pub use self::list::{BULLETS, CHECKBOX_SIZE};
pub use self::quote::QUOTE_BAR_WIDTH;

use self::code::CodeFrame;
use self::list::{List, Numbering};
use self::paragraph::Paragraph;
use self::quote::Quote;
use self::table::Table;
use self::typeset::{Fill, Look, Typesetter};
use super::PublishedLinks;
use super::images::{self, Anchor, ImageBase};
use super::mermaid;
use super::parse::Block;

/// Heading sizes h1..h6: title, Azure DevOps' h2 (17 px), section, body, body, small.
pub const HEADING_SIZES: [f32; 6] = [
    tokens::TITLE_SIZE,
    17.0,
    tokens::SECTION_SIZE,
    tokens::BODY_SIZE,
    tokens::BODY_SIZE,
    tokens::SMALL_SIZE,
];
/// Code is set one point smaller than the text around it, like the app's other code.
pub const CODE_SIZE_DELTA: f32 = 1.0;
/// Ids below one top-level block: `next_id` counts within the block in the low bits.
const BLOCK_ID_BITS: u32 = 20;

/// The height of a thematic break at `scale`: room above and below its hairline.
pub(super) fn rule_height(scale: f32) -> f32 {
    tokens::SPACE_S * scale * 2.0 + 1.0
}

/// Laid-out heights of a document's top-level blocks for one width, scale and pixel density.
#[derive(Clone, Default)]
struct BlockHeights {
    key: u64,
    heights: Vec<Option<f32>>,
}

/// Words of one rendered block filled with `color` behind the text: byte ranges of its
/// `Block::plain_text`. A block takes several layers (its changed words, the find bar's hits
/// over them); where they overlap, a later layer is blended over an earlier one.
#[derive(Debug, Clone, PartialEq)]
pub struct Marks {
    pub ranges: Vec<Range<usize>>,
    pub color: Color32,
}

pub(crate) struct Renderer {
    palette: Palette,
    id: Id,
    next: usize,
    /// Multiplies every size: type, spacing, markers and frames.
    scale: f32,
    /// What the screen knows about link targets; `None` opens URLs in the browser.
    links: PublishedLinks,
    /// Words to fill, layer by layer, and how far into the block's plain text the layout got.
    marks: Vec<Marks>,
    cursor: usize,
    /// Where relative image paths point (a repository file); `None` for comments.
    images: Option<ImageBase>,
    /// A change color drawn around every image (the rendered diff's added and removed blocks).
    image_border: Option<Color32>,
    /// Who keeps the reader's place when an image above the view changes height.
    anchor: Anchor,
    /// How wide a top-level table may grow, centered on the text.
    breakout: f32,
    /// The next block is a top-level one (its tables may grow to `breakout`).
    is_top: bool,
}

impl Renderer {
    pub(crate) fn new(palette: Palette, id: Id, scale: f32, links: PublishedLinks) -> Self {
        Self {
            palette,
            id,
            next: 0,
            scale,
            links,
            marks: Vec::new(),
            cursor: 0,
            images: None,
            image_border: None,
            anchor: Anchor::LeftToView,
            breakout: 0.0,
            is_top: false,
        }
    }

    /// Top-level tables may grow to `breakout` wide, centered on the text, rather than scroll.
    pub(crate) fn with_breakout(mut self, breakout: f32) -> Self {
        self.breakout = breakout;
        self
    }

    /// Relative image paths resolve against `base`; images get a `border` in that color; `anchor`
    /// says who keeps the reader's place when an image above the view changes height.
    pub(crate) fn with_images(
        mut self,
        base: Option<ImageBase>,
        border: Option<Color32>,
        anchor: Anchor,
    ) -> Self {
        self.images = base;
        self.image_border = border;
        self.anchor = anchor;
        self
    }

    /// Fills the words of the layers `marks` of the next block shown with [`Self::show_unit`].
    pub(crate) fn with_marks(mut self, marks: impl IntoIterator<Item = Marks>) -> Self {
        self.marks = marks.into_iter().collect();
        self
    }

    /// One piece of a rendered diff: a top-level block, or with `item` one item of a top-level
    /// list (numbered as in the whole list).
    pub(crate) fn show_unit(&mut self, ui: &mut Ui, block: &Block, item: Option<usize>) {
        let look =
            Look { size: self.px(tokens::BODY_SIZE), strong: false, color: self.palette.text };
        self.cursor = 0;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            match (block, item) {
                (Block::List { start, items }, Some(index)) if index < items.len() => {
                    let numbering = Numbering { first: index, total: items.len() };
                    let items = &items[index..=index];
                    List { start: *start, items, numbering, look, depth: 0 }.show(self, ui);
                }
                _ => {
                    self.is_top = true;
                    self.block(ui, block, look);
                }
            }
        });
    }

    /// The marks of the next `len` bytes of the block's plain text, from their start; moves past them.
    fn take_marks(&mut self, len: usize) -> Vec<Fill> {
        let start = self.cursor;
        self.cursor += len;
        typeset::layer(&self.marks, start..start + len)
    }

    /// The `\n` between two sibling blocks, list items or table cells in the plain text.
    fn separator(&mut self) {
        self.cursor += 1;
    }

    /// What setting this block's text needs.
    fn typesetter(&self) -> Typesetter<'_> {
        Typesetter {
            palette: &self.palette,
            scale: self.scale,
            links: self.links.as_deref(),
            images: self.images,
        }
    }

    /// A design-token length at this renderer's scale.
    fn px(&self, length: f32) -> f32 {
        length * self.scale
    }

    /// A margin token at this renderer's scale, as egui's integer margin.
    fn margin(&self, length: f32) -> i8 {
        self.px(length).round().clamp(0.0, f32::from(i8::MAX)) as i8
    }

    /// Lays out the document `blocks`, identified by `document` (a hash of its source).
    pub(crate) fn show(&mut self, ui: &mut Ui, blocks: &[Block], document: u64) {
        let look =
            Look { size: self.px(tokens::BODY_SIZE), strong: false, color: self.palette.text };
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            self.top_level(ui, blocks, look, document);
        });
    }

    /// The top-level blocks, skipping those outside the clip rect: a skipped block only
    /// reserves the height it had when it was last laid out at this width and scale, so a
    /// 2,000-line description costs what its visible part costs.
    fn top_level(&mut self, ui: &mut Ui, blocks: &[Block], look: Look, document: u64) {
        let cache_id = self.id.with("block_heights");
        let key = egui::epaint::util::hash((
            document,
            ui.available_width().to_bits(),
            self.scale.to_bits(),
            ui.ctx().pixels_per_point().to_bits(),
        ));
        let mut heights = ui
            .data(|data| data.get_temp::<BlockHeights>(cache_id))
            .filter(|cached| cached.key == key)
            .map(|cached| cached.heights)
            .unwrap_or_default();
        heights.resize(blocks.len(), None);
        let mut is_changed = false;
        for (index, block) in blocks.iter().enumerate() {
            if let Some(previous) = index.checked_sub(1).map(|i| &blocks[i]) {
                ui.add_space(self.px(gap(previous, block)));
            }
            // Ids depend on the block's index, not on how many blocks before it were skipped.
            self.next = index << BLOCK_ID_BITS;
            let top = ui.cursor().top();
            if let Some(height) = heights[index] {
                let rect = egui::Rect::from_min_size(
                    pos2(ui.cursor().left(), top),
                    vec2(ui.available_width(), height),
                );
                // Blocks just outside the view are laid out too, so their images start loading
                // before they are scrolled to.
                let ahead = ui
                    .clip_rect()
                    .expand2(vec2(0.0, ui.clip_rect().height() * images::PRELOAD_SCREENS));
                if !ui.is_visible() || !ahead.intersects(rect) {
                    ui.add_space(height);
                    continue;
                }
            }
            self.is_top = true;
            self.block(ui, block, look);
            let height = ui.cursor().top() - top;
            if heights[index] != Some(height) {
                heights[index] = Some(height);
                is_changed = true;
            }
        }
        if is_changed {
            ui.data_mut(|data| data.insert_temp(cache_id, BlockHeights { key, heights }));
        }
    }

    fn next_id(&mut self) -> Id {
        self.next += 1;
        self.id.with(self.next)
    }

    fn blocks(&mut self, ui: &mut Ui, blocks: &[Block], look: Look) {
        for (index, block) in blocks.iter().enumerate() {
            if let Some(previous) = index.checked_sub(1).map(|i| &blocks[i]) {
                ui.add_space(self.px(gap(previous, block)));
                self.separator();
            }
            self.block(ui, block, look);
        }
    }

    fn block(&mut self, ui: &mut Ui, block: &Block, look: Look) {
        let is_top = std::mem::take(&mut self.is_top);
        match block {
            Block::Paragraph(inline) => {
                let paragraph =
                    Paragraph { look, role: egui::Role::Label, wrap: TextWrapMode::Wrap };
                paragraph.show(self, ui, inline);
            }
            Block::Heading(level, inline) => {
                let index = usize::from(level.saturating_sub(1)).min(HEADING_SIZES.len() - 1);
                let color = if index == 5 { self.palette.text_secondary } else { look.color };
                let look = Look { size: self.px(HEADING_SIZES[index]), strong: true, color };
                let heading =
                    Paragraph { look, role: egui::Role::Heading, wrap: TextWrapMode::Wrap };
                heading.show(self, ui, inline);
            }
            Block::List { start, items } => {
                let numbering = Numbering::whole(items);
                List { start: *start, items, numbering, look, depth: 0 }.show(self, ui);
            }
            Block::Quote { alert, blocks } => Quote { alert: *alert, blocks, look }.show(self, ui),
            Block::Code { language, code } if mermaid::is_mermaid(language) => {
                self.mermaid(ui, language, code);
            }
            Block::Code { language, code } => self.code_block(ui, language, code),
            Block::Table { alignments, header, rows } => {
                Table { alignments, header, rows, look, is_top }.show(self, ui);
            }
            Block::Rule => {
                let width = ui.available_width();
                let (rect, _) =
                    ui.allocate_exact_size(vec2(width, rule_height(self.scale)), Sense::hover());
                ui.painter().hline(
                    rect.x_range(),
                    rect.center().y,
                    Stroke::new(1.0, self.palette.border),
                );
            }
        }
    }

    /// A fenced block in its language's syntax colors (plain until they are worked out, in the
    /// same font, so nothing moves when they arrive) with a copy button in its corner.
    fn code_block(&mut self, ui: &mut Ui, language: &str, code: &str) {
        let id = self.next_id();
        let marks = self.take_marks(code.len());
        CodeFrame { id, language, code, marks: &marks }.show(ui, &self.palette, self.scale);
    }

    /// A ```` ```mermaid ```` fence: its diagram, or its source (asked for, or when it cannot be
    /// drawn) as a code block with its changed words marked.
    fn mermaid(&mut self, ui: &mut Ui, language: &str, code: &str) {
        let id = self.next_id();
        let marks = self.take_marks(code.len());
        let diagram = mermaid::Diagram {
            id,
            code,
            palette: &self.palette,
            scale: self.scale,
            border: self.image_border,
            anchor: self.anchor,
        };
        let source = CodeFrame { id: id.with("source"), language, code, marks: &marks };
        mermaid::show(ui, &diagram, |ui| source.show(ui, &self.palette, self.scale));
    }
}

/// Vertical space between two sibling blocks, as Azure DevOps spaces them (headings 24 px
/// above and 8 px below, paragraphs and lists 16 px apart).
pub(super) fn gap(previous: &Block, next: &Block) -> f32 {
    match (previous, next) {
        (_, Block::Heading(..)) => tokens::SPACE_L + tokens::SPACE_S,
        (Block::Heading(..), _) => tokens::SPACE_S,
        _ => tokens::SPACE_L,
    }
}
