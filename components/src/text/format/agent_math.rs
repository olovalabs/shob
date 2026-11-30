use std::iter::Peekable;

use gpui::{AnyElement, App, IntoElement, ParentElement, SharedString, Styled, div, px};
use pulldown_latex::{
    Parser, Storage,
    event::{Content, Event, Grouping, ScriptType, Visual},
};

use crate::{ActiveTheme, h_flex, v_flex};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Formula {
    Text(SharedString),
    Row(Vec<Self>),
    Fraction(Box<Self>, Box<Self>),
    Root(Box<Self>, Option<Box<Self>>),
    Script(Box<Self>, Option<Box<Self>>, Option<Box<Self>>),
}

impl Formula {
    pub(crate) fn parse(source: &str) -> Option<Self> {
        if source.len() > 2048
            || source.split('\\').skip(1).any(|command| {
                let end = command
                    .find(|c: char| !c.is_ascii_alphabetic())
                    .unwrap_or(command.len());
                matches!(
                    &command[..end],
                    "def" | "let" | "futurelet" | "newcommand" | "renewcommand" | "providecommand"
                )
            })
        {
            return None;
        }
        let storage = Storage::new();
        let parsed: Vec<_> = Parser::new(source, &storage)
            .take(513)
            .collect::<Result<_, _>>()
            .ok()?;
        if parsed.len() > 512 {
            return None;
        }
        let mut events = parsed.into_iter().peekable();
        let formula = Self::row(&mut events, 0)?;
        events.next().is_none().then_some(formula)
    }

    fn row<'a>(
        events: &mut Peekable<impl Iterator<Item = Event<'a>>>,
        depth: usize,
    ) -> Option<Self> {
        let mut children = Vec::new();
        while events
            .peek()
            .is_some_and(|event| !matches!(event, Event::End))
        {
            children.push(Self::next(events, depth)?);
        }
        Some(Self::Row(children))
    }

    fn next<'a>(
        events: &mut Peekable<impl Iterator<Item = Event<'a>>>,
        depth: usize,
    ) -> Option<Self> {
        if depth > 24 {
            return None;
        }
        let event = events.next()?;
        let mut child = || Self::next(events, depth + 1).map(Box::new);
        Some(match event {
            Event::Content(content) => {
                let text: SharedString = match content {
                    Content::Text(value) | Content::Number(value) | Content::Function(value) => {
                        value.to_owned().into()
                    }
                    Content::Ordinary { content, .. }
                    | Content::LargeOp { content, .. }
                    | Content::Delimiter { content, .. }
                    | Content::Punctuation(content) => content.to_string().into(),
                    Content::BinaryOp { content, .. } => format!(" {content} ").into(),
                    Content::Relation { content, .. } => {
                        let mut buffer = [0; 8];
                        let relation =
                            str::from_utf8(content.encode_utf8_to_buf(&mut buffer)).ok()?;
                        format!(" {relation} ").into()
                    }
                };
                Self::Text(text)
            }
            Event::Space { .. } => Self::Text(" ".into()),
            Event::Begin(Grouping::Normal) => {
                let row = Self::row(events, depth + 1)?;
                matches!(events.next(), Some(Event::End)).then_some(row)?
            }
            Event::Visual(Visual::Fraction(None)) => Self::Fraction(child()?, child()?),
            Event::Visual(Visual::SquareRoot) => Self::Root(child()?, None),
            Event::Visual(Visual::Root) => Self::Root(child()?, Some(child()?)),
            Event::Script { ty, .. } => {
                let base = child()?;
                match ty {
                    ScriptType::Subscript => Self::Script(base, Some(child()?), None),
                    ScriptType::Superscript => Self::Script(base, None, Some(child()?)),
                    ScriptType::SubSuperscript => {
                        Self::Script(base, Some(child()?), Some(child()?))
                    }
                }
            }
            _ => return None,
        })
    }

    pub(crate) fn inline(&self) -> String {
        match self {
            Self::Text(text) => text.to_string(),
            Self::Row(children) => children.iter().map(Self::inline).collect(),
            Self::Fraction(numerator, denominator) => {
                format!("({})⁄({})", numerator.inline(), denominator.inline())
            }
            Self::Root(value, index) => format!(
                "{}√({})",
                index
                    .as_ref()
                    .map_or_else(String::new, |index| index.script(true)),
                value.inline()
            ),
            Self::Script(base, sub, sup) => {
                let mut value = base.inline();
                if let Some(sub) = sub {
                    value.push_str(&sub.script(false));
                }
                if let Some(sup) = sup {
                    value.push_str(&sup.script(true));
                }
                value
            }
        }
    }

    fn script(&self, raised: bool) -> String {
        const VALUES: &str = "0123456789+-=()";
        let glyphs: Vec<_> = if raised {
            "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾"
        } else {
            "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎"
        }
        .chars()
        .collect();
        let text = self.inline();
        text.chars()
            .map(|c| VALUES.find(c).map(|index| glyphs[index]))
            .collect::<Option<String>>()
            .unwrap_or_else(|| format!("{}({text})", if raised { "^" } else { "_" }))
    }

    pub(crate) fn render(&self, size: f32, cx: &App) -> AnyElement {
        let color = cx.theme().foreground;
        match self {
            Self::Text(text) => div()
                .text_size(px(size))
                .line_height(px(size * 1.3))
                .whitespace_nowrap()
                .child(text.clone())
                .into_any_element(),
            Self::Row(children) => h_flex()
                .items_center()
                .children(children.iter().map(|child| child.render(size, cx)))
                .into_any_element(),
            Self::Fraction(numerator, denominator) => v_flex()
                .mx(px(2.))
                .items_center()
                .child(
                    h_flex()
                        .w_full()
                        .justify_center()
                        .px(px(3.))
                        .pb(px(1.))
                        .border_b_1()
                        .border_color(color)
                        .child(numerator.render(size * 0.84, cx)),
                )
                .child(denominator.render(size * 0.84, cx))
                .into_any_element(),
            Self::Root(value, index) => h_flex()
                .items_start()
                .children(index.as_ref().map(|index| index.render(size * 0.6, cx)))
                .child(div().text_size(px(size)).child("√"))
                .child(
                    div()
                        .border_t_1()
                        .border_color(color)
                        .child(value.render(size, cx)),
                )
                .into_any_element(),
            Self::Script(base, sub, sup) => h_flex()
                .items_center()
                .child(base.render(size, cx))
                .child(
                    v_flex()
                        .justify_center()
                        .children(sup.as_ref().map(|sup| sup.render(size * 0.68, cx)))
                        .child(div().h(px(size * 0.36)))
                        .children(sub.as_ref().map(|sub| sub.render(size * 0.68, cx))),
                )
                .into_any_element(),
        }
    }
}
