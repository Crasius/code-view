//! Settings → Assistant: whether the assistant is shown at all, which agent CLI a new conversation
//! starts with, and the model per agent with its reasoning effort ("Model default" or one the
//! chosen model lists; segments, or a menu when they do not fit, never a `ComboBox` beside the
//! model pickers). Each agent shows whether its CLI is installed (with its version and the
//! program's path), whether Claude Code is signed in, and the fix for a CLI that cannot be used
//! yet: its install guide, a terminal to sign in or to update it, and "Check again". The models
//! come from the CLI itself, asked once per app run. A changed model applies to new conversations
//! and to the next question of an open one that uses the default; a changed effort applies to new
//! conversations. Whether a followed citation keeps the answer beside the code in a mini chat.
//! While the assistant is off the other rows read as inactive and ask no CLI.

use cv_base::theme::{self, icons, style};
use cv_services::Services;
use cv_services::agent_names::{cli_name, install_url};
use cv_services::agents::{Detection, account_dir, run_in_terminal};
use cv_widgets::tabs::{self, Segment};
use cv_widgets::{buttons, elide, glyph};
use egui::{FontId, RichText, Ui};
use review_agent::{AgentError, AgentKind, ModelChoice, SignIn};

use super::rows::{self, AssistantRow, Row, RowId};

/// Whether row `id` can be used: every Assistant row but the switch waits for the assistant to be
/// on; rows of other sections always can.
pub(crate) fn is_active(id: RowId, services: &Services) -> bool {
    !matches!(id, RowId::Assistant(row) if row != AssistantRow::Shown)
        || services.settings.assistant.enabled
}

/// The control of Assistant row `id`; a switch takes its name from `row`.
pub(crate) fn control(ui: &mut Ui, id: AssistantRow, row: &Row, services: &mut Services) {
    let changed = match id {
        AssistantRow::Shown => rows::switch(ui, &mut services.settings.assistant.enabled, row),
        AssistantRow::Agent => agent(ui, services),
        AssistantRow::ClaudeModel => model(ui, AgentKind::Claude, services),
        AssistantRow::CodexModel => model(ui, AgentKind::Codex, services),
        AssistantRow::MiniChat => rows::switch(ui, &mut services.settings.assistant.mini_chat, row),
    };
    if changed {
        services.save_settings();
    }
}

fn agent(ui: &mut Ui, services: &mut Services) -> bool {
    let options =
        AgentKind::ALL.map(|kind| Segment::new(kind, cli_name(kind)).with_hint(kind.label()));
    let changed = tabs::segments(ui, &mut services.settings.assistant.agent, &options);
    if !services.settings.assistant.enabled {
        return changed;
    }
    for kind in AgentKind::ALL {
        ui.add_space(style::SPACE_S);
        status(ui, kind, services);
    }
    changed
}

/// A link a status row offers, acted on once the row is drawn (the row borrows `services`).
#[derive(Clone, Copy)]
enum Fix {
    CheckAgain,
    SignIn,
    Update,
}

