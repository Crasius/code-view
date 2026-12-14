//! The list page's header pieces: how its row fits the width, the drop-down pickers, and the
//! refresh, search, Favorites lane, repository sections and refresh-note tools.

use cv_base::theme::{self, icons, style};
use cv_runtime::intents;
use cv_widgets::{buttons, elide};
use egui::{AtomExt as _, RichText};

use cv_widgets::freshness::{self, ChipAction};

use super::queries::CardFreshness;
use super::queries::sources::WayOut;
use super::{NEW_PULL_REQUEST, SEARCH_TOOLTIP};

/// The overview's star tool: on while the Favorites lane is shown. The Settings row (`cv-settings`,
/// `settings/rows.rs`) repeats this text.
pub const FAVORITES_LANE: &str = "Show the Favorites lane";
/// The overview's sections tool: on while its cards group their rows by repository.
pub const GROUP_BY_REPOSITORY: &str = "Group by repository";
/// The overview's own tools beside refresh and search.
const OVERVIEW_TOOLS: f32 = 2.0;

/// Where a [`picker`] to open on the next frame waits ([`open_picker`]).
const OPEN_PICKER: &str = "pull_request_open_picker";

/// Opens the [`picker`] `id` on its next frame, as a click on it would: a cut card's footer offers
/// the overview's repository picker ("Choose repository").
pub(crate) fn open_picker(ctx: &egui::Context, id: &str) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(OPEN_PICKER), id.to_owned()));
}

/// A drop-down exactly `width` wide whose choice is cut with an ellipsis; `name` is its
/// accessible name. It wears the person filter's face (`person::picker`): `icon` leads, a caret
/// ends it. Its list is as wide as its longest choice, at least `width` and at most
/// [`MENU_MAX_WIDTH`] (and never wider than the window): longer choices are cut, see [`choice`].
/// True when `menu` reports a change.
pub(crate) fn picker(
    ui: &mut egui::Ui,
    id: &str,
    (icon, selected): (&str, &str),
    name: &str,
    width: f32,
    menu: impl FnOnce(&mut egui::Ui) -> bool,
) -> bool {
    let size = egui::vec2(width, HEADER_ROW);
    let menu_width =
        MENU_MAX_WIDTH.max(width).min(ui.ctx().content_rect().width() - 2.0 * style::SPACE_M);
    let palette = theme::palette(ui.ctx());
    let lead = RichText::new(icon).font(icons::rest_font(&palette, icons::SIZE));
    let lead = lead.color(palette.text_secondary);
    let caret_font = icons::rest_font(&palette, icons::SIZE_SMALL);
    let caret_color = palette.text_secondary;
    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let combo = egui::ComboBox::from_id_salt(id)
            .selected_text((lead, selected.atom_shrink(true)))
            .icon(move |ui, rect, _, is_open| {
                let caret = if is_open { icons::CARET_UP } else { icons::CARET_DOWN };
                let at = rect.center();
                ui.painter().text(at, egui::Align2::CENTER_CENTER, caret, caret_font, caret_color);
            })
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                // The popup's first frame measures its content with room up to the maximum. Its
                // justified rows would fill all of it and make every list that wide; left-aligned,
                // each [`choice`] takes only its text, so the list is as wide as its longest one.
                // Later frames keep that measured width: `set_max_width` sets the width, so
                // setting the maximum there would widen the list again.
                if ui.is_sizing_pass() {
                    ui.set_max_width(menu_width);
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), menu).inner
                } else {
                    ui.set_max_width(ui.available_width().min(menu_width));
                    menu(ui)
                }
            });
        combo.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, name));
        let asked = egui::Id::unique(OPEN_PICKER);
        let ctx = ui.ctx();
        if ctx.data(|data| data.get_temp::<String>(asked)).is_some_and(|wanted| wanted == id) {
            ctx.data_mut(|data| data.remove::<String>(asked));
            // The combo box keeps its popup's state under this id (`ComboBox::is_open`).
            egui::Popup::open_id(ctx, combo.response.id.with("popup"));
        }
        if combo.response.hovered() && combo.inner.is_none() {
            combo.response.on_hover_text(selected);
        }
        combo.inner.unwrap_or(false)
    })
    .inner
}

