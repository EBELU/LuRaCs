//! Nuclear data detail formatting and middle info pane rendering.

use eframe::egui;
use iridium::kinetics::format_half_life;
use iridium::{DecayModeKind, EmissionKind, NuclideId};
use luracs_core::SpectrumManager;
use luracs_domain::{EmissionSummary, NuclideView};

use super::IsotopicsTab;

impl IsotopicsTab {
    pub(super) fn render_info_pane(
        &mut self,
        spectrum_manager: &SpectrumManager,
        ui: &mut egui::Ui,
    ) {
        if self.cached_info_id != self.selected_info || self.cached_info_text.is_empty() {
            self.cached_info_id = self.selected_info;
            self.cached_info_text = self.selected_info.map_or_else(
                || "Click a nuclide to see its details.".into(),
                |id| {
                    spectrum_manager
                        .nuclide_library
                        .get_nuclide(id)
                        .map_or_else(|| "No nuclide selected.".into(), format_nuclide_info)
                },
            );
        }

        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let corner_r = crate::f32_to_u8_clamped(tokens.shape.control_radius);
        let pad_sm = crate::f32_to_i8_clamped(tokens.size.pad_sm);
        egui::Frame::new()
            .fill(tokens.colors.surface.panel)
            .stroke(egui::Stroke::new(
                tokens.shape.stroke_width,
                tokens.colors.line.border,
            ))
            .corner_radius(egui::CornerRadius::same(corner_r))
            .inner_margin(egui::Margin::same(pad_sm))
            .show(ui, |frame_ui| {
                frame_ui.set_min_size(frame_ui.available_size());
                if self.selected_info.is_none() {
                    frame_ui.centered_and_justified(|center_ui| {
                        center_ui.weak("Select a nuclide to inspect its emissions.");
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("isotopics_info_pane")
                        .auto_shrink([false, false])
                        .show(frame_ui, |scroll_ui| {
                            scroll_ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&self.cached_info_text).monospace(),
                                )
                                .wrap()
                                .selectable(true),
                            );
                        });
                }
            });
    }
}

fn append_embedded_nuclide_details(
    lines: &mut Vec<String>,
    id: NuclideId,
    nuclide: NuclideView<'_>,
) {
    let Some(rec) = nuclide.as_embedded() else {
        return;
    };
    if !id.is_ground_state() {
        let ex = rec.excitation_kev();
        if ex.value.is_finite() && ex.value > 0.0_f64 {
            lines.push(format!("Excitation Energy = {:.2} keV", ex.value));
        }
    }
    if let Some(ab) = rec.natural_abundance_pct() {
        lines.push(format!("Natural Abundance = {:.4}%", ab.value));
    }
    if let Some(qty) = rec.q_beta_minus_kev()
        && qty.value > 0.0_f64
    {
        lines.push(format!("Q(β-) = {:.2} keV", qty.value));
    }
    if let Some(qty) = rec.q_alpha_kev()
        && qty.value > 0.0_f64
    {
        lines.push(format!("Q(α) = {:.2} keV", qty.value));
    }
    if let Some(qty) = rec.q_ec_kev()
        && qty.value > 0.0_f64
    {
        lines.push(format!("Q(EC) = {:.2} keV", qty.value));
    }
    let gamma_const = rec.gamma_constant();
    if gamma_const > 0.0_f64 {
        lines.push(format!(
            "Gamma Constant (Γ20) = {gamma_const:.4} µGy·m²/(h·MBq)"
        ));
    }
    let mean_e = rec.mean_energies_kev();
    if mean_e.total_kev > 0.0_f64 {
        lines.push(format!(
            "Mean Energy / Decay = {:.2} keV (photons: {:.2} keV)",
            mean_e.total_kev,
            mean_e.photon_kev()
        ));
    }
    if let Some(xs) = rec.thermal_absorption_barns() {
        lines.push(format!("Thermal Neutron σ_abs = {:.4} b", xs.value));
    }
}

fn format_emissions(emissions: &[EmissionSummary]) -> String {
    let mut lines = vec![
        format!(
            "{:>12} | {:>14} | {:>6}",
            "Energy (keV)", "Intensity (%)", "Type"
        ),
        "-".repeat(40),
    ];
    for em in emissions {
        let energy = em.energy_kev.value;
        let intensity = em.intensity_pct.value;
        let kind_sym = em.kind.map_or("", EmissionKind::symbol);
        lines.push(format!("{energy:12.4} | {intensity:14.2} | {kind_sym:>6}"));
    }
    lines.push(String::new());
    lines.join("\n")
}

fn format_nuclide_info(nuclide: NuclideView<'_>) -> String {
    let id = nuclide.id();
    let title = format!("| {} | {} |", nuclide.element().symbol(), id.to_name());
    let sep = "=".repeat(title.chars().count());
    let mut lines = vec![
        sep.clone(),
        title,
        sep,
        format!(
            "Half-Life = {}",
            format_half_life(nuclide.half_life_s().value)
        ),
        format!("Z = {}, N = {}, A = {}", id.z(), id.n(), id.a()),
    ];

    append_embedded_nuclide_details(&mut lines, id, nuclide);

    lines.push(String::new());
    lines.push("Emissions:".to_owned());
    let mut out = lines.join("\n");
    out.push('\n');
    out.push_str(&format_emissions(&nuclide.emissions()));

    let mut tail = vec![
        String::new(),
        String::new(),
        "Daughter Products:".to_owned(),
    ];
    for (daughter, decay_mode, branching) in nuclide.daughters() {
        let parsed = DecayModeKind::parse(decay_mode);
        let mode = if parsed == DecayModeKind::Other {
            decay_mode.to_owned()
        } else {
            parsed.to_string()
        };
        tail.push(format!("{mode} {} {branching:.4}%", daughter.to_name()));
    }
    tail.push(String::new());
    tail.push(String::new());
    tail.push(format!("Source: {}", nuclide.citation()));
    tail.push("(see bibliography)".to_owned());
    tail.push(String::new());
    out.push_str(&tail.join("\n"));
    out
}

pub(super) fn nuclide_display_name(nuclide: NuclideView<'_>) -> String {
    nuclide.id().to_name()
}
