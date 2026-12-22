use clap::CommandFactory as _;
use luracs_core::AppCore;
use luracs_core::command_registry::{CommandCategory, CommandRegistry};

use super::cli::ConsoleCli;
use super::tokenize;

/// Snapshot of runtime [`AppCore`] identifiers used for tab completion.
#[derive(Debug, Default, Clone)]
pub struct CompletionSnapshot {
    /// Connected detector names.
    pub devices: Vec<String>,
    /// Defined region-of-interest (ROI) tags, sorted lexicographically.
    pub rois: Vec<String>,
    /// Loaded spectrum names, sorted lexicographically.
    pub spectra: Vec<String>,
    /// Open spectrogram database names, sorted lexicographically.
    pub spectrograms: Vec<String>,
    /// Registered UI theme names (empty when no theme manager is attached).
    pub themes: Vec<String>,
}

impl CompletionSnapshot {
    /// Captures current completion candidates from [`AppCore`].
    #[must_use]
    pub fn from_core(core: &AppCore) -> Self {
        let mut spectra: Vec<String> = core
            .spectrum_manager()
            .spectrum_registry
            .keys()
            .cloned()
            .collect();
        spectra.sort();

        let mut rois: Vec<String> = core.roi_manager().registry().keys().cloned().collect();
        rois.sort();

        let mut spectrograms: Vec<String> = core
            .spectrogram_manager()
            .spectrogram_registry
            .iter()
            .cloned()
            .collect();
        spectrograms.sort();

        let themes = core.theme_manager().map_or_else(Vec::new, |tm| {
            tm.registry().names().map(str::to_owned).collect()
        });

        Self {
            devices: core.run_manager().list_devices(),
            rois,
            spectra,
            spectrograms,
            themes,
        }
    }
}

fn collect_subcommand_candidates(
    cmd: &clap::Command,
    positional_idx: usize,
    partial: &str,
    path: &[&str],
    snapshot: &CompletionSnapshot,
) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();

    if positional_idx == 0 {
        for sub in cmd.get_subcommands() {
            if !sub.is_hide_set() {
                candidates.push(sub.get_name().to_owned());
                for alias in sub.get_visible_aliases() {
                    candidates.push(alias.to_owned());
                }
            }
        }
        if cmd.get_subcommands().any(|sub| !sub.is_hide_set())
            && !cmd.is_disable_help_subcommand_set()
        {
            candidates.push("help".to_owned());
        }
    }

    if partial.starts_with('-') {
        for arg in cmd.get_arguments() {
            if let Some(long) = arg.get_long() {
                candidates.push(format!("--{long}"));
            }
        }
    }

    candidates.extend(dynamic_candidates(path, positional_idx, snapshot));
    candidates
}

pub(super) fn complete_with(prefix: &str, snapshot: &CompletionSnapshot) -> Vec<String> {
    let trimmed = prefix.trim_start();
    let has_trailing_space = prefix.ends_with(' ');
    let Ok(tokens) = tokenize(trimmed) else {
        return Vec::new();
    };

    let (partial, completed_tokens) = if has_trailing_space {
        ("", tokens.as_slice())
    } else {
        tokens
            .split_last()
            .map_or(("", &[][..]), |(last, rest)| (last.as_str(), rest))
    };

    let root = ConsoleCli::command();
    let mut cmd = &root;
    let mut path: Vec<&str> = Vec::new();
    let mut positional_idx = 0_usize;

    for tok in completed_tokens {
        if let Some(sub) = find_subcommand(cmd, tok) {
            cmd = sub;
            path.push(cmd.get_name());
            positional_idx = 0;
        } else if !tok.starts_with('-') {
            positional_idx = positional_idx.saturating_add(1);
        }
    }

    let candidates =
        collect_subcommand_candidates(cmd, positional_idx, partial, &path, snapshot);
    let prefix_base = compute_prefix_base(trimmed, has_trailing_space);

    candidates
        .into_iter()
        .filter(|cand| cand.starts_with(partial))
        .map(|cand| format!("{prefix_base}{cand}"))
        .collect()
}

fn compute_prefix_base(trimmed: &str, has_trailing_space: bool) -> String {
    if has_trailing_space {
        trimmed.to_owned()
    } else if let Some((pos, ch)) = trimmed.char_indices().rfind(|&(_, ch)| ch.is_whitespace()) {
        trimmed
            .get(..pos.saturating_add(ch.len_utf8()))
            .unwrap_or(trimmed)
            .to_owned()
    } else {
        String::new()
    }
}

fn dynamic_candidates(
    path: &[&str],
    positional_idx: usize,
    snapshot: &CompletionSnapshot,
) -> Vec<String> {
    match (path, positional_idx) {
        (["help"], 0) => ConsoleCli::command()
            .get_subcommands()
            .filter(|sub| !sub.is_hide_set())
            .map(|sub| sub.get_name().to_owned())
            .collect(),
        (["roi", "remove" | "fit"], 0) => snapshot.rois.clone(),
        (["roi", "cps"], 0) => vec!["on".into(), "off".into()],
        (["device", "disconnect"], 0) | (["spectrogram", "start"], 1) => snapshot.devices.clone(),
        (["device", "connect", "network"], 1) => {
            vec![
                "detective_x".into(),
                "identifinder".into(),
                "digibase_e".into(),
            ]
        }
        (["device", "connect", "usb"], 0) => vec![
            "auto".into(),
            "radiacode".into(),
            "digibase".into(),
            "digibase_rh".into(),
            "digidart".into(),
            "detective_x".into(),
        ],
        (["device", "connect", "serial"], 1) => vec!["digidart".into()],
        (["spectrogram", "pause" | "resume" | "close"], 0) => snapshot.spectrograms.clone(),
        (["index"], 0) => vec!["all".into()],
        (["theme"], 0) => snapshot.themes.clone(),
        (["commands"], 0) => {
            let mut opts: Vec<String> = CommandCategory::ALL
                .iter()
                .map(|cat| cat.slug().to_owned())
                .collect();
            opts.extend(CommandRegistry::all().iter().map(|spec| spec.id.to_owned()));
            opts
        }
        (["plot"], 0) => {
            let mut opts = vec!["all".to_owned()];
            opts.extend(snapshot.spectra.iter().cloned());
            opts
        }
        (["baseline"], 0) => snapshot.spectra.clone(),
        _ => Vec::new(),
    }
}

fn find_subcommand<'cmd>(cmd: &'cmd clap::Command, token: &str) -> Option<&'cmd clap::Command> {
    cmd.get_subcommands()
        .find(|sub| sub.get_name() == token || sub.get_all_aliases().any(|alias| alias == token))
}