/// One choice of a [`picker`]'s list; one cut to the list's width reads in full on hover.
pub(crate) fn choice<T: PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    value: T,
    label: &str,
) -> egui::Response {
    let font = egui::FontId::proportional(style::BODY_SIZE);
    let full = elide::text_width(ui, label, &font) + 2.0 * ui.spacing().button_padding.x;
    let room = ui.available_width();
    if ui.is_sizing_pass() {
        // A label that may be cut claims all the room it is given; while the popup measures, the
        // choice gets only its text's width, and its own height.
        return ui
            .scope(|ui| {
                ui.set_max_width(full.min(room));
                ui.selectable_value(current, value, label)
            })
            .inner;
    }
    let response = ui.selectable_value(current, value, label);
    if full > room { response.on_hover_text(label) } else { response }
}

/// The header's single row: tall enough for the pivot tabs, so the list below never moves.
pub(crate) const HEADER_ROW: f32 = 40.0;
/// Gap after the title.
pub(crate) const TITLE_GAP: f32 = style::SPACE_L;
/// A longer title (a repository's key) is cut here, its full text in the tooltip.
const TITLE_MAX: f32 = 320.0;
/// A picker's list: room for a long repository key and its connection.
const MENU_MAX_WIDTH: f32 = 480.0;
/// The repository picker gives way first as the window narrows, down to its minimum: at the
/// narrowest window it cuts "All repositories" (the full choice on hover), so the overview's
/// tools and filters still share one row.
const REPOSITORY_MAX: f32 = 240.0;
const REPOSITORY_MIN: f32 = 108.0;
/// How the header's row fits the width, decided before anything is drawn so it never flickers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HeaderLayout {
    pub title_width: f32,
    /// The overview's repository picker.
    pub repository_width: f32,
    /// The freshness chip shrinks to its mark before the filters leave the row.
    pub compact_status: bool,
    /// The freshness chip's full width ([`freshness::width`]), as the plan budgeted it.
    pub status_width: f32,
    /// Last resort: the filters move to a second row of the same height.
    pub filters_wrap: bool,
}

impl HeaderLayout {
    /// `fixed_filters` is the filters' width without the repository picker (or the pivot tabs'),
    /// `is_overview` whether the picker is part of them and the overview's tools of the tools,
    /// `status_width` the freshness chip's full width ([`freshness::width`]).
    pub(crate) fn plan(
        available: f32,
        title: f32,
        fixed_filters: f32,
        is_overview: bool,
        status_width: f32,
    ) -> Self {
        let title_width = title.min(TITLE_MAX);
        // Refresh and search, then the overview's own tools or a repository's New pull request.
        let own = if is_overview { OVERVIEW_TOOLS } else { 1.0 };
        let icons = (buttons::icon_width() + style::SPACE_XS) * (2.0 + own);
        let tools = |compact: bool| {
            style::SPACE_M + icons + if compact { freshness::ICON_WIDTH } else { status_width }
        };
        let room =
            |compact: bool| available - title_width - TITLE_GAP - tools(compact) - fixed_filters;
        let fits = |room: f32| if is_overview { room >= REPOSITORY_MIN } else { room >= 0.0 };
        let repository = |room: f32| {
            if is_overview { room.clamp(REPOSITORY_MIN, REPOSITORY_MAX) } else { 0.0 }
        };
        if fits(room(false)) {
            return Self {
                title_width,
                repository_width: repository(room(false)),
                compact_status: false,
                status_width,
                filters_wrap: false,
            };
        }
        if fits(room(true)) {
            return Self {
                title_width,
                repository_width: repository(room(true)),
                compact_status: true,
                status_width,
                filters_wrap: false,
            };
        }
        // On a row of their own the filters have the full width; the title keeps what the tools leave.
        let title_width = title_width.min((available - tools(false) - TITLE_GAP).max(0.0));
        Self {
            title_width,
            repository_width: repository(available - fixed_filters),
            compact_status: false,
            status_width,
            filters_wrap: true,
        }
    }
}

