//! ROI edit modal dialog, nuclide/emission selectors, and settings commit logic.

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::{Checkbox, Radio, RadioGroup};
use craft_ui_widgets::display::Divider;
use craft_ui_widgets::text::TextField;
use eframe::egui::Ui;
use iridium::{EmissionKind, NuclideId};
use luracs_core::{NuclideLibrary, RoiManager, RoiSettingsPatch};
use luracs_domain::{Emission, NuclideView, RoiEditDraft, RoiEvent, RoiInteraction, RoiViewState};
use luracs_numerics::{BkgType, FitType};

use super::MIN_ROI_WIDTH;
use crate::chrome::{ModalOutcome, ModalShell};
use crate::widgets::form_grid::{MISSING_VALUE, form_grid};

#[derive(Clone, Copy, PartialEq, Eq)]
enum NuclideChoice {
    Annihilation,
    None,
    Nuclide(NuclideId),
}

fn apply_roi_modal_outcome(
    outcome: ModalOutcome,
    delete: bool,
    roi_manager: &RoiManager,
    view: &mut RoiViewState,
    events: &mut Vec<RoiEvent>,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    if delete {
        if let Some(draft) = view.edit_draft.take() {
            events.push(RoiEvent::DeleteRequested(draft.tag));
        }
        view.interaction = RoiInteraction::Idle;
    } else if outcome == ModalOutcome::Confirmed {
        let original_emission = view
            .edit_draft
            .as_ref()
            .and_then(|draft| roi_manager.get_roi(&draft.tag))
            .and_then(|roi| roi.emission.clone());
        if let Some(draft) = view.edit_draft.take() {
            let lo = draft.roi_bound.0.min(draft.roi_bound.1 - MIN_ROI_WIDTH);
            let hi = draft.roi_bound.1.max(lo + MIN_ROI_WIDTH);
            commands.push(luracs_core::AppCommand::SetRoiBoundRaw {
                tag: draft.tag.clone(),
                bounds: (lo, hi),
                refit: false,
            });
            commands.push(luracs_core::AppCommand::UpdateRoiSettings {
                tag: draft.tag.clone(),
                patch: RoiSettingsPatch {
                    alias: Some(draft.alias),
                    fit_type: Some(draft.fit_type),
                    bkg_type: Some(draft.bkg_type),
                    bkg_est_channels: Some(
                        usize::try_from(draft.bkg_est_channels.max(1_i32)).unwrap_or(1_usize),
                    ),
                    merge: Some(draft.merge),
                    movable: Some(draft.movable),
                    weighting: Some(draft.weighting),
                },
            });
            if draft.emission != original_emission {
                commands.push(luracs_core::AppCommand::SetRoiEmission {
                    tag: draft.tag.clone(),
                    emission: draft.emission,
                });
            }
            events.push(RoiEvent::SettingsUpdated(draft.tag));
        }
        view.interaction = RoiInteraction::Idle;
    } else if outcome == ModalOutcome::Cancelled {
        view.edit_draft = None;
        view.interaction = RoiInteraction::Idle;
    }
}

pub(super) fn best_emission_for_roi(
    nuclide: NuclideView<'_>,
    target_energy: f64,
) -> Option<Emission> {
    let id = nuclide.id();
    let emissions = nuclide.emissions();
    let pick_closest = |photon_only: bool| -> Option<Emission> {
        emissions
            .iter()
            .copied()
            .filter(|em| !photon_only || em.is_photon())
            .filter(|em| em.energy_kev.value.is_finite())
            .min_by(|lhs, rhs| {
                (lhs.energy_kev.value - target_energy)
                    .abs()
                    .total_cmp(&(rhs.energy_kev.value - target_energy).abs())
            })
            .map(|em| em.to_emission(id))
    };
    pick_closest(true)
        .or_else(|| pick_closest(false))
        .or_else(|| emissions.first().map(|em| em.to_emission(id)))
}

