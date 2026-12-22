//! [`Approval`]: the card that asks the user whether the agent may run a
//! tool call, as the design canvas's "Approval" component (Page 3) and
//! boards 12, 33 and 34 draw it, and its gallery sheet ([`preview`]).

use gpui::{
    AnyElement, App, ClickEvent, IntoElement, ParentElement, Pixels, RenderOnce, Role, Styled,
    Window, div, prelude::*, px, svg,
};
use std::rc::Rc;

use super::{ActionButton, Asker, ClickHandler};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, HEADING_WEIGHT, IconSize, Radius, StyledTypography as _,
    TextSize,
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
/// A line of a thread it asks to create, and under the last one; how tall
/// they get before they scroll, and how far in a task is, under its title.
const THREAD_HEIGHT: Pixels = px(26.);
const THREADS_BOTTOM: Pixels = px(8.);
const THREADS_MAX_HEIGHT: Pixels = px(320.);
const TASK_INSET: Pixels = px(20.);
const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";

/// What a click on a thread's line does, given its place; `None` for the
/// line that lists them all.
type ThreadHandler = Rc<dyn Fn(Option<usize>, &mut Window, &mut App)>;

/// One tool call waiting for the user: the tool and what it acts on, in
/// monospace, with "Needs approval" in the warning tone; under a rule,
/// what the agent says it does and the Deny button, the button that
/// allows it always when the agent offers that (its rule named, its
/// tooltip saying what it does), and Allow. A subagent's says so over what
/// it asks, which opens the subagent. One that asks to create threads says
/// how many and lists them, each opening to its task. While an answer is on its way, the
/// buttons wait.
#[derive(IntoElement)]
pub struct Approval {
    card: ApprovalCard,
    on_asker: Option<ClickHandler>,
    on_allow: Option<ClickHandler>,
    on_always: Option<ClickHandler>,
    on_deny: Option<ClickHandler>,
    on_thread: Option<ThreadHandler>,
}

impl Approval {
    pub fn new(card: ApprovalCard) -> Self {
        Self {
            card,
            on_asker: None,
            on_allow: None,
            on_always: None,
            on_deny: None,
            on_thread: None,
        }
    }

    /// What a click on a thread it asks to create does, given its place,
    /// or (`None`) on the line that lists them all.
    pub fn on_thread(
        mut self,
        handler: impl Fn(Option<usize>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_thread = Some(Rc::new(handler));
        self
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
        let threads = creates.then(|| {
            let line = |place: Option<usize>, label: &str, content: Vec<AnyElement>| {
                let handler = self.on_thread.clone();
                let selector = selector::asked_thread(&card.request_id, place);
                div()
                    .id(selector.clone())
                    .h(THREAD_HEIGHT)
                    .flex_none()
                    .px(INSET)
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|style| style.bg(colors.ghost_element_hover))
                    .when_some(handler, |line, handler| {
                        line.on_click(move |_, window, cx| handler(place, window, cx))
                    })
                    .children(content)
                    .tagged(Tag::new(selector, Role::Button, label))
                    .into_any_element()
            };
            let mut lines: Vec<AnyElement> = Vec::new();
            for (index, thread) in card.threads.iter().enumerate() {
                let chevron = if thread.open {
                    CHEVRON_DOWN_ICON
                } else {
                    CHEVRON_RIGHT_ICON
                };
                let chevron = svg()
                    .flex_none()
                    .path(chevron)
                    .size(IconSize::XSmall.px())
                    .text_color(colors.color(Color::Placeholder));
                let title = div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .typography(TextSize::Ui, cx)
                    .text_color(colors.color(Color::Secondary))
                    .child(thread.title.clone());
                let meta = thread.meta.clone().map(|meta| {
                    div()
                        .flex_none()
                        .typography(TextSize::Meta, cx)
                        .text_color(colors.color(Color::Placeholder))
                        .child(meta)
                        .into_any_element()
                });
                let content = [chevron.into_any_element(), title.into_any_element()]
                    .into_iter()
                    .chain(meta)
                    .collect();
                lines.push(line(Some(index), &thread.title, content));
                if thread.open {
                    lines.push(
                        div()
                            .flex_none()
                            .pl(INSET + TASK_INSET)
                            .pr(INSET)
                            .pb_1()
                            .typography(TextSize::Meta, cx)
                            .text_color(colors.color(Color::Muted))
                            .child(thread.task.clone())
                            .into_any_element(),
                    );
                }
            }
            lines.extend(card.more.map(|more| {
                let label = format!("Show {more} more");
                let text = div()
                    .pl(TASK_INSET)
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Muted))
                    .child(label.clone())
                    .into_any_element();
                line(None, &label, vec![text])
            }));
            div()
                .id(format!("asked-threads-{}", card.request_id))
                .max_h(THREADS_MAX_HEIGHT)
                .overflow_y_scroll()
                .pb(THREADS_BOTTOM)
                .flex()
                .flex_col()
                .children(lines)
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
            _ if creates => {
                let titles: Vec<&str> = card.threads.iter().map(|t| t.title.as_str()).collect();
                let more = card.more.map(|n| format!(", and {n} more"));
                format!(
                    "Claude wants to: {}: {}{}",
                    card.subject,
                    titles.join(", "),
                    more.unwrap_or_default()
                )
            }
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
            .children(threads)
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
            more: None,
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