/// "Installed, 2.1.3" with the program's path under it and, for Claude Code, whether it is signed
/// in ("Not signed in" with "Sign in" and "Check again"); "Not installed" with the install guide
/// and "Check again"; a CLI too old with "Update" and "Check again"; or why an installed CLI did
/// not answer `--version`, with "Check again". Sign-in and update open their terminal in the app's
/// own folder, never in a pull request's checkout.
fn status(ui: &mut Ui, kind: AgentKind, services: &mut Services) {
    let palette = theme::palette(ui.ctx());
    let account = account_dir(&services.paths);
    let sign_in = services.agents.sign_in(kind, &services.background, &account);
    let detection = services.agents.detection(kind, &services.background);
    let (icon, color, text) = match detection {
        Detection::Checking => (icons::CIRCLE_NOTCH, palette.text_secondary, "Looking…".to_owned()),
        Detection::Installed(cli) => {
            (icons::CHECK_CIRCLE, palette.success, format!("Installed, {}", cli.version))
        }
        Detection::Missing(error) => (icons::WARNING, palette.warning, missing_text(error)),
    };
    let program = match detection {
        Detection::Installed(cli) => Some(cli.program.display().to_string()),
        Detection::Checking | Detection::Missing(_) => None,
    };
    let fixes = links(kind, &detection, sign_in);
    let is_not_installed = matches!(detection, Detection::Missing(AgentError::NotInstalled(_)));
    let row_left = ui.cursor().left();
    let mut text_left = row_left;
    let mut fix = None;
    ui.horizontal_wrapped(|ui| {
        glyph::decorative(ui, RichText::new(icon).color(color));
        text_left = ui.label(RichText::new(cli_name(kind)).strong()).rect.left();
        ui.label(RichText::new(text).color(palette.text_secondary));
        match sign_in {
            Some(SignIn::SignedIn) => {
                ui.label(RichText::new("Signed in").color(palette.text_secondary));
            }
            Some(SignIn::SignedOut) => {
                ui.label(RichText::new("Not signed in").color(palette.warning));
            }
            Some(SignIn::Unknown) | None => {}
        }
        if is_not_installed {
            let guide = format!("Install {}", cli_name(kind));
            if buttons::text_link(ui, &guide, install_url(kind)).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(install_url(kind)));
            }
        }
        for (link, label, hint) in &fixes {
            if buttons::text_link(ui, label, hint).clicked() {
                fix = Some(*link);
            }
        }
    });
    if let Some(program) = program {
        ui.add_space(style::SPACE_XS);
        program_path(ui, &program, text_left - row_left);
    }
    let command = match fix {
        None => return,
        Some(Fix::CheckAgain) => {
            services.agents.check_again(kind);
            return;
        }
        Some(Fix::SignIn) => Some(review_agent::sign_in_command(kind)),
        Some(Fix::Update) => review_agent::update_command(kind),
    };
    if let Some((program, args)) = command {
        run_in_terminal(services, &account, &program, &args);
    }
}

/// The links of a status row after its text, in order: label and hover text.
fn links(
    kind: AgentKind,
    detection: &Detection<'_>,
    sign_in: Option<SignIn>,
) -> Vec<(Fix, &'static str, String)> {
    let check_again = |hint: &str| (Fix::CheckAgain, "Check again", hint.to_owned());
    let opens = |(program, args): (String, Vec<String>)| {
        format!("Opens {} in a terminal", review_agent::command_text(&program, &args))
    };
    match detection {
        Detection::Installed(_) if sign_in == Some(SignIn::SignedOut) => vec![
            (Fix::SignIn, "Sign in", opens(review_agent::sign_in_command(kind))),
            check_again("After signing in"),
        ],
        Detection::Checking | Detection::Installed(_) => Vec::new(),
        Detection::Missing(AgentError::NotInstalled(_)) => vec![check_again("After installing it")],
        Detection::Missing(AgentError::Outdated { .. }) => review_agent::update_command(kind)
            .map(|command| (Fix::Update, "Update", opens(command)))
            .into_iter()
            .chain([check_again("After updating it")])
            .collect(),
        Detection::Missing(_) => vec![check_again("Ask the CLI again")],
    }
}

/// The path of the program the app found, in small text under the status line, indented to the
/// line's text by `indent` with the same inset on the right. A path too long for the row keeps its
/// end, the program's name; the full path is the hover text.
fn program_path(ui: &mut Ui, path: &str, indent: f32) {
    let palette = theme::palette(ui.ctx());
    let font = FontId::proportional(style::SMALL_SIZE);
    ui.horizontal(|ui| {
        ui.add_space(indent);
        let width = (ui.available_width() - indent).max(0.0);
        let shown = end_that_fits(path, width, |text| elide::text_width(ui, text, &font));
        let text = RichText::new(shown).font(font).color(palette.text_secondary);
        ui.add(egui::Label::new(text).wrap_mode(egui::TextWrapMode::Extend)).on_hover_text(path);
    });
}

