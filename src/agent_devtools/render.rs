use super::*;
use crate::{MONO_FONT, theme::ThemeTokens};
use gpui::{
    Div, ElementId, HighlightStyle, InteractiveElement, IntoElement, ParentElement, Render,
    Stateful, StatefulInteractiveElement, Styled, StyledText, div, prelude::FluentBuilder, px,
};
use gpui_component::{Sizable, input::Input};

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(6.))
        .flex_shrink_0()
}

fn column() -> Div {
    div().flex().flex_col().min_w_0().gap(px(8.))
}

fn field(input: &Entity<InputState>) -> Div {
    div().min_w_0().flex_1().child(Input::new(input).small())
}

fn button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    active: bool,
    cx: &Context<DevTools>,
    action: impl Fn(&mut DevTools, &mut Window, &mut Context<DevTools>) + 'static,
) -> Stateful<Div> {
    let t = *active_tokens(cx);
    let text = text.into();
    div()
        .id(id)
        .flex_shrink_0()
        .rounded(px(6.))
        .px(px(9.))
        .py(px(5.))
        .whitespace_nowrap()
        .bg(if active {
            t.primary_btn_bg
        } else {
            t.secondary_btn_bg
        })
        .text_color(if active {
            t.primary_btn_fg
        } else {
            t.secondary_btn_fg
        })
        .hover(move |s| {
            s.bg(if active {
                t.primary_btn_hover
            } else {
                t.secondary_btn_hover
            })
        })
        .cursor_pointer()
        .tab_index(0)
        .role(gpui::Role::Button)
        .aria_label(text.clone())
        .child(text)
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            action(this, window, cx);
            cx.notify();
        }))
}

impl Render for DevTools {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *active_tokens(cx);
        let mut container = column()
            .size_full()
            .text_size(px(12.))
            .text_color(t.text_primary);
        let Some(root) = &self.root else {
            return container.child("This pane is closed.");
        };
        let mut tabs = row();
        for (tab, label) in [
            (Tab::Problems, "Problems"),
            (Tab::Symbols, "Symbols"),
            (Tab::Debug, "Debugger"),
        ] {
            tabs = tabs.child(button(
                label,
                label,
                self.tab == tab,
                cx,
                move |this, _, _| {
                    this.tab = tab;
                    this.source = None;
                },
            ));
        }
        if self.debug.live() && self.tab != Tab::Debug {
            tabs = tabs.child(
                div()
                    .text_color(t.block_warning)
                    .child(self.debug.status.clone()),
            );
        }
        container = container.child(
            tabs.child(
                div()
                    .ml_auto()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_muted)
                    .child(root.display().to_string()),
            ),
        );
        let session = if self.tab == Tab::Debug {
            &self.debugger
        } else {
            &self.analysis
        };
        if let Some(error) = &session.error {
            container = container.child(div().text_color(t.block_failure).child(error.clone()));
        }
        let content = match self.tab {
            Tab::Problems | Tab::Symbols => self.results(t, cx),
            Tab::Debug => self.debugger(t, cx),
        };
        container = container.child(content);
        if let Some(source) = &self.source {
            container = container.child(self.preview(source, t, cx));
        }
        container
    }
}

