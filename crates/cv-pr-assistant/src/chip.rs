//! The agent and model chip: one button that names the conversation's agent and model (and
//! " · Auto" while the access setting is Auto) and opens the choices (agent, model, the reasoning
//! efforts the model lists, if it lists any), the switch of the [`super::mini`] chat, the access
//! mode new sessions start in, and last the way to the prompt the conversation started with (in the
//! card and the panel, which show it in the transcript's place) and to the instructions in
//! Settings. It sits in the title line of the card,
//! the panel and the mini chat, left of their buttons. It shows its label when the label fits the
//! room the title leaves, else only its icon, with the label as its tooltip.

use cv_base::theme::{self, icons, style};
use cv_runtime::intents::{self, SettingsSection};
use cv_services::Services;
use cv_services::agents::Detection;
use cv_widgets::buttons;
use egui::{Response, RichText, Ui};
use review_agent::{AccessMode, AgentError, AgentKind, ModelChoice};

use super::{Action, Assistant};

/// The chip menu's switch of the mini chat (Settings → Assistant has it too).
pub(crate) const MINI_CHAT_TOGGLE: &str = "Keep the answer beside the code";
/// The chip's tooltip after its label.
const HINT: &str = "Agent and model of this conversation";

/// The chip's label: agent and model, with the model "Fastest" or the CLI default stands for once
/// it is known, and " · Auto" at the end while the access setting is Auto.
pub(crate) fn label(assistant: &Assistant, services: &mut Services) -> String {
    let resolved = fastest_model(assistant, services);
    let model = match &assistant.chat.model {
        ModelChoice::Fastest => match &resolved {
            Some(model) => format!("Fastest · {model}"),
            None => "Fastest".to_owned(),
        },
        ModelChoice::CliDefault => assistant
            .model_in_use
            .clone()
            .map_or_else(|| "CLI default".to_owned(), |model| format!("CLI default · {model}")),
        ModelChoice::Named(id) => id.clone(),
    };
    let access = match services.settings.assistant.access {
        AccessMode::ReadOnly => "",
        AccessMode::Auto => " · Auto",
    };
    format!("{} · {model}{access}", assistant.chat.agent.label())
}

/// The chip in a right-to-left title line, left of the buttons already there: its label when it
/// fits the room left, else its icon. Its response opens the [`menu`].
pub(crate) fn in_title(ui: &mut Ui, label: &str) -> Response {
    ui.add_space(style::SPACE_M);
    let fits = buttons::icon_button_width(ui, label) <= ui.available_width();
    if fits {
        buttons::subtle(ui, icons::ROBOT, label).on_hover_text(HINT)
    } else {
        buttons::icon(ui, icons::ROBOT, &format!("{label}. {HINT}"))
    }
}

/// The choices of the chip drawn as `response`, while its menu is open, in the mini chat: its last
/// section leads only to the instructions, since the prompt view takes the transcript's place in
/// the card and the panel, which the mini chat does not draw.
pub(crate) fn menu(
    response: &Response,
    assistant: &Assistant,
    services: &mut Services,
) -> Option<Action> {
    popup(response, assistant, services, false)
}

/// [`menu`] in the card and the panel, whose last section also shows the conversation's prompt.
pub(crate) fn conversation_menu(
    response: &Response,
    assistant: &Assistant,
    services: &mut Services,
) -> Option<Action> {
    popup(response, assistant, services, true)
}

fn popup(
    response: &Response,
    assistant: &Assistant,
    services: &mut Services,
    offers_prompt: bool,
) -> Option<Action> {
    let mut action = None;
    egui::Popup::menu(response).show(|ui| {
        ui.set_min_width(260.0);
        action = choices(ui, assistant, services, offers_prompt);
    });
    action
}