/// `text`, or its longest end after "…" that `measure` says fits `width`.
fn end_that_fits(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= width {
        return text.to_owned();
    }
    let starts: Vec<usize> = text.char_indices().map(|(index, _)| index).collect();
    // Later starts give shorter ends, which never get wider.
    let first_fitting =
        starts.partition_point(|&start| measure(&format!("…{}", &text[start..])) > width);
    starts
        .get(first_fitting)
        .map_or_else(|| "…".to_owned(), |&start| format!("…{}", &text[start..]))
}

/// Why a CLI is not usable. A timeout names what did not answer once, not as a nested reason.
fn missing_text(error: &AgentError) -> String {
    match error {
        AgentError::NotInstalled(_) => "Not installed".to_owned(),
        AgentError::Outdated { found, needed, .. } => {
            format!("Found {found}, but the assistant needs {needed} or newer")
        }
        AgentError::Timeout(what) => format!("Found, but {what} did not answer in time"),
        error => format!("Found, but it did not answer: {error}"),
    }
}

/// Fastest, the CLI's own default, a model the CLI listed, or an id typed in.
fn model(ui: &mut Ui, kind: AgentKind, services: &mut Services) -> bool {
    let is_on = services.settings.assistant.enabled;
    let listed_models =
        if is_on { services.agents.models(kind, &services.background) } else { None };
    let models = match listed_models {
        Some(Ok(models)) => models.to_vec(),
        Some(Err(_)) | None => Vec::new(),
    };
    let listed: Vec<(String, String)> =
        models.iter().map(|model| (model.id.clone(), model.display_name.clone())).collect();
    let fastest = review_agent::resolve_model(kind, &ModelChoice::Fastest, &models)
        .model
        .map_or_else(|| "Fastest".to_owned(), |model| format!("Fastest · {model}"));
    let choice = services.settings.assistant.model_mut(kind);
    let is_custom =
        matches!(choice, ModelChoice::Named(id) if !listed.iter().any(|(listed, _)| listed == id));
    let selected = match &*choice {
        ModelChoice::Fastest => fastest.clone(),
        ModelChoice::CliDefault => "CLI default".to_owned(),
        ModelChoice::Named(id) => listed
            .iter()
            .find(|(listed, _)| listed == id)
            .map_or_else(|| "Custom model id".to_owned(), |(_, name)| name.clone()),
    };
    let mut changed = false;
    egui::ComboBox::from_id_salt(("assistant_model", kind.label()))
        .width(280.0)
        .selected_text(selected)
        .show_ui(ui, |ui| {
            changed |= ui.selectable_value(choice, ModelChoice::Fastest, &fastest).changed();
            let default = ModelChoice::CliDefault;
            changed |= ui.selectable_value(choice, default, "CLI default").changed();
            for (id, name) in &listed {
                let named = ModelChoice::Named(id.clone());
                changed |= ui.selectable_value(choice, named, name).changed();
            }
            if ui.selectable_label(is_custom, "Custom model id").clicked() && !is_custom {
                *choice = ModelChoice::Named(String::new());
                changed = true;
            }
        });
    if let ModelChoice::Named(id) = choice
        && (is_custom || id.is_empty())
    {
        ui.add_space(style::SPACE_XS);
        let field = ui.add(
            egui::TextEdit::singleline(id)
                .id_salt(("assistant_model_id", kind.label()))
                .hint_text("Model id, as the CLI's --model takes it")
                .desired_width(280.0),
        );
        if field.lost_focus() {
            *choice = typed_model(id);
            changed = true;
        }
    }
    let settings = &mut services.settings.assistant;
    let efforts = review_agent::model_efforts(kind, settings.model(kind), &models);
    changed | effort(ui, efforts, settings.effort_mut(kind))
}

/// The choice of the effort that leaves it to the model.
const MODEL_DEFAULT: &str = "Model default";