fn emission_energy_kev(em: &Emission) -> Option<f64> {
    em.energy_kev
        .as_ref()
        .map(|qty| qty.value.mean())
        .filter(|val| val.is_finite())
}

pub(super) fn format_emission_label(em: &Emission) -> String {
    let energy =
        emission_energy_kev(em).map_or_else(|| "? keV".to_owned(), |val| format!("{val:.2} keV"));
    let intensity = em
        .intensity_percent
        .as_ref()
        .map(|qty| qty.value.mean())
        .filter(|val| val.is_finite());
    let kind = em.r#type.map(EmissionKind::symbol);

    match (intensity, kind) {
        (Some(pct), Some(sym)) => format!("{energy} ({pct:.2}%, {sym})"),
        (Some(pct), None) => format!("{energy} ({pct:.2}%)"),
        (None, Some(sym)) => format!("{energy} ({sym})"),
        (None, None) => energy,
    }
}

#[cfg(test)]
pub(super) fn nuclide_matches_filter(id: NuclideId, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let name_lower = id.to_name().to_lowercase();
    if name_lower.contains(query_lower) {
        return true;
    }
    let compact: String = name_lower
        .chars()
        .filter(|&ch| ch != '-' && ch != ' ')
        .collect();
    let q_compact: String = query_lower
        .chars()
        .filter(|&ch| ch != '-' && ch != ' ')
        .collect();
    compact.contains(&q_compact)
}

fn render_emission_selector_row(
    ui: &mut Ui,
    nuclide_library: &NuclideLibrary,
    draft: &mut RoiEditDraft,
) {
    ui.label("Emission:");
    let selected_nuclide_rec = draft
        .selected_nuclide
        .and_then(|id| nuclide_library.get_nuclide(id));
    let sorted_emissions = selected_nuclide_rec.map_or_else(Vec::new, sorted_emissions_for_nuclide);
    let mut emission_idx = draft
        .emission
        .as_ref()
        .and_then(|target| sorted_emissions.iter().position(|item| item == target));
    let mut emission_entries = vec![(None, "None".to_owned())];
    for (idx, emission) in sorted_emissions.iter().enumerate() {
        emission_entries.push((Some(idx), format_emission_label(emission)));
    }
    ui.add_enabled_ui(selected_nuclide_rec.is_some(), |ui| {
        let resp = crate::widgets::CraftSelect::pairs(
            "roi_edit_emission",
            &mut emission_idx,
            emission_entries,
        )
        .a11y_label("Emission")
        .unlisted_label(MISSING_VALUE)
        .width(180.0_f32)
        .show(ui);
        if resp.changed() {
            draft.emission = emission_idx.and_then(|idx| sorted_emissions.get(idx).cloned());
        }
    });
    ui.end_row();
}