/// What the header asked for, carried out once it is drawn.
#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent asks of one frame, each read once by the page"
)]
pub(crate) struct HeaderAsks {
    pub wants_refresh: bool,
    /// "New pull request" was clicked.
    pub wants_new_pull_request: bool,
    pub filters_changed: bool,
    /// The repository the owner picked in the overview's repository picker, (connection id,
    /// repository key); `filters_changed` is set too.
    pub picked: Option<(String, String)>,
    /// A star of the header was clicked.
    pub star: Option<HeaderStar>,
    /// The overview's sections tool was clicked: group by repository, or stop.
    pub toggles_sections: bool,
    /// The chip's "Retry now": the origin whose rate-limit pause ends now.
    pub resume: Option<String>,
    /// The chip's way out of a failure: Fix, Authorize, Remove star, Open repositories, a
    /// source's own action or Retry all.
    pub way_out: Option<WayOut>,
}

/// The overview's tools and whether each is on.
#[derive(Clone, Copy)]
pub(crate) struct OverviewTools {
    pub is_lane_shown: bool,
    pub is_grouped: bool,
}

/// The header's star: a repository's list has the repository's, the overview the lane tool.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeaderStar {
    /// Star or unstar the repository.
    Repository,
    /// Show or hide the Favorites lane.
    Lane,
}

