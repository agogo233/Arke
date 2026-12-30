// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! A rename of several items, in a dialog of its own: one typed name for all of them (the
//! File Explorer's numbering, what F2 on several has always done), or a find and replace, a
//! case, a prefix or suffix and a number, with what it would give each looked at before it is
//! run.
//!
//! The dialog is the pane's, over its list; it keeps what it is checking (what the list shows,
//! and, once the folders are looked at, what the folders themselves have), and what the rules
//! or the typed name give of it. It is dropped when it is answered or cancelled; nothing it asks
//! about is remembered for the next time it opens.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    ClickEvent, Context, Entity, FocusHandle, Focusable, KeyBinding, Subscription, Window, actions,
    anchored, deferred, div, point, prelude::*, px,
};

use arke_core::path::{NAME_MAX, split_hidden_extension, NameError};
use arke_core::tree;

use crate::components::{
    Button, ButtonVariant, Checkbox, Dialog, DialogButtons, DialogWidth, field,
};
use crate::finish_first::deliver;
use crate::net_dialog::label;
use crate::text_input::{InputEvent, TextInput};
use crate::theme;

use super::ops::{
    BatchPreview, BatchSnapshot, CaseMode, GlobalProblem, RowProblem, RuleState, UnifiedRule,
    rules_preview, unified_preview,
};
use super::{AppEvent, Explorer, spawn_thread};

actions!(batch_rename, [BatchCancel]);

/// How long the boxes' text is let stand before what it gives is looked at again: the preview
/// is not re-looked at on every stroke of the typing.
const BATCH_PREVIEW_SETTLE: Duration = Duration::from_millis(120);

/// The dialog's own keys: Esc cancels it (a text box's Esc is its own Cancel, which does the
/// same).
pub(crate) fn bind_batch_rename_keys(cx: &mut gpui::App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        BatchCancel,
        Some("BatchRename"),
    )]);
}

/// What the dialog is showing: one typed name for all, or the rules' result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchTab {
    Unified,
    Rules,
}

impl BatchTab {
    pub const fn is_unified(self) -> bool {
        matches!(self, Self::Unified)
    }
}

/// The dialog's text boxes, and the focus the keyboard is kept in.
pub(crate) struct BatchInputs {
    pub(crate) unified: Entity<TextInput>,
    pub(crate) find: Entity<TextInput>,
    pub(crate) replace: Entity<TextInput>,
    pub(crate) prefix: Entity<TextInput>,
    pub(crate) suffix: Entity<TextInput>,
    pub(crate) start: Entity<TextInput>,
    pub(crate) step: Entity<TextInput>,
    pub(crate) width: Entity<TextInput>,
    pub(crate) focus: FocusHandle,
}

impl BatchInputs {
    fn all(&self) -> [&Entity<TextInput>; 8] {
        [
            &self.unified,
            &self.find,
            &self.replace,
            &self.prefix,
            &self.suffix,
            &self.start,
            &self.step,
            &self.width,
        ]
    }
}

/// A batch rename, open: what it is checking, and what the rules or the typed name give of it.
pub(crate) struct BatchDialog {
    pub(crate) snapshot: BatchSnapshot,
    pub(crate) tab: BatchTab,
    pub(crate) unified_text: String,
    pub(crate) rules: RuleState,
    /// What the folders are taken to hold, per folder: the names the list shows, updated to what
    /// the folders themselves say once their listing comes back.
    pub(crate) known: Vec<HashSet<String>>,
    pub(crate) preview: Option<BatchPreview>,
    pub(crate) checking: bool,
    pub(crate) check_gen: u64,
    /// Whether the look at the folders themselves has come back: it is looked at once, as the
    /// rules' text has no bearing on what the folders hold. What it found is in `known`.
    pub(crate) checked: bool,
    /// The look didn't reach the folders (they couldn't be listed): `known` stands on what the
    /// list shows, and the dialog says so.
    pub(crate) check_failed: bool,
    pub(crate) inputs: BatchInputs,
    pub(crate) _subscriptions: Vec<Subscription>,
}

impl BatchDialog {
    /// Whether what the preview shows can be run: the whole asks for nothing, and something to
    /// do. What the rules can't rename is left out, and the applying says of it what it leaves.
    pub(crate) fn can_apply(&self) -> bool {
        !self.checking
            && self
                .preview
                .as_ref()
                .is_some_and(|preview| preview.global_problem.is_none() && preview.changed > 0)
    }
}

