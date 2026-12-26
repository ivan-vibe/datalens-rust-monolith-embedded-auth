//! Typed `data` members for *simple* line / area / column charts.
//!
//! The legacy [`crate::graph_engine::build_data`] builds a `serde_json::Value` map per point
//! (and the gravity conversion clones that whole tree before building another map per point).
//! For the shape the gate in [`crate::graph_engine::simple_graph_gate`] accepts, both the
//! classic `{"graphs": [...], "categories": [...]}` object and the gravity
//! `{tooltip, legend, series, xAxis, yAxis}` object are represented here with typed points.
//! Serialization streams straight into the response envelope; the legacy builders stay the
//! reference for every other shape.

use serde::ser::{SerializeMap, Serializer};
use serde::Serialize;
use serde_json::Value;

/// Classic line/area/column `data`: `{"graphs": [...], "categories": [...]}`.
#[derive(Debug, Clone)]
pub struct SimpleGraphView {
    pub series: Vec<SimpleSeriesView>,
    pub categories: Vec<String>,
}

impl Serialize for SimpleGraphView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("graphs", &self.series)?;
        map.serialize_entry("categories", &self.categories)?;
        map.end()
    }
}

/// One classic `graphs[i]` object of the simple gate.
#[derive(Debug, Clone)]
pub struct SimpleSeriesView {
    /// Series title == graph `id` == `legendTitle`.
    pub title: String,
    /// `measureFieldTitle` == `colorKey`.
    pub field_title: String,
    /// `chartkit_formatting_of(get_format_options(y_field), y_data_type)`.
    pub tooltip: Value,
    /// `connectNulls` is only emitted when the legacy builder emitted it.
    pub connect_nulls: Option<bool>,
    /// Only the `line` visualization runs `map_and_shape_graph` and gets `"Solid"`.
    pub dash_style: Option<&'static str>,
    pub color: String,
    /// `formattedName` (line/area always emit it; column only for a formatted series, which the
    /// simple gate never has).
    pub formatted_name: Option<String>,
    /// line/area graphs carry `"shapeGuid": null`; column graphs do not.
    pub with_shape_guid: bool,
    pub points: Vec<SimplePoint>,
}

impl Serialize for SimpleSeriesView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.title)?;
        map.serialize_entry("title", &self.title)?;
        map.serialize_entry("tooltip", &self.tooltip)?;
        map.serialize_entry("dataLabels", &SimpleDataLabels)?;
        map.serialize_entry("data", &self.points)?;
        map.serialize_entry("legendTitle", &self.title)?;
        if let Some(formatted_name) = &self.formatted_name {
            map.serialize_entry("formattedName", formatted_name)?;
        }
        map.serialize_entry("colorKey", &self.field_title)?;
        map.serialize_entry("colorGuid", &Value::Null)?;
        if self.with_shape_guid {
            map.serialize_entry("shapeGuid", &Value::Null)?;
        }
        map.serialize_entry("measureFieldTitle", &self.field_title)?;
        if let Some(connect_nulls) = self.connect_nulls {
            map.serialize_entry("connectNulls", &connect_nulls)?;
        }
        map.serialize_entry("yAxis", &0)?;
        map.serialize_entry("custom", &EmptyObject)?;
        map.serialize_entry("color", &self.color)?;
        if let Some(dash_style) = self.dash_style {
            map.serialize_entry("dashStyle", dash_style)?;
        }
        map.end()
    }
}

/// One `graphs[i].data[j]` point of a category-axis simple chart.
#[derive(Debug, Clone)]
pub struct SimplePoint {
    pub x: usize,
    pub y: Option<f64>,
}

impl Serialize for SimplePoint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("dataLabels", &PointDataLabels)?;
        map.serialize_entry("label", "")?;
        map.serialize_entry("x", &self.x)?;
        map.serialize_entry("y", &self.y)?;
        map.end()
    }
}

/// Classic graph-level `dataLabels` (`enabled: false`, `useHTML: false`).
struct SimpleDataLabels;

/// Classic point-level `dataLabels`: only `enabled: false`.
struct PointDataLabels;

impl Serialize for PointDataLabels {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("enabled", &false)?;
        map.end()
    }
}

impl Serialize for SimpleDataLabels {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("enabled", &false)?;
        map.serialize_entry("useHTML", &false)?;
        map.end()
    }
}

struct EmptyObject;

impl Serialize for EmptyObject {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_map(Some(0))?.end()
    }
}

