//! Typed, streaming wire view of a geo `data` member.
//!
//! [`crate::geo_engine::build_data`] (the reference builder and the fallback) materialises
//! the whole geo payload as `serde_json::Value`s: a `Map` for every feature, every
//! feature's `options`/`properties`, a `Value` per tooltip entry and the coordinate array
//! parsed through `Value`. [`crate::geo_engine::build_data_view_typed`] produces this
//! typed view instead for the shapes the gate accepts (polygons, plain/cluster points,
//! heatmaps and polylines); `Serialize` streams it straight into
//! `raw_envelope::Envelope` with no per-feature `Value` tree.
//!
//! Coordinates are parsed directly into [`GeoCoord`], a small JSON tree without objects
//! that keeps the integer/float kind of every number so the wire text is byte-identical
//! to the legacy `Value` builder. Tooltip entries, feature colours and per-feature option
//! switches are plain structs. Layer-level `options` remain one small
//! `serde_json::Map` per layer, built by the same helpers as the legacy builder.
//!
//! `serde_json` is built with `preserve_order` (a workspace dependency enables it), so
//! legacy `Map`s keep insertion order. Every `Serialize` impl below reproduces the
//! legacy insertion order, which makes `serde_json::to_vec(typed) == to_vec(legacy)`
//! byte-identical as well as `Value`-equal.

use crate::geo_engine::{GEO_Z_INDEX_GEOPOINT, GEO_Z_INDEX_POLYGON, GEO_Z_INDEX_POLYLINE};
use serde::de::{self, Deserializer, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::fmt;

/// One JSON value of a coordinate array. Objects are deliberately not modelled: the typed
/// gate falls back to the legacy builder for them (see `typed_coordinates`).
///
/// `Number` keeps `serde_json::Number` so `32` stays an integer and `32.0` stays a float,
/// exactly like a `Value` parsed by `serde_json::from_str`.
#[derive(Debug, Clone, PartialEq)]
pub enum GeoCoord {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<GeoCoord>),
}

impl GeoCoord {
    /// `Value::as_f64` for a coordinate value (`coordinate_pair`).
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(number) => number.as_f64(),
            _ => None,
        }
    }

    /// The `[lat, long]` pair of a coordinate array (`coordinate_pair`).
    pub fn pair(&self) -> Option<[f64; 2]> {
        let Self::Array(items) = self else {
            return None;
        };
        if items.len() < 2 {
            return None;
        }
        Some([items[0].as_f64()?, items[1].as_f64()?])
    }
}

impl<'de> Deserialize<'de> for GeoCoord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct GeoCoordVisitor;

        impl<'de> Visitor<'de> for GeoCoordVisitor {
            type Value = GeoCoord;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON value of a geo coordinate array")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<GeoCoord, E> {
                Ok(GeoCoord::Bool(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<GeoCoord, E> {
                Ok(GeoCoord::Number(Number::from(value)))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<GeoCoord, E> {
                Ok(GeoCoord::Number(Number::from(value)))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<GeoCoord, E> {
                Number::from_f64(value)
                    .map(GeoCoord::Number)
                    .ok_or_else(|| E::custom("geo coordinates: non-finite number"))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<GeoCoord, E> {
                Ok(GeoCoord::String(value.to_string()))
            }

            fn visit_unit<E: de::Error>(self) -> Result<GeoCoord, E> {
                Ok(GeoCoord::Null)
            }

            fn visit_none<E: de::Error>(self) -> Result<GeoCoord, E> {
                Ok(GeoCoord::Null)
            }

            fn visit_some<D: Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<GeoCoord, D::Error> {
                GeoCoord::deserialize(deserializer)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<GeoCoord, A::Error> {
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(16));
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(GeoCoord::Array(items))
            }
        }

        deserializer.deserialize_any(GeoCoordVisitor)
    }
}

impl Serialize for GeoCoord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Number(value) => value.serialize(serializer),
            Self::String(value) => serializer.serialize_str(value),
            Self::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
        }
    }
}

