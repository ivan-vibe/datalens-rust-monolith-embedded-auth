//! Typed, borrowed view of a *simple* pivot table `data` member.
//!
//! [`crate::pivot_engine::build_data`] returns a `serde_json::Value` tree: one
//! `serde_json::Map` with string keys per cell, a `format!` id per cell, then another
//! `Value` tree for the `/api/run` envelope and a final serialize walk.
//!
//! This module is the typed representation of the same
//! `{"head": [...], "rows": [...], "footer": [...]}` wire object for the fast path that
//! `pivot_engine::build_data_view_typed` takes for simple pivots (see its eligibility gate).
//! Cells keep the source `Value`s / `&str`s / `f64`s where possible and compute only the
//! strings the wire format actually needs (cell ids and formatted values). Serialization
//! streams straight into the response buffer with `serde_json`, so no intermediate `Map`
//! or `Value` tree is built per cell.
//!
//! The legacy `Value` builder stays the reference for anything the simple view does not
//! model (totals, annotations, bars, nested column headers, ...): the fast
//! path only runs when every field it would emit is represented here.

use serde::ser::{SerializeMap, Serializer};
use serde::Serialize;
use serde_json::{Map, Value};
use std::borrow::Cow;

/// One JSON value of a cell: a borrowed source value or a value the view derived from it.
#[derive(Debug, Clone)]
pub enum CellValue<'a> {
    /// A number already normalized the way `pivot_engine::json_number` does it: integral
    /// values in the safe-integer range serialize as integers, the rest as floats.
    Number(f64),
    Str(Cow<'a, str>),
    /// Borrowed source JSON, serialized as is (strings, numbers, markup, ...).
    Raw(&'a Value),
}

impl CellValue<'_> {
    /// Whether the old builder would have emitted JSON `null` for this value.
    pub fn is_null(&self) -> bool {
        match self {
            Self::Number(value) => !value.is_finite(),
            Self::Str(_) => false,
            Self::Raw(value) => value.is_null(),
        }
    }
}

impl Serialize for CellValue<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Number(value) => serialize_json_number(*value, serializer),
            Self::Str(text) => serializer.serialize_str(text),
            Self::Raw(value) => value.serialize(serializer),
        }
    }
}

/// `pivot_engine::json_number`: safe integral doubles stay integers (JS `String`/JSON).
fn serialize_json_number<S: Serializer>(value: f64, serializer: S) -> Result<S::Ok, S::Error> {
    if !value.is_finite() {
        return serializer.serialize_unit();
    }
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_992.0 {
        return serializer.serialize_i64(value as i64);
    }
    serializer.serialize_f64(value)
}

/// The `css` object of a fast-path cell: `{}`, the inline-sort pointer or the totals style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellCss {
    Empty,
    Cursor,
    Totals,
    /// Totals style plus the inline-sort pointer.
    TotalsCursor,
}

/// `TABLE_TOTALS_BG` (`helpers/totals.ts`).
const TABLE_TOTALS_BG: &str = "var(--g-color-base-generic)";

impl CellCss {
    /// The object the enum serializes to; used to merge the color overlays in.
    pub fn to_map(self) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        match self {
            Self::Empty => {}
            Self::Cursor => {
                map.insert("cursor".to_string(), serde_json::json!("pointer"));
            }
            Self::Totals => {
                map.insert(
                    "background-color".to_string(),
                    serde_json::json!(TABLE_TOTALS_BG),
                );
                map.insert("font-weight".to_string(), serde_json::json!(500));
            }
            Self::TotalsCursor => {
                map.insert(
                    "background-color".to_string(),
                    serde_json::json!(TABLE_TOTALS_BG),
                );
                map.insert("font-weight".to_string(), serde_json::json!(500));
                map.insert("cursor".to_string(), serde_json::json!("pointer"));
            }
        }
        map
    }
}

