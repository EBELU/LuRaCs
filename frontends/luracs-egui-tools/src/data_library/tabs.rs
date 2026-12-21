//! Sortable table renderers for the five [`DataLibraryWindow`] tabs (spectra,
//! spectrograms, ROIs, unique instruments, and generic instruments).

use std::collections::BTreeSet;
use std::path::PathBuf;

use craft_behavior::{
    ColumnKey, ColumnWidth, DisplayOrder, EditEvent, ItemSource, Mixed, Selection, SelectionChange,
};
use craft_ui_contract::contract::{
    Bind, CollectionEvent, ColumnAlign, ColumnEvent, ColumnKind, ColumnSort, ColumnSpec,
    Props as _, SelectMode, ShowCollection as _, ToggleColumn,
};
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::list::{ListRow, ToggleCell, ToggleState};
use craft_ui_widgets::table::{Table, sort_rows};
use eframe::egui;

use luracs_core::FileIndex;

use luracs_egui_kit::widgets::form_grid::MISSING_VALUE;
use luracs_egui_kit::widgets::table_sort::{SortDir, SortState, cmp_bool, cmp_opt_f64, cmp_opt_i64, cmp_str_ci};

use super::{
    DataLibraryWindow, GenericInstrCol, RoiLibCol, SpectrogramLibCol, SpectrumLibCol,
    UniqueInstrCol, format_duration,
};

const COL_SELECT: ColumnKey = ColumnKey::new("select");
const COL_NAME: ColumnKey = ColumnKey::new("name");
const COL_MODEL: ColumnKey = ColumnKey::new("model");
const COL_DATE: ColumnKey = ColumnKey::new("date");
const COL_START_DATE: ColumnKey = ColumnKey::new("start_date");
const COL_END_DATE: ColumnKey = ColumnKey::new("end_date");
const COL_DURATION: ColumnKey = ColumnKey::new("duration");
const COL_LIVE_TIME: ColumnKey = ColumnKey::new("live_time");
const COL_BACKGROUND: ColumnKey = ColumnKey::new("background");
const COL_ROIS: ColumnKey = ColumnKey::new("rois");
const COL_REGIONS: ColumnKey = ColumnKey::new("regions");
const COL_INSTRUMENT: ColumnKey = ColumnKey::new("instrument");
const COL_CALIBRATION: ColumnKey = ColumnKey::new("calibration");
const COL_RESOLUTION: ColumnKey = ColumnKey::new("resolution");
const COL_EFFICIENCY: ColumnKey = ColumnKey::new("efficiency");

fn select_all_header_checkbox(selected_count: usize, total_count: usize) -> Checkbox<'static> {
    let all_selected = total_count > 0 && selected_count >= total_count;
    let state = if total_count == 0 || selected_count == 0 {
        Mixed::Same(false)
    } else if all_selected {
        Mixed::Same(true)
    } else {
        Mixed::Mixed
    };
    let label = if all_selected {
        "Deselect all"
    } else {
        "Select all"
    };
    Checkbox::new(Bind::given(state))
        .enabled(total_count > 0)
        .tooltip(label)
        .description(label)
}

fn select_column() -> ColumnSpec {
    ColumnSpec::new(COL_SELECT, "Select", ColumnWidth::Controls(1.5))
        .kind(ColumnKind::Toggle(ToggleColumn::sweepable()))
}

fn to_column_sort<C: Copy>(sort: SortState<C>, key_of: impl Fn(C) -> ColumnKey) -> ColumnSort {
    ColumnSort::new(key_of(sort.column), sort.dir == SortDir::Desc)
}

fn apply_column_sort<C: Copy>(
    sort: &mut SortState<C>,
    key: &ColumnKey,
    descending: bool,
    from_key: impl Fn(&ColumnKey) -> Option<C>,
) {
    if let Some(col) = from_key(key) {
        sort.column = col;
        sort.dir = if descending { SortDir::Desc } else { SortDir::Asc };
    }
}

