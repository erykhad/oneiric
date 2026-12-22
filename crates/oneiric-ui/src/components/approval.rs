//! [`Approval`]: the card that asks the user whether the agent may run a
//! tool call, as the design canvas's "Approval" component (Page 3) and
//! boards 12, 33 and 34 draw it, and its gallery sheet ([`preview`]).

use gpui::{
    AnyElement, App, ClickEvent, IntoElement, ParentElement, Pixels, RenderOnce, Role, Styled,
    Window, div, prelude::FluentBuilder as _, px,
};

use super::{ActionButton, Asker, ClickHandler};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, HEADING_WEIGHT, Radius, StyledTypography as _, TextSize,
};
use crate::view_model::asker::AskerLine;
use crate::view_model::{AlwaysButton, ApprovalCard, Tone};

/// What the card's buttons say, and its state.
pub const ALLOW_LABEL: &str = "Allow";
pub const DENY_LABEL: &str = "Deny";
/// The keys that answer the oldest card while nothing is typed.
pub const ALLOW_KEY: &str = "Enter";
pub const DENY_KEY: &str = "Esc";
pub const NEEDS_APPROVAL_LABEL: &str = "Needs approval";

/// The canvas's rows: what is asked, 34 tall, then its detail and the
/// buttons, 36; 12 in from the sides (6 at the buttons' end).
const ASK_HEIGHT: Pixels = px(34.);
const ANSWER_HEIGHT: Pixels = px(36.);
const INSET: Pixels = px(12.);
const BUTTONS_INSET: Pixels = px(6.);
/// Over the line that says which subagent asks.
const ASKER_TOP: Pixels = px(8.);
/// A title of a thread it asks to create, and under the last one.
const TITLE_HEIGHT: Pixels = px(24.);
const TITLES_BOTTOM: Pixels = px(8.);

/// One tool call waiting for the user: the tool and what it acts on, in
/// monospace, with "Needs approval" in the warning tone; under a rule,
/// what the agent says it does and the Deny button, the button that
/// allows it always when the agent offers that (its rule named, its
/// tooltip saying what it does), and Allow. A subagent's says so over what
/// it asks, which opens the subagent. One that asks to create threads says
/// how many and lists their titles. While an answer is on its way, the
/// buttons wait.
#[derive(IntoElement)]
pub struct Approval {
    card: ApprovalCard,
    on_asker: Option<ClickHandler>,
    on_allow: Option<ClickHandler>,
    on_always: Option<ClickHandler>,
    on_deny: Option<ClickHandler>,
}

impl Approval {
    pub fn new(card: ApprovalCard) -> Self {
        Self {
            card,
            on_asker: None,
            on_allow: None,
            on_always: None,
            on_deny: None,
        }
    }

    /// What a click on the line that says who asks does.
    pub fn on_asker(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_asker = Some(Box::new(handler));
        self
    }

    pub fn on_always(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_always = Some(Box::new(handler));
        self
    }

    pub fn on_allow(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_allow = Some(Box::new(handler));
        self
    }

