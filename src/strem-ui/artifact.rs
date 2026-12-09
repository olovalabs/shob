use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use gpui::{
    AnyElement, App, AppContext, Bounds, Hsla, InteractiveElement, IntoElement, ParentElement,
    Role, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, fill, point,
    prelude::FluentBuilder, px, relative, size,
};
use gpui_component::{
    ActiveTheme,
    text::{FencedBlock, TextViewStyle},
    tooltip::Tooltip,
};
use serde::Deserialize;

pub(crate) const LANGUAGE: &str = "shob-chart";
const MAX_BYTES: usize = 24 * 1024;
const PLOT_HEIGHT: f32 = 192.0;
const TICKS: usize = 4;

pub(crate) const INSTRUCTIONS: &str = concat!(
    "For an interactive stacked bar chart in Shob chat, use a fenced `shob-chart` block with JSON. ",
    r#"Shape: {"title":"Weekly totals","series":["A","B"],"controls":[["Count","Share"]],"views":[{"groups":[{"label":"Nov 1","values":[2,3]}]},{"scale":"percent","groups":[{"label":"Nov 1","values":[2,3]}]}]}. "#,
    "Controls are optional; use at most two groups of 2–4 choices. Views follow the Cartesian order (last selector varies fastest). ",
    r#"Each view may include a "unit" and "annotation":{"at":0,"label":"Launch"} (zero-based bar). "#,
    "Use at most 6 series and 40 bars per view, with finite nonnegative values. Only chart actual supplied or measured data.\n",
    "For a multi-slide Markdown card, use a fenced `carousel` block with `<!-- slide -->` on its own line between slides.",
);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Chart {
    title: String,
    series: Vec<String>,
    #[serde(default)]
    controls: Vec<Vec<String>>,
    views: Vec<ChartView>,
    #[serde(skip)]
    selection: Arc<AtomicUsize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChartView {
    groups: Vec<Group>,
    #[serde(default)]
    scale: Scale,
    #[serde(default)]
    unit: String,
    annotation: Option<Annotation>,
    #[serde(skip)]
    plot: Plot,
}

#[derive(Debug, Default)]
struct Plot {
    bars: Arc<[[f32; 6]]>,
    tooltips: Vec<SharedString>,
    ticks: [SharedString; TICKS + 1],
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    label: String,
    values: Vec<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Annotation {
    at: usize,
    label: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scale {
    #[default]
    Absolute,
    Percent,
}

pub(crate) fn parse(language: &str, source: &str) -> Option<Arc<dyn FencedBlock>> {
    if language != LANGUAGE || source.len() > MAX_BYTES {
        return None;
    }
    let mut chart: Chart = serde_json::from_str(source).ok()?;
    if !chart.valid() {
        return None;
    }
    for view in &mut chart.views {
        view.plot = view.prepare_plot(&chart.series);
    }
    Some(Arc::new(chart))
}

fn valid_label(label: &str, max: usize) -> bool {
    !label.trim().is_empty() && label.len() <= max && !label.chars().any(char::is_control)
}

impl Chart {
    fn valid(&self) -> bool {
        valid_label(&self.title, 180)
            && (1..=6).contains(&self.series.len())
            && self.series.iter().all(|label| valid_label(label, 48))
            && self.controls.len() <= 2
            && self.controls.iter().all(|choices| {
                (2..=4).contains(&choices.len())
                    && choices.iter().all(|label| valid_label(label, 32))
            })
            && self.views.len() == self.controls.iter().map(Vec::len).product::<usize>()
            && self.views.iter().all(|view| view.valid(self.series.len()))
    }
}

impl ChartView {
    fn valid(&self, series: usize) -> bool {
        (1..=40).contains(&self.groups.len())
            && (self.unit.is_empty() || valid_label(&self.unit, 24))
            && self
                .annotation
                .as_ref()
                .is_none_or(|note| note.at < self.groups.len() && valid_label(&note.label, 100))
            && self.groups.iter().all(|group| {
                valid_label(&group.label, 48)
                    && group.values.len() == series
                    && group.values.iter().all(|&v| (0.0..=1e15).contains(&v))
            })
    }

    fn ceiling(&self) -> f64 {
        if self.scale == Scale::Percent {
            return 100.0;
        }
        let max = self.groups.iter().map(Group::total).fold(0.0, f64::max);
        if max == 0.0 {
            return 4.0;
        }
        let step = max / TICKS as f64;
        if step < f64::MIN_POSITIVE {
            return max;
        }
        let power = 10_f64.powf(step.log10().floor());
        [1.0, 2.0, 2.5, 5.0, 10.0]
            .into_iter()
            .map(|multiple| (power * multiple) * TICKS as f64)
            .find(|&top| top >= max)
            .unwrap_or(max)
    }

    fn denominator(&self, group: &Group, ceiling: f64) -> f64 {
        if self.scale == Scale::Percent {
            group.total()
        } else {
            ceiling
        }
    }

    fn prepare_plot(&self, series: &[String]) -> Plot {
        let ceiling = self.ceiling();
        let bars = self
            .groups
            .iter()
            .map(|group| {
                let denominator = self.denominator(group, ceiling);
                let mut values = [0.0; 6];
                if denominator > 0.0 {
                    for (height, &value) in values.iter_mut().zip(&group.values) {
                        *height = (value / denominator) as f32;
                    }
                }
                values
            })
            .collect();
        Plot {
            bars,
            tooltips: self
                .groups
                .iter()
                .map(|group| self.tooltip(group, series).into())
                .collect(),
            ticks: std::array::from_fn(|tick| {
                let value = ceiling * ((TICKS - tick) as f64 / TICKS as f64);
                if self.scale == Scale::Percent {
                    format!("{value:.0}%").into()
                } else {
                    fmt_value(value).into()
                }
            }),
        }
    }

    fn tooltip(&self, group: &Group, series: &[String]) -> String {
        let mut text = group.label.clone();
        let total = group.total();
        for (label, &value) in series.iter().zip(&group.values) {
            use std::fmt::Write as _;
            let _ = write!(text, "\n{label}: {}", fmt_value(value));
            if !self.unit.is_empty() {
                let _ = write!(text, " {}", self.unit);
            }
            if self.scale == Scale::Percent && total > 0.0 {
                let _ = write!(text, " ({:.1}%)", (value / total) * 100.0);
            }
        }
        text
    }
}

impl Group {
    fn total(&self) -> f64 {
        self.values.iter().sum()
    }
}

fn fmt_value(value: f64) -> String {
    if value == 0.0 || (value.fract() == 0.0 && value < 1e6) {
        return format!("{value:.0}");
    }
    if !(0.01..1e6).contains(&value) {
        return format!("{value:.2e}");
    }
    format!("{value:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

#[derive(Clone, Copy)]
struct ChartColors {
    surface: Hsla,
    foreground: Hsla,
    muted: Hsla,
    border: Hsla,
    selection: Hsla,
    accent: Hsla,
    series: [Hsla; 6],
}

impl FencedBlock for Chart {
    fn estimated_height(&self) -> f32 {
        PLOT_HEIGHT + 135.0
    }

    fn render(&self, style: &TextViewStyle, window: &mut Window, cx: &mut App) -> AnyElement {
        let theme = cx.theme();
        let colors = ChartColors {
            surface: style
                .colors
                .as_ref()
                .map_or(theme.background, |c| c.code_bg),
            foreground: style
                .colors
                .as_ref()
                .map_or(theme.foreground, |c| c.text_base),
            muted: style
                .colors
                .as_ref()
                .map_or(theme.muted_foreground, |c| c.text_muted),
            border: style
                .colors
                .as_ref()
                .map_or(theme.border, |c| c.border_base),
            selection: theme.list_active,
            accent: style.colors.as_ref().map_or(theme.primary, |c| c.link),
            series: [
                theme.blue,
                theme.green,
                theme.yellow,
                theme.magenta,
                theme.red,
                theme.muted_foreground,
            ],
        };
        let selection = self.selection.load(Ordering::Relaxed);
        let view = &self.views[selection];
        let entity = window.current_view();
        let control_count = self.controls.len();
        let mut stride = self.views.len();
        let controls = self.controls.iter().enumerate().map(|(control, choices)| {
            stride /= choices.len();
            let selected = (selection / stride) % choices.len();
            let stride = stride;
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .rounded(px(7.0))
                .border_1()
                .border_color(colors.border)
                .p(px(2.0))
                .children(choices.iter().enumerate().map(|(index, label)| {
                    let active = index == selected;
                    let state = self.selection.clone();
                    let num_choices = choices.len();
                    let select = move |cx: &mut App| {
                        let current = state.load(Ordering::Relaxed);
                        let offset = (current / stride) % num_choices;
                        state.store(
                            current - offset * stride + index * stride,
                            Ordering::Relaxed,
                        );
                        cx.notify(entity);
                    };
                    div()
                        .id(("chart-choice", control * 4 + index))
                        .debug_selector(move || format!("shob-chart-option-{control}-{index}"))
                        .occlude()
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(if active {
                            format!("{label}, selected")
                        } else {
                            label.clone()
                        })
                        .cursor_pointer()
                        .rounded(px(5.0))
                        .px(px(7.0))
                        .py(px(2.0))
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(if active {
                            colors.foreground
                        } else {
                            colors.muted
                        })
                        .when(active, |button| button.bg(colors.selection))
                        .hover(move |button| {
                            button.bg(colors.selection).text_color(colors.foreground)
                        })
                        .focus_visible(move |button| {
                            button.bg(colors.selection).text_color(colors.foreground)
                        })
                        .child(label.clone())
                        .on_click({
                            let select = select.clone();
                            move |_, _, cx| {
                                cx.stop_propagation();
                                select(cx);
                            }
                        })
                        .on_key_down(move |event, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                select(cx);
                            }
                        })
                }))
        });
        div()
            .debug_selector(|| "shob-chart".into())
            .w_full()
            .min_w_0()
            .p(px(14.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(colors.border)
            .bg(colors.surface)
            .text_color(colors.foreground)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.title.clone()),
                    )
                    .when(control_count > 0, |header| {
                        header.child(div().flex().flex_wrap().gap(px(6.0)).children(controls))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(12.0))
                    .gap_y(px(4.0))
                    .text_size(px(12.0))
                    .text_color(colors.muted)
                    .children(self.series.iter().zip(colors.series).map(|(label, color)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(div().size(px(9.0)).rounded(px(2.0)).bg(color))
                            .child(label.clone())
                    })),
            )
            .when_some(view.annotation.as_ref(), |card, note| {
                card.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(colors.accent)
                        .child(note.label.clone()),
                )
            })
            .child(
                div()
                    .debug_selector(move || format!("shob-chart-view-{selection}"))
                    .child(render_plot(view, colors)),
            )
            .into_any_element()
    }
}

fn render_plot(view: &ChartView, colors: ChartColors) -> impl IntoElement {
    let groups = view.groups.len();
    let marker = view.annotation.as_ref().map(|note| note.at);
    let bars = view.plot.bars.clone();
    let graph = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let height = bounds.size.height;
            let width = bounds.size.width;
            let slot = width / groups as f32;
            let bar_width = (slot * 0.66).min(px(56.0));
            for tick in 0..=TICKS {
                let y = bounds.top() + (height - px(1.0)) * (tick as f32 / TICKS as f32);
                window.paint_quad(fill(
                    Bounds::new(point(bounds.left(), y), size(width, px(1.0))),
                    colors.border,
                ));
            }
            for (index, values) in bars.iter().enumerate() {
                let x = bounds.left() + slot * (index as f32 + 0.5) - bar_width / 2.0;
                let mut y = bounds.bottom();
                for (&fraction, color) in values.iter().zip(colors.series) {
                    let segment = (height * fraction).min(y - bounds.top());
                    if segment > px(0.0) {
                        y -= segment;
                        window.paint_quad(fill(
                            Bounds::new(point(x, y), size(bar_width, segment)),
                            color,
                        ));
                    }
                }
            }
        },
    )
    .absolute()
    .size_full();
    let stride = groups.div_ceil(12);
    div()
        .flex()
        .gap(px(6.0))
        .text_size(px(10.0))
        .line_height(px(12.0))
        .text_color(colors.muted)
        .child(
            div()
                .relative()
                .w(px(43.0))
                .flex_shrink_0()
                .h(px(PLOT_HEIGHT))
                .children(view.plot.ticks.iter().enumerate().map(|(tick, label)| {
                    div()
                        .absolute()
                        .right(px(0.0))
                        .top(relative(tick as f32 / TICKS as f32))
                        .mt(-px(6.0))
                        .child(label.clone())
                })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .relative()
                        .h(px(PLOT_HEIGHT))
                        .child(graph)
                        .when_some(marker, |plot, index| {
                            plot.child(
                                div()
                                    .absolute()
                                    .top(px(0.0))
                                    .h_full()
                                    .left(relative(index as f32 / groups as f32))
                                    .border_l_1()
                                    .border_dashed()
                                    .border_color(colors.accent),
                            )
                        })
                        .child(div().absolute().inset_0().flex().children(
                            view.plot.tooltips.iter().cloned().enumerate().map(
                                |(index, tooltip)| {
                                    div()
                                        .id(("chart-bar", index))
                                        .flex_1()
                                        .min_w_0()
                                        .h_full()
                                        .hover(move |bar| bar.bg(colors.accent.opacity(0.10)))
                                        .tooltip(move |_, cx| {
                                            cx.new(|_| Tooltip::new(tooltip.clone())).into()
                                        })
                                },
                            ),
                        )),
                )
                .child(div().flex().children(view.groups.iter().enumerate().map(
                    |(index, group)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_center()
                            .truncate()
                            .when(index % stride == 0, |label| {
                                label.child(group.label.clone())
                            })
                    },
                ))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_rejects_invalid_or_unbounded_payloads() {
        let valid = r#"{"title":"Totals","series":["A"],"views":[{"groups":[{"label":"Week 1","values":[12]}]}]}"#;
        assert!(parse(LANGUAGE, valid).is_some());
        let invalid = [
            valid.replace("[12]", "[-12]"),
            valid.replace("[12]", "[1e200]"),
            valid.replace("[12]", "[12,13]"),
            valid.replace("\"title\":", "\"controls\":[[\"A\",\"B\"]],\"title\":"),
            valid.replace(
                "\"groups\":",
                "\"annotation\":{\"at\":1,\"label\":\"Outside\"},\"groups\":",
            ),
            format!("{valid}{}", " ".repeat(MAX_BYTES)),
        ];
        for source in invalid {
            assert!(parse(LANGUAGE, &source).is_none());
        }
        assert!(parse("json", valid).is_none());
    }

    #[test]
    fn percentages_normalize_each_stack_without_dividing_empty_groups() {
        let source = r#"{"scale":"percent","groups":[{"label":"One","values":[2,6]},{"label":"Empty","values":[0,0]}]}"#;
        let view: ChartView = serde_json::from_str(source).unwrap();
        let plot = view.prepare_plot(&["A".to_owned(), "B".to_owned()]);
        assert_eq!(plot.bars[0], [0.25, 0.75, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(plot.bars[1], [0.0; 6]);
        assert_eq!(plot.ticks[0], "100%");
        assert!(plot.tooltips[0].contains("B: 6 (75.0%)"));
    }
}