fn apply_selection_events<K: Clone + Ord>(
    events: &[CollectionEvent<K, craft_ui_widgets::list::RowEvent>],
    selected: &mut BTreeSet<K>,
) -> Option<K> {
    let mut activated = None;
    for event in events {
        match event {
            CollectionEvent::Toggle(EditEvent::Commit { after: toggle, .. })
                if toggle.column == COL_SELECT =>
            {
                if toggle.on {
                    selected.insert(toggle.key.clone());
                } else {
                    selected.remove(&toggle.key);
                }
            }
            CollectionEvent::Selection {
                change: SelectionChange::Set(keys),
                ..
            } => {
                if let [key] = keys.as_slice() {
                    if !selected.remove(key) {
                        selected.insert(key.clone());
                    }
                } else {
                    selected.clear();
                    selected.extend(keys.iter().cloned());
                }
            }
            CollectionEvent::Selection {
                change: SelectionChange::Clear,
                ..
            } => {
                selected.clear();
            }
            CollectionEvent::Selection {
                change: SelectionChange::Toggle(key),
                ..
            }
            | CollectionEvent::Picked { key, .. } => {
                if !selected.remove(key) {
                    selected.insert(key.clone());
                }
            }
            CollectionEvent::Activate(key) => {
                activated = Some(key.clone());
            }
            _ => {}
        }
    }
    activated
}

struct KeyedSource<'a, K, F> {
    keys: &'a [K],
    selected: &'a BTreeSet<K>,
    label_at: F,
}

impl<'a, K: Clone + Eq + Ord, F: Fn(usize) -> &'a str> DisplayOrder<K> for KeyedSource<'a, K, F> {
    fn len(&self) -> usize {
        self.keys.len()
    }

    fn key(&self, at: usize) -> K {
        self.keys[at].clone()
    }

    fn index_of(&self, key: &K) -> Option<usize> {
        self.keys.iter().position(|k| k == key)
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        (at < self.keys.len()).then(|| std::borrow::Cow::Borrowed((self.label_at)(at)))
    }
}

impl<'a, K: Clone + Eq + Ord, F: Fn(usize) -> &'a str> ItemSource<K> for KeyedSource<'a, K, F> {
    fn toggled(&self, at: usize, column: &ColumnKey) -> bool {
        *column == COL_SELECT && self.selected.contains(&self.keys[at])
    }
}

fn selection_from_set<K: Clone + Eq + Ord + std::hash::Hash>(
    keys: &[K],
    selected: &BTreeSet<K>,
) -> Selection<K> {
    let items: Vec<K> = keys
        .iter()
        .filter(|k| selected.contains(*k))
        .cloned()
        .collect();
    let lead = items.last().cloned();
    Selection::new(items, lead.clone(), lead)
}