impl Serialize for CellCss {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(match self {
            Self::Empty => 0,
            Self::Cursor => 1,
            Self::Totals => 2,
            Self::TotalsCursor => 3,
        }))?;
        match self {
            Self::Empty => {}
            Self::Cursor => map.serialize_entry("cursor", "pointer")?,
            Self::Totals | Self::TotalsCursor => {
                map.serialize_entry("background-color", TABLE_TOTALS_BG)?;
                map.serialize_entry("font-weight", &500)?;
                if matches!(self, Self::TotalsCursor) {
                    map.serialize_entry("cursor", "pointer")?;
                }
            }
        }
        map.end()
    }
}

/// Inline-sort metadata: the same object the legacy `sort_meta_parts` builds, with the
/// JS `JSON.stringify` key order (`role`, `currentSortDirection`, optional
/// `nextSortDirection`, `path`, `measureGuid`, `fieldOrder`).
#[derive(Debug, Clone)]
pub struct SortMeta<'a> {
    pub role: &'a str,
    pub current: Option<&'a str>,
    pub next: Option<&'static str>,
    pub path: Vec<Cow<'a, Value>>,
    pub measure_guid: &'a str,
    pub field_order: Vec<Cow<'a, str>>,
}

impl Serialize for SortMeta<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("role", self.role)?;
        map.serialize_entry("currentSortDirection", &self.current)?;
        if let Some(next) = self.next {
            map.serialize_entry("nextSortDirection", next)?;
        }
        map.serialize_entry("path", &self.path)?;
        map.serialize_entry("measureGuid", self.measure_guid)?;
        map.serialize_entry("fieldOrder", &self.field_order)?;
        map.end()
    }
}

/// The inline-sort part of a row-dimension header cell.
#[derive(Debug, Clone)]
pub enum HeaderSort<'a> {
    /// The current value is `null`: `onClick` only shows the "sorting is disabled" message.
    NullMessage,
    /// `sortDirection` (possibly `null`) + `onClick` carrying `_sortRowMeta`.
    Params {
        direction: Option<&'a str>,
        row_meta: String,
    },
}

#[derive(Serialize)]
struct ParamsOnClick<'a> {
    action: &'static str,
    args: ParamsOnClickArgs<'a>,
}

#[derive(Serialize)]
struct ParamsOnClickArgs<'a> {
    #[serde(rename = "_sortRowMeta")]
    sort_row_meta: &'a str,
}

#[derive(Serialize)]
struct NullMessageOnClick {
    action: &'static str,
    args: NullMessageOnClickArgs,
}

#[derive(Serialize)]
struct NullMessageOnClickArgs {
    message: &'static str,
}

/// A row-dimension header cell (`header_with_info.cells[i]`) with a value.
#[derive(Debug, Clone)]
pub struct HeaderCell<'a> {
    pub id: Cow<'a, str>,
    pub value: CellValue<'a>,
    pub css: CellCss,
    pub cell_type: Option<&'static str>,
    pub field_id: Option<&'a str>,
    pub formatted_value: Option<String>,
    pub sort: Option<HeaderSort<'a>>,
    pub is_total_cell: bool,
}

impl Serialize for HeaderCell<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("css", &self.css)?;
        map.serialize_entry("isTotalCell", &self.is_total_cell)?;
        if let Some(cell_type) = self.cell_type {
            map.serialize_entry("type", cell_type)?;
        }
        if let Some(field_id) = self.field_id {
            map.serialize_entry("fieldId", field_id)?;
        }
        if let Some(formatted) = &self.formatted_value {
            map.serialize_entry("formattedValue", formatted)?;
        }
        match &self.sort {
            None => {}
            Some(HeaderSort::NullMessage) => {
                map.serialize_entry(
                    "onClick",
                    &NullMessageOnClick {
                        action: "showMsg",
                        args: NullMessageOnClickArgs {
                            message: "label_null-sorting-disabled-info",
                        },
                    },
                )?;
            }
            Some(HeaderSort::Params {
                direction,
                row_meta,
            }) => {
                map.serialize_entry("sortDirection", direction)?;
                map.serialize_entry(
                    "onClick",
                    &ParamsOnClick {
                        action: "setParams",
                        args: ParamsOnClickArgs {
                            sort_row_meta: row_meta,
                        },
                    },
                )?;
            }
        }
        map.end()
    }
}

