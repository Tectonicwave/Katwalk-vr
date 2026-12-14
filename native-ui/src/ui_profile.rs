//! Local profile and optional read-only account connection.
use super::*;
mod extension;
mod history;
mod kat_account;
mod secret;
mod ui_account;
pub(crate) use ui_account::AccountUi as ProfileUi;
impl KatwalkApp {
    pub(crate) fn user_profile_page(&mut self, ui: &mut egui::Ui) {
        let display_name = self
            .profile_ui
            .display_name(&self.activity.profile.name)
            .to_owned();
        ui.scope(|ui| {
            ui.horizontal_wrapped(|ui| {
                if self.identity.portrait(ui, &display_name) {
                    self.profile_mode = 3;
                }
                ui.vertical(|ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate(&display_name, 24)).font(display_font(22.)),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&display_name);
                    ui.label(weak(if self.profile_ui.linked() {
                        "KAT account · read only"
                    } else {
                        "Local profile · offline activity"
                    }));
                });
                ui.add_space(SP_M);
                self.profile_ui.header_control(ui);
            });
        });
        ui.add_space(SP_S);
        self.profile_ui.show_account(ui);
        const TABS: &[&str] = &[
            "Walk history",
            "Personal details",
            "Achievements",
            "Avatars",
            "Points & tasks",
            "KAT history",
        ];
        let tabs = if self.profile_ui.linked() {
            TABS
        } else {
            &TABS[..5]
        };
        if self.profile_mode >= tabs.len() {
            self.profile_mode = 0;
        }
        segmented(ui, "profile_mode", tabs, &mut self.profile_mode);
        ui.add_space(SP_M);

        if self.profile_mode == 0 {
            self.activity_page(ui);
            ui.add_space(SP_M);
            self.profile_fitness_summary(ui);
            ui.add_space(SP_M);
            if self.profile_ui.show_totals(ui) {
                self.profile_mode = 5;
            }
            if self.profile_ui.linked() {
                ui.add_space(SP_M);
            }
            if self.profile_ui.show_achievement_summary(ui) {
                self.profile_mode = 2;
            }
        } else if self.profile_mode == 1 {
            self.profile_editor(ui);
        } else if self.profile_mode == 2 {
            if self.activity.error.is_none() {
                ui_identity::local_milestones(ui, &self.activity.sessions);
            } else {
                ui.label(weak(
                    "Local milestones unavailable while the journal has an error.",
                ));
            }
            self.profile_ui.show_achievement_center(ui);
        } else if self.profile_mode == 3 {
            if let Some(message) = self.identity.selector(ui) {
                self.notify(message, ui.input(|i| i.time));
            }
            self.profile_ui.show_avatar_selector(ui);
        } else if self.profile_mode == 5 {
            self.profile_ui.show_history(ui, &self.activity);
        } else {
            self.profile_ui.show_points_tasks(ui);
        }
    }

    pub(crate) fn profile_context(&mut self, ui: &mut egui::Ui) {
        if self.profile_ui.show_details(ui) {
            self.profile_mode = 3;
        }
        ui.add_space(SP_M);
        ui.label(emphasis("How estimates work", 16.));
        activity_note(ui, self.activity.error.as_deref());
        extension::show(ui, &self.profile_ui);
    }
}
