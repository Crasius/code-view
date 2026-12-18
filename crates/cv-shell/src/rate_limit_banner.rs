//! A calm strip above every screen while a host rate-limits a connection: who, how long until the
//! queued requests go out on their own, and the ways forward (retry now, read the platform's
//! limits, and add a token to an anonymous connection).

use egui::{Align, Frame, Layout, Margin, RichText, Stroke, Ui};
use review_core::ProviderKind;
use review_core::http::{self, Api, ProbeState};

use cv_base::theme::{self, Palette, icons, style};
use cv_runtime::intents;
use cv_services::Services;
use cv_services::connection::traffic::{RateLimited, rate_limit_docs};
use cv_widgets::time_text;
use cv_widgets::{buttons, glyph, provider_icon};

/// Most notices shown at once; the soonest resumes come first.
const MAX_SHOWN: usize = 2;

pub fn show(ui: &mut Ui, services: &Services) {
    let limited = services.rate_limited();
    if limited.is_empty() {
        return;
    }
    // The countdowns' next change, also of a notice not shown yet: it ends, and the next moves up.
    if let Some(next) =
        limited.iter().map(|notice| time_text::countdown_changes_in(notice.resumes_in)).min()
    {
        ui.ctx().request_repaint_after(next);
    }
    let palette = theme::palette(ui.ctx());
    for notice in limited.iter().take(MAX_SHOWN) {
        strip(ui, notice, &palette);
    }
}

/// One notice: the clock, what waits and for how long, and the ways forward.
fn strip(ui: &mut Ui, notice: &RateLimited, palette: &Palette) {
    let platform = notice.connection.kind.label();
    let probe =
        http::pause_of(&notice.origin, notice.api).map_or(ProbeState::None, |pause| pause.probe);
    let (headline, detail) = texts(notice, platform, probe);
    Frame::new()
        .fill(palette.surface_subtle)
        .stroke(Stroke::new(1.0, palette.border))
        .inner_margin(Margin::symmetric(16, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                glyph::decorative(
                    ui,
                    RichText::new(icons::CLOCK).size(18.0).color(palette.accent_text),
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new(headline)
                            .font(theme::fonts::semibold_font(style::BODY_SIZE))
                            .color(palette.text),
                    );
                    ui.horizontal(|ui| {
                        let connection = &notice.connection;
                        provider_icon::show(
                            ui,
                            connection.kind,
                            connection.base_url(),
                            icons::SIZE_SMALL,
                        );
                        ui.label(
                            RichText::new(detail)
                                .size(style::SMALL_SIZE)
                                .color(palette.text_secondary),
                        );
                    });
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    actions(ui, notice, platform, probe == ProbeState::Out);
                });
            });
        });
}

/// The headline and the detail line of `notice`, with where "Retry now"'s probe stands: out (one
/// request is on its way as the test) or armed (the next request to the host will be).
fn texts(notice: &RateLimited, platform: &str, probe: ProbeState) -> (String, String) {
    let name = &notice.connection.name;
    let resumes_in = time_text::countdown(notice.resumes_in);
    let what = match notice.api {
        Api::Rest => "this connection",
        Api::GraphQl => "this connection's GraphQL requests",
    };
    match probe {
        ProbeState::Out => {
            return (
                format!("{platform} is rate-limiting {what} — trying one request now"),
                format!(
                    "{name}: one request is on its way as a test. If {platform} still refuses it, the rest go out on their own in {resumes_in}."
                ),
            );
        }
        ProbeState::Armed => {
            return (
                format!("{platform} is rate-limiting {what} — retrying in {resumes_in}"),
                format!(
                    "{name}: the next request to {platform} goes out as a test. Until one does, the rest go out on their own in {resumes_in}."
                ),
            );
        }
        ProbeState::None => {}
    }
    match notice.api {
        Api::Rest => (
            format!(
                "{platform} is rate-limiting this connection — retrying in {}",
                time_text::countdown(notice.resumes_in)
            ),
            format!(
                "{}: requests wait and go out on their own when {platform} accepts them again.",
                notice.connection.name
            ),
        ),
        // GraphQL is metered apart from REST; what a platform reads through it waits meanwhile
        // (GitHub: the lists and details; GitLab, which lists through REST: the rows' statuses,
        // line counts and a pipeline graph's job dependencies), and the rest loads as usual.
        Api::GraphQl => {
            let what = match notice.connection.kind {
                ProviderKind::GitLab => "row statuses, line counts and pipeline job dependencies",
                ProviderKind::GitHub
                | ProviderKind::AzureDevOps
                | ProviderKind::GitBucket
                | ProviderKind::Bitbucket => "lists and details",
            };
            (
                format!(
                    "{platform} is rate-limiting this connection's GraphQL requests — retrying in {}",
                    time_text::countdown(notice.resumes_in)
                ),
                format!(
                    "{}: {what} read through GraphQL wait and go out on their own when {platform} accepts them again.",
                    notice.connection.name
                ),
            )
        }
    }
}