/// The sparkline overlay `apply_pivot_sparkline` puts on a value cell: the series payload
/// and dates, the optional second layer and the configured view options (`view`, `kind`,
/// `colors`, `height`, `showDelta`, `showTooltips`, `layer*`, `formatting`, ...).
#[derive(Debug, Clone)]
pub struct SparklineCell<'a> {
    pub values: Vec<Value>,
    pub dates: Vec<String>,
    pub secondary: Option<Vec<Value>>,
    pub secondary_dates: Option<Vec<String>>,
    pub options: &'a Map<String, Value>,
}

/// Bars overlay of a value cell (`bar_cell_settings`): the extra fields and view options.
#[derive(Debug, Clone)]
pub struct BarCell {
    pub show_bar: bool,
    pub bar_color: Option<String>,
    /// `bar_view_options` — cloned into every bar cell like the legacy metadata merge.
    pub options: serde_json::Map<String, Value>,
}

/// A value cell of a pivot row (`rows[i].values[j]`).
#[derive(Debug, Clone)]
pub struct ValueCell<'a> {
    pub id: Cow<'a, str>,
    pub field_id: Option<&'a str>,
    pub value: CellValue<'a>,
    pub color_key: CellValue<'a>,
    pub cell_type: Option<&'static str>,
    pub formatted_value: Option<String>,
    /// When present the cell is a sparkline: `type` becomes `"sparkline"`, `value` is the
    /// series, and `dates`/`secondary`/`secondaryDates` plus the view options are added.
    pub sparkline: Option<Box<SparklineCell<'a>>>,
    pub css: CellCss,
    pub is_total_cell: bool,
    /// The css object after the colors overlays were merged in (wins over `css`).
    pub css_map: Option<Box<serde_json::Map<String, Value>>>,
    pub bar: Option<Box<BarCell>>,
}

impl Serialize for ValueCell<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        if let Some(field_id) = self.field_id {
            map.serialize_entry("fieldId", field_id)?;
        }
        match &self.sparkline {
            Some(sparkline) => map.serialize_entry("value", &sparkline.values)?,
            None => map.serialize_entry("value", &self.value)?,
        }
        map.serialize_entry("colorKey", &self.color_key)?;
        map.serialize_entry("isTotalCell", &self.is_total_cell)?;
        match &self.css_map {
            Some(css) => map.serialize_entry("css", css)?,
            None => map.serialize_entry("css", &self.css)?,
        }
        match &self.sparkline {
            Some(_) => map.serialize_entry("type", "sparkline")?,
            None => {
                if let Some(cell_type) = self.cell_type {
                    map.serialize_entry("type", cell_type)?;
                }
            }
        }
        if let Some(formatted) = &self.formatted_value {
            map.serialize_entry("formattedValue", formatted)?;
        }
        if let Some(bar) = &self.bar {
            if let Some(color) = &bar.bar_color {
                map.serialize_entry("barColor", color)?;
            }
            map.serialize_entry("showBar", &bar.show_bar)?;
            for (key, value) in &bar.options {
                // The sparkline overlay is applied after the bars metadata and its options
                // overwrite same-named bar options (e.g. `view`).
                if let Some(sparkline) = &self.sparkline {
                    if sparkline.options.contains_key(key) {
                        continue;
                    }
                }
                map.serialize_entry(key, value)?;
            }
        }
        if let Some(sparkline) = &self.sparkline {
            map.serialize_entry("dates", &sparkline.dates)?;
            if let Some(secondary) = &sparkline.secondary {
                map.serialize_entry("secondary", secondary)?;
                map.serialize_entry("secondaryDates", &sparkline.secondary_dates)?;
            }
            for (key, value) in sparkline.options {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

/// One cell of a pivot row: a hole (`{"value": ""}`), a row-dimension header or a value.
#[derive(Debug, Clone)]
pub enum RowCell<'a> {
    /// `{"value": ""}`.
    Empty,
    /// A hole in a totals row/column: `{"value": "", "css": <totals style>}`.
    EmptyTotals,
    /// A hole the `colorsConfig.nullMode: "as-0"` pass painted:
    /// `{"value": "", "css": {...}}` (the totals style, when any, is part of `css`).
    EmptyColored {
        css: Box<serde_json::Map<String, Value>>,
    },
    Header(HeaderCell<'a>),
    Value(ValueCell<'a>),
}

impl Serialize for RowCell<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Empty => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("value", "")?;
                map.end()
            }
            Self::EmptyTotals => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("value", "")?;
                map.serialize_entry("css", &CellCss::Totals)?;
                map.end()
            }
            Self::EmptyColored { css } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("value", "")?;
                map.serialize_entry("css", css)?;
                map.end()
            }
            Self::Header(cell) => cell.serialize(serializer),
            Self::Value(cell) => cell.serialize(serializer),
        }
    }
}