/// `geo_engine::number`: a JS `Number` (`JSON.stringify`): non-finite -> `null`, safe
/// integral values stay integers, everything else is a float.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JsNumber(pub f64);

impl Serialize for JsNumber {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.0;
        if !value.is_finite() {
            return serializer.serialize_unit();
        }
        if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_992.0 {
            return serializer.serialize_i64(value as i64);
        }
        serializer.serialize_f64(value)
    }
}

/// The geo `bounds` value: `[leftBot, rightTop]`, or `[null, null]` while incomplete.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GeoBoundsView {
    pub left_lat: Option<f64>,
    pub left_long: Option<f64>,
    pub right_lat: Option<f64>,
    pub right_long: Option<f64>,
}

impl GeoBoundsView {
    pub fn is_complete(&self) -> bool {
        self.left_lat.is_some()
            && self.left_long.is_some()
            && self.right_lat.is_some()
            && self.right_long.is_some()
    }
}

impl Serialize for GeoBoundsView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !self.is_complete() {
            let mut seq = serializer.serialize_seq(Some(2))?;
            seq.serialize_element(&None::<f64>)?;
            seq.serialize_element(&None::<f64>)?;
            return seq.end();
        }
        let mut seq = serializer.serialize_seq(Some(2))?;
        seq.serialize_element(&[
            JsNumber(self.left_lat.unwrap_or(f64::NAN)),
            JsNumber(self.left_long.unwrap_or(f64::NAN)),
        ])?;
        seq.serialize_element(&[
            JsNumber(self.right_lat.unwrap_or(f64::NAN)),
            JsNumber(self.right_long.unwrap_or(f64::NAN)),
        ])?;
        seq.end()
    }
}

/// One tooltip `properties.data[i]` entry: `{"text": ...}` plus the optional `color` of a
/// colourable feature. The legacy builder has two orders: `feature_data` starts with
/// `{"text": ...}` and then appends `color` (`color_first = false`, so text then color),
/// while the polyline tooltips build a fresh map and insert `color` before `text`
/// (`color_first = true`).
#[derive(Debug, Clone, PartialEq)]
pub struct TooltipEntry {
    pub color: Option<String>,
    pub text: String,
    pub color_first: bool,
}

impl Serialize for TooltipEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if self.color_first {
            if let Some(color) = &self.color {
                map.serialize_entry("color", color)?;
            }
            map.serialize_entry("text", &self.text)?;
        } else {
            map.serialize_entry("text", &self.text)?;
            if let Some(color) = &self.color {
                map.serialize_entry("color", color)?;
            }
        }
        map.end()
    }
}

/// The top-level geo `data` member: one view per layer.
#[derive(Debug)]
pub struct GeoDataView {
    pub layers: Vec<GeoLayerView>,
}

impl Serialize for GeoDataView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.layers.len()))?;
        for layer in &self.layers {
            seq.serialize_element(layer)?;
        }
        seq.end()
    }
}

/// The geo `data` member of the envelope: the typed view, or the legacy `Value` tree for
/// input shapes the view does not cover (and `GEO_TYPED=0`).
#[derive(Debug)]
pub enum GeoData {
    View(GeoDataView),
    Legacy(Value),
}

impl Serialize for GeoData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::View(view) => view.serialize(serializer),
            Self::Legacy(value) => value.serialize(serializer),
        }
    }
}

impl From<Value> for GeoData {
    fn from(value: Value) -> Self {
        Self::Legacy(value)
    }
}

/// One layer of the geo `data` array.
#[derive(Debug)]
pub enum GeoLayerView {
    Polygon(PolygonLayerView),
    Point(PointLayerView),
    Cluster(ClusterLayerView),
    Heatmap(HeatmapLayerView),
    Polyline(PolylineLayerView),
}

impl Serialize for GeoLayerView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Polygon(view) => view.serialize(serializer),
            Self::Point(view) => view.serialize(serializer),
            Self::Cluster(view) => view.serialize(serializer),
            Self::Heatmap(view) => view.serialize(serializer),
            Self::Polyline(view) => view.serialize(serializer),
        }
    }
}

