use super::*;

#[derive(Deserialize, PartialEq)]
pub(super) struct Panel {
    enabled: bool,
    operations: Vec<Operation>,
    remaining: Option<usize>,
    scans: Vec<Scan>,
    pages: Option<Pages>,
    detail: Option<Detail>,
}

#[derive(Deserialize, PartialEq)]
struct Operation {
    key: SharedString,
    id: SharedString,
    phase: SharedString,
    count: usize,
}

#[derive(Deserialize, PartialEq)]
struct Scan {
    id: SharedString,
    status: SharedString,
    producer: SharedString,
    date: SharedString,
}

#[derive(Deserialize, PartialEq)]
struct Detail {
    id: SharedString,
    #[serde(flatten)]
    pages: Pages,
    findings: Vec<Finding>,
}

#[derive(Deserialize, PartialEq)]
struct Finding {
    id: SharedString,
    title: SharedString,
    severity: SharedString,
    disposition: SharedString,
    remediation: Option<SharedString>,
}

impl Panel {
    pub(super) fn monitor(&self) -> bool {
        self.enabled
            && !self.operations.is_empty()
            && self.pages.as_ref().is_some_and(|p| p.page == 1)
    }
}

impl Manage {
    pub(super) fn render_security(&self, panel: &Panel, cx: &mut Context<Self>) -> Div {
        let t = *active_tokens(cx);
        let busy = self.request.is_some();
        if !panel.enabled {
            return card(t)
                .child(heading("Security scans disabled", t))
                .child("Enable security.enabled in the runtime configuration before using security scans. This setting is managed outside Shob.");
        }
        if let Some(detail) = &panel.detail {
            let mut page = column().child(
                row()
                    .child(
                        button("security-back", "All scans")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(heading(
                        format!("{} · {} findings", detail.id, detail.pages.total),
                        t,
                    )),
            );
            for finding in &detail.findings {
                page = page.child(
                    card(t)
                        .child(heading(finding.title.clone(), t))
                        .child(format!(
                            "{} · {} · {}",
                            finding.severity, finding.disposition, finding.id
                        ))
                        .when_some(finding.remediation.clone(), |item, advice| {
                            item.child(advice)
                        }),
                );
            }
            let jump = |label: &'static str, target: usize| {
                let id = detail.id.clone();
                button(label, label)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(
                            "securityShow",
                            json!({"id":id,"page":target.to_string()}),
                            cx,
                        );
                    }))
            };
            let index = detail.pages.page;
            return page.child(
                row()
                    .when(index > 1, |r| r.child(jump("Previous", index - 1)))
                    .when(detail.pages.more, |r| r.child(jump("Next", index + 1))),
            );
        }
        let mut page = column().child(
            card(t)
                .child(heading("Security scans", t))
                .child("Review project results here. Use /security plan or /security scan in chat. Scans use your configured model and account."),
        );
        for (index, operation) in panel.operations.iter().enumerate() {
            let id = operation.id.clone();
            let key = operation.key.clone();
            page = page.child(
                card(t)
                    .child(heading(format!("{} · {} findings", operation.phase, operation.count), t))
                    .child(operation.id.clone())
                    .child(row().child(button(("security-stop", index), "Cancel scan…")
                        .danger()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.review(
                                format!("Stop scan {id} in this chat? Work already completed may still be billed."),
                                "Stop scan", "securityCancel", json!({"key":key}), cx,
                            );
                        })))),
            );
        }
        if let Some(count) = panel.remaining.filter(|&n| n > 0) {
            page = page.child(format!(
                "{count} more operations. Use /security status for all operations."
            ));
        }
        if let Some(pages) = &panel.pages {
            page = page.child(heading(
                format!("Project history · {} scans", pages.total),
                t,
            ));
            for (index, scan) in panel.scans.iter().enumerate() {
                let id = scan.id.clone();
                page = page.child(
                    card(t)
                        .child(heading(
                            format!("{} · {} · {}", scan.status, scan.producer, scan.date),
                            t,
                        ))
                        .child(
                            row().child(scan.id.clone()).child(
                                button(("security-view", index), "Review findings")
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.send("securityShow", json!({"id":id}), cx);
                                    })),
                            ),
                        ),
                );
            }
            page = page.child(self.pagination(pages, "security", cx));
        }
        page
    }
}