/// One pivot table row: `{"cells": [...]}`.
#[derive(Debug, Clone)]
pub struct RowView<'a> {
    pub cells: Vec<RowCell<'a>>,
}

impl Serialize for RowView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("cells", &self.cells)?;
        map.end()
    }
}

/// The leading empty cell a column header is placed in (`autogroup`/`group`/`name`/...).
/// Cells that no `row_dimension_headers` entry patches stay exactly like this.
#[derive(Debug, Clone, Copy)]
pub struct PlaceholderHead {
    pub group: bool,
}

impl Serialize for PlaceholderHead {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(5))?;
        map.serialize_entry("autogroup", &false)?;
        map.serialize_entry("group", &self.group)?;
        map.serialize_entry("name", "")?;
        map.serialize_entry("sortable", &true)?;
        map.serialize_entry("allowGroupSort", &self.group)?;
        map.end()
    }
}

/// A row-dimension header cell that was patched from `row_dimension_headers`.
#[derive(Debug, Clone)]
pub struct RowDimensionHead<'a> {
    pub group: bool,
    pub name: Cow<'a, str>,
    pub sortable: bool,
    pub width: Option<String>,
    pub id: Option<Cow<'a, str>>,
    pub cell_type: Option<&'static str>,
    pub field_id: Option<&'a str>,
    pub format: Option<Cow<'a, str>>,
    pub hint: Option<&'a Value>,
    pub pinned: bool,
}

impl Serialize for RowDimensionHead<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("autogroup", &false)?;
        map.serialize_entry("group", &self.group)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("sortable", &self.sortable)?;
        map.serialize_entry("allowGroupSort", &self.group)?;
        if let Some(width) = &self.width {
            map.serialize_entry("width", width)?;
        }
        if let Some(id) = &self.id {
            map.serialize_entry("id", id)?;
        }
        if let Some(cell_type) = self.cell_type {
            map.serialize_entry("type", cell_type)?;
        }
        if let Some(field_id) = self.field_id {
            map.serialize_entry("fieldId", field_id)?;
        }
        if let Some(format) = &self.format {
            map.serialize_entry("format", format)?;
        }
        if let Some(hint) = self.hint {
            map.serialize_entry("hint", hint)?;
        }
        map.serialize_entry("header", &true)?;
        if self.pinned {
            map.serialize_entry("pinned", &true)?;
        }
        map.end()
    }
}

/// A column header cell built from `pivot_data.columns_with_info`.
#[derive(Debug, Clone)]
pub struct ColumnHead<'a> {
    pub id: Cow<'a, str>,
    pub sortable: bool,
    pub name: CellValue<'a>,
    pub custom: Option<SortMeta<'a>>,
    pub cell_type: Option<&'static str>,
    pub width: Option<String>,
    pub formatted_name: Option<String>,
    /// Nested column groups (`map_head_data_to_head` recursion): serialized as `sub`.
    pub sub: Vec<HeadCell<'a>>,
    pub css: CellCss,
    pub is_total_cell: bool,
}