/// A `{"type": ..., "coordinates": ...}` geometry (the legacy `json!` insertion order).
struct GeometryRef<'a, T: Serialize + ?Sized> {
    kind: &'static str,
    coordinates: &'a T,
}

impl<T: Serialize + ?Sized> Serialize for GeometryRef<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("type", self.kind)?;
        map.serialize_entry("coordinates", self.coordinates)?;
        map.end()
    }
}

/// `{"children": [...]}` of the point `collection` / polyline `collection`.
struct ChildrenRef<'a, T: Serialize> {
    children: &'a [T],
}

impl<T: Serialize> Serialize for ChildrenRef<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("children", self.children)?;
        map.end()
    }
}

// --- geopolygon ------------------------------------------------------------------------------

#[derive(Debug)]
pub struct PolygonLayerView {
    pub bounds: GeoBoundsView,
    pub options: Map<String, Value>,
    pub features: Vec<PolygonFeature>,
}

impl Serialize for PolygonLayerView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry(
            "polygonmap",
            &PolygonMap {
                features: &self.features,
            },
        )?;
        map.serialize_entry("options", &self.options)?;
        map.serialize_entry("bounds", &self.bounds)?;
        map.end()
    }
}

struct PolygonMap<'a> {
    features: &'a [PolygonFeature],
}

impl Serialize for PolygonMap<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(
            "polygons",
            &PolygonFeatureCollection {
                features: self.features,
            },
        )?;
        map.end()
    }
}

struct PolygonFeatureCollection<'a> {
    features: &'a [PolygonFeature],
}

impl Serialize for PolygonFeatureCollection<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("type", "FeatureCollection")?;
        map.serialize_entry("features", self.features)?;
        map.end()
    }
}

/// The colour `(css colour, colorIndex-or-measure-value)` chosen for one feature.
#[derive(Debug, Clone, PartialEq)]
pub struct PolygonColor {
    pub color: String,
    pub index: f64,
}

#[derive(Debug)]
pub struct PolygonFeature {
    pub column_index: usize,
    pub coordinates: GeoCoord,
    pub color: Option<PolygonColor>,
    pub borders_hidden: bool,
    pub data: Vec<Option<TooltipEntry>>,
}

impl Serialize for PolygonFeature {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(5))?;
        map.serialize_entry(
            "geometry",
            &GeometryRef {
                kind: "Polygon",
                coordinates: &self.coordinates,
            },
        )?;
        map.serialize_entry(
            "properties",
            &PolygonFeatureProperties {
                color_index: self.color.as_ref().map(|color| color.index),
                data: &self.data,
            },
        )?;
        map.serialize_entry(
            "options",
            &PolygonFeatureOptions {
                color: self.color.as_ref().map(|color| color.color.as_str()),
                borders_hidden: self.borders_hidden,
            },
        )?;
        map.serialize_entry("columnIndex", &self.column_index)?;
        map.serialize_entry("type", "Feature")?;
        map.end()
    }
}

struct PolygonFeatureOptions<'a> {
    color: Option<&'a str>,
    borders_hidden: bool,
}

impl Serialize for PolygonFeatureOptions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("strokeColor", "#FFF")?;
        map.serialize_entry("zIndex", &GEO_Z_INDEX_POLYGON)?;
        if let Some(color) = self.color {
            map.serialize_entry("fillColor", color)?;
            map.serialize_entry("fillColorDefault", color)?;
            map.serialize_entry("iconColor", color)?;
            if self.borders_hidden {
                map.serialize_entry("strokeWidth", &0)?;
            }
        }
        map.end()
    }
}

struct PolygonFeatureProperties<'a> {
    color_index: Option<f64>,
    data: &'a [Option<TooltipEntry>],
}

