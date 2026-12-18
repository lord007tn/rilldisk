// SPDX-License-Identifier: AGPL-3.0-only
use super::{Action, CleanupView, Data, Kind, RillApp, Tab, style, t, w};
use crate::icons::{self, Icon};
use eframe::egui::{self, Align, Align2, Layout, Rect, RichText, Sense, Ui, pos2, vec2};
use rilldisk_core::insights::{self, Baseline, Proposal};
use std::sync::{Arc, mpsc};

struct PlanPreview {
    proposal: Proposal,
    amounts: std::collections::HashMap<usize, u64>,
    processes: Option<rilldisk_core::activity::Activity>,
}

type PreviewResult = Result<PlanPreview, String>;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Tool {
    Plan,
    Compare,
    Duplicates,
    Workspaces,
}

pub(crate) struct Panel {
    pub(crate) tool: Tool,
    duplicates: Duplicates,
    goal_mb: u64,
    idle_days: u64,
    verify_links: bool,
    check_processes: bool,
    caches_only: bool,
    plan: Option<PreviewResult>,
    pending: Option<mpsc::Receiver<PreviewResult>>,
    baseline: Option<Baseline>,
    comparison: Option<Result<Vec<FolderChange>, String>>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            tool: Tool::Plan,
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

struct FolderChange {
    name: String,
    before: u64,
    after: u64,
}

fn plan_button(ui: &mut Ui, icon: Icon, text: &str) -> bool {
    let button = w::button(ui, Kind::Primary, Some(icon), text);
    ui.data_mut(|data| data.insert_temp(egui::Id::unique("plan-button"), button.rect.center()));
    button.clicked()
}

fn numeric_field(ui: &mut Ui, label: &str, value: &mut u64, max: u64, unit: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let label_id = ui.label(RichText::new(label).color(t().dim)).id;
        egui::Frame::new()
            .fill(t().field)
            .corner_radius(8)
            .inner_margin(4)
            .show(ui, |ui| {
                ui.add_sized(
                    [132.0, 30.0],
                    egui::DragValue::new(value).range(1..=max).suffix(unit),
                )
                .labelled_by(label_id)
                .on_hover_text("Click to type or drag to adjust");
            });
    });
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
                let mut proposal = insights::propose(&data.snapshot, &report, goal, idle, &guard);
                let amounts: std::collections::HashMap<_, _> = report
                    .candidates
                    .iter()
                    .map(|c| (c.entry_id, c.exclusive_bytes))
                    .collect();
                proposal
                    .entries
                    .sort_by_key(|id| std::cmp::Reverse(amounts[id]));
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
        let panel = &mut self.insights;
        ui.horizontal(|ui| {
            let title = match panel.tool {
                Tool::Plan => "Space planner",
                Tool::Compare => "Scan comparison",
                Tool::Duplicates => "Possible duplicates",
                Tool::Workspaces => "Git workspaces",
            };
            ui.label(RichText::new(title).font(style::semibold(21.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                w::segmented(
                    ui,
                    &mut panel.tool,
                    &[
                        (Tool::Plan, Some(Icon::Rings), "Plan"),
                        (Tool::Compare, Some(Icon::Refresh), "Compare"),
                        (Tool::Duplicates, Some(Icon::Copy), "Duplicates"),
                        (Tool::Workspaces, Some(Icon::Code), "Workspaces"),
                    ],
                    "Choose a storage tool",
                );
            });
        });
        ui.add_space(12.0);
        let tool = panel.tool;
        egui::ScrollArea::vertical()
            .id_salt(("insights", tool))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                match tool {
                    Tool::Plan => self.planner(ui, data, &mut actions),
                    Tool::Compare => self.compare_card(ui, data, &mut actions),
                    Tool::Duplicates => self.insights.duplicates.show(ui, data),
                    Tool::Workspaces => self.workspace_card(ui, data, &mut actions),
                }
            });
        actions
    }

    fn planner(&mut self, ui: &mut Ui, data: &Data, actions: &mut Vec<Action>) {
        let th = t();
        if !data.snapshot.summary.complete {
            ui.colored_label(
                th.warn,
                "Scan incomplete. Resolve missing folders and rescan before planning.",
            );
            return;
        }
        if let Some(Ok(preview)) = &self.insights.plan {
            if self.plan_details(ui, data, preview, actions) {
                self.insights.plan = None;
            }
            return;
        }

        ui.spacing_mut().item_spacing.x = 16.0;
        ui.columns(2, |columns| {
            self.plan_form(&mut columns[0]);
            let ui = &mut columns[1];
            ui.add_space(12.0);
            w::section_label(ui, "Folders found before planning");
            let mut counts = std::collections::BTreeMap::new();
            for c in &data.reclaim.candidates {
                if c.safety != rilldisk_core::Safety::Review {
                    *counts.entry(c.category).or_insert(0_u64) += 1;
                }
            }
            if counts.is_empty() {
                ui.colored_label(th.dim, "No rebuildable folders or caches found.");
            }
            for (kind, count) in counts {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                    icons::paint(
                        ui.painter(),
                        rect,
                        super::category_kind_icon(kind),
                        th.accent,
                    );
                    ui.label(super::category_title(kind));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(style::count(count)).font(style::semibold(14.0)));
                    });
                });
            }
        });
    }

    fn plan_form(&mut self, ui: &mut Ui) {
        let th = t();
        let panel = &mut self.insights;
        let mut build = false;
        w::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("How much space do you need?").font(style::semibold(18.0)));
            ui.colored_label(th.dim, "Preview rebuildable folders and caches. You decide what to remove.");
            ui.add_space(6.0);
            ui.add_enabled_ui(panel.pending.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 18.0;
                    numeric_field(ui, "Recovery goal", &mut panel.goal_mb, 1_000_000_000, " MB");
                    numeric_field(ui, "Idle for at least", &mut panel.idle_days, 3650, " days");
                });
                ui.add_space(8.0);
                let selected = [panel.caches_only, panel.verify_links, panel.check_processes]
                    .into_iter()
                    .filter(|&active| active)
                    .count();
                let title = if selected == 0 {
                    "More options".to_string()
                } else {
                    format!("More options  ·  {selected} enabled")
                };
                egui::CollapsingHeader::new(title).id_salt("plan-options").show(ui, |ui| {
                    ui.checkbox(&mut panel.caches_only, "Caches only")
                        .on_hover_text("Exclude build output and installed dependencies.");
                    ui.checkbox(&mut panel.verify_links, "Verify hard links")
                        .on_hover_text("Check for links outside this scan. This can take longer.");
                    #[cfg(windows)]
                    ui.checkbox(&mut panel.check_processes, "Check running programs")
                        .on_hover_text("Check executable locations locally. Editors and terminals elsewhere can still use a project.");
                });
            });
            if let Some(Err(e)) = &panel.plan {
                ui.colored_label(th.warn, format!("Plan unavailable. {e}"));
            }
            ui.add_space(6.0);
            if panel.pending.is_some() {
                ui.horizontal(|ui| { ui.spinner(); ui.label("Checking folders…"); });
            } else {
                build = plan_button(ui, Icon::Rings, "Build plan");
            }
        });
        if build {
            self.build_plan(ui.ctx());
        }
    }

    /// True when the user wants to edit the settings.
    fn plan_details(
        &self,
        ui: &mut Ui,
        data: &Data,
        preview: &PlanPreview,
        actions: &mut Vec<Action>,
    ) -> bool {
        let plan = &preview.proposal;
        let th = t();
        let mut edit = false;
        w::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                let fraction = (plan.estimated_bytes as f64 / plan.requested_bytes as f64).min(1.0);
                let (ring, _) = ui.allocate_exact_size(vec2(76.0, 76.0), Sense::hover());
                w::donut(ui.painter(), ring.center(), 33.0, 7.0, fraction as f32, th.accent);
                let percent = if plan.shortfall_bytes > 0 { (fraction * 100.0).floor().min(99.0) } else { 100.0 };
                ui.painter().text(ring.center(), Align2::CENTER_CENTER, format!("{percent:.0}%"), style::semibold(16.0), th.text);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.colored_label(th.dim, format!("Estimated recovery  ·  {} goal", style::bytes(plan.requested_bytes)));
                    ui.label(RichText::new(style::bytes(plan.estimated_bytes)).font(style::semibold(28.0)));
                    if plan.shortfall_bytes > 0 {
                        ui.colored_label(th.warn, format!("{} short of your goal", style::bytes(plan.shortfall_bytes)));
                    } else {
                        ui.colored_label(th.good, "Estimated goal reached");
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if !plan.entries.is_empty() {
                        let label = if self.picked.is_empty() { "Review folders" } else { "Replace selection & review" };
                        if plan_button(ui, Icon::Eye, label) {
                            actions.push(Action::ReviewPlan);
                        }
                    }
                    edit = w::button(ui, Kind::Ghost, Some(Icon::Gear), "Edit plan").clicked();
                });
            });
            if let Some(active) = &preview.processes {
                ui.label(format!("{} folders with running programs · {} processes could not be inspected",
                    active.running_in_candidates.len(), active.uninspected_processes));
            }
            if self.insights.verify_links {
                ui.label("This plan excludes external hard links. Clean up shows the original scan estimates.");
            }
            if plan.shared_selection_bytes > 0 {
                ui.label(format!("{} shared across selected links excluded from goal.", style::bytes(plan.shared_selection_bytes)));
            }
            if plan.protected_excluded > 0 {
                ui.colored_label(th.dim, format!("{} protected folders excluded", plan.protected_excluded));
            }
        });
        if plan.entries.is_empty() {
            ui.label("No eligible folders. Edit the idle period or options to try again.");
            return edit;
        }
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} suggested",
                    style::plural(plan.entries.len() as u64, "folder")
                ))
                .font(style::semibold(16.0)),
            );
            ui.colored_label(
                th.dim,
                format!(
                    "Idle for at least {}",
                    style::plural(self.insights.idle_days, "day")
                ),
            );
            if self.insights.caches_only {
                w::chip(ui, "Caches only", th.info);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                w::section_label(ui, "Estimate on disk");
            });
        });
        ui.colored_label(
            th.dim,
            "Check active projects before confirming. Other links and Trash can retain space.",
        );
        let largest = preview.amounts[&plan.entries[0]].max(1);
        ui.spacing_mut().item_spacing.y = 6.0;
        for id in &plan.entries {
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let c = &data.reclaim.candidates[data.candidate_of[id]];
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Label,
                    true,
                    format!(
                        "{} · {} · {}",
                        c.label,
                        c.path.display(),
                        style::bytes(preview.amounts[id])
                    ),
                )
            });
            let p = ui.painter();
            let y = rect.center().y;
            let left = rect.left() + 14.0;
            let right = rect.right() - 14.0;
            let amount = preview.amounts[id];
            p.rect_filled(
                rect,
                9,
                if response.hovered() {
                    th.hover
                } else {
                    th.card
                },
            );
            icons::paint(
                p,
                Rect::from_center_size(pos2(left + 8.0, y), vec2(16.0, 16.0)),
                super::category_icon(c),
                th.accent,
            );
            let name = left + 28.0;
            let path = name + (rect.width() * 0.23).clamp(170.0, 245.0);
            let bar = Rect::from_center_size(pos2(right - 133.0, y), vec2(94.0, 5.0));
            let label = w::fit(
                p,
                c.label.to_string(),
                style::semibold(13.0),
                th.text,
                path - name - 12.0,
            );
            p.galley(pos2(name, y - label.size().y / 2.0), label, th.text);
            let relative = c
                .path
                .strip_prefix(&data.snapshot.summary.root)
                .unwrap_or(&c.path);
            let line = w::fit(
                p,
                relative.display().to_string(),
                style::regular(12.5),
                th.dim,
                bar.left() - path - 18.0,
            );
            p.galley(pos2(path, y - line.size().y / 2.0), line, th.dim);
            w::progress(p, bar, amount as f32 / largest as f32, th.accent);
            p.text(
                pos2(right, y),
                Align2::RIGHT_CENTER,
                style::bytes(amount),
                style::semibold(13.0),
                th.text,
            );
            response.on_hover_text(format!("{}\n{}", c.path.display(), c.reason));
        }
        edit
    }

    fn compare_card(&mut self, ui: &mut Ui, data: &Data, actions: &mut Vec<Action>) {
        let th = t();
        let summary = &data.snapshot.summary;
        w::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if self.insights.baseline.is_none() {
                ui.label(RichText::new("What changed since your last scan?").font(style::semibold(18.0)));
                ui.colored_label(th.dim, "Remember this scan, then rescan to compare folder sizes. Closing RillDisk clears the baseline.");
            }
            ui.horizontal_wrapped(|ui| {
                if !summary.complete {
                    ui.colored_label(th.warn, "Complete the scan before saving a baseline.");
                }
                if summary.complete
                    && w::button(
                        ui,
                        if self.insights.baseline.is_some() { Kind::Soft } else { Kind::Primary },
                        Some(Icon::Copy),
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
                                FolderChange { name: c.name.into(), before: c.before_bytes, after: c.after_bytes }
                            })
                            .collect())
                    });
                    if let Ok(rows) = results {
                        if rows.is_empty() {
                            ui.label("No top-level folder size changes.");
                        } else {
                            w::section_label(ui, "Largest changes by logical size · up to 25 folders");
                            for row in rows {
                                ui.horizontal(|ui| {
                                    ui.add_sized([ui.available_width()-320.0,26.0], egui::Label::new(&row.name).truncate().halign(Align::Min)).on_hover_text(&row.name);
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let (sign,color) = if row.after > row.before { ("+", th.warn) } else { ("−", th.good) };
                                        ui.add_sized([96.0,26.0], egui::Label::new(RichText::new(format!("{sign}{}", style::bytes(row.before.abs_diff(row.after)))).color(color)).halign(Align::Max));
                                        ui.label(format!("{}   →   {}",style::bytes(row.before),style::bytes(row.after)));
                                    });
                                });
                            }
                        }
                    }
                }
                if self.running.is_none() && old.root == summary.root.to_string_lossy()
                    && w::button(ui, Kind::Primary, Some(Icon::Refresh), "Rescan and compare").clicked() {
                    actions.push(Action::Scan(summary.root.display().to_string()));
                }
            }
            if let Some(Err(error)) = &self.insights.comparison {
                ui.colored_label(th.warn, error);
            }
        });
    }

    fn workspace_card(&mut self, ui: &mut Ui, data: &Data, actions: &mut Vec<Action>) {
        let th = t();
        let rows = insights::workspaces(&data.reclaim);
        if rows.is_empty() {
            ui.colored_label(th.dim, "No linked Git worktrees found in this scan.");
            return;
        }
        ui.colored_label(th.dim, "Open a workspace to explore it. Check who is using it before selecting generated folders.");
        for row in rows {
            let c = row.worktree;
            ui.push_id(c.entry_id, |ui| {
                w::card_frame().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let path = c.path.display().to_string();
                    ui.horizontal(|ui| {
                        let width = ui.available_width() - 308.0;
                        ui.allocate_ui_with_layout(
                            vec2(width, 46.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(width);
                                ui.spacing_mut().item_spacing.y = 3.0;
                                ui.horizontal(|ui| {
                                    let name = data.snapshot.name(c.entry_id);
                                    let open = ui
                                        .scope(|ui| {
                                            ui.set_max_width(width - 206.0);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(name)
                                                        .font(style::semibold(15.0))
                                                        .color(th.accent),
                                                )
                                                .sense(Sense::click())
                                                .truncate(),
                                            )
                                        })
                                        .inner
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(&path);
                                    if open.clicked() {
                                        actions.push(Action::Explore(c.entry_id));
                                    }
                                    if let Some(view) = self.git_view(c) {
                                        let (_, color) = super::worktrees::chip(&view);
                                        match view {
                                            super::worktrees::GitView::Ready(r) => {
                                                w::chip(ui, r.verdict.label(), color)
                                                    .on_hover_text(r.summary);
                                            }
                                            super::worktrees::GitView::Pending => {
                                                ui.spinner();
                                            }
                                        }
                                    }
                                });
                                let subtitle = if let Some(agent) = c.agent {
                                    format!("{agent}  ·  {path}")
                                } else {
                                    path.clone()
                                };
                                ui.add(
                                    egui::Label::new(RichText::new(subtitle).color(th.dim))
                                        .truncate(),
                                )
                                .on_hover_text(&path);
                            },
                        );
                        for (label, size) in [
                            ("Logical size", c.logical_bytes),
                            ("Generated estimate", row.generated_exclusive_bytes),
                        ] {
                            ui.allocate_ui_with_layout(
                                vec2(140.0, 46.0),
                                Layout::top_down(Align::Max),
                                |ui| {
                                    ui.set_width(140.0);
                                    ui.spacing_mut().item_spacing.y = 3.0;
                                    ui.label(
                                        RichText::new(label)
                                            .font(style::regular(12.0))
                                            .color(th.dim),
                                    );
                                    ui.label(
                                        RichText::new(style::bytes(size))
                                            .font(style::semibold(16.0)),
                                    );
                                },
                            );
                        }
                    });
                    if !row.generated.is_empty() {
                        ui.collapsing(
                            format!(
                                "Review {}",
                                style::plural(row.generated.len() as u64, "generated folder")
                            ),
                            |ui| {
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
                            },
                        );
                    }
                });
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

