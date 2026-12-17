// SPDX-License-Identifier: AGPL-3.0-only
use super::{Action, CleanupView, Data, Kind, RillApp, Tab, style, t, w};
use eframe::egui::{self, Frame, RichText, Ui};
use rilldisk_core::insights::{self, Baseline, Proposal};
use std::sync::{Arc, mpsc};

struct PlanPreview {
    proposal: Proposal,
    amounts: std::collections::HashMap<usize, u64>,
    processes: Option<rilldisk_core::activity::Activity>,
}

type PreviewResult = Result<PlanPreview, String>;

pub(super) struct Panel {
    duplicates: Duplicates,
    goal_mb: u64,
    idle_days: u64,
    verify_links: bool,
    check_processes: bool,
    caches_only: bool,
    plan: Option<PreviewResult>,
    pending: Option<mpsc::Receiver<PreviewResult>>,
    baseline: Option<Baseline>,
    comparison: Option<Result<Vec<String>, String>>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            duplicates: Duplicates::default(),
            goal_mb: 1024,
            idle_days: 14,
            verify_links: false,
            check_processes: false,
            caches_only: false,
            plan: None,
            pending: None,
            baseline: None,
            comparison: None,
        }
    }
}

impl Panel {
    pub(super) fn reset_scan(&mut self) {
        self.duplicates = Duplicates::default();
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
    pub(crate) fn capture_plan_ready(&self) -> Result<bool, &str> {
        if self.insights.pending.is_some() {
            return Ok(false);
        }
        match self.insights.plan.as_ref() {
            None => Err("No proposal was built"),
            Some(Err(error)) => Err(error),
            Some(Ok(p)) if !p.proposal.complete => Err("The scan was incomplete"),
            Some(Ok(p)) if p.proposal.entries.is_empty() => Err("No eligible folders"),
            Some(Ok(_)) => Ok(true),
        }
    }

    pub(crate) fn review_plan(&mut self) {
        let Some(Ok(PlanPreview { proposal: plan, .. })) = self.insights.plan.as_ref() else {
            return;
        };
        let Some(data) = &self.data else {
            return;
        };
        if !plan.complete || plan.entries.is_empty() {
            return;
        }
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
        let verify = self.insights.verify_links;
        let processes = self.insights.check_processes;
        let caches = self.insights.caches_only;
        std::thread::spawn(move || {
            let preview = || -> PreviewResult {
                let mut report = data.reclaim.clone();
                let mut guard = insights::planning_guard(&mut report)?;
                let active = processes
                    .then(|| rilldisk_core::activity::check(&mut report, Some(&mut guard)))
                    .transpose()
                    .map_err(|e| e.to_string())?;
                if caches {
                    report.retain(|c| c.safety != rilldisk_core::Safety::Regenerable);
                }
                if verify {
                    report = insights::check_plan_links(&data.snapshot, report, idle, &guard)
                        .map_err(|e| e.to_string())?
                        .0;
                }
                let proposal = insights::propose(&data.snapshot, &report, goal, idle, &guard);
                let amounts = report
                    .candidates
                    .iter()
                    .map(|c| (c.entry_id, c.exclusive_bytes))
                    .collect();
                Ok(PlanPreview {
                    proposal,
                    amounts,
                    processes: active,
                })
            };
            let _ = tx.send(preview());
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
                self.insights.duplicates.show(ui, data);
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
            ui.horizontal_wrapped(|ui|{
                let mut changed=ui.checkbox(&mut self.insights.caches_only,"Caches only").on_hover_text("Exclude build output and installed dependencies.").changed();
                changed |= ui.checkbox(&mut self.insights.verify_links,"Verify hard links").on_hover_text("Check eligible files for links outside this scan. This can take longer.").changed();
                #[cfg(windows)]
                {changed |= ui.checkbox(&mut self.insights.check_processes,"Check running programs").on_hover_text("Check executable locations locally. Editors and terminals installed elsewhere can still use a project.").changed();}
                if changed{self.insights.plan=None;self.insights.pending=None;}
            });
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
            match &self.insights.plan {
                Some(Ok(preview))=>self.plan_details(ui,data,preview,actions),
                Some(Err(e))=>{ui.colored_label(th.warn,format!("Plan unavailable. {e}"));},
                None=>{}
            }
        });
    }

    fn plan_details(
        &self,
        ui: &mut Ui,
        data: &Data,
        preview: &PlanPreview,
        actions: &mut Vec<Action>,
    ) {
        let plan = &preview.proposal;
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
        if let Some(active) = &preview.processes {
            ui.label(format!(
                "{} folders with running programs · {} processes could not be inspected",
                active.running_in_candidates.len(),
                active.uninspected_processes
            ));
        }
        if self.insights.verify_links {
            ui.label("This plan excludes external hard links. Clean up shows the original scan estimates.");
        }
        if plan.shared_selection_bytes > 0 {
            ui.label(format!(
                "{} shared across selected links excluded from goal.",
                style::bytes(plan.shared_selection_bytes)
            ));
        }
        for id in plan.entries.iter().take(5) {
            let c = &data.reclaim.candidates[data.candidate_of[id]];
            ui.horizontal(|ui| {
                ui.colored_label(th.accent, style::bytes(preview.amounts[id]));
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

#[derive(Default)]
struct Duplicates {
    finding: Option<mpsc::Receiver<Vec<Vec<usize>>>>,
    groups: Option<Vec<Vec<usize>>>,
    group: usize,
    other: usize,
    reading: Option<mpsc::Receiver<std::io::Result<rilldisk_core::comparison::Comparison>>>,
    message: Option<String>,
}

impl Duplicates {
    fn show(&mut self, ui: &mut Ui, data: &Data) {
        let th = t();
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Possible duplicates").font(style::semibold(17.0)));
                if self.groups.is_none()
                    && self.finding.is_none()
                    && w::button(ui, Kind::Soft, None, "Find matching names and sizes").clicked()
                {
                    let snapshot = data.snapshot.clone();
                    let ctx = ui.ctx().clone();
                    let (tx, rx) = mpsc::channel();
                    self.finding = Some(rx);
                    self.message = None;
                    std::thread::spawn(move || {
                        let _ = tx.send(insights::possible_duplicates(&snapshot, 10 << 20));
                        ctx.request_repaint();
                    });
                }
                if let Some(rx) = &self.finding {
                    match rx.try_recv() {
                        Ok(groups) => {
                            self.finding = None;
                            self.groups = Some(groups);
                            self.other = 1;
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            self.finding = None;
                            self.message = Some("Search interrupted.".into());
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            ui.spinner();
                        }
                    }
                }
            });
            let Some(groups) = &self.groups else {
                ui.colored_label(
                    th.dim,
                    self.message
                        .as_deref()
                        .unwrap_or("Files of at least 10 MB. Finding matches uses metadata only."),
                );
                return;
            };
            if groups.is_empty() {
                ui.label("No matching files of at least 10 MB in the scanned entries.");
                return;
            }
            let snapshot = &data.snapshot;
            ui.add_enabled_ui(self.reading.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Group");
                    let mut group = self.group + 1;
                    if ui
                        .add(egui::DragValue::new(&mut group).range(1..=groups.len()))
                        .changed()
                    {
                        self.group = group - 1;
                        self.other = 1;
                        self.message = None;
                    }
                    ui.label(format!("of {}  ·  compare file 1 with", groups.len()));
                    let mut other = self.other + 1;
                    let count = groups[self.group].len();
                    if ui
                        .add(egui::DragValue::new(&mut other).range(2..=count))
                        .changed()
                    {
                        self.other = other - 1;
                        self.message = None;
                    }
                    ui.label(format!("of {count}"));
                });
            });
            let ids = &groups[self.group];
            let left = snapshot.path(ids[0]);
            let right = snapshot.path(ids[self.other]);
            ui.label(left.display().to_string());
            ui.label(right.display().to_string());
            if let Some(rx) = &self.reading {
                match rx.try_recv() {
                    Ok(result) => {
                        self.reading = None;
                        self.message = Some(match result {
                            Ok(v) if v.same_file => "Both paths refer to one file.".into(),
                            Ok(v) if v.equal_contents => {
                                "Primary contents match. Permissions and other streams may differ."
                                    .into()
                            }
                            Ok(_) => "The files differ.".into(),
                            Err(e) => format!("Comparison failed. {e}"),
                        });
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.reading = None;
                        self.message = Some("Comparison interrupted.".into());
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        ui.spinner();
                    }
                }
            } else if w::button(ui, Kind::Soft, None, "Read and compare these two files").clicked()
            {
                let ctx = ui.ctx().clone();
                let (tx, rx) = mpsc::channel();
                self.reading = Some(rx);
                self.message = None;
                std::thread::spawn(move || {
                    let _ = tx.send(rilldisk_core::comparison::verify_pair(&left, &right));
                    ctx.request_repaint();
                });
            }
            if let Some(msg) = &self.message {
                ui.label(msg);
            }
        });
    }
}