impl Serialize for PolygonFeatureProperties<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(color_index) = self.color_index {
            map.serialize_entry("colorIndex", &JsNumber(color_index))?;
        }
        if !self.data.is_empty() {
            map.serialize_entry("data", self.data)?;
        }
        map.end()
    }
}

// --- geopoint / geopoint-with-cluster --------------------------------------------------------

#[derive(Debug)]
pub struct PointLayerView {
    pub bounds: GeoBoundsView,
    pub options: Map<String, Value>,
    pub children: Vec<GeoPointChild>,
}

impl Serialize for PointLayerView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("options", &self.options)?;
        map.serialize_entry("bounds", &self.bounds)?;
        map.serialize_entry(
            "collection",
            &ChildrenRef {
                children: &self.children,
            },
        )?;
        map.end()
    }
}

#[derive(Debug)]
pub struct ClusterLayerView {
    pub bounds: GeoBoundsView,
    pub options: Map<String, Value>,
    pub children: Vec<GeoPointChild>,
}

impl Serialize for ClusterLayerView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("clusterer", &self.children)?;
        map.serialize_entry("options", &self.options)?;
        map.serialize_entry("bounds", &self.bounds)?;
        map.end()
    }
}

/// One point child (geopoint collection / clusterer array): the same shape in both layers.
#[derive(Debug)]
pub struct GeoPointChild {
    pub column_index: usize,
    pub coordinates: GeoCoord,
    pub properties: GeoPointProperties,
    pub icon_color: String,
}

impl Serialize for GeoPointChild {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry(
            "feature",
            &GeoPointFeature {
                coordinates: &self.coordinates,
                properties: &self.properties,
            },
        )?;
        map.serialize_entry(
            "options",
            &GeoPointOptions {
                icon_color: &self.icon_color,
            },
        )?;
        map.serialize_entry("columnIndex", &self.column_index)?;
        map.end()
    }
}

struct GeoPointFeature<'a> {
    coordinates: &'a GeoCoord,
    properties: &'a GeoPointProperties,
}

impl Serialize for GeoPointFeature<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(
            "geometry",
            &GeometryRef {
                kind: "Point",
                coordinates: self.coordinates,
            },
        )?;
        map.serialize_entry("properties", self.properties)?;
        map.end()
    }
}

/// `feature.properties`: `radius`, `rawText`, optional `label`, optional `data` (legacy
/// insertion order).
#[derive(Debug)]
pub struct GeoPointProperties {
    pub data: Vec<Option<TooltipEntry>>,
    pub label: Option<String>,
    pub radius: f64,
}

impl Serialize for GeoPointProperties {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("radius", &JsNumber(self.radius))?;
        map.serialize_entry("rawText", &true)?;
        if let Some(label) = &self.label {
            map.serialize_entry("label", label)?;
        }
        if !self.data.is_empty() {
            map.serialize_entry("data", &self.data)?;
        }
        map.end()
    }
}

struct GeoPointOptions<'a> {
    icon_color: &'a str,
}

impl Serialize for GeoPointOptions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("iconColor", self.icon_color)?;
        map.serialize_entry("preset", "chartkit#chips")?;
        map.serialize_entry("zIndex", &GEO_Z_INDEX_GEOPOINT)?;
        map.end()
    }
}

// --- heatmap ---------------------------------------------------------------------------------

#[derive(Debug)]
pub struct HeatmapLayerView {
    pub bounds: GeoBoundsView,
    pub options: Map<String, Value>,
    pub points: Vec<HeatmapPoint>,
}

impl Serialize for HeatmapLayerView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("heatmap", &self.points)?;
        map.serialize_entry("options", &self.options)?;
        map.serialize_entry("bounds", &self.bounds)?;
        map.end()
    }
}

#[derive(Debug)]
pub struct HeatmapPoint {
    pub coordinates: GeoCoord,
    pub weight: f64,
}

impl Serialize for HeatmapPoint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("type", "Feature")?;
        map.serialize_entry(
            "geometry",
            &GeometryRef {
                kind: "Point",
                coordinates: &self.coordinates,
            },
        )?;
        map.serialize_entry(
            "properties",
            &HeatmapProperties {
                weight: self.weight,
            },
        )?;
        map.end()
    }
}

