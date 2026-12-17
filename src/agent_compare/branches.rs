use super::*;
use crate::{
    ChatMessage, TerminalPane,
    thread_tools::{self, Relation},
    thread_transcript_role,
};
use gpui::{ScrollStrategy, UniformListScrollHandle, relative, svg};
use gpui_component::WindowExt as _;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

pub(super) struct Tree {
    rows: Vec<(usize, usize)>,
    scroll: UniformListScrollHandle,
    selected: usize,
    before: Option<usize>,
    error: Option<SharedString>,
}

// Scope is already restricted to open project chats by thread_targets. Walk only this family.
fn family<'a>(
    current: &'a str,
    links: impl Iterator<Item = (usize, &'a str, Option<&'a str>)>,
) -> Vec<(usize, usize)> {
    let mut nodes = HashMap::new();
    let mut children = HashMap::<_, Vec<_>>::new();
    for (id, uid, parent) in links {
        nodes.insert(uid, (id, parent));
        if let Some(parent) = parent {
            children.entry(parent).or_default().push(uid);
        }
    }
    let mut root = current;
    for _ in 0..nodes.len() {
        let Some(&(_, Some(parent))) = nodes.get(root) else {
            break;
        };
        if !nodes.contains_key(parent) {
            break;
        }
        root = parent;
    }
    let mut rows = Vec::new();
    let mut stack = vec![(root, 0)];
    while let Some((uid, depth)) = stack.pop() {
        let Some((id, _)) = nodes.remove(uid) else {
            continue;
        };
        rows.push((id, depth));
        if let Some(branches) = children.remove(uid) {
            stack.extend(branches.into_iter().map(|uid| (uid, depth + 1)));
        }
    }
    rows
}

impl Compare {
    pub(super) fn show_tree(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let app = owner.read(cx);
        let Some(source) = app.pane_ref(self.pane_id) else {
            return;
        };
        let rows = family(
            &source.uid,
            app.thread_targets(self.pane_id).map(|pane| {
                (
                    pane.id,
                    pane.uid.as_str(),
                    pane.chat.thread_origin.as_ref().map(|o| o.parent.as_str()),
                )
            }),
        );
        let scroll = UniformListScrollHandle::default();
        if let Some(index) = rows.iter().position(|(id, _)| *id == self.pane_id) {
            scroll.scroll_to_item(index, ScrollStrategy::Center);
        }
        self.branches = Some(Tree {
            rows,
            scroll,
            selected: self.pane_id,
            before: None,
            error: None,
        });
        cx.notify();
    }

    fn navigate(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = self.branches.as_mut() else {
            return;
        };
        let selected = tree.selected;
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let result = owner.update(cx, |app, cx| -> Result<(), String> {
            let pane = app
                .pane_ref(selected)
                .filter(|pane| AppState::thread_pane_is_chat(pane))
                .filter(|_| {
                    app.thread_is_open(selected) && app.thread_in_scope(self.pane_id, selected)
                })
                .ok_or("Chat unavailable. Refresh the tree.")?;
            let id = match action {
                Action::Open => selected,
                Action::Fork(at) => {
                    let before = if let Some((index, anchor)) = at {
                        if pane
                            .chat
                            .messages
                            .get(index)
                            .is_none_or(|m| !std::ptr::eq(anchor.as_ptr(), m.as_ref()))
                        {
                            return Err("The transcript changed. Refresh before forking.".into());
                        }
                        Some(index + 1)
                    } else {
                        None
                    };
                    app.create_related_thread_at(selected, Relation::Fork, before, cx)?
                }
            };
            if !app
                .active_session()
                .is_some_and(|session| session.kind == crate::SessionKind::Agent)
            {
                window.close_dialog(cx);
            }
            app.open_thread_pane(id, window, cx);
            if app
                .pane_ref(id)
                .is_some_and(|pane| pane.input_state.is_none())
            {
                app.create_pane_input(id, window, cx);
            }
            app.set_chat_mode(id, true, window, cx);
            Ok(())
        });
        if let Err(message) = result {
            tree.error = Some(message.into());
            cx.notify();
        }
    }
}

enum Action {
    Open,
    Fork(Option<(usize, Weak<ChatMessage>)>),
}

impl Tree {
    fn title(app: &AppState, pane: &TerminalPane) -> SharedString {
        let (project, session, _) = app.pane_index[&pane.id];
        let session = &app.projects[project].sessions[session];
        if session.panes.len() == 1 {
            app.sidebar_thread_title(session).clone()
        } else {
            pane.chat
                .conversation_title()
                .unwrap_or(&pane.title)
                .to_owned()
                .into()
        }
    }