fn render_nuclide_selector_row(
    ui: &mut Ui,
    nuclide_library: &NuclideLibrary,
    draft: &mut RoiEditDraft,
    target_energy: f64,
) {
    ui.label("Nuclide:");
    let is_annihilation = draft
        .emission
        .as_ref()
        .is_some_and(Emission::is_annihilation);
    let mut nuclide_choice = match draft.selected_nuclide {
        Some(id) => NuclideChoice::Nuclide(id),
        None if is_annihilation => NuclideChoice::Annihilation,
        None => NuclideChoice::None,
    };
    let mut nuclide_entries = vec![
        craft_ui_contract::contract::Entry::new(NuclideChoice::None, "None"),
        craft_ui_contract::contract::Entry::new(
            NuclideChoice::Annihilation,
            "Annihilation (511 keV)",
        ),
    ];
    let mut prioritized: Vec<NuclideId> = nuclide_library.selected().iter().copied().collect();
    prioritized.sort_by_key(|id| (id.a(), id.z()));
    if !prioritized.is_empty() {
        nuclide_entries.push(craft_ui_contract::contract::Entry::separator());
        for &id in &prioritized {
            nuclide_entries.push(craft_ui_contract::contract::Entry::new(
                NuclideChoice::Nuclide(id),
                id.to_name(),
            ));
        }
    }
    let mut added_sep = false;
    for id in nuclide_library.sorted_nuclide_ids(true) {
        if prioritized.contains(&id) {
            continue;
        }
        let allowed_in_scope = draft.show_extended_nuclides
            || NuclideLibrary::is_common_nuclide(id)
            || nuclide_library.has_override(id)
            || draft.selected_nuclide == Some(id);
        if !allowed_in_scope {
            continue;
        }
        if !added_sep {
            nuclide_entries.push(craft_ui_contract::contract::Entry::separator());
            added_sep = true;
        }
        nuclide_entries.push(craft_ui_contract::contract::Entry::new(
            NuclideChoice::Nuclide(id),
            id.to_name(),
        ));
    }
    let resp = ui
        .vertical(|col_ui| {
            let select_resp = crate::widgets::CraftSelect::new(
                "roi_edit_nuclide",
                &mut nuclide_choice,
                nuclide_entries,
            )
            .a11y_label("Nuclide")
            .searchable()
            .width(180.0_f32)
            .popup_width(220.0_f32)
            .show(col_ui);
            RadioGroup::new(
                "ROI nuclide scope",
                Bind::bound(&mut draft.show_extended_nuclides),
            )
            .show(col_ui, |group_ui, _cx| {
                group_ui.horizontal(|row_ui| {
                    Radio::new(false).label("Common").show(row_ui);
                    Radio::new(true).label("Extended").show(row_ui);
                });
            });
            select_resp
        })
        .inner;
    if resp.changed() {
        match nuclide_choice {
            NuclideChoice::None => {
                draft.selected_nuclide = None;
                draft.emission = None;
            }
            NuclideChoice::Annihilation => {
                draft.selected_nuclide = None;
                draft.emission = Some(Emission::annihilation());
            }
            NuclideChoice::Nuclide(id) => {
                draft.selected_nuclide = Some(id);
                draft.emission = nuclide_library
                    .get_nuclide(id)
                    .and_then(|nuclide| best_emission_for_roi(nuclide, target_energy));
            }
        }
    }
    ui.end_row();
}

pub(super) fn render_roi_edit_modal(
    ui: &mut Ui,
    roi_manager: &RoiManager,
    nuclide_library: &NuclideLibrary,
    view: &mut RoiViewState,
    events: &mut Vec<RoiEvent>,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    let Some(draft) = view.edit_draft.as_mut() else {
        return;
    };

    let mut delete = false;
    let target_energy = roi_manager
        .get_roi(&draft.tag)
        .and_then(|roi| roi.fit.as_ref().map(luracs_numerics::Fit::mu))
        .filter(|val| val.is_finite())
        .unwrap_or_else(|| f64::midpoint(draft.roi_bound.0, draft.roi_bound.1));

    let outcome = ModalShell::new("edit_roi_modal", "Edit ROI")
        .max_width(480.0_f32)
        .primary_label("Apply")
        .cancel_label(Some("Cancel"))
        .show_with_footer_left(
            ui,
            |ui| render_roi_modal_body(ui, nuclide_library, draft, target_energy),
            |ui| {
                if Button::new("Delete")
                    .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                    .show(ui)
                    .clicked()
                {
                    delete = true;
                }
            },
        );

    apply_roi_modal_outcome(outcome, delete, roi_manager, view, events, commands);
}