fn choices(
    ui: &mut Ui,
    assistant: &Assistant,
    services: &mut Services,
    offers_prompt: bool,
) -> Option<Action> {
    let palette = theme::palette(ui.ctx());
    let heading = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).size(style::SMALL_SIZE).color(palette.text_secondary));
    };
    heading(ui, "Agent");
    let mut action = agents(ui, assistant, services);
    ui.separator();
    heading(ui, "Model, from the next question");
    action = action.or(models(ui, assistant, services));
    ui.separator();
    let listed = listed_efforts(assistant, services);
    if !listed.is_empty() {
        heading(ui, EFFORT_HEADING);
        action = action.or(efforts(ui, assistant, &listed));
        ui.separator();
    }
    heading(ui, "Citations");
    let settings = &mut services.settings.assistant;
    let changed = switch(ui, &mut settings.mini_chat, MINI_CHAT_TOGGLE)
        .on_hover_text("A citation opens the file with the answer floating beside it")
        .clicked();
    if changed {
        services.save_settings();
    }
    ui.separator();
    heading(ui, ACCESS_HEADING);
    action = action.or(access(ui, services.settings.assistant.access));
    ui.separator();
    heading(ui, PROMPT_HEADING);
    action.or(prompt(ui, offers_prompt))
}

/// The heading of the chip menu's access modes.
const ACCESS_HEADING: &str = "Access, from the next question";
/// The heading of the chip menu's last section, about the prompt the conversation started with.
const PROMPT_HEADING: &str = "System prompt";
/// The chip menu's entry that shows the conversation's prompt in place of the transcript.
const SHOW_PROMPT: &str = "Show this conversation's prompt";
/// The entry that opens Settings at Assistant, where the instructions are edited; the prompt view
/// offers it too.
pub(crate) const EDIT_INSTRUCTIONS: &str = "Edit the instructions in Settings";

/// "Show this conversation's prompt" (where `offers_prompt`) and "Edit the instructions in
/// Settings", both offered while an answer runs: neither touches the running session. The click
/// closes the menu.
fn prompt(ui: &mut Ui, offers_prompt: bool) -> Option<Action> {
    let shows = offers_prompt
        && buttons::menu_item(ui, icons::FILE_TEXT, SHOW_PROMPT, None, None).clicked();
    if shows {
        return Some(Action::ShowPrompt(true));
    }
    if buttons::menu_item(ui, icons::GEAR, EDIT_INSTRUCTIONS, None, None).clicked() {
        intents::request_settings_section(ui.ctx(), SettingsSection::Assistant);
    }
    None
}

/// "Read only" and "Auto", the setting's checked. Offered while an answer runs too: a switch ends
/// nothing, the next question starts in the new mode.
fn access(ui: &mut Ui, current: AccessMode) -> Option<Action> {
    let mut action = None;
    for mode in AccessMode::ALL {
        let is_current = mode == current;
        let mark = if is_current { icons::CHECK } else { "" };
        if buttons::menu_item(ui, mark, mode.label(), None, None).clicked() && !is_current {
            action = Some(Action::Access(mode));
        }
    }
    action
}

/// A menu item that turns `value` over when clicked, checked while it is on.
fn switch(ui: &mut Ui, value: &mut bool, text: &str) -> Response {
    let mark = if *value { icons::CHECK } else { "" };
    let item = buttons::menu_item(ui, mark, text, None, None);
    if item.clicked() {
        *value = !*value;
    }
    item
}

fn agents(ui: &mut Ui, assistant: &Assistant, services: &mut Services) -> Option<Action> {
    let mut action = None;
    for kind in AgentKind::ALL {
        let detection = services.agents.detection(kind, &services.background);
        let is_installed = matches!(detection, Detection::Installed(_));
        let hint = unusable_hint(&detection);
        let is_current = kind == assistant.chat.agent;
        let mark = if is_current { icons::CHECK } else { "" };
        let item = ui.add_enabled_ui(is_installed || is_current, |ui| {
            buttons::menu_item(ui, mark, kind.label(), hint, None)
        });
        if item.inner.clicked() && !is_current {
            action = Some(Action::SwitchAgent(kind));
        }
    }
    action
}