    pub(super) fn render(&self, view: &Compare, cx: &Context<Compare>) -> Div {
        let t = *theme::active_tokens(cx);
        let Some(owner) = view.owner.upgrade() else {
            return div();
        };
        let app = owner.read(cx);
        let Some(pane) = app
            .pane_ref(self.selected)
            .filter(|_| !self.rows.is_empty())
        else {
            return div().child("This conversation is no longer available.");
        };
        let weak = cx.weak_entity();
        let list = uniform_list("conversation-tree", self.rows.len(), move |range, _, cx| {
            let Some(entity) = weak.upgrade() else {
                return Vec::new();
            };
            let view = entity.read(cx);
            let Some(tree) = &view.branches else {
                return Vec::new();
            };
            let Some(owner) = view.owner.upgrade() else {
                return Vec::new();
            };
            let app = owner.read(cx);
            range
                .map(|index| {
                    let (id, depth) = tree.rows[index];
                    let row = div()
                        .id(("branch-row", id))
                        .flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .h(px(52.))
                        .pl(px(7. + 12. * depth.min(7) as f32))
                        .pr_2()
                        .rounded_md();
                    let Some(pane) = app.pane_ref(id) else {
                        return row.child("Closed");
                    };
                    let relation = match pane.chat.thread_origin.as_ref().map(|o| o.relation) {
                        None => "Original",
                        Some(Relation::Started) => "Linked",
                        Some(Relation::Fork) => "Fork",
                        Some(Relation::SideChat) => "Side chat",
                        Some(Relation::Delegated) => "Delegate",
                    };
                    let weak = weak.clone();
                    row.cursor_pointer()
                        .hover(move |d| d.bg(t.card_hover))
                        .when(id == tree.selected, |d| {
                            d.bg(t.pill_active_bg).text_color(t.pill_active_fg)
                        })
                        .when(depth > 0, |d| {
                            d.child(
                                div()
                                    .h(px(28.))
                                    .mt(px(-20.))
                                    .w(px(10.))
                                    .flex_none()
                                    .border_l_1()
                                    .border_b_1()
                                    .border_color(t.text_muted),
                            )
                        })
                        .child(svg().path("icons/git-branch.svg").size(px(14.)).flex_none())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(Self::title(app, pane)))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .opacity(0.8)
                                        .child(relation)
                                        .when(id == view.pane_id, |d| d.child(" · Current")),
                                ),
                        )
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                if let Some(tree) = &mut view.branches {
                                    tree.selected = id;
                                    tree.before = None;
                                    tree.error = None;
                                    cx.notify();
                                }
                            });
                        })
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .h_full()
        .w_full();
        let detail = div().flex_1().min_w_0().h_full().flex().flex_col().gap_2()
            .child(div().truncate().child(Self::title(app, pane)))
            .child(div().flex().gap_2().items_center()
                .child(Button::new("branch-open").small().label("Open chat")
                    .on_click(cx.listener(|view, _, window, cx| view.navigate(Action::Open, window, cx))))
                .child(Button::new("branch-fork").small().primary().label("Fork latest")
                    .on_click(cx.listener(|view, _, window, cx| view.navigate(Action::Fork(None), window, cx)))))
            .child(div().text_color(t.text_secondary).text_size(px(12.))
                .child("Forks open a new chat with recent text through the selected message. Nothing is sent until you write."))
            .when_some(self.error.clone(), |d, message| d.child(div().text_color(t.block_failure).child(message)))
            .child(self.history(pane, cx));
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                div()
                    .w(relative(0.4))
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .border_r_1()
                    .border_color(t.border_subtle)
                    .pr_2()
                    .child(list),
            )
            .child(detail)
    }

    fn history(&self, pane: &TerminalPane, cx: &Context<Compare>) -> Div {
        let t = *theme::active_tokens(cx);
        let messages = &pane.chat.messages;
        let end = self.before.unwrap_or(messages.len()).min(messages.len());
        let mut next = end.saturating_sub(256);
        let mut entries = div().flex().flex_col().gap_2();
        let mut shown = 0;
        for index in (next..end).rev() {
            let message = &messages[index];
            let Some(role) = thread_transcript_role(message) else {
                continue;
            };
            if shown == 12 {
                next = index + 1;
                break;
            }
            shown += 1;
            let anchor = Arc::downgrade(message);
            let excerpt = thread_tools::clip(&message.text, 480);
            entries = entries.child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.card_border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .pb_1()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.text_secondary)
                                    .child(format!("#{} · {role}", index + 1)),
                            )
                            .child(
                                Button::new(("fork-here", index))
                                    .small()
                                    .ghost()
                                    .label("Fork here")
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.navigate(
                                            Action::Fork(Some((index, anchor.clone()))),
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .child(excerpt.to_owned())
                    .when(excerpt.len() != message.text.len(), |d| d.child("…")),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(t.text_secondary)
                    .text_size(px(11.))
                    .child("Newest first")
                    .when(next != 0, |d| d.child(Self::page("Older", Some(next), cx)))
                    .when(self.before.is_some(), |d| {
                        d.child(Self::page("Latest", None, cx))
                    }),
            )
            .child(
                div()
                    .id(("branch-messages", pane.id))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(entries.when(shown == 0, |d| {
                        d.child("No completed messages on this page.")
                    })),
            )
    }

    fn page(label: &'static str, before: Option<usize>, cx: &Context<Compare>) -> Button {
        Button::new(label)
            .small()
            .ghost()
            .label(label)
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Some(tree) = &mut view.branches {
                    tree.before = before;
                    cx.notify();
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_view_includes_siblings_and_descendants_but_not_unrelated_chats() {
        let links = [
            (6, "other", None),
            (5, "nested", Some("sibling")),
            (4, "sibling", Some("root")),
            (3, "current", Some("root")),
            (2, "root", Some("archived")),
        ];
        assert_eq!(
            family("current", links.into_iter()),
            [(2, 0), (3, 1), (4, 1), (5, 2)]
        );
    }

    #[test]
    fn restored_cycle_visits_each_chat_once() {
        let links = [(1, "a", Some("b")), (2, "b", Some("a"))];
        assert_eq!(family("a", links.into_iter()), [(1, 0), (2, 1)]);
    }
}