impl Serialize for ColumnHead<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("sortable", &self.sortable)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("allowGroupSort", &true)?;
        if let Some(custom) = &self.custom {
            map.serialize_entry("custom", custom)?;
        }
        if !self.sub.is_empty() {
            map.serialize_entry("sub", &self.sub)?;
        }
        map.serialize_entry("css", &self.css)?;
        map.serialize_entry("isTotalCell", &self.is_total_cell)?;
        if let Some(cell_type) = self.cell_type {
            map.serialize_entry("type", cell_type)?;
        }
        if let Some(width) = &self.width {
            map.serialize_entry("width", width)?;
        }
        if let Some(formatted_name) = &self.formatted_name {
            map.serialize_entry("formattedName", formatted_name)?;
        }
        map.end()
    }
}

/// One cell of the pivot `head` array.
#[derive(Debug, Clone)]
pub enum HeadCell<'a> {
    Placeholder(PlaceholderHead),
    RowDimension(RowDimensionHead<'a>),
    Column(ColumnHead<'a>),
}

impl Serialize for HeadCell<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Placeholder(placeholder) => placeholder.serialize(serializer),
            Self::RowDimension(cell) => cell.serialize(serializer),
            Self::Column(cell) => cell.serialize(serializer),
        }
    }
}

/// The typed pivot `data` member: `{"head": [...], "rows": [...], "footer": [...]}`.
#[derive(Debug, Clone)]
pub struct PivotView<'a> {
    pub head: Vec<HeadCell<'a>>,
    pub rows: Vec<RowView<'a>>,
    pub footer: Vec<RowView<'a>>,
}

impl<'a> PivotView<'a> {
    /// The legacy early answer when the response has neither rows nor columns.
    pub fn empty() -> Self {
        Self {
            head: Vec::new(),
            rows: Vec::new(),
            footer: Vec::new(),
        }
    }

    pub fn rows_len(&self) -> usize {
        self.rows.len()
    }
}

impl Serialize for PivotView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("head", &self.head)?;
        map.serialize_entry("rows", &self.rows)?;
        map.serialize_entry("footer", &self.footer)?;
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_values_serialize_like_the_legacy_json_number() {
        let cases = [
            (10.0, "10"),
            (-3.0, "-3"),
            (-0.0, "0"),
            (10.5, "10.5"),
            (9_007_199_254_740_992.0, "9007199254740992"),
            (f64::NAN, "null"),
            (f64::INFINITY, "null"),
        ];
        for (value, expected) in cases {
            let json = serde_json::to_string(&CellValue::Number(value)).expect("serialize number");
            assert_eq!(json, expected, "value {value}");
        }
        assert_eq!(
            serde_json::to_string(&CellValue::Raw(&serde_json::json!("raw"))).expect("raw"),
            "\"raw\""
        );
        assert_eq!(
            serde_json::to_string(&CellValue::Str(Cow::Borrowed("borrowed"))).expect("str"),
            "\"borrowed\""
        );
    }

    #[test]
    fn sort_meta_keeps_the_legacy_key_order() {
        let january = serde_json::json!("jan");
        let meta = SortMeta {
            role: "data",
            current: Some("desc"),
            next: Some("asc"),
            path: vec![Cow::Borrowed(&january)],
            measure_guid: "",
            field_order: vec![Cow::Borrowed("month")],
        };
        assert_eq!(
            serde_json::to_string(&meta).expect("sort meta"),
            r#"{"role":"data","currentSortDirection":"desc","nextSortDirection":"asc","path":["jan"],"measureGuid":"","fieldOrder":["month"]}"#
        );
        let last = SortMeta {
            role: "data",
            current: Some("asc"),
            next: None,
            path: vec![Cow::Borrowed(&january)],
            measure_guid: "m1",
            field_order: vec![Cow::Borrowed("measure_name")],
        };
        assert_eq!(
            serde_json::to_string(&last).expect("last sort meta"),
            r#"{"role":"data","currentSortDirection":"asc","path":["jan"],"measureGuid":"m1","fieldOrder":["measure_name"]}"#
        );
    }

    #[test]
    fn css_is_empty_or_the_sort_cursor() {
        assert_eq!(serde_json::to_string(&CellCss::Empty).unwrap(), "{}");
        assert_eq!(
            serde_json::to_string(&CellCss::Cursor).unwrap(),
            r#"{"cursor":"pointer"}"#
        );
    }
}