struct HeatmapProperties {
    weight: f64,
}

impl Serialize for HeatmapProperties {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("weight", &JsNumber(self.weight))?;
        map.end()
    }
}

// --- polyline --------------------------------------------------------------------------------

#[derive(Debug)]
pub struct PolylineLayerView {
    pub bounds: Option<GeoBoundsView>,
    pub options: Map<String, Value>,
    pub children: Vec<PolylineChild>,
}

impl Serialize for PolylineLayerView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2 + usize::from(self.bounds.is_some())))?;
        map.serialize_entry(
            "collection",
            &ChildrenRef {
                children: &self.children,
            },
        )?;
        map.serialize_entry("options", &self.options)?;
        if let Some(bounds) = &self.bounds {
            map.serialize_entry("bounds", bounds)?;
        }
        map.end()
    }
}

#[derive(Debug)]
pub enum PolylineChild {
    Segment(PolylineSegment),
    Point(PolylinePoint),
}

impl Serialize for PolylineChild {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Segment(segment) => segment.serialize(serializer),
            Self::Point(point) => point.serialize(serializer),
        }
    }
}

#[derive(Debug)]
pub struct PolylineSegment {
    /// `[previous, current]` from the `coordinate_pair`s (f64, like the legacy pairs).
    pub coordinates: [[f64; 2]; 2],
    pub data: Vec<TooltipEntry>,
    pub stroke_color: Option<String>,
}

impl Serialize for PolylineSegment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(
            "feature",
            &PolylineSegmentFeature {
                coordinates: &self.coordinates,
                data: &self.data,
            },
        )?;
        map.serialize_entry(
            "options",
            &PolylineSegmentOptions {
                stroke_color: self.stroke_color.as_deref(),
            },
        )?;
        map.end()
    }
}

struct PolylineSegmentFeature<'a> {
    coordinates: &'a [[f64; 2]; 2],
    data: &'a [TooltipEntry],
}

impl Serialize for PolylineSegmentFeature<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(
            "geometry",
            &GeometryRef {
                kind: "LineString",
                coordinates: self.coordinates,
            },
        )?;
        map.serialize_entry("properties", &TooltipData { data: self.data })?;
        map.end()
    }
}

struct TooltipData<'a> {
    data: &'a [TooltipEntry],
}

impl Serialize for TooltipData<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("data", self.data)?;
        map.end()
    }
}

struct PolylineSegmentOptions<'a> {
    stroke_color: Option<&'a str>,
}

impl Serialize for PolylineSegmentOptions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("strokeWidth", &6)?;
        if let Some(color) = self.stroke_color {
            map.serialize_entry("strokeColor", color)?;
        }
        map.serialize_entry("zIndex", &GEO_Z_INDEX_POLYLINE)?;
        map.end()
    }
}

#[derive(Debug)]
pub struct PolylinePoint {
    pub coordinates: [f64; 2],
    pub data: Vec<TooltipEntry>,
    pub icon_color: Option<String>,
}

impl Serialize for PolylinePoint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(
            "feature",
            &PolylinePointFeature {
                coordinates: &self.coordinates,
                data: &self.data,
            },
        )?;
        map.serialize_entry(
            "options",
            &PolylinePointOptions {
                icon_color: self.icon_color.as_deref(),
            },
        )?;
        map.end()
    }
}

struct PolylinePointFeature<'a> {
    coordinates: &'a [f64; 2],
    data: &'a [TooltipEntry],
}

impl Serialize for PolylinePointFeature<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(
            "geometry",
            &GeometryRef {
                kind: "Point",
                coordinates: self.coordinates,
            },
        )?;
        map.serialize_entry(
            "properties",
            &PolylinePointProperties {
                data: self.data,
                radius: 1.5,
            },
        )?;
        map.end()
    }
}

struct PolylinePointProperties<'a> {
    data: &'a [TooltipEntry],
    radius: f64,
}