fn models(ui: &mut Ui, assistant: &Assistant, services: &mut Services) -> Option<Action> {
    let fastest = fastest_model(assistant, services);
    let mut action = None;
    ui.add_enabled_ui(!assistant.is_busy(), |ui| {
        let mut options = vec![
            (
                ModelChoice::Fastest,
                format!("Fastest{}", fastest.map_or(String::new(), |m| format!(" · {m}"))),
            ),
            (ModelChoice::CliDefault, "CLI default".to_owned()),
        ];
        let kind = assistant.chat.agent;
        if let Some(Ok(models)) = services.agents.models(kind, &services.background) {
            options.extend(
                models.iter().map(|model| {
                    (ModelChoice::Named(model.id.clone()), model.display_name.clone())
                }),
            );
        }
        for (choice, label) in options {
            let is_current = choice == assistant.chat.model;
            let mark = if is_current { icons::CHECK } else { "" };
            if buttons::menu_item(ui, mark, &label, None, None).clicked() && !is_current {
                action = Some(Action::SwitchModel(choice));
            }
        }
    });
    action
}

/// The heading of the chip menu's efforts.
const EFFORT_HEADING: &str = "Effort, from the next question";
/// The effort choice that leaves the effort to the model.
const MODEL_DEFAULT: &str = "Model default";

/// The efforts the conversation's model lists, once the CLI's models are known.
fn listed_efforts(assistant: &Assistant, services: &mut Services) -> Vec<String> {
    let kind = assistant.chat.agent;
    let Some(Ok(models)) = services.agents.models(kind, &services.background) else {
        return Vec::new();
    };
    review_agent::model_efforts(kind, &assistant.chat.model, models).to_vec()
}

/// "Model default" and each effort the model lists, the conversation's checked; none while an
/// answer runs, like the models.
fn efforts(ui: &mut Ui, assistant: &Assistant, listed: &[String]) -> Option<Action> {
    let current =
        assistant.chat.effort.as_deref().filter(|effort| listed.iter().any(|e| e == effort));
    let mut action = None;
    ui.add_enabled_ui(!assistant.is_busy(), |ui| {
        let options =
            std::iter::once(None).chain(listed.iter().map(|effort| Some(effort.as_str())));
        for effort in options {
            let is_current = effort == current;
            let mark = if is_current { icons::CHECK } else { "" };
            let label = effort.unwrap_or(MODEL_DEFAULT);
            if buttons::menu_item(ui, mark, label, None, None).clicked() && !is_current {
                action = Some(Action::SwitchEffort(effort.map(str::to_owned)));
            }
        }
    });
    action
}

/// Why an agent of the menu cannot be picked, from its detection: "Update needed" for a CLI that
/// is too old, "Not installed" for a missing one, "Not usable" for any other failed look.
fn unusable_hint(detection: &Detection<'_>) -> Option<&'static str> {
    match detection {
        Detection::Installed(_) | Detection::Checking => None,
        Detection::Missing(AgentError::Outdated { .. }) => Some("Update needed"),
        Detection::Missing(AgentError::NotInstalled(_)) => Some("Not installed"),
        Detection::Missing(_) => Some("Not usable"),
    }
}

/// The model "Fastest" stands for with this agent's CLI, once its models are known.
fn fastest_model(assistant: &Assistant, services: &mut Services) -> Option<String> {
    let kind = assistant.chat.agent;
    let Some(Ok(models)) = services.agents.models(kind, &services.background) else {
        return None;
    };
    review_agent::resolve_model(kind, &ModelChoice::Fastest, models).model
}

#[cfg(test)]
mod tests {
    use cv_services::agents::Detection;
    use review_agent::{AgentError, AgentKind};

    use super::unusable_hint;

    #[test]
    fn an_agent_too_old_needs_an_update_and_a_missing_one_an_install() {
        let kind = AgentKind::Claude;
        let outdated =
            AgentError::Outdated { kind, found: "2.1.100".into(), needed: "2.1.248".into() };
        assert_eq!(unusable_hint(&Detection::Missing(&outdated)), Some("Update needed"));
        let missing = AgentError::NotInstalled(kind);
        assert_eq!(unusable_hint(&Detection::Missing(&missing)), Some("Not installed"));
        let broken = AgentError::Spawn("access denied".into());
        assert_eq!(unusable_hint(&Detection::Missing(&broken)), Some("Not usable"));
        assert_eq!(unusable_hint(&Detection::Checking), None);
    }
}
