// SPDX-License-Identifier: AGPL-3.0-only
use super::{Action, CleanupView, Data, Kind, RillApp, Tab, style, t, w};
use eframe::egui::{self, Frame, RichText, Ui};
use rilldisk_core::{
    cleanup::Guard,
    insights::{self, Baseline, Proposal},
};
use std::sync::{Arc, mpsc};

pub(super) struct Panel {
    goal_mb: u64,
    idle_days: u64,
    plan: Option<Proposal>,
    pending: Option<mpsc::Receiver<Proposal>>,
    baseline: Option<Baseline>,
    comparison: Option<Result<Vec<String>, String>>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            goal_mb: 1024,
            idle_days: 14,
            plan: None,
            pending: None,
            baseline: None,
            comparison: None,
        }
    }
}

impl Panel {
    pub(super) fn reset_scan(&mut self) {
        self.pending = None;
        self.plan = None;
        self.comparison = None;
    }
}

fn card() -> Frame {
    Frame::new()
        .fill(t().card)
        .corner_radius(14)
        .inner_margin(18)
}

impl RillApp {
    pub(crate) fn plan_pending(&self) -> bool {
        self.insights.pending.is_some()
    }

    pub(crate) fn review_plan(&mut self) {
        let Some(plan) = self.insights.plan.as_ref() else {
            return;
        };
        let Some(data) = &self.data else {
            return;
        };
        self.picked = plan
            .entries
            .iter()
            .filter_map(|id| data.candidate_of.get(id).copied())
            .collect();
        self.cleanup_view = CleanupView::Safe;
        self.category_filter = None;
        self.tab = Tab::Cleanup;
    }