/// "Effort" below the model picker: "Model default" and the efforts the chosen model lists, as
/// segments when they fit the row, else as a menu. Absent when the model lists none (and while
/// the assistant is off, when no model is listed). An effort stored for another model shows as
/// the model's default, which is what a session then gets.
fn effort(ui: &mut Ui, efforts: &[String], value: &mut Option<String>) -> bool {
    if efforts.is_empty() {
        return false;
    }
    let palette = theme::palette(ui.ctx());
    let position = |effort: &String| efforts.iter().position(|listed| listed == effort);
    let mut index = value.as_ref().and_then(position).map_or(0, |found| found + 1);
    let labels: Vec<&str> =
        std::iter::once(MODEL_DEFAULT).chain(efforts.iter().map(String::as_str)).collect();
    let options: Vec<Segment<'_, usize>> =
        labels.iter().enumerate().map(|(at, label)| Segment::new(at, label)).collect();
    ui.add_space(style::SPACE_S);
    let changed = ui
        .horizontal(|ui| {
            ui.label(RichText::new("Effort").color(palette.text_secondary));
            ui.add_space(style::SPACE_S);
            if tabs::segments_width(ui, &options) <= ui.available_width() {
                tabs::segments(ui, &mut index, &options)
            } else {
                effort_menu(ui, &mut index, &labels)
            }
        })
        .inner;
    if changed {
        *value = index.checked_sub(1).and_then(|at| efforts.get(at)).cloned();
    }
    changed
}

/// The efforts as a menu, for a row too narrow for the segments: a button with the chosen one.
fn effort_menu(ui: &mut Ui, index: &mut usize, labels: &[&str]) -> bool {
    let current = labels.get(*index).copied().unwrap_or(MODEL_DEFAULT);
    let button = buttons::secondary_icon(ui, icons::CARET_DOWN, current);
    let mut changed = false;
    egui::Popup::menu(&button).show(|ui| {
        for (at, label) in labels.iter().enumerate() {
            let mark = if at == *index { icons::CHECK } else { "" };
            if buttons::menu_item(ui, mark, label, None, None).clicked() && at != *index {
                *index = at;
                changed = true;
            }
        }
    });
    changed
}

/// The choice a typed model id stands for once the field is left: the id without the spaces a
/// paste brings (the CLI's `--model` would reject them), or Fastest for nothing typed.
fn typed_model(id: &str) -> ModelChoice {
    match id.trim() {
        "" => ModelChoice::Fastest,
        id => ModelChoice::Named(id.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use review_agent::{AgentError, AgentKind, ModelChoice};

    use super::{end_that_fits, missing_text, typed_model};

    #[test]
    fn a_cli_that_does_not_answer_in_time_names_what_timed_out_once() {
        let text = missing_text(&AgentError::Timeout("--version"));
        assert_eq!(text, "Found, but --version did not answer in time");
        assert_eq!(missing_text(&AgentError::NotInstalled(AgentKind::Claude)), "Not installed");
    }

    #[test]
    fn a_cli_too_old_names_the_version_found_and_the_one_needed() {
        let outdated = AgentError::Outdated {
            kind: AgentKind::Claude,
            found: "2.1.100".to_owned(),
            needed: "2.1.248".to_owned(),
        };
        assert_eq!(
            missing_text(&outdated),
            "Found 2.1.100, but the assistant needs 2.1.248 or newer"
        );
    }

    #[test]
    fn a_long_program_path_keeps_its_end() {
        let width = |text: &str| text.chars().count() as f32;
        let path = "/usr/local/bin/claude";
        assert_eq!(end_that_fits(path, 30.0, width), path, "fits whole");
        assert_eq!(end_that_fits(path, 10.0, width), "…in/claude");
        assert_eq!(end_that_fits(path, 0.0, width), "…", "no room");
    }

    #[test]
    fn a_typed_model_id_is_saved_without_surrounding_spaces() {
        assert_eq!(
            typed_model("  claude-opus-5-5 \n"),
            ModelChoice::Named("claude-opus-5-5".into())
        );
        assert_eq!(typed_model("gpt-6"), ModelChoice::Named("gpt-6".into()));
        assert_eq!(typed_model("   "), ModelChoice::Fastest, "nothing typed takes the fastest");
    }
}