/// The gravity line/area/bar-x `data` member (`prepareGravityChartLine|Area|BarX`).
#[derive(Debug, Clone)]
pub struct GravityView {
    pub tooltip: Value,
    pub legend: Value,
    pub series: Vec<GravitySeriesView>,
    pub x_axis: Value,
    pub y_axis: Value,
    pub series_options: Value,
    pub chart: Value,
}

impl Serialize for GravityView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(6))?;
        map.serialize_entry("tooltip", &self.tooltip)?;
        map.serialize_entry("legend", &self.legend)?;
        map.serialize_entry(
            "series",
            &GravitySeriesPayload {
                data: &self.series,
                options: &self.series_options,
            },
        )?;
        map.serialize_entry("chart", &self.chart)?;
        map.serialize_entry("xAxis", &self.x_axis)?;
        map.serialize_entry("yAxis", &self.y_axis)?;
        map.end()
    }
}

#[derive(Serialize)]
struct GravitySeriesPayload<'a> {
    data: &'a [GravitySeriesView],
    options: &'a Value,
}

/// One gravity `series.data[i]` entry.
#[derive(Debug, Clone)]
pub struct GravitySeriesView {
    pub name: String,
    pub series_type: &'static str,
    pub stacking: Option<&'static str>,
    pub color: Option<String>,
    pub null_mode: Option<&'static str>,
    pub dash_style: Option<String>,
    /// `Some` for bar-x: the `inside` flag of its `dataLabels` object.
    pub data_labels_inside: Option<bool>,
    pub legend_symbol: bool,
    pub legend_group: String,
    pub tooltip: Option<Value>,
    pub y_axis: i64,
    pub export_columns: Value,
    pub points: Vec<GravityPoint>,
}

impl Serialize for GravitySeriesView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("type", self.series_type)?;
        if let Some(stacking) = self.stacking {
            map.serialize_entry("stacking", stacking)?;
        }
        if let Some(color) = &self.color {
            map.serialize_entry("color", color)?;
        }
        if let Some(null_mode) = self.null_mode {
            map.serialize_entry("nullMode", null_mode)?;
        }
        map.serialize_entry("data", &self.points)?;
        map.serialize_entry(
            "dataLabels",
            &GravityDataLabels {
                inside: self.data_labels_inside,
            },
        )?;
        map.serialize_entry(
            "legend",
            &GravityLegend {
                symbol: self.legend_symbol,
                group_id: &self.legend_group,
            },
        )?;
        if let Some(dash_style) = &self.dash_style {
            map.serialize_entry("dashStyle", dash_style)?;
        }
        if let Some(tooltip) = &self.tooltip {
            map.serialize_entry("tooltip", tooltip)?;
        }
        map.serialize_entry("yAxis", &self.y_axis)?;
        map.serialize_entry(
            "custom",
            &GravityCustom {
                export_columns: &self.export_columns,
            },
        )?;
        map.end()
    }
}

struct GravityDataLabels {
    inside: Option<bool>,
}

impl Serialize for GravityDataLabels {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("enabled", &false)?;
        if let Some(inside) = self.inside {
            map.serialize_entry("inside", &inside)?;
        }
        map.serialize_entry("html", &false)?;
        map.end()
    }
}

struct GravityLegend<'a> {
    symbol: bool,
    group_id: &'a str,
}

impl Serialize for GravityLegend<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if self.symbol {
            map.serialize_entry("symbol", &LegendSymbol { width: 36 })?;
        }
        map.serialize_entry("groupId", self.group_id)?;
        map.serialize_entry("itemText", self.group_id)?;
        map.end()
    }
}

#[derive(Serialize)]
struct LegendSymbol {
    width: u32,
}

struct GravityCustom<'a> {
    export_columns: &'a Value,
}

impl Serialize for GravityCustom<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("exportSettings", &GravityExportSettings { columns: self.export_columns })?;
        map.end()
    }
}

#[derive(Serialize)]
struct GravityExportSettings<'a> {
    columns: &'a Value,
}

/// One gravity point: `{"x": <category index>, "y": <js number|null>}`.
#[derive(Debug, Clone)]
pub struct GravityPoint {
    pub x: usize,
    pub y: Option<f64>,
}

impl Serialize for GravityPoint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("x", &self.x)?;
        map.serialize_entry("y", &JsNumber(self.y))?;
        map.end()
    }
}

/// `gravity_donut::js_number_from_f64`: integral safe floats serialize as integers.
struct JsNumber(Option<f64>);

impl Serialize for JsNumber {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(value) = self.0 else {
            return serializer.serialize_unit();
        };
        if !value.is_finite() {
            return serializer.serialize_unit();
        }
        if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_992.0 {
            return serializer.serialize_i64(value as i64);
        }
        serializer.serialize_f64(value)
    }
}