/// The platform's limits where it documents them, retry now (shown disabled only while its probe
/// is out: armed, it stays usable), and for an anonymous connection: add a token.
fn actions(ui: &mut Ui, notice: &RateLimited, platform: &str, is_probing: bool) {
    if let Some(docs) = rate_limit_docs(&notice.connection) {
        let docs_label = format!("Open {platform} rate limit docs");
        if buttons::secondary_icon(ui, icons::ARROW_SQUARE_OUT, &docs_label)
            .on_hover_text(docs)
            .clicked()
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(docs));
        }
    }
    if is_probing {
        ui.add_enabled_ui(false, |ui| {
            buttons::secondary_icon(ui, icons::ARROW_CLOCKWISE, "Trying")
        });
    } else if buttons::secondary_icon(ui, icons::ARROW_CLOCKWISE, "Retry now").clicked() {
        http::probe(&notice.origin);
        // The next frame says the probe is out; nothing else asks for one.
        ui.ctx().request_repaint();
    }
    // Anonymous limits are the tightest; a token is the lasting way out.
    if notice.connection.token().is_none()
        && buttons::secondary_icon(ui, icons::KEY, "Add a token")
            .on_hover_text(format!("{platform} allows signed-in connections far more requests"))
            .clicked()
    {
        intents::request_fix(ui.ctx(), &notice.connection.id);
    }
}

#[cfg(test)]
mod tests {
    use cv_services::connection::traffic::RateLimited;
    use cv_widgets::time_text::{self, countdown_changes_in};
    use review_core::http::{Api, ProbeState};
    use review_core::{Connection, ProviderKind};
    use std::time::Duration;

    /// Regression (rate-limit-hold-display-wrong): the GraphQL line said everything else loads as
    /// usual, while the lists, read through GraphQL, waited too. It names what waits.
    #[test]
    fn the_graphql_banner_says_lists_wait() {
        let notice = RateLimited {
            connection: Connection {
                id: "gh".to_owned(),
                name: "Work GitHub".to_owned(),
                kind: ProviderKind::GitHub,
                base_url: "https://api.github.com".to_owned(),
                organizations: Vec::new(),
                token: Some("mock-only".to_owned()),
                password: None,
            },
            origin: "https://api.github.com".to_owned(),
            api: Api::GraphQl,
            resumes_in: Duration::from_secs(90),
        };
        let (headline, detail) = super::texts(&notice, "GitHub", ProbeState::None);
        assert_eq!(
            detail,
            "Work GitHub: lists and details read through GraphQL wait and go out on their own when GitHub accepts them again."
        );
        assert!(headline.contains("GraphQL requests"), "{headline}");
        // GitLab lists through REST; the rows' statuses, line counts and job dependencies read
        // GraphQL.
        let gitlab = RateLimited {
            connection: Connection {
                name: "Work GitLab".to_owned(),
                kind: ProviderKind::GitLab,
                ..notice.connection.clone()
            },
            ..notice.clone()
        };
        let (_, detail) = super::texts(&gitlab, "GitLab", ProbeState::None);
        assert_eq!(
            detail,
            "Work GitLab: row statuses, line counts and pipeline job dependencies read through GraphQL wait and go out on their own when GitLab accepts them again."
        );
        let rest = RateLimited { api: Api::Rest, ..notice };
        let (_, detail) = super::texts(&rest, "GitHub", ProbeState::None);
        assert_eq!(
            detail,
            "Work GitHub: requests wait and go out on their own when GitHub accepts them again.",
            "the REST line stays"
        );
    }

    /// The page wakes when the banner's text changes, not before: once a minute while it counts
    /// minutes. The wake times themselves are `time_text`'s test.
    #[test]
    fn wakes_when_the_text_changes() {
        for remaining in [
            Duration::from_millis(2_390_400),
            Duration::from_mins(11),
            Duration::from_secs(600),
            Duration::from_millis(185_500),
            Duration::from_secs(120),
            Duration::from_millis(41_200),
            Duration::from_millis(400),
        ] {
            let wake = countdown_changes_in(remaining);
            let text = time_text::countdown(remaining);
            let at_wake = remaining.saturating_sub(wake);
            let before = at_wake + Duration::from_millis(1);
            assert_eq!(
                time_text::countdown(before),
                text,
                "{remaining:?}: unchanged until the wake"
            );
            if !at_wake.is_zero() {
                assert_ne!(time_text::countdown(at_wake), text, "{remaining:?}: changed at it");
            }
        }
    }
}