    pub fn on_deny(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_deny = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Approval {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let card = self.card;
        let button = |selector: String, label: &str, handler: Option<ClickHandler>| {
            let button = ActionButton::new(Tag::new(selector, Role::Button, label))
                .control_size(ControlSize::Small)
                .disabled(card.answering);
            match handler {
                Some(handler) => button.on_click(handler),
                None => button,
            }
        };
        let deny = button(
            selector::deny_approval(&card.request_id),
            DENY_LABEL,
            self.on_deny,
        )
        .subtle()
        .when(card.keys, |button| button.keys(DENY_KEY));
        let always = card.always.clone().map(
            |AlwaysButton {
                 label,
                 rule,
                 tooltip,
             }| {
                let always = button(
                    selector::always_approval(&card.request_id),
                    &match &rule {
                        Some(rule) => format!("{label} {rule}"),
                        None => label.to_owned(),
                    },
                    self.on_always,
                )
                .subtle()
                .tooltip(tooltip);
                // The label's words, then the rule in code type; the tag
                // keeps both for assistive technology.
                match rule {
                    Some(rule) => always.text(label).code(rule),
                    None => always,
                }
            },
        );
        let allow = button(
            selector::allow_approval(&card.request_id),
            ALLOW_LABEL,
            self.on_allow,
        )
        .when(card.keys, |button| button.keys(ALLOW_KEY));
        let creates = !card.threads.is_empty();
        let titles = creates.then(|| {
            div()
                .px(INSET)
                .pb(TITLES_BOTTOM)
                .flex()
                .flex_col()
                .children(card.threads.iter().map(|title| {
                    div().h(TITLE_HEIGHT).flex().items_center().child(
                        div()
                            .min_w_0()
                            .truncate()
                            .typography(TextSize::Ui, cx)
                            .text_color(colors.color(Color::Secondary))
                            .child(title.clone()),
                    )
                }))
        });
        let ask = div()
            .h(ASK_HEIGHT)
            .px(INSET)
            .flex()
            .items_center()
            .gap_2()
            // "Create 6 threads" needs no tool's name, nor code type.
            .when(!creates, |row| {
                row.child(
                    div()
                        .flex_none()
                        .typography(TextSize::Meta, cx)
                        .text_color(colors.color(Color::Muted))
                        .child(card.tool.clone()),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .typography(
                        if creates {
                            TextSize::Ui
                        } else {
                            TextSize::Code
                        },
                        cx,
                    )
                    .text_color(colors.text_strong)
                    .child(card.subject.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.tone(Tone::Warning))
                    .child(NEEDS_APPROVAL_LABEL),
            );
        let answer = div()
            .h(ANSWER_HEIGHT)
            .pl(INSET)
            .pr(BUTTONS_INSET)
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Muted))
                    .children(card.detail.clone()),
            )
            .child(deny)
            .children(always)
            .child(allow);
        let label = match &card.asker {
            None if creates => format!("Claude wants to: {}", card.subject),
            Some(asker) => format!(
                "{} wants to run {}. {}",
                card.tool,
                card.subject,
                asker.label()
            ),
            None => format!("{} wants to run {}", card.tool, card.subject),
        };
        let asker = card.asker.map(|line| {
            let asker = Asker::new(selector::asker(&card.request_id), line);
            div()
                .pt(ASKER_TOP)
                .px(INSET)
                .flex()
                .child(match self.on_asker {
                    Some(open) => asker.on_open(open),
                    None => asker,
                })
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .rounded(Radius::Block.px())
            .border_1()
            .border_color(colors.border_variant)
            .children(asker)
            .child(ask)
            .children(titles)
            .child(div().h(px(1.)).bg(colors.border_variant))
            .child(answer)
            .tagged(Tag::new(
                selector::approval(&card.request_id),
                Role::Group,
                label,
            ))
    }
}

/// The card in each state, for the gallery (`just gallery approval`).
pub fn preview(_window: &mut Window, cx: &mut App) -> AnyElement {
    let card =
        |id: &str, tool: &str, subject: &str, detail: Option<&str>, answering| ApprovalCard {
            request_id: id.into(),
            asker: None,
            tool: tool.into(),
            subject: subject.into(),
            threads: Vec::new(),
            detail: detail.map(Into::into),
            always: None,
            answering,
            keys: !answering,
        };
    let always = |card: ApprovalCard, label, rule: Option<&str>, tooltip: &str| ApprovalCard {
        always: Some(AlwaysButton {
            label,
            rule: rule.map(Into::into),
            tooltip: tooltip.into(),
        }),
        ..card
    };
    let asked = |card: ApprovalCard, name: &str, about: Option<&str>, opens| ApprovalCard {
        asker: Some(AskerLine {
            name: name.into(),
            about: about.map(Into::into),
            opens,
        }),
        ..card
    };
    let cases = [
        (
            "A command, with what the agent says it does",
            card(
                "a",
                "Bash",
                "cargo add gpui-component --features tree-sitter",
                Some("Add the component library to oneiric-ui"),
                false,
            ),
        ),
        (
            "An edit, with nothing more to say",
            card(
                "b",
                "Edit",
                "C:\\work\\oneiric\\crates\\oneiric-ui\\src\\views.rs",
                None,
                false,
            ),
        ),
        (
            "A long command, cut to its first line",
            card(
                "c",
                "Bash",
                "cd crates/oneiric-server && cargo nextest run --no-tests=warn --test turns --test settings …",
                Some("Run the daemon's end-to-end tests"),
                false,
            ),
        ),
        (
            "A command Claude offers a rule for (board 33)",
            always(
                card(
                    "e",
                    "Bash",
                    "pnpm add ioredis",
                    Some("Changes package.json, pnpm-lock.yaml · npm registry"),
                    false,
                ),
                crate::view_model::ALWAYS_ALLOW_LABEL,
                Some("pnpm add"),
                "Don’t ask again in api-server for pnpm add. Claude saves the rule in the project’s settings.",
            ),
        ),
        (
            "An edit: allow all edits (board 34)",
            always(
                card(
                    "f",
                    "Edit",
                    "src/server/middleware/rateLimit.ts",
                    Some("rateLimit.ts"),
                    false,
                ),
                crate::view_model::ALLOW_ALL_EDITS_LABEL,
                None,
                "This thread switches to Accept edits: file edits go ahead, commands still ask.",
            ),
        ),
        (
            "A subagent asks: the line opens it",
            asked(
                card(
                    "g",
                    "Bash",
                    "rg --files src/server/routes",
                    Some("List the route files"),
                    false,
                ),
                "Explore subagent",
                Some("Audit routes/reports"),
                Some("reports".to_owned()),
            ),
        ),
        (
            "A workflow's agent asks",
            asked(
                card("h", "Write", "hello.txt", None, false),
                "blue",
                Some("red-blue workflow"),
                None,
            ),
        ),
        (
            "A subagent nothing more is known of asks",
            asked(
                card("i", "Bash", "ls", Some("List the folder"), false),
                "A subagent",
                None,
                None,
            ),
        ),
        (
            "Answered: the buttons wait",
            card(
                "d",
                "Write",
                "C:\\work\\oneiric\\hello.txt",
                Some("hello.txt"),
                true,
            ),
        ),
    ];
    let colors = cx.colors();
    let (background, text) = (colors.background, colors.text);
    let mut sheet = div()
        .size_full()
        .flex()
        .flex_wrap()
        .content_start()
        .gap_6()
        .p_5()
        .bg(background)
        .text_color(text);
    for (name, card) in cases {
        sheet = sheet.child(
            div()
                .w(px(600.))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .typography(TextSize::Ui, cx)
                        .font_weight(HEADING_WEIGHT)
                        .child(name),
                )
                .child(Approval::new(card).on_asker(|_, _, _| {})),
        );
    }
    sheet.into_any_element()
}