impl DevTools {
    fn results(&self, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let checking = self.tab == Tab::Problems;
        let listing = if checking {
            &self.problems
        } else {
            &self.symbols
        };
        let mut view = column().flex_1().min_h_0();
        if !checking {
            view = view.child(
                row()
                    .child(field(&self.location))
                    .child(field(&self.symbol)),
            );
        }
        let controls = if self.analysis.pending.is_some() {
            row().child("Working…").child(button(
                "cancel-query",
                "Cancel",
                false,
                cx,
                |this, _, _| this.analysis = Session::default(),
            ))
        } else if checking {
            row().child(button("check", "Check project", true, cx, |this, _, cx| {
                this.request(Tab::Problems, Ok(json!({"action":"problems"})), cx);
            }))
        } else {
            let mut controls = row().flex_wrap();
            for (action, title) in [
                ("definition", "Definition"),
                ("references", "References"),
                ("symbols", "Workspace symbols"),
            ] {
                controls = controls.child(button(
                    action,
                    title,
                    action == "definition",
                    cx,
                    move |this, _, cx| {
                        this.request(Tab::Symbols, this.query(action, cx), cx);
                    },
                ));
            }
            controls.child(button("open", "Go to line", false, cx, |this, _, cx| {
                match Location::parse(&this.location.read(cx).value()) {
                    Ok(loc) => {
                        this.analysis.error = None;
                        this.navigate(loc, cx);
                    }
                    Err(message) => this.analysis.error = Some(message.into()),
                }
            }))
        };
        view = view.child(controls);
        let Some(results) = &listing.results else {
            return view.child(column().p(px(14.)).bg(t.card_bg).rounded(px(8.)).text_color(t.text_secondary)
                .child(if checking { "Find errors and warnings across your project" } else { "Jump to a declaration or find every use" })
                .child(if checking { "Runs the project's local Rust, TypeScript, Go and Python checks. Use only in trusted projects: build scripts and project tools may execute." } else { "Enter a source file and a symbol, or file:line:column. Workspace symbols searches the file’s language server by name. Use only with trusted project tools." }));
        };
        let mut summary = row().flex_wrap();
        let errors = results.items.iter().filter(|item| !item.warning).count();
        if checking {
            for (key, label, filter) in [
                ("all", "All".to_string(), None),
                ("errors", format!("{errors} errors"), Some(false)),
                (
                    "warnings",
                    format!("{} warnings", results.items.len() - errors),
                    Some(true),
                ),
            ] {
                summary = summary.child(button(
                    key,
                    label,
                    filter == listing.warnings,
                    cx,
                    move |this, _, _| {
                        this.problems.warnings = filter;
                        this.problems.page = 0;
                    },
                ));
            }
        }
        let found = match listing.warnings {
            None => results.items.len(),
            Some(false) => errors,
            Some(true) => results.items.len() - errors,
        };
        let pages = found.div_ceil(PAGE_SIZE);
        summary = summary.child(
            div()
                .text_color(t.text_secondary)
                .child(format!("{} · {found}", results.source)),
        );
        if pages > 1 {
            summary = summary
                .child(div().ml_auto())
                .when(listing.page > 0, |row| {
                    row.child(button("prev", "Previous", false, cx, |this, _, _| {
                        this.listing().page -= 1
                    }))
                })
                .child(format!("{} / {pages}", listing.page + 1))
                .when(listing.page + 1 < pages, |row| {
                    row.child(button("next", "Next", false, cx, |this, _, _| {
                        this.listing().page += 1
                    }))
                });
        }
        view = view.child(summary);
        let mut rows = column()
            .id((if checking { "problems" } else { "symbols" }, listing.page))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if !results.note.is_empty() {
            rows = rows.child(
                div()
                    .text_color(t.block_warning)
                    .child(results.note.clone()),
            );
        }
        if results.total > results.items.len() {
            rows = rows.child(format!(
                "Showing the first {} of {} locations.",
                results.items.len(),
                results.total
            ));
        }
        if found == 0 && results.note.is_empty() {
            rows = rows.child(div().text_color(t.text_muted).child(if checking {
                "No matching problems."
            } else {
                "No matching symbols."
            }));
        }
        let mut previous = None;
        for (index, item) in results
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| listing.warnings.is_none_or(|w| w == item.warning))
            .skip(listing.page * PAGE_SIZE)
            .take(PAGE_SIZE)
        {
            if previous != Some(&item.at.file) {
                rows = rows.child(
                    div()
                        .text_color(t.text_secondary)
                        .font_family(MONO_FONT)
                        .child(item.at.file.clone()),
                );
                previous = Some(&item.at.file);
            }
            let at = item.at.clone();
            let selected = self.source.as_ref().is_some_and(|s| s.at == at);
            rows = rows.child(
                row()
                    .id(("result", index))
                    .items_start()
                    .rounded(px(6.))
                    .p(px(6.))
                    .cursor_pointer()
                    .bg(if selected {
                        t.sidebar_item_active
                    } else {
                        t.card_bg
                    })
                    .hover(move |s| s.bg(t.card_hover))
                    .when(checking, |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .text_color(if item.warning {
                                    t.block_warning
                                } else {
                                    t.block_failure
                                })
                                .child(if item.warning { "Warning" } else { "Error" }),
                        )
                    })
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .flex_shrink_0()
                            .text_color(t.link)
                            .child(format!("{}:{}", at.line, at.column)),
                    )
                    .child(div().flex_1().min_w_0().child(item.message.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate(at.clone(), cx);
                        cx.notify();
                    })),
            );
        }
        view.child(rows)
    }

    fn debugger(&self, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let d = &self.debug;
        let busy = self.debugger.pending.is_some();
        let mut view = column().min_h_0().flex_1();
        let mut controls = row().flex_wrap();
        if !d.live() && !busy {
            view = view
                .child(
                    row()
                        .child(field(&self.program))
                        .child(div().w(px(140.)).child(Input::new(&self.adapter).small())),
                )
                .child(row().child(field(&self.arguments)).child(button(
                    "launch",
                    "Launch",
                    true,
                    cx,
                    |this, _, cx| this.request(Tab::Debug, this.launch(cx), cx),
                )));
            controls = controls.child(
                div()
                    .text_color(t.text_muted)
                    .child("Launch runs local code. Leaving Developer tools stops the program."),
            );
        } else {
            if busy {
                controls = controls.child("Working…");
            } else if d.status == "stopped" {
                for (action, label) in [
                    ("continue", "Continue"),
                    ("stepOver", "Step over"),
                    ("stepIn", "Step in"),
                    ("stepOut", "Step out"),
                ] {
                    controls = controls.child(button(
                        action,
                        label,
                        action == "continue",
                        cx,
                        move |this, _, cx| {
                            this.request(Tab::Debug, Ok(json!({"action":action})), cx)
                        },
                    ));
                }
            } else {
                controls = controls.child(button("pause", "Pause", true, cx, |this, _, cx| {
                    this.request(Tab::Debug, Ok(json!({"action":"pause"})), cx)
                }));
            }
            controls = controls.child(button("stop", "Stop", false, cx, |this, _, cx| {
                if this.debugger.pending.is_some() {
                    this.debugger = Session::default();
                    this.end_session();
                } else {
                    this.request(Tab::Debug, Ok(json!({"action":"stop"})), cx);
                }
            }));
        }
        if !d.status.is_empty() {
            controls = controls.child(div().text_color(t.link).child(format!(
                "{} {} {}{}",
                d.adapter,
                d.status,
                d.reason,
                d.exit.map(|n| format!(" · exit {n}")).unwrap_or_default()
            )));
        }
        view = view.child(controls);
        let mut body = column()
            .id("debug-details")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if !d.error.is_empty() {
            body = body.child(div().text_color(t.block_failure).child(d.error.clone()));
        }
        body = body.child(row().child(field(&self.breakpoint)).child(button(
            "toggle-bp",
            "Toggle breakpoint",
            false,
            cx,
            |this, _, cx| {
                let at = Location::parse(&this.breakpoint.read(cx).value());
                this.toggle_point(at, cx);
            },
        )));
        for (i, bp) in d.breakpoints.iter().enumerate() {
            let at = Location {
                file: bp.file.clone(),
                line: bp.line,
                column: 1,
            };
            let place = at.clone();
            let state = if !d.live() {
                "Pending"
            } else if bp.verified {
                "Verified"
            } else {
                "Unverified"
            };
            body = body.child(
                row()
                    .child(
                        div()
                            .text_color(if bp.verified && d.live() {
                                t.block_success
                            } else {
                                t.block_warning
                            })
                            .child(state),
                    )
                    .child(
                        div()
                            .id(("go-point", i))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.link)
                            .cursor_pointer()
                            .child(format!("{}:{}", bp.file, bp.line))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate(at.clone(), cx);
                                cx.notify();
                            })),
                    )
                    .when_some(bp.message.as_ref().filter(|_| d.live()), |row, message| {
                        row.child(div().min_w_0().child(message.clone()))
                    })
                    .child(button(
                        ("remove-bp", i),
                        "Remove",
                        false,
                        cx,
                        move |this, _, cx| this.toggle_point(Ok(place.clone()), cx),
                    )),
            );
        }
        if d.status == "stopped" {
            let mut stack = column()
                .flex_1()
                .child(div().text_color(t.text_secondary).child("Call stack"));
            for (i, f) in d.frames.iter().enumerate() {
                let id = f.id;
                stack = stack.child(
                    column()
                        .id(("frame", i))
                        .p(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(if d.selected == Some(id) {
                            t.sidebar_item_active
                        } else {
                            t.card_bg
                        })
                        .hover(move |s| s.bg(t.card_hover))
                        .child(div().truncate().child(format!("#{i}  {}", f.name)))
                        .when(!f.at.file.is_empty(), |frame| {
                            frame.child(div().text_color(t.link).truncate().child(f.at.label()))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request(Tab::Debug, Ok(json!({"action":"frame","id":id})), cx);
                            cx.notify();
                        })),
                );
            }
            let mut scopes = row().flex_wrap();
            for (i, s) in d.scopes.iter().enumerate() {
                let name = s.name.clone();
                let id = s.id;
                scopes = scopes.child(button(
                    ("scope", i),
                    name.clone(),
                    d.trail.first() == Some(&name),
                    cx,
                    move |this, _, cx| {
                        this.request(
                            Tab::Debug,
                            Ok(json!({"action":"scope","id":id,"name":name})),
                            cx,
                        )
                    },
                ));
            }
            let mut variables = column()
                .flex_1()
                .child(div().text_color(t.text_secondary).child("Variables"))
                .child(scopes);
            if d.trail.len() > 1 {
                variables = variables.child(
                    row()
                        .child(button("parent", "Back", false, cx, |this, _, cx| {
                            this.request(Tab::Debug, Ok(json!({"action":"back"})), cx)
                        }))
                        .child(div().truncate().child(d.trail.join(" › "))),
                );
            }
            if d.variables.is_empty() {
                variables = variables.child(
                    div()
                        .text_color(t.text_muted)
                        .child("No variables in this scope."),
                );
            }
            for (i, v) in d.variables.iter().enumerate() {
                let id = v.id;
                let name = v.name.clone();
                variables = variables.child(
                    column()
                        .id(("variable", i))
                        .p(px(5.))
                        .rounded(px(5.))
                        .bg(t.card_bg)
                        .font_family(MONO_FONT)
                        .child(
                            row()
                                .child(div().min_w_0().text_color(t.link).child(format!(
                                    "{}{}",
                                    if id > 0 { "› " } else { "" },
                                    name
                                )))
                                .when_some(v.kind.as_ref(), |row, kind| {
                                    row.child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(t.text_muted)
                                            .child(kind.clone()),
                                    )
                                }),
                        )
                        .when_some(v.value.as_ref(), |col, value| col.child(value.clone()))
                        .when(id > 0, |col| {
                            col.cursor_pointer()
                                .hover(move |s| s.bg(t.card_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.request(
                                        Tab::Debug,
                                        Ok(json!({"action":"variables","id":id,"name":name})),
                                        cx,
                                    );
                                    cx.notify();
                                }))
                        }),
                );
            }
            if d.variables.len() == 100 {
                variables = variables.child("Showing up to 100 variables.");
            }
            body = body.child(row().items_start().child(stack).child(variables));
        }
        if !d.output.is_empty() {
            body = body
                .child(div().text_color(t.text_secondary).child("Recent output"))
                .child(div().font_family(MONO_FONT).child(d.output.clone()));
        }
        view.child(body)
    }

    fn preview(&self, source: &Source, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let at = source.at.clone();
        let point = at.clone();
        let mut preview = column()
            .max_h(px(175.))
            .flex_shrink_0()
            .rounded(px(7.))
            .border_1()
            .border_color(t.card_border)
            .bg(t.card_bg)
            .p(px(6.))
            .child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_color(t.link)
                            .child(at.label()),
                    )
                    .child(button(
                        "use-symbol",
                        "Use for lookup",
                        false,
                        cx,
                        move |this, window, cx| {
                            this.location
                                .update(cx, |input, cx| input.set_value(at.label(), window, cx));
                            this.symbol
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.tab = Tab::Symbols;
                        },
                    ))
                    .child(button(
                        "use-bp",
                        "Toggle breakpoint",
                        false,
                        cx,
                        move |this, _, cx| {
                            this.tab = Tab::Debug;
                            this.toggle_point(Ok(point.clone()), cx);
                        },
                    ))
                    .child(button("close-peek", "Close", false, cx, |this, _, _| {
                        this.source = None
                    })),
            );
        match &source.lines {
            None => preview = preview.child("Opening…"),
            Some(Err(error)) => {
                preview = preview.child(div().text_color(t.block_failure).child(error.clone()))
            }
            Some(Ok(lines)) => {
                let mut code = column()
                    .id("source-lines")
                    .gap_0()
                    .min_h_0()
                    .overflow_x_scroll()
                    .overflow_y_scroll()
                    .font_family(MONO_FONT)
                    .line_height(px(16.))
                    .whitespace_nowrap();
                for line in lines {
                    let n = line.number;
                    let active = source.at.line == n;
                    let mut text = StyledText::new(line.text.clone());
                    if let Some(range) = &line.mark {
                        text = text.with_highlights([(
                            range.clone(),
                            HighlightStyle {
                                color: Some(t.link),
                                background_color: Some(t.selection),
                                ..Default::default()
                            },
                        )]);
                    }
                    code = code.child(
                        row()
                            .id(("line", n as usize))
                            .cursor_pointer()
                            .when(active, |r| r.bg(t.sidebar_item_active))
                            .hover(move |r| r.bg(t.card_hover))
                            .child(
                                div()
                                    .w(px(48.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .text_color(t.text_muted)
                                    .child(n.to_string()),
                            )
                            .child(text)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(source) = &this.source {
                                    this.navigate(
                                        Location {
                                            line: n,
                                            column: 1,
                                            file: source.at.file.clone(),
                                        },
                                        cx,
                                    );
                                    cx.notify();
                                }
                            })),
                    );
                }
                preview = preview.child(code);
            }
        }
        preview
    }
}
