//! Steps 1 and 2: which platform, and which host of it.

use cv_base::theme::{self, icons};
use cv_widgets::buttons;
use cv_widgets::provider_icon;
use egui::{RichText, TextEdit, Ui};
use review_core::ProviderKind;

use super::{Step, Wizard, footer};
use crate::onboarding::host::{self, Hosting, ResolvedHost};
use crate::onboarding::parts;

/// Each platform with its hosts, and a badge where its support is still experimental.
const PLATFORMS: [(ProviderKind, &str, Option<&str>); 5] = [
    (ProviderKind::AzureDevOps, "Azure DevOps Services or Azure DevOps Server", None),
    (ProviderKind::Bitbucket, "Bitbucket Cloud at bitbucket.org", None),
    (ProviderKind::GitBucket, "Your own GitBucket server", Some("Experimental")),
    (ProviderKind::GitHub, "GitHub.com or GitHub Enterprise Server", None),
    (ProviderKind::GitLab, "GitLab.com or self-managed GitLab", None),
];

pub(crate) fn platform(wizard: &mut Wizard, ui: &mut Ui) {
    parts::headline(
        ui,
        "Where do your pull requests live?",
        "You can add more connections later, one per account and host.",
    );
    for (kind, detail, badge) in PLATFORMS {
        let is_selected = wizard.existing.is_some() && wizard.kind == kind;
        if parts::choice_row(
            ui,
            provider_icon::glyph(kind),
            kind.label(),
            badge,
            detail,
            is_selected,
            parts::Mark::Chevron,
        )
        .clicked()
        {
            wizard.select_kind(kind);
        }
        ui.add_space(theme::style::SPACE_S);
    }
}

pub(crate) fn host(wizard: &mut Wizard, ui: &mut Ui) {
    let kind = wizard.kind;
    parts::headline(ui, &format!("Which {}?", kind.label()), "");
    // A platform without a cloud host (GitBucket) skips the choice: only its server is asked for.
    for (hosting, title, detail) in host::hostings(kind).into_iter().flatten() {
        let icon = if hosting == Hosting::Cloud { icons::LINK } else { icons::FOLDER };
        let is_selected = wizard.hosting == hosting;
        if parts::choice_row(ui, icon, title, None, detail, is_selected, parts::Mark::Radio)
            .clicked()
            && !is_selected
        {
            wizard.hosting = hosting;
            wizard.host_input.clear();
            wizard.reset_token();
        }
        ui.add_space(theme::style::SPACE_S);
    }

    let resolved = wizard.resolved();
    if host::needs_input(kind, wizard.hosting) {
        server_field(wizard, ui, &resolved);
    } else if !host::has_host_step(kind) {
        parts::small(ui, "Code View connects to Bitbucket Cloud at bitbucket.org.");
    }

    let mut goes_back = false;
    footer(ui, Some(&mut goes_back), |ui| {
        let can_continue = resolved.is_ok();
        let next = ui.add_enabled_ui(can_continue, |ui| {
            buttons::primary_icon(ui, icons::ARROW_RIGHT, "Continue")
        });
        if next.inner.clicked() {
            if let Some(secured) = host::secured_input(&wizard.host_input) {
                wizard.host_input = secured;
            }
            wizard.step = Step::Token;
        }
    });
    if goes_back {
        wizard.step = Step::Platform;
    }
}

/// The server field of the host step, with what it connects to or why it cannot.
fn server_field(wizard: &mut Wizard, ui: &mut Ui, resolved: &Result<ResolvedHost, String>) {
    ui.add_space(theme::style::SPACE_S);
    let (label, example) = host::field(wizard.kind, wizard.hosting);
    let label =
        ui.label(RichText::new(label).font(theme::fonts::semibold_font(theme::style::BODY_SIZE)));
    let response = ui
        .add(
            TextEdit::singleline(&mut wizard.host_input)
                .id_salt("onboarding_host")
                .hint_text(example)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(label.id);
    if response.changed() {
        wizard.reset_token();
    }
    // Until the field is left, a typed plain http address only says it connects over https.
    let secured = host::secured_input(&wizard.host_input);
    if response.lost_focus() {
        if let Some(secured) = &secured {
            wizard.host_input.clone_from(secured);
        }
        if ui.input(|input| input.key_pressed(egui::Key::Enter)) && resolved.is_ok() {
            wizard.step = Step::Token;
        }
    }
    let palette = theme::palette(ui.ctx());
    match resolved {
        Ok(host) => {
            let note = match secured {
                Some(_) => format!(
                    "Connects to {} over https: Code View sends tokens over https only.",
                    host.display()
                ),
                None => format!("Connects to {}", host.display()),
            };
            ui.label(
                RichText::new(note).size(theme::style::SMALL_SIZE).color(palette.text_secondary),
            );
        }
        Err(problem) if !wizard.host_input.trim().is_empty() => {
            ui.label(RichText::new(problem).size(theme::style::SMALL_SIZE).color(palette.error));
        }
        Err(_) => {
            parts::small(ui, "You can paste any address from your browser's address bar.");
        }
    }
}