fn page_control(ui: &mut Ui, label: &str, index: &mut usize, first: usize, count: usize) -> bool {
    let before = *index;
    let label = ui.label(label);
    if ui
        .add_enabled(*index > first, egui::Button::new("‹"))
        .on_hover_text("Previous")
        .clicked()
    {
        *index -= 1;
    }
    let mut number = *index + 1;
    if ui
        .add(egui::DragValue::new(&mut number).range((first + 1)..=count))
        .labelled_by(label.id)
        .changed()
    {
        *index = number - 1;
    }
    ui.label(format!("of {count}"));
    if ui
        .add_enabled(*index + 1 < count, egui::Button::new("›"))
        .on_hover_text("Next")
        .clicked()
    {
        *index += 1;
    }
    *index != before
}

impl Duplicates {
    fn show(&mut self, ui: &mut Ui, data: &Data) {
        let th = t();
        w::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if self.groups.is_none() {
                    ui.label(RichText::new("Match files by name and size").font(style::semibold(18.0)));
                }
                if self.groups.is_none()
                    && self.finding.is_none()
                    && w::button(ui, Kind::Primary, Some(Icon::Search), "Find matches").clicked()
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
                        .unwrap_or("Looks for files of 10 MB or more. File contents stay unread until you choose a pair to compare."),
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
                    if page_control(ui, "Group", &mut self.group, 0, groups.len()) {
                        self.other = 1;
                        self.message = None;
                    }
                    let count = groups[self.group].len();
                    if count > 2 && page_control(ui, "Compare file 1 with", &mut self.other, 1, count) {
                        self.message = None;
                    }
                });
            });
            let ids = &groups[self.group];
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(snapshot.name(ids[0])).font(style::semibold(17.0)));
                ui.colored_label(th.dim, format!("{} files  ·  {} each", ids.len(), style::bytes(snapshot.entries[ids[0]].logical_bytes)));
            });
            let left = snapshot.path(ids[0]);
            let right = snapshot.path(ids[self.other]);
            for (number, path) in [(1, &left), (self.other + 1, &right)] {
                ui.horizontal_wrapped(|ui| {
                    w::chip(ui, &format!("File {number}"), th.info);
                    ui.label(path.display().to_string());
                });
            }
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
            } else if w::button(ui, Kind::Primary, Some(Icon::Eye), "Read and compare these two files").clicked()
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