impl Explorer {
    /// Opens the batch rename for `selected` (the selection, in the order shown), `cursor` where
    /// the keyboard was on it.
    pub(super) fn open_batch_rename(
        &mut self,
        selected: Vec<Arc<str>>,
        cursor: Arc<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.rename_root(None) else {
            return;
        };
        let Some(view) = self.rename_rows(None) else {
            return;
        };
        let snapshot = BatchSnapshot::new(&root, &selected, &view, Some(&cursor));
        if snapshot.items().is_empty() {
            return;
        }
        if self.refused_in_archive(&root, cx) {
            return;
        }
        let default_name = snapshot.cursor_item().map_or_else(
            String::new,
            |item| {
                if item.is_dir || self.display.show_extensions {
                    item.leaf.clone()
                } else {
                    split_hidden_extension(&item.leaf).0.to_owned()
                }
            },
        );
        let inputs = Self::batch_inputs(default_name.clone(), cx);
        let known = self.loaded_known_names(&snapshot);
        let preview = unified_preview(
            &snapshot,
            &UnifiedRule {
                name: default_name.clone(),
            },
            snapshot.cursor_item().is_some_and(|item| !item.is_dir),
            &known,
        );
        let _subscriptions: Vec<_> = inputs
            .all()
            .iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, input, event, window, cx| {
                    this.on_batch_input(input, event, window, cx);
                })
            })
            .collect();
        let unified_focus = inputs.unified.focus_handle(cx);
        self.batch_rename = Some(BatchDialog {
            snapshot,
            tab: BatchTab::Unified,
            unified_text: default_name,
            rules: RuleState::for_dialog(),
            known,
            preview: Some(preview),
            checking: false,
            check_gen: 0,
            checked: false,
            check_failed: false,
            inputs,
            _subscriptions,
        });
        // The one-item box, if it was open, is gone: the several's is the one that is now.
        self.renaming = None;
        window.focus(&unified_focus, cx);
        cx.notify();
    }

    fn batch_inputs(name: String, cx: &mut Context<Self>) -> BatchInputs {
        fn make(
            placeholder: impl Into<gpui::SharedString>,
            initial: &str,
            select: bool,
            max_len: Option<usize>,
            cx: &mut Context<TextInput>,
        ) -> TextInput {
            let mut input = TextInput::new(placeholder, cx).key_stop();
            if let Some(max_len) = max_len {
                // No name can be longer, so typing or pasting stops there, as in the one-item
                // box (#645).
                input.set_max_len(max_len);
            }
            input.set_text(initial, cx);
            if select {
                input.select_all_text(cx);
            }
            input
        }
        let unified_name = name.clone();
        let unified = cx.new(move |cx| {
            make(
                t!("batch_rename.new_name_hint").into_owned(),
                &unified_name,
                true,
                Some(NAME_MAX),
                cx,
            )
        });
        let find = cx.new(|cx| {
            make(
                t!("batch_rename.find_hint").into_owned(),
                "",
                false,
                None,
                cx,
            )
        });
        let replace = cx.new(|cx| {
            make(
                t!("batch_rename.replace_hint").into_owned(),
                "",
                false,
                None,
                cx,
            )
        });
        let prefix = cx.new(|cx| {
            make(
                t!("batch_rename.prefix_hint").into_owned(),
                "",
                false,
                None,
                cx,
            )
        });
        let suffix = cx.new(|cx| {
            make(
                t!("batch_rename.suffix_hint").into_owned(),
                "",
                false,
                None,
                cx,
            )
        });
        let start = cx.new(|cx| {
            make(t!("batch_rename.start").into_owned(), "1", false, None, cx)
        });
        let step = cx.new(|cx| {
            make(t!("batch_rename.step").into_owned(), "1", false, None, cx)
        });
        let width = cx.new(|cx| {
            make(t!("batch_rename.width").into_owned(), "1", false, None, cx)
        });
        BatchInputs {
            unified,
            find,
            replace,
            prefix,
            suffix,
            start,
            step,
            width,
            focus: cx.focus_handle(),
        }
    }

    fn on_batch_input(
        &mut self,
        input: &Entity<TextInput>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Confirm => {
                self.apply_batch_rename(window, cx);
                return;
            }
            InputEvent::Cancel => {
                self.invalidate_batch_preview();
                self.cancel_batch_rename(window, cx);
                return;
            }
            InputEvent::Changed => {}
        }
        let text = input.read(cx).text().to_string();
        let id = input.entity_id();
        let Some(dialog) = self.batch_rename.as_mut() else {
            return;
        };
        if id == dialog.inputs.unified.entity_id() {
            dialog.unified_text = text;
        } else if id == dialog.inputs.find.entity_id() {
            dialog.rules.find = text;
        } else if id == dialog.inputs.replace.entity_id() {
            dialog.rules.replace = text;
        } else if id == dialog.inputs.prefix.entity_id() {
            dialog.rules.prefix = text;
        } else if id == dialog.inputs.suffix.entity_id() {
            dialog.rules.suffix = text;
        } else if id == dialog.inputs.start.entity_id() {
            dialog.rules.start = text;
        } else if id == dialog.inputs.step.entity_id() {
            dialog.rules.step = text;
        } else if id == dialog.inputs.width.entity_id() {
            dialog.rules.width = text;
        }
        drop(dialog);
        // What the boxes give is looked at once the typing stands still, not on every stroke.
        self.schedule_batch_preview(cx);
    }

    /// The boxes' text is let stand `BATCH_PREVIEW_SETTLE` before what it gives is looked at
    /// again: every stroke asks for the look, and only the last of them is the one that gives
    /// it. What a look was asked for is what a newer one is told off by.
    fn schedule_batch_preview(&mut self, cx: &mut Context<Self>) {
        self.batch_preview_gen = self.batch_preview_gen.wrapping_add(1);
        let generation = self.batch_preview_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BATCH_PREVIEW_SETTLE).await;
            let _ = this.update(cx, |this, cx| {
                if this.batch_preview_gen == generation {
                    this.recompute_batch_preview(cx);
                }
            });
        })
        .detach();
    }

    /// The look the typing asked for is stood still: it is not looked at on its own.
    pub(super) fn invalidate_batch_preview(&mut self) {
        self.batch_preview_gen = self.batch_preview_gen.wrapping_add(1);
    }

    pub(super) fn cancel_batch_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.batch_rename.take().is_some() {
            if !self.asking() {
                window.focus(&self.list_focus, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn can_apply_batch(&self) -> bool {
        self.batch_rename
            .as_ref()
            .is_some_and(|dialog| dialog.can_apply())
    }

    fn set_batch_tab(&mut self, tab: BatchTab, cx: &mut Context<Self>) {
        let changed = self.batch_rename.as_mut().is_some_and(|dialog| {
            let changed = dialog.tab != tab;
            dialog.tab = tab;
            if changed {
                // A look started for the rules' tab is no longer wanted when it is left, and
                // coming back to it looks at the folders again, fresh, even after one failed.
                dialog.checked = false;
                dialog.check_failed = false;
                dialog.checking = false;
                dialog.check_gen = 0;
            }
            changed
        });
        if changed {
            self.batch_check_gen = self.batch_check_gen.wrapping_add(1);
            self.recompute_batch_preview(cx);
        }
    }

    fn set_batch_case_mode(&mut self, mode: CaseMode, cx: &mut Context<Self>) {
        let changed = self.batch_rename.as_mut().is_some_and(|dialog| {
            let changed = dialog.rules.case_mode != mode;
            dialog.rules.case_mode = mode;
            changed
        });
        if changed {
            self.recompute_batch_preview(cx);
        }
    }

    fn set_batch_match_case(&mut self, on: bool, cx: &mut Context<Self>) {
        let changed = self.batch_rename.as_mut().is_some_and(|dialog| {
            let changed = dialog.rules.match_case != on;
            dialog.rules.match_case = on;
            changed
        });
        if changed {
            self.recompute_batch_preview(cx);
        }
    }

    fn set_batch_numbering(&mut self, on: bool, cx: &mut Context<Self>) {
        let changed = self.batch_rename.as_mut().is_some_and(|dialog| {
            let changed = dialog.rules.numbering != on;
            dialog.rules.numbering = on;
            changed
        });
        if changed {
            self.recompute_batch_preview(cx);
        }
    }

    /// What the folders are taken to hold, from what the list shows: the list's names, per
    /// folder, until the folders themselves are looked at.
    fn loaded_known_names(&mut self, snapshot: &BatchSnapshot) -> Vec<HashSet<String>> {
        let view = self.rename_rows(None);
        let mut loaded: Vec<Arc<str>> = Vec::new();
        if self.search.mode {
            if let Some(view) = view {
                loaded = view.iter().map(|e| Arc::clone(&e.name)).collect();
            }
        } else {
            if let Some(model) = &self.model {
                loaded.extend(model.entries.iter().map(|e| Arc::clone(&e.name)));
            }
            if let Some(view) = view {
                loaded.extend(
                    view.iter()
                        .filter(|e| tree::parent(&e.name).is_some())
                        .map(|e| Arc::clone(&e.name)),
                );
            }
        }
        snapshot.unselected_names_from(loaded)
    }

    /// What the rules or the typed name give of the selection, now: recomputed from the boxes'
    /// own text, and checked against what the folders are known to hold (what the list says,
    /// until the folders themselves have been looked at). That look goes on in the background
    /// once; its result is what [`Self::handle_batch_check`] brings back.
    pub(super) fn recompute_batch_preview(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.batch_rename.as_ref().map(|d| d.snapshot.clone()) else {
            return;
        };
        // What one look at the folders brought back stands: what the list says is only until
        // then, and is not put back over it.
        let checked = self
            .batch_rename
            .as_ref()
            .is_some_and(|d| d.checked);
        let listed = if checked {
            None
        } else {
            Some(self.loaded_known_names(&snapshot))
        };
        let Some(dialog) = self.batch_rename.as_mut() else {
            return;
        };
        if let Some(known) = listed {
            dialog.known = known;
        }
        let preview = if dialog.tab.is_unified() {
            unified_preview(
                &dialog.snapshot,
                &UnifiedRule {
                    name: dialog.unified_text.clone(),
                },
                dialog.snapshot.cursor_item().is_some_and(|item| !item.is_dir),
                &dialog.known,
            )
        } else {
            rules_preview(&dialog.snapshot, &dialog.rules, &dialog.known)
        };
        dialog.preview = Some(preview);
        if dialog.tab.is_unified() {
            // What the folders hold is looked at on the rules' tab, and the look that was on its
            // way there is stood still, so that coming back looks again, fresh.
            dialog.checking = false;
            dialog.check_gen = 0;
        } else {
            // What the folders hold doesn't depend on the rules' text: they are looked at once.
            // Until that comes back the list's names stand in for them, and while a look is on
            // its way another isn't started.
            dialog.checking = !dialog.checked;
            if !dialog.checked && dialog.check_gen == 0 {
                let snapshot = dialog.snapshot.clone();
                drop(dialog);
                // The pane's own counter never reuses a generation: an answer for a dialog
                // already closed cannot pass for this one's.
                self.batch_check_gen = self.batch_check_gen.wrapping_add(1);
                let generation = self.batch_check_gen;
                if let Some(dialog) = self.batch_rename.as_mut() {
                    dialog.check_gen = generation;
                }
                self.start_batch_check(generation, snapshot);
            }
        }
        cx.notify();
    }

    fn start_batch_check(&mut self, generation: u64, snapshot: BatchSnapshot) {
        let fs = Arc::clone(&self.services.fs);
        let tx = self.events_tx.clone();
        spawn_thread("batch-check", move || {
            let names = BatchSnapshot::disk_names(&*fs, &snapshot);
            deliver(&tx, AppEvent::BatchCheck { generation, names });
        });
    }

    pub(super) fn handle_batch_check(
        &mut self,
        generation: u64,
        names: Option<Vec<HashSet<String>>>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.batch_rename.as_mut() else {
            return;
        };
        if generation != dialog.check_gen || dialog.tab.is_unified() || dialog.checked {
            return;
        }
        if names
            .as_ref()
            .is_some_and(|names| names.len() != dialog.snapshot.folders().len())
        {
            // A stale answer for another selection (or another dialog): never let it stand in
            // for the folders this one is about. It counts as an unavailable check, not as a
            // reason to spin forever.
            dialog.checking = false;
            dialog.checked = true;
            dialog.check_failed = true;
            dialog.check_gen = 0;
            cx.notify();
            return;
        }
        dialog.checking = false;
        dialog.checked = true;
        dialog.check_failed = names.is_none();
        if let Some(names) = names {
            dialog.known = names;
            let preview = rules_preview(&dialog.snapshot, &dialog.rules, &dialog.known);
            dialog.preview = Some(preview);
        }
        cx.notify();
    }

    pub(super) fn render_batch_rename(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let state = self.batch_rename.as_ref()?;
        let preview = state.preview.as_ref()?;
        let count = state.snapshot.items().len();
        let title = t!("batch_rename.title", count = count).into_owned();
        let can_apply = self.can_apply_batch();
        let apply_label = if can_apply {
            if preview.blocked > 0 {
                t!(
                    "batch_rename.apply_count_skip",
                    count = preview.changed,
                    skipped = preview.blocked
                )
                .into_owned()
            } else {
                t!(
                    "batch_rename.apply_count",
                    count = preview.changed
                )
                .into_owned()
            }
        } else {
            t!("batch_rename.apply").into_owned()
        };
        let unified = state.tab.is_unified();
        let tabs = div()
            .flex()
            .gap(theme::s_4())
            .child(
                Button::new(
                    "batch-tab-unified",
                    t!("batch_rename.tab_unified").into_owned(),
                )
                .variant(if unified {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Standard
                })
                .key_stop()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.set_batch_tab(BatchTab::Unified, cx);
                })),
            )
            .child(
                Button::new(
                    "batch-tab-rules",
                    t!("batch_rename.tab_rules").into_owned(),
                )
                .variant(if !unified {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Standard
                })
                .key_stop()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.set_batch_tab(BatchTab::Rules, cx);
                })),
            );
        let form = if unified {
            div()
                .flex()
                .flex_col()
                .gap(theme::s_6())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_2())
                        .child(
                            label(t!("batch_rename.new_name").into_owned()),
                        )
                        .child(
                            field(&state.inputs.unified, window, cx)
                                .debug_selector(|| "batch-unified".to_owned()),
                        )
                )
                .child(
                    div()
                        .text_size(theme::fs_12())
                        .text_color(theme::text_muted())
                        .child(t!("batch_rename.unified_note").into_owned()),
                )
                .into_any_element()
        } else {
            let case_button = |mode: CaseMode, id: &'static str, text: String| {
                Button::new(id, text)
                    .variant(if state.rules.case_mode == mode {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Standard
                    })
                    .key_stop()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_batch_case_mode(mode, cx);
                    }))
            };
            div()
                .flex()
                .flex_col()
                .gap(theme::s_6())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_4())
                        .child(
                            div()
                                .flex()
                                .gap(theme::s_4())
                                .flex_1()
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .flex_col()
                                        .gap(theme::s_2())
                                        .child(
                                            label(t!("batch_rename.find").into_owned()),
                                        )
                                        .child(
                                            field(&state.inputs.find, window, cx)
                                                .debug_selector(|| "batch-find".to_owned()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .flex_col()
                                        .gap(theme::s_2())
                                        .child(label(
                                            t!("batch_rename.replace_with")
                                                .into_owned(),
                                        ))
                                        .child(
                                            field(&state.inputs.replace, window, cx)
                                                .debug_selector(|| "batch-replace".to_owned()),
                                        ),
                                ),
                        )
                        .child(
                            Checkbox::new(
                                "batch-match-case",
                                t!("batch_rename.match_case").into_owned(),
                                state.rules.match_case,
                            )
                            .key_stop()
                            .on_toggle(
                                cx.processor(|this, on, _, cx| {
                                    this.set_batch_match_case(on, cx);
                                }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_4())
                        .child(
                            div()
                                .flex()
                                .gap(theme::s_4())
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .flex_col()
                                        .gap(theme::s_2())
                                        .child(
                                            label(t!("batch_rename.prefix").into_owned()),
                                        )
                                        .child(
                                            field(&state.inputs.prefix, window, cx)
                                                .debug_selector(|| "batch-prefix".to_owned()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .flex_col()
                                        .gap(theme::s_2())
                                        .child(
                                            label(t!("batch_rename.suffix").into_owned()),
                                        )
                                        .child(
                                            field(&state.inputs.suffix, window, cx)
                                                .debug_selector(|| "batch-suffix".to_owned()),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme::s_6())
                                .child(
                                    Checkbox::new(
                                        "batch-numbering",
                                        t!("batch_rename.numbering")
                                            .into_owned(),
                                        state.rules.numbering,
                                    )
                                    .key_stop()
                                    .on_toggle(
                                        cx.processor(|this, on, _, cx| {
                                            this.set_batch_numbering(on, cx);
                                        }),
                                    ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(theme::s_4())
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(theme::s_2())
                                                .child(
                                                    label(t!("batch_rename.start").into_owned()),
                                                )
                                                .child(
                                                    field(&state.inputs.start, window, cx)
                                                        .w(theme::s_32()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(theme::s_2())
                                                .child(label(
                                                    t!("batch_rename.step")
                                                        .into_owned(),
                                                ))
                                                .child(
                                                    field(&state.inputs.step, window, cx)
                                                        .w(theme::s_32()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(theme::s_2())
                                                .child(label(
                                                    t!("batch_rename.width")
                                                        .into_owned(),
                                                ))
                                                .child(
                                                    field(&state.inputs.width, window, cx)
                                                        .w(theme::s_32()),
                                                ),
                                        ),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(theme::s_4())
                        .child(case_button(
                            CaseMode::Keep,
                            "batch-case-keep",
                            t!("batch_rename.case_keep").into_owned(),
                        ))
                        .child(case_button(
                            CaseMode::Lower,
                            "batch-case-lower",
                            t!("batch_rename.case_lower").into_owned(),
                        ))
                        .child(case_button(
                            CaseMode::Upper,
                            "batch-case-upper",
                            t!("batch_rename.case_upper").into_owned(),
                        )),
                )
                .child(
                    div()
                        .text_size(theme::fs_12())
                        .text_color(theme::text_muted())
                        .child(t!("batch_rename.rules_note").into_owned()),
                )
                .into_any_element()
        };
        let mut preview_list = div()
            .id("batch-preview-list")
            .flex()
            .flex_col()
            .max_h(px(240.))
            .overflow_y_scroll();
        for row in preview.rows.iter().take(30) {
            let bad = row.problem.is_some();
            let message = if let Some(problem) = row.problem {
                format!(
                    "{} · {}",
                    t!("batch_rename.conflict").into_owned(),
                    Self::problem_message(problem)
                )
            } else if row.changed {
                t!("batch_rename.will_rename").into_owned()
            } else {
                t!("batch_rename.unchanged").into_owned()
            };
            let shown_new = if row.changed {
                row.new_name.to_string()
            } else {
                row.old_name.to_string()
            };
            preview_list = preview_list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_4())
                    .px(theme::s_4())
                    .py(theme::s_2())
                    .text_size(theme::fs_12())
                    .when(bad, |d| d.text_color(theme::danger()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(row.old_name.to_string()),
                    )
                    .child("→")
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(shown_new),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::fs_11())
                            .when(bad, |d| d.text_color(theme::danger()))
                            .when(!bad, |d| d.text_color(theme::text_muted()))
                            .child(message),
                    ),
            );
        }
        if preview.rows.len() > 30 {
            preview_list = preview_list.child(
                div()
                    .px(theme::s_4())
                    .py(theme::s_2())
                    .text_size(theme::fs_11())
                    .text_color(theme::text_muted())
                    .child(
                        t!(
                            "batch_rename.showing_first",
                            shown = 30,
                            total = preview.rows.len()
                        )
                        .into_owned(),
                    ),
            );
        }
        let summary = self.batch_summary(preview, state.checking);
        let dialog = Dialog::new("batch-rename", title)
            .width(DialogWidth::Form)
            .viewport(window.viewport_size())
            .focus_scope(&state.inputs.focus)
            .key_context("BatchRename")
            .on_action(cx.listener(
                |this, _: &BatchCancel, window, cx| this.cancel_batch_rename(window, cx),
            ))
            .on_dismiss(cx.listener(
                |this, _: &gpui::MouseDownEvent, window, cx| {
                    this.cancel_batch_rename(window, cx);
                },
            ))
            .child(tabs)
            .child(form)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_4())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme::s_4())
                            .child(
                                div()
                                    .text_size(theme::fs_12())
                                    .text_color(theme::text_muted())
                                    .child(
                                        t!("batch_rename.preview").into_owned(),
                                    ),
                            )
                            // The folders themselves are asked only on the rules' tab: the
                            // one-name form is checked as it is run.
                            .when(!unified, |d| {
                                d.child(
                                    div()
                                        .text_size(theme::fs_11())
                                        .when(state.checking, |d| {
                                            d.text_color(theme::signal())
                                        })
                                        .when(!state.checking, |d| {
                                            d.text_color(theme::text_muted())
                                        })
                                        .child(
                                            if state.checking {
                                                t!("batch_rename.checking")
                                                    .into_owned()
                                            } else if state.check_failed {
                                                // What the list shows stands in: the
                                                // folders themselves weren't reached.
                                                t!("batch_rename.check_unavailable")
                                                    .into_owned()
                                            } else {
                                                t!("batch_rename.checked").into_owned()
                                            },
                                        ),
                                )
                            }),
                    )
                    .child(preview_list),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_2())
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .child(summary),
            )
            .buttons(
                DialogButtons::new(
                    Button::new(
                        "batch-cancel",
                        t!("confirm.cancel").into_owned(),
                    )
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| {
                            this.cancel_batch_rename(window, cx);
                        },
                    )),
                    Button::new("batch-apply", apply_label)
                        .disabled(!can_apply)
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| {
                                this.apply_batch_rename(window, cx);
                            },
                        )),
                ),
            );
        Some(
            deferred(
                anchored()
                    .position(point(px(0.), px(0.)))
                    .child(dialog),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn batch_summary(
        &self,
        preview: &BatchPreview,
        checking: bool,
    ) -> String {
        if let Some(problem) = &preview.global_problem {
            return match problem {
                GlobalProblem::EmptyName => {
                    t!("batch_rename.error_empty_name").into_owned()
                }
                GlobalProblem::Numbers => t!("batch_rename.error_numbers").into_owned(),
            };
        }
        if checking {
            return t!("batch_rename.checking").into_owned();
        }
        if preview.blocked > 0 {
            // What the rules can't rename is left out of the applying, not held back by it:
            // what goes on and what is left are said together.
            if preview.changed > 0 {
                return t!(
                    "batch_rename.summary_will_skip",
                    changed = preview.changed,
                    skipped = preview.blocked
                )
                .into_owned();
            }
            return t!(
                "batch_rename.summary_blocked",
                blocked = preview.blocked
            )
            .into_owned();
        }
        if preview.changed == 0 {
            return t!("batch_rename.summary_no_changes").into_owned();
        }
        let total = preview.rows.len();
        let unchanged = total.saturating_sub(preview.changed + preview.blocked);
        if unchanged == 0 {
            t!(
                "batch_rename.summary_will",
                changed = preview.changed
            )
            .into_owned()
        } else {
            t!(
                "batch_rename.summary_will_and_unchanged",
                changed = preview.changed,
                unchanged = unchanged
            )
            .into_owned()
        }
    }

    fn problem_message(problem: RowProblem) -> String {
        match problem {
            RowProblem::Invalid(error) => match error {
                NameError::Empty => t!("batch_rename.error_empty_name").into_owned(),
                NameError::BadChars => {
                    t!("batch_rename.error_bad_chars").into_owned()
                }
                NameError::Trailing => t!("batch_rename.error_trailing").into_owned(),
                NameError::TooLong => t!("batch_rename.error_too_long").into_owned(),
                NameError::Reserved => t!("batch_rename.error_reserved").into_owned(),
            },
            RowProblem::EmptyStem => t!("batch_rename.error_empty_stem").into_owned(),
            RowProblem::Duplicate => t!("batch_rename.error_duplicate").into_owned(),
            RowProblem::Taken => t!("batch_rename.error_taken").into_owned(),
            RowProblem::Occupies => t!("batch_rename.error_occupies").into_owned(),
            RowProblem::Shown => t!("batch_rename.error_shown").into_owned(),
            RowProblem::Nested => t!("batch_rename.error_nested").into_owned(),
        }
    }
}