impl Serialize for PolylinePointProperties<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("radius", &JsNumber(self.radius))?;
        map.serialize_entry("data", self.data)?;
        map.end()
    }
}

struct PolylinePointOptions<'a> {
    icon_color: Option<&'a str>,
}

impl Serialize for PolylinePointOptions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("preset", "chartkit#chips")?;
        if let Some(color) = self.icon_color {
            map.serialize_entry("iconColor", color)?;
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_number_matches_the_legacy_number_serialization() {
        let cases = [
            (10.0, "10"),
            (-3.0, "-3"),
            (-0.0, "0"),
            (10.5, "10.5"),
            (9_007_199_254_740_992.0, "9007199254740992"),
            (f64::NAN, "null"),
            (f64::INFINITY, "null"),
            (f64::NEG_INFINITY, "null"),
        ];
        for (value, expected) in cases {
            assert_eq!(
                serde_json::to_string(&JsNumber(value)).expect("js number"),
                expected,
                "value {value}"
            );
        }
    }

    #[test]
    fn geo_coord_keeps_the_number_kind_and_serializes_like_value() {
        let text = r#"[[[32.0, 34], [32.5, -0.0], [null, "x"]], true, false, null]"#;
        let coord: GeoCoord = serde_json::from_str(text).expect("coord");
        let legacy: Value = serde_json::from_str(text).expect("legacy");
        assert_eq!(
            serde_json::to_string(&coord).expect("coord json"),
            serde_json::to_string(&legacy).expect("legacy json")
        );
        assert_eq!(coord.pair(), None, "first item is a ring array, not a pair");
        let point: GeoCoord = serde_json::from_str("[32, 34.5]").expect("point");
        assert_eq!(point.pair(), Some([32.0, 34.5]));
        assert_eq!(
            serde_json::to_string(&point).expect("point json"),
            serde_json::to_string(&serde_json::from_str::<Value>("[32, 34.5]").unwrap()).unwrap()
        );
    }

    #[test]
    fn geo_coord_rejects_objects_so_the_builder_can_fall_back() {
        let parsed: Result<GeoCoord, _> = serde_json::from_str(r#"[{"lat": 1}]"#);
        assert!(parsed.is_err());
        let parsed: Value = serde_json::from_str(r#"[{"lat": 1}]"#).expect("valid json value");
        assert!(parsed.is_array());
    }

    #[test]
    fn bounds_serialize_like_bounds_as_value() {
        let incomplete = GeoBoundsView {
            left_lat: Some(1.0),
            ..GeoBoundsView::default()
        };
        assert_eq!(serde_json::to_string(&incomplete).unwrap(), "[null,null]");
        let complete = GeoBoundsView {
            left_lat: Some(32.0),
            left_long: Some(34.0),
            right_lat: Some(33.0),
            right_long: Some(35.5),
        };
        assert_eq!(
            serde_json::to_string(&complete).unwrap(),
            "[[32,34],[33,35.5]]"
        );
    }

    #[test]
    fn tooltip_entry_keeps_the_two_legacy_color_orders() {
        let color_first = TooltipEntry {
            color: Some("rgb(1, 2, 3)".into()),
            text: "City: Moscow".into(),
            color_first: true,
        };
        assert_eq!(
            serde_json::to_string(&color_first).unwrap(),
            r#"{"color":"rgb(1, 2, 3)","text":"City: Moscow"}"#
        );
        let color_last = TooltipEntry {
            color: Some("rgb(1, 2, 3)".into()),
            text: "City: Moscow".into(),
            color_first: false,
        };
        assert_eq!(
            serde_json::to_string(&color_last).unwrap(),
            r#"{"text":"City: Moscow","color":"rgb(1, 2, 3)"}"#
        );
        let plain = TooltipEntry {
            color: None,
            text: "x".into(),
            color_first: false,
        };
        assert_eq!(serde_json::to_string(&plain).unwrap(), r#"{"text":"x"}"#);
    }
}
