//! Optional local profile extension. Source builds have no reporting adapter.
use super::ProfileUi;
pub(super) fn show(_ui: &mut eframe::egui::Ui, _profile: &ProfileUi) {}
