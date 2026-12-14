//! The new-pull-request form's parts: a labelled field, the title field, a branch picker fed by
//! [`Branches`], the inline note under a field, and the keys the form answers (Ctrl+Enter submits
//! from anywhere in the form, Esc leaves it while no list is open).

use cv_base::platform::shortcut;
use cv_base::theme::{self, icons, style};
use cv_services::Services;
use cv_widgets::glyph;
use cv_widgets::picker::{self, Picker};
use egui::{Align2, Id, Key, Modifiers, Response, RichText, TextEdit, Ui, WidgetInfo, vec2};

use crate::branches::{self, Branches};

/// Submits the form from any of its fields.
pub(crate) const SUBMIT_KEYS: &str = shortcut!(command Enter);
/// A branch picker's width: room for a long branch name beside its icon and caret.
pub(crate) const BRANCH_WIDTH: f32 = 280.0;

/// A field's label above it, in the small secondary style, with the gap the label rows share.
pub(crate) fn label(ui: &mut Ui, text: &str) {
    let palette = theme::palette(ui.ctx());
    ui.label(RichText::new(text).size(style::SMALL_SIZE).color(palette.text_secondary));
    ui.add_space(style::SPACE_XS);
}

/// A note under a field that says what is missing, in the error colour with its icon, so colour is
/// not the only cue.
pub(crate) fn problem(ui: &mut Ui, text: &str) {
    let palette = theme::palette(ui.ctx());
    ui.add_space(style::SPACE_XS);
    let note = ui.label(
        RichText::new(format!("{} {text}", icons::WARNING_CIRCLE))
            .size(style::SMALL_SIZE)
            .color(palette.error),
    );
    glyph::speak_as(&note, text);
}

/// The title field across the form, a control tall; takes the keyboard when `grab` is set.
pub(crate) fn title_field(ui: &mut Ui, id: Id, title: &mut String, grab: bool) -> Response {
    let field = ui.add(
        TextEdit::singleline(title)
            .id(id)
            .hint_text("Title")
            .min_size(vec2(ui.available_width(), style::CONTROL_HEIGHT))
            .align(Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY),
    );
    field.widget_info(|| WidgetInfo::labeled(egui::Role::TextInput, true, "Title"));
    if grab {
        field.request_focus();
    }
    field
}

/// What a branch picker shows.
pub(crate) struct BranchPicker<'a> {
    pub(crate) id_salt: &'a str,
    pub(crate) name: &'a str,
    pub(crate) current: Option<&'a str>,
    pub(crate) is_enabled: bool,
    /// At most [`BRANCH_WIDTH`]; less where the row would wrap otherwise.
    pub(crate) width: f32,
}

/// A searchable picker over `branches`; the branch picked this frame. Its open search goes to
/// [`Branches::searched`], so a branch beyond the first page can be found by name.
pub(crate) fn branch_picker(
    ui: &mut Ui,
    services: &mut Services,
    branches: &mut Branches,
    picker: &BranchPicker<'_>,
) -> Option<String> {
    let listed = branches.all();
    let now = services.clock.wall().to_date_time();
    let items = branches::items(&listed, now);
    let placeholder =
        if branches.is_listed() { "Choose a branch" } else { "Loading branches\u{2026}" };
    let problem = branches.problem();
    let shown = picker::show(
        ui,
        &Picker {
            id_salt: picker.id_salt,
            name: picker.name,
            icon: icons::GIT_BRANCH,
            current: picker.current,
            placeholder,
            search_hint: "Search branches",
            width: picker.width,
            is_loading: branches.is_loading(),
            problem: problem.as_deref(),
            is_enabled: picker.is_enabled,
        },
        &items,
    );
    let picked = shown.picked.map(|index| items[index].label.clone());
    if shown.retry {
        branches.retry(services);
    }
    branches.searched(ui, services, shown.search.as_deref());
    picked
}

/// The form's own keys this frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Keys {
    pub(crate) submit: bool,
    pub(crate) leave: bool,
}

/// Ctrl+Enter anywhere in the form (the description editor would submit on it too), and Esc while
/// no list or menu is open and the description editor does not hold the keyboard: it answers Esc
/// itself, with its discard guard. Read before the form draws, so its fields never see the keys.
pub(crate) fn keys(ui: &Ui, title_id: Id) -> Keys {
    let is_list_open = egui::Popup::is_any_open(ui.ctx());
    let focused = ui.memory(egui::Memory::focused);
    let is_editor_focused = ui.ctx().text_edit_focused() && focused != Some(title_id);
    ui.input_mut(|input| Keys {
        submit: input.consume_key(Modifiers::COMMAND, Key::Enter),
        leave: !is_list_open
            && !is_editor_focused
            && input.consume_key(Modifiers::NONE, Key::Escape),
    })
}