impl DataLibraryWindow {
    pub(super) fn render_generic_instruments_tab(
        &mut self,
        io_manager: &luracs_core::IoManager,
        ui: &mut egui::Ui,
    ) {
        let mut items: Vec<(&String, &luracs_domain::GenericInstrument)> = io_manager
            .generic_instrument_library
            .iter()
            .filter_map(|(k, v)| v.as_generic().map(|g| (k, g)))
            .collect();

        let col_sort = to_column_sort(self.generic_instr_sort, |c| match c {
            GenericInstrCol::Model => COL_MODEL,
            GenericInstrCol::Resolution => COL_RESOLUTION,
            GenericInstrCol::Efficiency => COL_EFFICIENCY,
        });
        sort_rows(&mut items, Some(&col_sort), |(ka, a), (kb, b), col| {
            let ord = match col {
                c if *c == COL_MODEL => cmp_str_ci(&a.model, &b.model, SortDir::Asc),
                c if *c == COL_RESOLUTION => cmp_bool(
                    a.resolution_fn.is_some(),
                    b.resolution_fn.is_some(),
                    SortDir::Asc,
                ),
                c if *c == COL_EFFICIENCY => cmp_bool(
                    a.int_efficiency_fn.is_some(),
                    b.int_efficiency_fn.is_some(),
                    SortDir::Asc,
                ),
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| ka.cmp(kb))
        });

        let keys: Vec<String> = items.iter().map(|(k, _)| (*k).clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|k| self.selected_generic_instruments.contains(*k))
            .count();

        let columns = vec![
            select_column(),
            ColumnSpec::new(COL_MODEL, "Model", ColumnWidth::Content)
                .at_least(72.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_RESOLUTION, "Resolution", ColumnWidth::Content)
                .at_least(76.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_EFFICIENCY, "Efficiency", ColumnWidth::Content)
                .at_least(72.0)
                .sortable()
                .resizable(),
        ];

        let mut select_all_action: Option<bool> = None;
        let mut selection = selection_from_set(&keys, &self.selected_generic_instruments);
        let source = KeyedSource {
            keys: &keys,
            selected: &self.selected_generic_instruments,
            label_at: |at: usize| items[at].1.model.as_str(),
        };

        let out = Table::<String>::new("Generic Instruments", columns)
            .select(SelectMode::Multi)
            .striped(true)
            .sort(Some(col_sort))
            .empty("No generic instruments.")
            .selection(Bind::bound(&mut selection))
            .header_field(
                COL_SELECT,
                select_all_header_checkbox(selected_count, items.len()),
                |resp| {
                    if let Some(&v) = resp.value() {
                        select_all_action = Some(v);
                    }
                },
            )
            .show_items(ui, &source, &mut |key, icx| {
                let row_state = icx.row.clone();
                let Some((_, g)) = items.get(icx.at) else {
                    return ListRow::new("").cells(icx.cells()).state(row_state);
                };
                let is_sel = self.selected_generic_instruments.contains(key);
                ListRow::new(g.model.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .toggle(ToggleCell::check(
                        COL_SELECT,
                        ToggleState::of(is_sel),
                        format!("Select {}", g.model),
                    ))
                    .cell(
                        COL_RESOLUTION,
                        if g.resolution_fn.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
                    .cell(
                        COL_EFFICIENCY,
                        if g.int_efficiency_fn.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
            });

        if let Some(select_all) = select_all_action {
            if select_all {
                self.selected_generic_instruments.extend(keys);
            } else {
                self.selected_generic_instruments.clear();
            }
        }
        for event in &out.events {
            if let CollectionEvent::Column(ColumnEvent::Sort {
                key, descending, ..
            }) = event
            {
                apply_column_sort(&mut self.generic_instr_sort, key, *descending, |k| match k {
                    c if *c == COL_MODEL => Some(GenericInstrCol::Model),
                    c if *c == COL_RESOLUTION => Some(GenericInstrCol::Resolution),
                    c if *c == COL_EFFICIENCY => Some(GenericInstrCol::Efficiency),
                    _ => None,
                });
            }
        }
        apply_selection_events(&out.events, &mut self.selected_generic_instruments);
    }

    pub(super) fn render_roi_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        struct Row {
            path: PathBuf,
            name: String,
            rois_count: usize,
            regions: String,
        }

        let registry = &file_index.roi;
        let mut rows: Vec<Row> = registry
            .paths()
            .map(|path| {
                let item = registry.get(path);
                let xml = item.and_then(|f| f.as_xml());
                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let rois = xml.map_or(&[][..], |x| x.get_rois());
                let rois_count = rois.len();
                let regions = rois
                    .iter()
                    .map(|r| format!("[{:.0}, {:.0}]", r.roi_bound.0, r.roi_bound.1))
                    .collect::<Vec<_>>()
                    .join(", ");
                Row {
                    path: path.clone(),
                    name,
                    rois_count,
                    regions,
                }
            })
            .collect();

        let col_sort = to_column_sort(self.roi_sort, |c| match c {
            RoiLibCol::Name => COL_NAME,
            RoiLibCol::Rois => COL_ROIS,
            RoiLibCol::Regions => COL_REGIONS,
        });
        sort_rows(&mut rows, Some(&col_sort), |a, b, col| {
            let ord = match col {
                c if *c == COL_NAME => cmp_str_ci(&a.name, &b.name, SortDir::Asc),
                c if *c == COL_ROIS => a.rois_count.cmp(&b.rois_count),
                c if *c == COL_REGIONS => cmp_str_ci(&a.regions, &b.regions, SortDir::Asc),
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
        });

        let keys: Vec<PathBuf> = rows.iter().map(|r| r.path.clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|k| self.selected_rois.contains(*k))
            .count();

        let columns = vec![
            select_column(),
            ColumnSpec::new(COL_NAME, "Name", ColumnWidth::Content)
                .at_least(68.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_ROIS, "ROIs", ColumnWidth::Content)
                .at_least(56.0)
                .numeric()
                .align(ColumnAlign::Start)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_REGIONS, "Regions", ColumnWidth::fill_at_least(1.0, 110.0))
                .sortable()
                .resizable(),
        ];

        let mut select_all_action: Option<bool> = None;
        let mut selection = selection_from_set(&keys, &self.selected_rois);
        let source = KeyedSource {
            keys: &keys,
            selected: &self.selected_rois,
            label_at: |at: usize| rows[at].name.as_str(),
        };

        let out = Table::<PathBuf>::new("ROI Library", columns)
            .select(SelectMode::Multi)
            .striped(true)
            .sort(Some(col_sort))
            .empty("No ROI files.")
            .selection(Bind::bound(&mut selection))
            .header_field(
                COL_SELECT,
                select_all_header_checkbox(selected_count, rows.len()),
                |resp| {
                    if let Some(&v) = resp.value() {
                        select_all_action = Some(v);
                    }
                },
            )
            .show_items(ui, &source, &mut |key, icx| {
                let row_state = icx.row.clone();
                let Some(row) = rows.get(icx.at) else {
                    return ListRow::new("").cells(icx.cells()).state(row_state);
                };
                let is_sel = self.selected_rois.contains(key);
                ListRow::new(row.name.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .toggle(ToggleCell::check(
                        COL_SELECT,
                        ToggleState::of(is_sel),
                        format!("Select {}", row.name),
                    ))
                    .cell(COL_ROIS, row.rois_count.to_string())
                    .cell(COL_REGIONS, row.regions.clone())
            });

        if let Some(select_all) = select_all_action {
            if select_all {
                self.selected_rois.extend(keys);
            } else {
                self.selected_rois.clear();
            }
        }
        for event in &out.events {
            if let CollectionEvent::Column(ColumnEvent::Sort {
                key, descending, ..
            }) = event
            {
                apply_column_sort(&mut self.roi_sort, key, *descending, |k| match k {
                    c if *c == COL_NAME => Some(RoiLibCol::Name),
                    c if *c == COL_ROIS => Some(RoiLibCol::Rois),
                    c if *c == COL_REGIONS => Some(RoiLibCol::Regions),
                    _ => None,
                });
            }
        }
        apply_selection_events(&out.events, &mut self.selected_rois)
    }

    pub(super) fn render_spectrogram_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        struct Row {
            path: PathBuf,
            name: String,
            start_ts: Option<i64>,
            start_label: String,
            end_ts: Option<i64>,
            end_label: String,
            duration_s: Option<f64>,
            duration_label: String,
            instr: String,
        }

        let registry = &file_index.spectrogram;
        let mut rows: Vec<Row> = registry
            .paths()
            .map(|path| {
                let item = registry.get(path);
                let db = item.and_then(|f| f.as_db());
                let header = db.and_then(|p| p.get_header().ok());
                let summary = db.and_then(|p| p.get_summary().ok());

                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();

                let start_ts = header.as_ref().map(|h| h.created.timestamp().as_second());
                let start_label = header.as_ref().map_or_else(
                    || MISSING_VALUE.into(),
                    |h| luracs_domain::datetime::to_local_string(&h.created),
                );
                let end_ts = summary
                    .as_ref()
                    .map(|s| s.last_update.timestamp().as_second());
                let end_label = summary.as_ref().map_or_else(
                    || MISSING_VALUE.into(),
                    |s| luracs_domain::datetime::to_local_string(&s.last_update),
                );
                let duration_s = summary.as_ref().map(|s| s.total_duration);
                let duration_label =
                    duration_s.map_or_else(|| MISSING_VALUE.into(), format_duration);
                let instr = header
                    .as_ref()
                    .map_or_else(|| MISSING_VALUE.into(), |h| h.device_id.clone());

                Row {
                    path: path.clone(),
                    name,
                    start_ts,
                    start_label,
                    end_ts,
                    end_label,
                    duration_s,
                    duration_label,
                    instr,
                }
            })
            .collect();

        let col_sort = to_column_sort(self.spectrogram_sort, |c| match c {
            SpectrogramLibCol::Name => COL_NAME,
            SpectrogramLibCol::StartDate => COL_START_DATE,
            SpectrogramLibCol::EndDate => COL_END_DATE,
            SpectrogramLibCol::Duration => COL_DURATION,
            SpectrogramLibCol::Instrument => COL_INSTRUMENT,
        });
        sort_rows(&mut rows, Some(&col_sort), |a, b, col| {
            let ord = match col {
                c if *c == COL_NAME => cmp_str_ci(&a.name, &b.name, SortDir::Asc),
                c if *c == COL_START_DATE => cmp_opt_i64(a.start_ts, b.start_ts, SortDir::Asc),
                c if *c == COL_END_DATE => cmp_opt_i64(a.end_ts, b.end_ts, SortDir::Asc),
                c if *c == COL_DURATION => cmp_opt_f64(a.duration_s, b.duration_s, SortDir::Asc),
                c if *c == COL_INSTRUMENT => cmp_str_ci(&a.instr, &b.instr, SortDir::Asc),
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
        });

        let keys: Vec<PathBuf> = rows.iter().map(|r| r.path.clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|k| self.selected_spectrograms.contains(*k))
            .count();

        let columns = vec![
            select_column(),
            ColumnSpec::new(COL_NAME, "Name", ColumnWidth::Content)
                .at_least(68.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_START_DATE, "Start Date", ColumnWidth::Content)
                .at_least(80.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_END_DATE, "End Date", ColumnWidth::Content)
                .at_least(80.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_DURATION, "Duration", ColumnWidth::Content)
                .at_least(68.0)
                .numeric()
                .align(ColumnAlign::Start)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_INSTRUMENT, "Instrument", ColumnWidth::Content)
                .at_least(76.0)
                .sortable()
                .resizable(),
        ];

        let mut select_all_action: Option<bool> = None;
        let mut selection = selection_from_set(&keys, &self.selected_spectrograms);
        let source = KeyedSource {
            keys: &keys,
            selected: &self.selected_spectrograms,
            label_at: |at: usize| rows[at].name.as_str(),
        };

        let out = Table::<PathBuf>::new("Spectrogram Library", columns)
            .select(SelectMode::Multi)
            .striped(true)
            .sort(Some(col_sort))
            .empty("No spectrograms.")
            .selection(Bind::bound(&mut selection))
            .header_field(
                COL_SELECT,
                select_all_header_checkbox(selected_count, rows.len()),
                |resp| {
                    if let Some(&v) = resp.value() {
                        select_all_action = Some(v);
                    }
                },
            )
            .show_items(ui, &source, &mut |key, icx| {
                let row_state = icx.row.clone();
                let Some(row) = rows.get(icx.at) else {
                    return ListRow::new("").cells(icx.cells()).state(row_state);
                };
                let is_sel = self.selected_spectrograms.contains(key);
                ListRow::new(row.name.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .toggle(ToggleCell::check(
                        COL_SELECT,
                        ToggleState::of(is_sel),
                        format!("Select {}", row.name),
                    ))
                    .cell(COL_START_DATE, row.start_label.clone())
                    .cell(COL_END_DATE, row.end_label.clone())
                    .cell(COL_DURATION, row.duration_label.clone())
                    .cell(COL_INSTRUMENT, row.instr.clone())
            });

        if let Some(select_all) = select_all_action {
            if select_all {
                self.selected_spectrograms.extend(keys);
            } else {
                self.selected_spectrograms.clear();
            }
        }
        for event in &out.events {
            if let CollectionEvent::Column(ColumnEvent::Sort {
                key, descending, ..
            }) = event
            {
                apply_column_sort(&mut self.spectrogram_sort, key, *descending, |k| match k {
                    c if *c == COL_NAME => Some(SpectrogramLibCol::Name),
                    c if *c == COL_START_DATE => Some(SpectrogramLibCol::StartDate),
                    c if *c == COL_END_DATE => Some(SpectrogramLibCol::EndDate),
                    c if *c == COL_DURATION => Some(SpectrogramLibCol::Duration),
                    c if *c == COL_INSTRUMENT => Some(SpectrogramLibCol::Instrument),
                    _ => None,
                });
            }
        }
        apply_selection_events(&out.events, &mut self.selected_spectrograms)
    }

    pub(super) fn render_spectrum_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        struct Row {
            path: PathBuf,
            name: String,
            date_ts: Option<i64>,
            date_label: String,
            live_time_s: Option<f64>,
            live_time_label: String,
            has_bg: bool,
            rois_count: usize,
            instr: String,
        }

        let registry = &file_index.spectrum;
        let mut rows: Vec<Row> = registry
            .paths()
            .map(|path| {
                let item = registry.get(path);
                let xml = item.and_then(|f| f.as_xml());
                let header = xml.map(|x| x.get_header());
                let fg = xml.and_then(|x| x.get_foreground_spectrum());
                let bg = xml.and_then(|x| x.get_background_spectrum());
                let rois_count = xml.map_or(0, |x| x.get_rois().len());

                let stem = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let name = header
                    .as_ref()
                    .and_then(|h| (!h.name.is_empty()).then(|| h.name.clone()))
                    .unwrap_or(stem);

                let start_date = fg.as_ref().and_then(|f| f.start_date.as_ref());
                let date_ts = start_date.map(|d| d.timestamp().as_second());
                let date_label = start_date.map_or_else(
                    || MISSING_VALUE.into(),
                    luracs_domain::datetime::to_local_string,
                );
                let live_time_s = fg.as_ref().map(|f| f.live_time);
                let live_time_label =
                    live_time_s.map_or_else(|| MISSING_VALUE.into(), format_duration);
                let instr = header
                    .as_ref()
                    .and_then(|h| h.instrument_model.as_ref().or(h.instrument_id.as_ref()))
                    .map_or_else(|| MISSING_VALUE.to_string(), Clone::clone);

                Row {
                    path: path.clone(),
                    name,
                    date_ts,
                    date_label,
                    live_time_s,
                    live_time_label,
                    has_bg: bg.is_some(),
                    rois_count,
                    instr,
                }
            })
            .collect();

        let col_sort = to_column_sort(self.spectrum_sort, |c| match c {
            SpectrumLibCol::Name => COL_NAME,
            SpectrumLibCol::Date => COL_DATE,
            SpectrumLibCol::LiveTime => COL_LIVE_TIME,
            SpectrumLibCol::Background => COL_BACKGROUND,
            SpectrumLibCol::Rois => COL_ROIS,
            SpectrumLibCol::Instrument => COL_INSTRUMENT,
        });
        sort_rows(&mut rows, Some(&col_sort), |a, b, col| {
            let ord = match col {
                c if *c == COL_NAME => cmp_str_ci(&a.name, &b.name, SortDir::Asc),
                c if *c == COL_DATE => cmp_opt_i64(a.date_ts, b.date_ts, SortDir::Asc),
                c if *c == COL_LIVE_TIME => {
                    cmp_opt_f64(a.live_time_s, b.live_time_s, SortDir::Asc)
                }
                c if *c == COL_BACKGROUND => cmp_bool(a.has_bg, b.has_bg, SortDir::Asc),
                c if *c == COL_ROIS => a.rois_count.cmp(&b.rois_count),
                c if *c == COL_INSTRUMENT => cmp_str_ci(&a.instr, &b.instr, SortDir::Asc),
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
        });

        let keys: Vec<PathBuf> = rows.iter().map(|r| r.path.clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|k| self.selected_spectrums.contains(*k))
            .count();

        let columns = vec![
            select_column(),
            ColumnSpec::new(COL_NAME, "Name", ColumnWidth::Content)
                .at_least(68.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_DATE, "Date", ColumnWidth::Content)
                .at_least(76.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_LIVE_TIME, "Live Time", ColumnWidth::Content)
                .at_least(72.0)
                .numeric()
                .align(ColumnAlign::Start)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_BACKGROUND, "Background", ColumnWidth::Content)
                .at_least(84.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_ROIS, "ROIs", ColumnWidth::Content)
                .at_least(56.0)
                .numeric()
                .align(ColumnAlign::Start)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_INSTRUMENT, "Instrument", ColumnWidth::Content)
                .at_least(76.0)
                .sortable()
                .resizable(),
        ];

        let mut select_all_action: Option<bool> = None;
        let mut selection = selection_from_set(&keys, &self.selected_spectrums);
        let source = KeyedSource {
            keys: &keys,
            selected: &self.selected_spectrums,
            label_at: |at: usize| rows[at].name.as_str(),
        };

        let out = Table::<PathBuf>::new("Spectrum Library", columns)
            .select(SelectMode::Multi)
            .striped(true)
            .sort(Some(col_sort))
            .empty("No spectra.")
            .selection(Bind::bound(&mut selection))
            .header_field(
                COL_SELECT,
                select_all_header_checkbox(selected_count, rows.len()),
                |resp| {
                    if let Some(&v) = resp.value() {
                        select_all_action = Some(v);
                    }
                },
            )
            .show_items(ui, &source, &mut |key, icx| {
                let row_state = icx.row.clone();
                let Some(row) = rows.get(icx.at) else {
                    return ListRow::new("").cells(icx.cells()).state(row_state);
                };
                let is_sel = self.selected_spectrums.contains(key);
                ListRow::new(row.name.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .toggle(ToggleCell::check(
                        COL_SELECT,
                        ToggleState::of(is_sel),
                        format!("Select {}", row.name),
                    ))
                    .cell(COL_DATE, row.date_label.clone())
                    .cell(COL_LIVE_TIME, row.live_time_label.clone())
                    .cell(COL_BACKGROUND, if row.has_bg { "Yes" } else { "No" })
                    .cell(COL_ROIS, row.rois_count.to_string())
                    .cell(COL_INSTRUMENT, row.instr.clone())
            });

        if let Some(select_all) = select_all_action {
            if select_all {
                self.selected_spectrums.extend(keys);
            } else {
                self.selected_spectrums.clear();
            }
        }
        for event in &out.events {
            if let CollectionEvent::Column(ColumnEvent::Sort {
                key, descending, ..
            }) = event
            {
                apply_column_sort(&mut self.spectrum_sort, key, *descending, |k| match k {
                    c if *c == COL_NAME => Some(SpectrumLibCol::Name),
                    c if *c == COL_DATE => Some(SpectrumLibCol::Date),
                    c if *c == COL_LIVE_TIME => Some(SpectrumLibCol::LiveTime),
                    c if *c == COL_BACKGROUND => Some(SpectrumLibCol::Background),
                    c if *c == COL_ROIS => Some(SpectrumLibCol::Rois),
                    c if *c == COL_INSTRUMENT => Some(SpectrumLibCol::Instrument),
                    _ => None,
                });
            }
        }
        apply_selection_events(&out.events, &mut self.selected_spectrums)
    }

    pub(super) fn render_unique_instruments_tab(
        &mut self,
        io_manager: &luracs_core::IoManager,
        ui: &mut egui::Ui,
    ) {
        let mut items: Vec<(&String, &luracs_domain::UniqueInstrument)> = io_manager
            .unique_instrument_library
            .iter()
            .filter_map(|(k, v)| v.as_unique().map(|u| (k, u)))
            .collect();

        let col_sort = to_column_sort(self.unique_instr_sort, |c| match c {
            UniqueInstrCol::Name => COL_NAME,
            UniqueInstrCol::Model => COL_MODEL,
            UniqueInstrCol::Calibration => COL_CALIBRATION,
            UniqueInstrCol::Resolution => COL_RESOLUTION,
            UniqueInstrCol::Efficiency => COL_EFFICIENCY,
        });
        sort_rows(&mut items, Some(&col_sort), |(ka, a), (kb, b), col| {
            let ord = match col {
                c if *c == COL_NAME => cmp_str_ci(&a.name, &b.name, SortDir::Asc),
                c if *c == COL_MODEL => cmp_str_ci(&a.generic.model, &b.generic.model, SortDir::Asc),
                c if *c == COL_CALIBRATION => cmp_bool(
                    a.calibration_coefficients.is_some(),
                    b.calibration_coefficients.is_some(),
                    SortDir::Asc,
                ),
                c if *c == COL_RESOLUTION => cmp_bool(
                    a.generic.resolution_fn.is_some(),
                    b.generic.resolution_fn.is_some(),
                    SortDir::Asc,
                ),
                c if *c == COL_EFFICIENCY => cmp_bool(
                    a.generic.int_efficiency_fn.is_some(),
                    b.generic.int_efficiency_fn.is_some(),
                    SortDir::Asc,
                ),
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| ka.cmp(kb))
        });

        let keys: Vec<String> = items.iter().map(|(k, _)| (*k).clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|k| self.selected_unique_instruments.contains(*k))
            .count();

        let columns = vec![
            select_column(),
            ColumnSpec::new(COL_NAME, "Name", ColumnWidth::Content)
                .at_least(68.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_MODEL, "Model", ColumnWidth::Content)
                .at_least(68.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_CALIBRATION, "Calibration", ColumnWidth::Content)
                .at_least(76.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_RESOLUTION, "Resolution", ColumnWidth::Content)
                .at_least(76.0)
                .sortable()
                .resizable(),
            ColumnSpec::new(COL_EFFICIENCY, "Efficiency", ColumnWidth::Content)
                .at_least(72.0)
                .sortable()
                .resizable(),
        ];

        let mut select_all_action: Option<bool> = None;
        let mut selection = selection_from_set(&keys, &self.selected_unique_instruments);
        let source = KeyedSource {
            keys: &keys,
            selected: &self.selected_unique_instruments,
            label_at: |at: usize| items[at].1.name.as_str(),
        };

        let out = Table::<String>::new("Instruments", columns)
            .select(SelectMode::Multi)
            .striped(true)
            .sort(Some(col_sort))
            .empty("No instruments.")
            .selection(Bind::bound(&mut selection))
            .header_field(
                COL_SELECT,
                select_all_header_checkbox(selected_count, items.len()),
                |resp| {
                    if let Some(&v) = resp.value() {
                        select_all_action = Some(v);
                    }
                },
            )
            .show_items(ui, &source, &mut |key, icx| {
                let row_state = icx.row.clone();
                let Some((_, u)) = items.get(icx.at) else {
                    return ListRow::new("").cells(icx.cells()).state(row_state);
                };
                let is_sel = self.selected_unique_instruments.contains(key);
                ListRow::new(u.name.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .toggle(ToggleCell::check(
                        COL_SELECT,
                        ToggleState::of(is_sel),
                        format!("Select {}", u.name),
                    ))
                    .cell(COL_MODEL, u.generic.model.clone())
                    .cell(
                        COL_CALIBRATION,
                        if u.calibration_coefficients.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
                    .cell(
                        COL_RESOLUTION,
                        if u.generic.resolution_fn.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
                    .cell(
                        COL_EFFICIENCY,
                        if u.generic.int_efficiency_fn.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
            });

        if let Some(select_all) = select_all_action {
            if select_all {
                self.selected_unique_instruments.extend(keys);
            } else {
                self.selected_unique_instruments.clear();
            }
        }
        for event in &out.events {
            if let CollectionEvent::Column(ColumnEvent::Sort {
                key, descending, ..
            }) = event
            {
                apply_column_sort(&mut self.unique_instr_sort, key, *descending, |k| match k {
                    c if *c == COL_NAME => Some(UniqueInstrCol::Name),
                    c if *c == COL_MODEL => Some(UniqueInstrCol::Model),
                    c if *c == COL_CALIBRATION => Some(UniqueInstrCol::Calibration),
                    c if *c == COL_RESOLUTION => Some(UniqueInstrCol::Resolution),
                    c if *c == COL_EFFICIENCY => Some(UniqueInstrCol::Efficiency),
                    _ => None,
                });
            }
        }
        apply_selection_events(&out.events, &mut self.selected_unique_instruments);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_keymap::Mods;
    use craft_ui_contract::contract::LeadSource;

    #[test]
    fn apply_selection_events_handles_single_toggle_multi_range_set_and_clear() {
        let mut selected = BTreeSet::new();

        // Single-key Set toggles on, then off.
        let single_a = [CollectionEvent::Selection {
            change: SelectionChange::Set(vec!["A".to_string()]),
            by: LeadSource::Pointer,
            mods: Mods::NONE,
        }];
        apply_selection_events(&single_a, &mut selected);
        assert_eq!(selected, BTreeSet::from(["A".to_string()]));

        // Multi-key Set (e.g., Shift-click range [A, B, C] when {A} is already selected)
        // must replace selection with {A, B, C} without inverting A.
        let range_abc = [CollectionEvent::Selection {
            change: SelectionChange::Set(vec!["A".to_string(), "B".to_string(), "C".to_string()]),
            by: LeadSource::Pointer,
            mods: Mods::NONE,
        }];
        apply_selection_events(&range_abc, &mut selected);
        assert_eq!(
            selected,
            BTreeSet::from(["A".to_string(), "B".to_string(), "C".to_string()])
        );

        // Single-key Set on already-selected item toggles it off.
        apply_selection_events(&single_a, &mut selected);
        assert_eq!(
            selected,
            BTreeSet::from(["B".to_string(), "C".to_string()])
        );

        // SelectionChange::Clear empties the selection.
        let clear = [CollectionEvent::Selection {
            change: SelectionChange::Clear,
            by: LeadSource::Pointer,
            mods: Mods::NONE,
        }];
        apply_selection_events(&clear, &mut selected);
        assert!(selected.is_empty());
    }
}