    pub(crate) fn build_plan(&mut self, ctx: &egui::Context) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let goal = self.insights.goal_mb << 20;
        let idle = self.insights.idle_days;
        self.insights.pending = Some(rx);
        self.insights.plan = None;
        std::thread::spawn(move || {
            let plan =
                insights::propose(&data.snapshot, &data.reclaim, goal, idle, &Guard::system());
            let _ = tx.send(plan);
            ctx.request_repaint();
        });
    }

    pub(super) fn insights_panel(&mut self, ui: &mut Ui, data: &Arc<Data>) -> Vec<Action> {
        let mut actions = Vec::new();
        if let Some(rx) = &self.insights.pending {
            match rx.try_recv() {
                Ok(plan) => {
                    self.insights.plan = Some(plan);
                    self.insights.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.insights.pending = None;
                    self.toast = Some((
                        "Plan interrupted. Try again.".into(),
                        ui.input(|i| i.time),
                        false,
                    ));
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        egui::ScrollArea::vertical()
            .id_salt("insights")
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                self.goal_card(ui, data, &mut actions);
                self.compare_card(ui, data);
                self.workspace_card(ui, data, &mut actions);
            });
        actions
    }

    fn goal_card(&mut self, ui: &mut Ui, data: &Data, actions: &mut Vec<Action>) {
        let th = t();
        let summary = &data.snapshot.summary;
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new("Make room")
                    .font(style::semibold(22.0))
                    .color(th.text),
            );
            ui.label("Review idle build output and caches first. Keep the checkout.");
            ui.horizontal_wrapped(|ui| {
                ui.label("Recover");
                let goal = ui
                    .add(
                        egui::DragValue::new(&mut self.insights.goal_mb)
                            .range(1..=1_000_000_000)
                            .suffix(" MB"),
                    )
                    .changed();
                ui.label("from folders idle for at least");
                let age = ui
                    .add(
                        egui::DragValue::new(&mut self.insights.idle_days)
                            .range(1..=3650)
                            .suffix(" days"),
                    )
                    .changed();
                if goal || age {
                    self.insights.pending = None;
                    self.insights.plan = None;
                }
                if self.insights.pending.is_some() {
                    ui.spinner();
                } else if summary.complete
                    && w::button(ui, Kind::Primary, None, "Build plan").clicked()
                {
                    self.build_plan(ui.ctx());
                }
            });
            if !summary.complete {
                ui.colored_label(
                    th.warn,
                    "Scan incomplete. Resolve missing folders and rescan before planning.",
                );
            }
            if let Some(plan) = &self.insights.plan {
                self.plan_details(ui, data, plan, actions);
            }
        });
    }

    fn plan_details(&self, ui: &mut Ui, data: &Data, plan: &Proposal, actions: &mut Vec<Action>) {
        let th = t();
        let fraction = (plan.estimated_bytes as f64 / plan.requested_bytes as f64).min(1.0) as f32;
        ui.add(
            egui::ProgressBar::new(fraction)
                .fill(th.accent)
                .desired_height(8.0),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} estimated  ·  {}",
                    style::bytes(plan.estimated_bytes),
                    style::plural(plan.entries.len() as u64, "folder")
                ))
                .font(style::semibold(17.0)),
            );
            if plan.shortfall_bytes > 0 {
                ui.colored_label(
                    th.warn,
                    format!("{} short", style::bytes(plan.shortfall_bytes)),
                );
            }
            if !plan.entries.is_empty()
                && w::button(ui, Kind::Soft, None, "Replace selection & review").clicked()
            {
                actions.push(Action::ReviewPlan);
            }
        });
        if plan.shared_selection_bytes > 0 {
            ui.label(format!(
                "{} shared across selected links excluded from goal.",
                style::bytes(plan.shared_selection_bytes)
            ));
        }
        for id in plan.entries.iter().take(5) {
            let c = &data.reclaim.candidates[data.candidate_of[id]];
            ui.horizontal(|ui| {
                ui.colored_label(th.accent, style::bytes(c.exclusive_bytes));
                ui.label(c.label);
                ui.add(
                    egui::Label::new(RichText::new(c.path.display().to_string()).color(th.dim))
                        .truncate(),
                )
                .on_hover_text(&c.reason);
            });
        }
        ui.colored_label(
            th.dim,
            "Check active projects before confirming. Other links and Trash can retain space.",
        );
    }

    fn compare_card(&mut self, ui: &mut Ui, data: &Data) {
        let th = t();
        let summary = &data.snapshot.summary;
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("What changed?").font(style::semibold(17.0)));
                if summary.complete
                    && w::button(
                        ui,
                        Kind::Soft,
                        None,
                        if self.insights.baseline.is_some() {
                            "Replace baseline"
                        } else {
                            "Remember this scan"
                        },
                    )
                    .clicked()
                {
                    match Baseline::capture(&data.snapshot) {
                        Ok(b) => {
                            self.insights.baseline = Some(b);
                            self.insights.comparison = None;
                        }
                        Err(e) => self.insights.comparison = Some(Err(e.into())),
                    }
                }
                if self.insights.baseline.is_some()
                    && w::button(ui, Kind::Ghost, None, "Forget").clicked()
                {
                    self.insights.baseline = None;
                    self.insights.comparison = None;
                }
            });
            if let Some(old) = &self.insights.baseline {
                ui.label(format!(
                    "{}  ·  {} logical  ·  this session only",
                    old.root,
                    style::bytes(old.logical_bytes)
                ));
                if old.started_unix_ms != summary.started_unix_ms as u64 {
                    let results = self.insights.comparison.get_or_insert_with(|| {
                        let current = Baseline::capture(&data.snapshot).map_err(String::from)?;
                        let diff = current.changes(old).map_err(String::from)?;
                        Ok(diff
                            .iter()
                            .take(25)
                            .map(|c| {
                                format!(
                                    "{}    {} → {}",
                                    c.name,
                                    style::bytes(c.before_bytes),
                                    style::bytes(c.after_bytes)
                                )
                            })
                            .collect())
                    });
                    if let Ok(rows) = results {
                        if rows.is_empty() {
                            ui.label("No top-level folder size changes.");
                        }
                        for row in rows {
                            ui.label(row.as_str());
                        }
                    }
                } else {
                    ui.label("Rescan the same folder to see the largest changes.");
                }
            } else {
                ui.colored_label(
                    th.dim,
                    "Compare top-level folders on rescan. Closing RillDisk clears the baseline.",
                );
            }
            if let Some(Err(error)) = &self.insights.comparison {
                ui.colored_label(th.warn, error);
            }
        });
    }

    fn workspace_card(&mut self, ui: &mut Ui, data: &Data, actions: &mut Vec<Action>) {
        let th = t();
        let rows = insights::workspaces(&data.reclaim);
        if !rows.is_empty() {
            card().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("Workspace footprints").font(style::semibold(17.0)));
                ui.colored_label(
                    th.dim,
                    "Verify who is using each workspace before cleaning it.",
                );
                for row in rows {
                    let c = row.worktree;
                    ui.horizontal_wrapped(|ui| {
                        if w::button(ui, Kind::Soft, None, &data.snapshot.name(c.entry_id))
                            .on_hover_text(c.path.display().to_string())
                            .clicked()
                        {
                            actions.push(Action::Explore(c.entry_id));
                        }
                        if let Some(agent) = c.agent {
                            ui.label(agent);
                        }
                        ui.label(format!(
                            "{} logical  ·  {} generated (est.)",
                            style::bytes(c.logical_bytes),
                            style::bytes(row.generated_exclusive_bytes)
                        ));
                        if let Some(view) = self.git_view(c) {
                            let (_, color) = super::worktrees::chip(&view);
                            match view {
                                super::worktrees::GitView::Ready(r) => {
                                    ui.colored_label(color, r.verdict.label())
                                        .on_hover_text(r.summary);
                                }
                                super::worktrees::GitView::Pending => {
                                    ui.spinner();
                                }
                            }
                        }
                    });
                    if !row.generated.is_empty() {
                        ui.push_id(c.entry_id, |ui| {
                            ui.collapsing("Review generated folders", |ui| {
                                for folder in &row.generated {
                                    ui.horizontal_wrapped(|ui| {
                                        let id = data.candidate_of[&folder.entry_id];
                                        let mut selected = self.picked.contains(&id);
                                        let label = format!(
                                            "{}  ·  {}",
                                            folder.label,
                                            style::bytes(folder.exclusive_bytes)
                                        );
                                        if ui.checkbox(&mut selected, label).changed() {
                                            actions.push(Action::Pick(id));
                                        }
                                        ui.label(folder.path.display().to_string());
                                    });
                                }
                                if w::button(ui, Kind::Soft, None, "Review full selection")
                                    .clicked()
                                {
                                    self.cleanup_view = CleanupView::Safe;
                                    self.category_filter = None;
                                    actions.push(Action::Tab(Tab::Cleanup));
                                }
                            });
                        });
                    }
                }
            });
        }
    }
}
