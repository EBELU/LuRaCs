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
use luracs_io::XmlParser;

use luracs_egui_kit::widgets::form_grid::MISSING_VALUE;
use luracs_egui_kit::widgets::table_sort::{
    SortDir, SortState, cmp_bool, cmp_opt_f64, cmp_opt_i64, cmp_str_ci,
};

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

struct KeyedSource<'keys, K, F> {
    keys: &'keys [K],
    label_at: F,
    selected: &'keys BTreeSet<K>,
}

struct RoiRow {
    name: String,
    path: PathBuf,
    regions: String,
    rois_count: usize,
}

struct SpectrogramRow {
    duration_label: String,
    duration_s: Option<f64>,
    end_label: String,
    end_ts: Option<i64>,
    instr: String,
    name: String,
    path: PathBuf,
    start_label: String,
    start_ts: Option<i64>,
}

struct SpectrumRow {
    date_label: String,
    date_ts: Option<i64>,
    has_bg: bool,
    instr: String,
    live_time_label: String,
    live_time_s: Option<f64>,
    name: String,
    path: PathBuf,
    rois_count: usize,
}

impl DataLibraryWindow {
    pub(super) fn render_generic_instruments_tab(
        &mut self,
        io_manager: &luracs_core::IoManager,
        ui: &mut egui::Ui,
    ) {
        let (items, col_sort) =
            collect_generic_instrument_rows(io_manager, self.generic_instr_sort);
        let keys: Vec<String> = items.iter().map(|(key, _)| (*key).clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|key| self.selected_generic_instruments.contains(*key))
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
            label_at: |at: usize| items.get(at).map_or("", |(_, item)| item.model.as_str()),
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
                    if let Some(&val) = resp.value() {
                        select_all_action = Some(val);
                    }
                },
            )
            .show_items(ui, &source, &mut |key, icx| {
                let row_state = icx.row.clone();
                let Some((_, generic)) = items.get(icx.at) else {
                    return ListRow::new("").cells(icx.cells()).state(row_state);
                };
                let is_sel = self.selected_generic_instruments.contains(key);
                ListRow::new(generic.model.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .toggle(ToggleCell::check(
                        COL_SELECT,
                        ToggleState::of(is_sel),
                        format!("Select {}", generic.model),
                    ))
                    .cell(
                        COL_RESOLUTION,
                        if generic.resolution_fn.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
                    .cell(
                        COL_EFFICIENCY,
                        if generic.int_efficiency_fn.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
            });

        finalize_tab_events(
            select_all_action,
            keys,
            &out.events,
            &mut self.selected_generic_instruments,
            &mut self.generic_instr_sort,
            |key| match key {
                col if *col == COL_MODEL => Some(GenericInstrCol::Model),
                col if *col == COL_RESOLUTION => Some(GenericInstrCol::Resolution),
                col if *col == COL_EFFICIENCY => Some(GenericInstrCol::Efficiency),
                _ => None,
            },
        );
    }

    pub(super) fn render_roi_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        let (rows, col_sort) = collect_roi_rows(file_index, self.roi_sort);
        let keys: Vec<PathBuf> = rows.iter().map(|row| row.path.clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|key| self.selected_rois.contains(*key))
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
            ColumnSpec::new(
                COL_REGIONS,
                "Regions",
                ColumnWidth::fill_at_least(1.0, 110.0),
            )
            .sortable()
            .resizable(),
        ];

        let mut select_all_action: Option<bool> = None;
        let mut selection = selection_from_set(&keys, &self.selected_rois);
        let source = KeyedSource {
            keys: &keys,
            selected: &self.selected_rois,
            label_at: |at: usize| rows.get(at).map_or("", |row| row.name.as_str()),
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
                    if let Some(&val) = resp.value() {
                        select_all_action = Some(val);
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

        finalize_tab_events(
            select_all_action,
            keys,
            &out.events,
            &mut self.selected_rois,
            &mut self.roi_sort,
            |key| match key {
                col if *col == COL_NAME => Some(RoiLibCol::Name),
                col if *col == COL_ROIS => Some(RoiLibCol::Rois),
                col if *col == COL_REGIONS => Some(RoiLibCol::Regions),
                _ => None,
            },
        )
    }

    pub(super) fn render_spectrogram_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        let (rows, col_sort) = collect_spectrogram_rows(file_index, self.spectrogram_sort);
        let keys: Vec<PathBuf> = rows.iter().map(|row| row.path.clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|key| self.selected_spectrograms.contains(*key))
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
            label_at: |at: usize| rows.get(at).map_or("", |row| row.name.as_str()),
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
                    if let Some(&val) = resp.value() {
                        select_all_action = Some(val);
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

        finalize_tab_events(
            select_all_action,
            keys,
            &out.events,
            &mut self.selected_spectrograms,
            &mut self.spectrogram_sort,
            |key| match key {
                col if *col == COL_NAME => Some(SpectrogramLibCol::Name),
                col if *col == COL_START_DATE => Some(SpectrogramLibCol::StartDate),
                col if *col == COL_END_DATE => Some(SpectrogramLibCol::EndDate),
                col if *col == COL_DURATION => Some(SpectrogramLibCol::Duration),
                col if *col == COL_INSTRUMENT => Some(SpectrogramLibCol::Instrument),
                _ => None,
            },
        )
    }

    pub(super) fn render_spectrum_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        let (rows, col_sort) = collect_spectrum_rows(file_index, self.spectrum_sort);
        let keys: Vec<PathBuf> = rows.iter().map(|row| row.path.clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|key| self.selected_spectrums.contains(*key))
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
            label_at: |at: usize| rows.get(at).map_or("", |row| row.name.as_str()),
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
                    if let Some(&val) = resp.value() {
                        select_all_action = Some(val);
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

        finalize_tab_events(
            select_all_action,
            keys,
            &out.events,
            &mut self.selected_spectrums,
            &mut self.spectrum_sort,
            |key| match key {
                col if *col == COL_NAME => Some(SpectrumLibCol::Name),
                col if *col == COL_DATE => Some(SpectrumLibCol::Date),
                col if *col == COL_LIVE_TIME => Some(SpectrumLibCol::LiveTime),
                col if *col == COL_BACKGROUND => Some(SpectrumLibCol::Background),
                col if *col == COL_ROIS => Some(SpectrumLibCol::Rois),
                col if *col == COL_INSTRUMENT => Some(SpectrumLibCol::Instrument),
                _ => None,
            },
        )
    }

    pub(super) fn render_unique_instruments_tab(
        &mut self,
        io_manager: &luracs_core::IoManager,
        ui: &mut egui::Ui,
    ) {
        let (items, col_sort) = collect_unique_instrument_rows(io_manager, self.unique_instr_sort);
        let keys: Vec<String> = items.iter().map(|(key, _)| (*key).clone()).collect();
        let selected_count = keys
            .iter()
            .filter(|key| self.selected_unique_instruments.contains(*key))
            .count();

        let columns = unique_instrument_columns();

        let mut select_all_action: Option<bool> = None;
        let mut selection = selection_from_set(&keys, &self.selected_unique_instruments);
        let source = KeyedSource {
            keys: &keys,
            selected: &self.selected_unique_instruments,
            label_at: |at: usize| items.get(at).map_or("", |(_, item)| item.name.as_str()),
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
                    if let Some(&val) = resp.value() {
                        select_all_action = Some(val);
                    }
                },
            )
            .show_items(ui, &source, &mut |key, icx| {
                let row_state = icx.row.clone();
                let Some((_, unique)) = items.get(icx.at) else {
                    return ListRow::new("").cells(icx.cells()).state(row_state);
                };
                let is_sel = self.selected_unique_instruments.contains(key);
                ListRow::new(unique.name.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .toggle(ToggleCell::check(
                        COL_SELECT,
                        ToggleState::of(is_sel),
                        format!("Select {}", unique.name),
                    ))
                    .cell(COL_MODEL, unique.generic.model.clone())
                    .cell(
                        COL_CALIBRATION,
                        if unique.calibration_coefficients.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
                    .cell(
                        COL_RESOLUTION,
                        if unique.generic.resolution_fn.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
                    .cell(
                        COL_EFFICIENCY,
                        if unique.generic.int_efficiency_fn.is_some() {
                            "Yes"
                        } else {
                            "No"
                        },
                    )
            });

        finalize_tab_events(
            select_all_action,
            keys,
            &out.events,
            &mut self.selected_unique_instruments,
            &mut self.unique_instr_sort,
            |key| match key {
                col if *col == COL_NAME => Some(UniqueInstrCol::Name),
                col if *col == COL_MODEL => Some(UniqueInstrCol::Model),
                col if *col == COL_CALIBRATION => Some(UniqueInstrCol::Calibration),
                col if *col == COL_RESOLUTION => Some(UniqueInstrCol::Resolution),
                col if *col == COL_EFFICIENCY => Some(UniqueInstrCol::Efficiency),
                _ => None,
            },
        );
    }
}

impl<'keys, K: Clone + Eq + Ord + Default, F: Fn(usize) -> &'keys str> DisplayOrder<K>
    for KeyedSource<'keys, K, F>
{
    fn index_of(&self, key: &K) -> Option<usize> {
        self.keys.iter().position(|item| item == key)
    }

    fn key(&self, at: usize) -> K {
        self.keys.get(at).cloned().unwrap_or_default()
    }

    fn len(&self) -> usize {
        self.keys.len()
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        (at < self.keys.len()).then(|| std::borrow::Cow::Borrowed((self.label_at)(at)))
    }
}

impl<'keys, K: Clone + Eq + Ord + Default, F: Fn(usize) -> &'keys str> ItemSource<K>
    for KeyedSource<'keys, K, F>
{
    fn toggled(&self, at: usize, column: &ColumnKey) -> bool {
        self.keys
            .get(at)
            .is_some_and(|key| *column == COL_SELECT && self.selected.contains(key))
    }
}

fn apply_column_sort<C: Copy>(
    sort: &mut SortState<C>,
    key: &ColumnKey,
    descending: bool,
    from_key: impl Fn(&ColumnKey) -> Option<C>,
) {
    if let Some(col) = from_key(key) {
        sort.column = col;
        sort.dir = if descending {
            SortDir::Desc
        } else {
            SortDir::Asc
        };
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
            CollectionEvent::Selection { .. }
            | CollectionEvent::LeadMoved { .. }
            | CollectionEvent::Refused(_)
            | CollectionEvent::Rested(_)
            | CollectionEvent::EmptyActivated { .. }
            | CollectionEvent::EmptyContextMenu { .. }
            | CollectionEvent::Preview(_)
            | CollectionEvent::ContextMenu(_)
            | CollectionEvent::EdgePressed { .. }
            | CollectionEvent::CommandClick { .. }
            | CollectionEvent::MiddleClick(_)
            | CollectionEvent::Delete(_)
            | CollectionEvent::Open(_)
            | CollectionEvent::Reorder(_)
            | CollectionEvent::DragStarted(_)
            | CollectionEvent::Move(_)
            | CollectionEvent::Dropped { .. }
            | CollectionEvent::Zoom { .. }
            | CollectionEvent::BarZoom(_)
            | CollectionEvent::Rename(_)
            | CollectionEvent::Toggle(_)
            | CollectionEvent::Column(_)
            | CollectionEvent::Item(..)
            | _ => {}
        }
    }
    activated
}

fn collect_generic_instrument_rows(
    io_manager: &luracs_core::IoManager,
    sort_state: SortState<GenericInstrCol>,
) -> (
    Vec<(&String, &luracs_domain::GenericInstrument)>,
    ColumnSort,
) {
    let mut items: Vec<(&String, &luracs_domain::GenericInstrument)> = io_manager
        .generic_instrument_library
        .iter()
        .filter_map(|(key, val)| val.as_generic().map(|generic| (key, generic)))
        .collect();

    let col_sort = to_column_sort(sort_state, |col| match col {
        GenericInstrCol::Model => COL_MODEL,
        GenericInstrCol::Resolution => COL_RESOLUTION,
        GenericInstrCol::Efficiency => COL_EFFICIENCY,
    });
    sort_rows(
        &mut items,
        Some(&col_sort),
        |(key_a, lhs), (key_b, rhs), col| {
            let ord = match col {
                col_key if *col_key == COL_MODEL => {
                    cmp_str_ci(&lhs.model, &rhs.model, SortDir::Asc)
                }
                col_key if *col_key == COL_RESOLUTION => cmp_bool(
                    lhs.resolution_fn.is_some(),
                    rhs.resolution_fn.is_some(),
                    SortDir::Asc,
                ),
                col_key if *col_key == COL_EFFICIENCY => cmp_bool(
                    lhs.int_efficiency_fn.is_some(),
                    rhs.int_efficiency_fn.is_some(),
                    SortDir::Asc,
                ),
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| key_a.cmp(key_b))
        },
    );
    (items, col_sort)
}

fn collect_roi_rows(
    file_index: &FileIndex,
    sort_state: SortState<RoiLibCol>,
) -> (Vec<RoiRow>, ColumnSort) {
    let registry = &file_index.roi;
    let mut rows: Vec<RoiRow> = registry
        .paths()
        .map(|path| {
            let item = registry.get(path);
            let xml = item.and_then(|entry| entry.as_xml());
            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let rois = xml.map_or(&[][..], XmlParser::get_rois);
            let rois_count = rois.len();
            let regions = rois
                .iter()
                .map(|roi| format!("[{:.0}, {:.0}]", roi.roi_bound.0, roi.roi_bound.1))
                .collect::<Vec<_>>()
                .join(", ");
            RoiRow {
                name,
                path: path.clone(),
                regions,
                rois_count,
            }
        })
        .collect();

    let col_sort = to_column_sort(sort_state, |col| match col {
        RoiLibCol::Name => COL_NAME,
        RoiLibCol::Rois => COL_ROIS,
        RoiLibCol::Regions => COL_REGIONS,
    });
    sort_rows(&mut rows, Some(&col_sort), |lhs, rhs, col| {
        let ord = match col {
            col_key if *col_key == COL_NAME => cmp_str_ci(&lhs.name, &rhs.name, SortDir::Asc),
            col_key if *col_key == COL_ROIS => lhs.rois_count.cmp(&rhs.rois_count),
            col_key if *col_key == COL_REGIONS => {
                cmp_str_ci(&lhs.regions, &rhs.regions, SortDir::Asc)
            }
            _ => std::cmp::Ordering::Equal,
        };
        ord.then_with(|| lhs.name.cmp(&rhs.name))
            .then_with(|| lhs.path.cmp(&rhs.path))
    });
    (rows, col_sort)
}

fn collect_spectrogram_rows(
    file_index: &FileIndex,
    sort_state: SortState<SpectrogramLibCol>,
) -> (Vec<SpectrogramRow>, ColumnSort) {
    let registry = &file_index.spectrogram;
    let mut rows: Vec<SpectrogramRow> = registry
        .paths()
        .map(|path| {
            let item = registry.get(path);
            let db = item.and_then(|entry| entry.as_db());
            let header = db.and_then(|parser| parser.get_header().ok());
            let summary = db.and_then(|parser| parser.get_summary().ok());

            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();

            let start_ts = header
                .as_ref()
                .map(|hdr| hdr.created.timestamp().as_second());
            let start_label = header.as_ref().map_or_else(
                || MISSING_VALUE.into(),
                |hdr| luracs_domain::datetime::to_local_string(&hdr.created),
            );
            let end_ts = summary
                .as_ref()
                .map(|sum| sum.last_update.timestamp().as_second());
            let end_label = summary.as_ref().map_or_else(
                || MISSING_VALUE.into(),
                |sum| luracs_domain::datetime::to_local_string(&sum.last_update),
            );
            let duration_s = summary.as_ref().map(|sum| sum.total_duration);
            let duration_label = duration_s.map_or_else(|| MISSING_VALUE.into(), format_duration);
            let instr = header
                .as_ref()
                .map_or_else(|| MISSING_VALUE.into(), |hdr| hdr.device_id.clone());

            SpectrogramRow {
                duration_label,
                duration_s,
                end_label,
                end_ts,
                instr,
                name,
                path: path.clone(),
                start_label,
                start_ts,
            }
        })
        .collect();

    let col_sort = to_column_sort(sort_state, |col| match col {
        SpectrogramLibCol::Name => COL_NAME,
        SpectrogramLibCol::StartDate => COL_START_DATE,
        SpectrogramLibCol::EndDate => COL_END_DATE,
        SpectrogramLibCol::Duration => COL_DURATION,
        SpectrogramLibCol::Instrument => COL_INSTRUMENT,
    });
    sort_rows(&mut rows, Some(&col_sort), |lhs, rhs, col| {
        let ord = match col {
            col_key if *col_key == COL_NAME => cmp_str_ci(&lhs.name, &rhs.name, SortDir::Asc),
            col_key if *col_key == COL_START_DATE => {
                cmp_opt_i64(lhs.start_ts, rhs.start_ts, SortDir::Asc)
            }
            col_key if *col_key == COL_END_DATE => {
                cmp_opt_i64(lhs.end_ts, rhs.end_ts, SortDir::Asc)
            }
            col_key if *col_key == COL_DURATION => {
                cmp_opt_f64(lhs.duration_s, rhs.duration_s, SortDir::Asc)
            }
            col_key if *col_key == COL_INSTRUMENT => {
                cmp_str_ci(&lhs.instr, &rhs.instr, SortDir::Asc)
            }
            _ => std::cmp::Ordering::Equal,
        };
        ord.then_with(|| lhs.name.cmp(&rhs.name))
            .then_with(|| lhs.path.cmp(&rhs.path))
    });
    (rows, col_sort)
}

fn collect_spectrum_rows(
    file_index: &FileIndex,
    sort_state: SortState<SpectrumLibCol>,
) -> (Vec<SpectrumRow>, ColumnSort) {
    let registry = &file_index.spectrum;
    let mut rows: Vec<SpectrumRow> = registry
        .paths()
        .map(|path| {
            let item = registry.get(path);
            let xml = item.and_then(|entry| entry.as_xml());
            let header = xml.map(XmlParser::get_header);
            let fg = xml.and_then(XmlParser::get_foreground_spectrum);
            let bg = xml.and_then(XmlParser::get_background_spectrum);
            let rois_count = xml.map_or(0, |parser| parser.get_rois().len());

            let stem = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let name = header
                .as_ref()
                .and_then(|hdr| (!hdr.name.is_empty()).then(|| hdr.name.clone()))
                .unwrap_or(stem);

            let start_date = fg.as_ref().and_then(|data| data.start_date.as_ref());
            let date_ts = start_date.map(|date| date.timestamp().as_second());
            let date_label = start_date.map_or_else(
                || MISSING_VALUE.into(),
                luracs_domain::datetime::to_local_string,
            );
            let live_time_s = fg.as_ref().map(|data| data.live_time);
            let live_time_label = live_time_s.map_or_else(|| MISSING_VALUE.into(), format_duration);
            let instr = header
                .as_ref()
                .and_then(|hdr| hdr.instrument_model.as_ref().or(hdr.instrument_id.as_ref()))
                .map_or_else(|| MISSING_VALUE.to_owned(), Clone::clone);

            SpectrumRow {
                date_label,
                date_ts,
                has_bg: bg.is_some(),
                instr,
                live_time_label,
                live_time_s,
                name,
                path: path.clone(),
                rois_count,
            }
        })
        .collect();

    let col_sort = to_column_sort(sort_state, |col| match col {
        SpectrumLibCol::Name => COL_NAME,
        SpectrumLibCol::Date => COL_DATE,
        SpectrumLibCol::LiveTime => COL_LIVE_TIME,
        SpectrumLibCol::Background => COL_BACKGROUND,
        SpectrumLibCol::Rois => COL_ROIS,
        SpectrumLibCol::Instrument => COL_INSTRUMENT,
    });
    sort_rows(&mut rows, Some(&col_sort), |lhs, rhs, col| {
        let ord = match col {
            col_key if *col_key == COL_NAME => cmp_str_ci(&lhs.name, &rhs.name, SortDir::Asc),
            col_key if *col_key == COL_DATE => cmp_opt_i64(lhs.date_ts, rhs.date_ts, SortDir::Asc),
            col_key if *col_key == COL_LIVE_TIME => {
                cmp_opt_f64(lhs.live_time_s, rhs.live_time_s, SortDir::Asc)
            }
            col_key if *col_key == COL_BACKGROUND => cmp_bool(lhs.has_bg, rhs.has_bg, SortDir::Asc),
            col_key if *col_key == COL_ROIS => lhs.rois_count.cmp(&rhs.rois_count),
            col_key if *col_key == COL_INSTRUMENT => {
                cmp_str_ci(&lhs.instr, &rhs.instr, SortDir::Asc)
            }
            _ => std::cmp::Ordering::Equal,
        };
        ord.then_with(|| lhs.name.cmp(&rhs.name))
            .then_with(|| lhs.path.cmp(&rhs.path))
    });
    (rows, col_sort)
}

fn collect_unique_instrument_rows(
    io_manager: &luracs_core::IoManager,
    sort_state: SortState<UniqueInstrCol>,
) -> (Vec<(&String, &luracs_domain::UniqueInstrument)>, ColumnSort) {
    let mut items: Vec<(&String, &luracs_domain::UniqueInstrument)> = io_manager
        .unique_instrument_library
        .iter()
        .filter_map(|(key, val)| val.as_unique().map(|unique| (key, unique)))
        .collect();

    let col_sort = to_column_sort(sort_state, |col| match col {
        UniqueInstrCol::Name => COL_NAME,
        UniqueInstrCol::Model => COL_MODEL,
        UniqueInstrCol::Calibration => COL_CALIBRATION,
        UniqueInstrCol::Resolution => COL_RESOLUTION,
        UniqueInstrCol::Efficiency => COL_EFFICIENCY,
    });
    sort_rows(
        &mut items,
        Some(&col_sort),
        |(key_a, lhs), (key_b, rhs), col| {
            let ord = match col {
                col_key if *col_key == COL_NAME => cmp_str_ci(&lhs.name, &rhs.name, SortDir::Asc),
                col_key if *col_key == COL_MODEL => {
                    cmp_str_ci(&lhs.generic.model, &rhs.generic.model, SortDir::Asc)
                }
                col_key if *col_key == COL_CALIBRATION => cmp_bool(
                    lhs.calibration_coefficients.is_some(),
                    rhs.calibration_coefficients.is_some(),
                    SortDir::Asc,
                ),
                col_key if *col_key == COL_RESOLUTION => cmp_bool(
                    lhs.generic.resolution_fn.is_some(),
                    rhs.generic.resolution_fn.is_some(),
                    SortDir::Asc,
                ),
                col_key if *col_key == COL_EFFICIENCY => cmp_bool(
                    lhs.generic.int_efficiency_fn.is_some(),
                    rhs.generic.int_efficiency_fn.is_some(),
                    SortDir::Asc,
                ),
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| key_a.cmp(key_b))
        },
    );
    (items, col_sort)
}

fn finalize_tab_events<K: Clone + Ord, C: Copy>(
    select_all_action: Option<bool>,
    keys: Vec<K>,
    events: &[CollectionEvent<K, craft_ui_widgets::list::RowEvent>],
    selected: &mut BTreeSet<K>,
    sort: &mut SortState<C>,
    from_key: impl Fn(&ColumnKey) -> Option<C>,
) -> Option<K> {
    if let Some(select_all) = select_all_action {
        if select_all {
            selected.extend(keys);
        } else {
            selected.clear();
        }
    }
    for event in events {
        if let CollectionEvent::Column(ColumnEvent::Sort {
            key, descending, ..
        }) = event
        {
            apply_column_sort(sort, key, *descending, &from_key);
        }
    }
    apply_selection_events(events, selected)
}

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

fn selection_from_set<K: Clone + Eq + Ord + std::hash::Hash>(
    keys: &[K],
    selected: &BTreeSet<K>,
) -> Selection<K> {
    let items: Vec<K> = keys
        .iter()
        .filter(|key| selected.contains(*key))
        .cloned()
        .collect();
    let lead = items.last().cloned();
    Selection::new(items, lead.clone(), lead)
}

fn to_column_sort<C: Copy>(sort: SortState<C>, key_of: impl Fn(C) -> ColumnKey) -> ColumnSort {
    ColumnSort::new(key_of(sort.column), sort.dir == SortDir::Desc)
}

fn unique_instrument_columns() -> Vec<ColumnSpec> {
    vec![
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
    ]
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
            change: SelectionChange::Set(vec!["A".to_owned()]),
            by: LeadSource::Pointer,
            mods: Mods::NONE,
        }];
        apply_selection_events(&single_a, &mut selected);
        assert_eq!(selected, BTreeSet::from(["A".to_owned()]));

        // Multi-key Set (e.g., Shift-click range [A, B, C] when {A} is already selected)
        // must replace selection with {A, B, C} without inverting A.
        let range_abc = [CollectionEvent::Selection {
            change: SelectionChange::Set(vec!["A".to_owned(), "B".to_owned(), "C".to_owned()]),
            by: LeadSource::Pointer,
            mods: Mods::NONE,
        }];
        apply_selection_events(&range_abc, &mut selected);
        assert_eq!(
            selected,
            BTreeSet::from(["A".to_owned(), "B".to_owned(), "C".to_owned()])
        );

        // Single-key Set on already-selected item toggles it off.
        apply_selection_events(&single_a, &mut selected);
        assert_eq!(selected, BTreeSet::from(["B".to_owned(), "C".to_owned()]));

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