fn render_roi_modal_body(
    ui: &mut Ui,
    nuclide_library: &NuclideLibrary,
    draft: &mut RoiEditDraft,
    target_energy: f64,
) {
    ui.strong(&draft.tag);
    Divider::horizontal().show(ui);
    form_grid(ui, "roi_edit_grid", 2_usize, |ui| {
        ui.label("Alias:");
        TextField::new("Alias", Bind::bound(&mut draft.alias)).show(ui);
        ui.end_row();

        let em_scale =
            (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5_f32).max(1.0_f32);
        ui.label("Lower bound:");
        crate::widgets::NumberField::new(&mut draft.roi_bound.0)
            .speed(0.5_f64)
            .suffix(" keV")
            .width(124.0_f32 * em_scale)
            .range(0.0_f64..=(draft.roi_bound.1 - MIN_ROI_WIDTH).max(0.0_f64))
            .show(ui);
        ui.end_row();

        ui.label("Upper bound:");
        crate::widgets::NumberField::new(&mut draft.roi_bound.1)
            .speed(0.5_f64)
            .suffix(" keV")
            .width(124.0_f32 * em_scale)
            .range((draft.roi_bound.0 + MIN_ROI_WIDTH)..=f64::MAX)
            .show(ui);
        ui.end_row();

        render_roi_model_and_bkg_rows(ui, draft, em_scale);
        render_nuclide_selector_row(ui, nuclide_library, draft, target_energy);
        render_emission_selector_row(ui, nuclide_library, draft);

        ui.label("Weighting:");
        crate::widgets::CraftSelect::pairs(
            "roi_edit_weighting",
            &mut draft.weighting,
            [
                (luracs_core::RoiWeighting::Unweighted, "Unweighted"),
                (luracs_core::RoiWeighting::PoissonSigma, "Poisson (σ)"),
                (luracs_core::RoiWeighting::PoissonCash, "Poisson (Cash)"),
            ],
        )
        .a11y_label("Weighting")
        .width(160.0_f32)
        .show(ui);
        ui.end_row();
    });

    Divider::horizontal().show(ui);
    Checkbox::new(Bind::bound(&mut draft.merge))
        .label("Merge overlapping ROIs")
        .show(ui);
    Checkbox::new(Bind::bound(&mut draft.movable))
        .label("Movable")
        .show(ui);
}

fn render_roi_model_and_bkg_rows(ui: &mut Ui, draft: &mut RoiEditDraft, em_scale: f32) {
    ui.label("Fit model:");
    crate::widgets::CraftSelect::pairs(
        "roi_edit_fit_type",
        &mut draft.fit_type,
        [
            (FitType::Gaussian, "Gaussian"),
            (FitType::SkewedGaussian, "Skewed Gaussian"),
            (FitType::Voigt, "Voigt"),
            (FitType::CrystalBall, "Crystal Ball"),
            (FitType::Hypermet, "Hypermet"),
            (FitType::None, "None"),
        ],
    )
    .a11y_label("Fit model")
    .width(160.0_f32)
    .show(ui);
    ui.end_row();

    ui.label("Background:");
    crate::widgets::CraftSelect::pairs(
        "roi_edit_bkg_type",
        &mut draft.bkg_type,
        [
            (BkgType::Linear, "Linear"),
            (BkgType::Quadratic, "Quadratic"),
            (BkgType::Stepped, "Stepped"),
            (BkgType::None, "None"),
        ],
    )
    .a11y_label("Background")
    .width(160.0_f32)
    .show(ui);
    ui.end_row();

    ui.label("Bkg channels:");
    crate::widgets::NumberField::new(&mut draft.bkg_est_channels)
        .range(1_i32..=64_i32)
        .suffix(" ch")
        .width(104.0_f32 * em_scale)
        .show(ui);
    ui.end_row();
}

pub(super) fn sorted_emissions_for_nuclide(nuclide: NuclideView<'_>) -> Vec<Emission> {
    let id = nuclide.id();
    let mut list: Vec<Emission> = nuclide
        .emissions()
        .into_iter()
        .map(|em| em.to_emission(id))
        .collect();
    list.sort_by(|lhs, rhs| {
        let lhs_non_photon = usize::from(!lhs.is_photon());
        let rhs_non_photon = usize::from(!rhs.is_photon());
        let lhs_energy = emission_energy_kev(lhs).unwrap_or(f64::INFINITY);
        let rhs_energy = emission_energy_kev(rhs).unwrap_or(f64::INFINITY);
        lhs_non_photon
            .cmp(&rhs_non_photon)
            .then_with(|| lhs_energy.total_cmp(&rhs_energy))
    });
    list
}