/// A repository's New pull request (Ctrl+N), Refresh (F5), search, the overview's Favorites lane
/// and sections tools and the page's freshness chip (`slot`, named after the page's `title`), laid
/// out from the right edge; fills in what they asked for. The overview has no repository to open
/// a pull request on, and Ctrl+N works there too.
pub(crate) fn header_tools(
    ui: &mut egui::Ui,
    layout: HeaderLayout,
    (title, slot): (&str, Option<&CardFreshness>),
    overview: Option<OverviewTools>,
    asks: &mut HeaderAsks,
) {
    if overview.is_none() {
        asks.wants_new_pull_request = buttons::icon(ui, icons::PLUS, NEW_PULL_REQUEST).clicked();
        ui.add_space(style::SPACE_XS);
    }
    asks.wants_refresh = buttons::icon(ui, icons::ARROW_CLOCKWISE, "Refresh (F5)").clicked()
        || ui.input(|input| input.key_pressed(egui::Key::F5));
    ui.add_space(style::SPACE_XS);
    if buttons::icon(ui, icons::MAGNIFYING_GLASS, SEARCH_TOOLTIP).clicked() {
        intents::open_search(ui.ctx());
    }
    ui.add_space(style::SPACE_XS);
    if let Some(OverviewTools { is_lane_shown, is_grouped }) = overview {
        if buttons::icon_toggle(ui, icons::STAR, icons::STAR, is_lane_shown, FAVORITES_LANE)
            .clicked()
        {
            asks.star = Some(HeaderStar::Lane);
        }
        ui.add_space(style::SPACE_XS);
        asks.toggles_sections =
            buttons::icon_toggle(ui, icons::BOOKS, icons::BOOKS, is_grouped, GROUP_BY_REPOSITORY)
                .clicked();
        ui.add_space(style::SPACE_XS);
    }
    let width = if layout.compact_status { freshness::ICON_WIDTH } else { layout.status_width };
    let Some(slot) = slot else {
        // The slot keeps its room while no card has a state yet, so nothing moves when one comes.
        ui.add_space(width);
        return;
    };
    let picked = slot.with_chip(|chip| {
        if layout.compact_status {
            freshness::show_icon(ui, title, chip)
        } else {
            freshness::show(ui, title, chip)
        }
    });
    match picked {
        Some(ChipAction::Refresh | ChipAction::Retry) => asks.wants_refresh = true,
        Some(ChipAction::RetryNow) => asks.resume = slot.origin().map(str::to_owned),
        Some(action) => asks.way_out = slot.way_out(action),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use cv_testkit::Clicks;
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::{HeaderLayout, MENU_MAX_WIDTH, REPOSITORY_MAX, REPOSITORY_MIN, choice, picker};

    /// At every width of the chip's slot, as fonts make it narrower or wider.
    #[test]
    fn the_header_compacts_the_note_before_it_wraps_the_filters() {
        for status in [240.0, 330.0] {
            the_header_compacts_with(status);
        }
    }

    fn the_header_compacts_with(status: f32) {
        let (title, filters) = (180.0, 360.0);
        let mut phases: Vec<&str> = Vec::new();
        let mut available = 1600.0;
        while available >= 300.0 {
            let layout = HeaderLayout::plan(available, title, filters, true, status);
            assert_eq!(layout.status_width, status, "the plan keeps the slot it budgeted");
            assert!(
                (REPOSITORY_MIN..=REPOSITORY_MAX).contains(&layout.repository_width),
                "the repository picker keeps its bounds at {available}: {layout:?}"
            );
            let phase = match (layout.compact_status, layout.filters_wrap) {
                (false, false) => "full note",
                (true, false) => "compact note",
                (false, true) => "filters wrapped",
                (true, true) => "compact note and filters wrapped",
            };
            if phases.last() != Some(&phase) {
                phases.push(phase);
            }
            available -= 4.0;
        }
        assert_eq!(
            phases,
            ["full note", "compact note", "filters wrapped"],
            "as the window narrows, with a slot of {status}"
        );

        let repository = HeaderLayout::plan(300.0, title, filters, false, status);
        assert!(repository.filters_wrap, "{repository:?}");
        assert_eq!(repository.repository_width, 0.0, "a repository's list has no picker");
    }

    /// The opened list of a [`picker`] 120 wide with `choices`: each choice's width, and whether
    /// the list is tall enough to show its last choice whole.
    fn opened_list(choices: &'static [&'static str]) -> (Vec<f32>, bool) {
        let mut harness = Harness::builder()
            .with_size([1200.0, 400.0])
            .with_context_setup(|ctx| {
                // The app's style: its rows are taller than egui's, which the list must allow for.
                cv_base::theme::fonts::install(ctx);
                cv_base::theme::activate(ctx, review_store::ThemePreference::Dark);
            })
            .build_ui(move |ui| {
                let mut current = choices[0];
                picker(
                    ui,
                    "test_picker",
                    (cv_base::theme::icons::STACK, current),
                    "Test",
                    120.0,
                    |ui| {
                        for label in choices {
                            choice(ui, &mut current, *label, label);
                        }
                        false
                    },
                );
            });
        harness.run();
        harness.click_at(harness.get_by_role(Role::ComboBox).rect());
        harness.run_steps(2);
        let widths =
            choices.iter().map(|label| harness.get_by_label(label).rect().width()).collect();
        let list = harness
            .ctx
            .memory(|memory| {
                memory
                    .layer_ids()
                    .filter(|layer| layer.order == egui::Order::Foreground)
                    .find_map(|layer| memory.area_rect(layer.id))
            })
            .expect("the open list");
        let last = harness.get_by_label(choices[choices.len() - 1]).rect();
        (widths, list.bottom() >= last.bottom())
    }

    #[test]
    fn a_picker_list_is_as_wide_as_its_longest_choice() {
        let (short, shows_all) = opened_list(&["Active", "Merged", "Abandoned"]);
        assert!(short.iter().all(|width| *width < 200.0), "short choices: {short:?}");
        assert!(shows_all, "the list is tall enough for every choice");
        let (long, _) = opened_list(&[
            "All repositories",
            "platform-team/an-uncommonly-long-repository-name-that-never-fits  ·  Work",
        ]);
        assert!(long.iter().all(|width| *width <= MENU_MAX_WIDTH), "long choices: {long:?}");
        assert!(long[0] > 400.0, "rows of a wide list fill it: {long:?}");
        assert_eq!(long[0], long[1], "every row fills the list: {long:?}");
    }
}
