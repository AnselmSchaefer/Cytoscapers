//! Compiled Cytoscape.js-compatible stylesheet parser, dependency analyzer,
//! and bulk column evaluator.
//!
//! Parses selectors (`node`, `edge`, `*`, `.class`, `[field]`, `[field < 0.3]`,
//! `[field = "x"]`, etc.) and declarations (`background-color`, `line-color`,
//! `opacity`, `width`, `height`) including `data(field)` and
//! `mapData(field, lo, hi, out_lo, out_hi)`. Returns line/column diagnostics
//! via [`StyleError`] for unsupported syntax without panicking.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::geometry::{ArrowShape, CurveStyle, NodeShape};
use crate::graph::GraphRead;
use crate::id::{EdgeId, NodeId};
use crate::style::{js_round, map_color_rgb};
use crate::value::Value;

/// Default node fill colour when no rule sets `background-color` (`#999999`).
pub const DEFAULT_NODE_COLOR: u32 = 0x999999;
/// Default edge stroke colour when no rule sets `line-color` (`#b4b4b4`).
pub const DEFAULT_EDGE_COLOR: u32 = 0xb4b4b4;
/// Default node diameter (`width` and `height`) in model units.
pub const DEFAULT_NODE_SIZE: f64 = 8.0;
/// Default edge line width in model units.
pub const DEFAULT_EDGE_WIDTH: f64 = 1.0;
/// Default label font size in CSS pixels.
pub const DEFAULT_FONT_SIZE: f64 = 12.0;
/// Default label text colour (`#1d1d1f`).
pub const DEFAULT_TEXT_COLOR: u32 = 0x1d1d1f;

/// Diagnostic returned when parsing unsupported or malformed stylesheet syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleError {
    /// 1-based line number where the syntax error occurred.
    pub line: usize,
    /// 1-based column number (byte offset within line) where the error occurred.
    pub column: usize,
    /// Human-readable explanation of the unsupported or invalid construct.
    pub message: String,
}

impl fmt::Display for StyleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "stylesheet error at {}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for StyleError {}

/// Resolved visual properties for a single node.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedNodeStyle {
    /// Fill colour as `0x00RRGGBB`.
    pub background_color: u32,
    /// Opacity in `0.0..=1.0`.
    pub opacity: f64,
    /// Node width in model units.
    pub width: f64,
    /// Node height in model units.
    pub height: f64,
    /// Node shape variant.
    pub shape: NodeShape,
    /// Draw-order `z-index`.
    pub z_index: i32,
    /// Optional resolved text label.
    pub label: Option<String>,
    /// Label font size in CSS pixels.
    pub font_size: f64,
    /// Label text colour as `0x00RRGGBB`.
    pub text_color: u32,
}

impl Default for ResolvedNodeStyle {
    fn default() -> Self {
        Self {
            background_color: DEFAULT_NODE_COLOR,
            opacity: 1.0,
            width: DEFAULT_NODE_SIZE,
            height: DEFAULT_NODE_SIZE,
            shape: NodeShape::Ellipse,
            z_index: 0,
            label: None,
            font_size: DEFAULT_FONT_SIZE,
            text_color: DEFAULT_TEXT_COLOR,
        }
    }
}

impl ResolvedNodeStyle {
    /// Formats `background_color` as Cytoscape.js's `rgba(r, g, b, 1)` string.
    pub fn background_color_rgba_string(&self) -> String {
        let r = (self.background_color >> 16) & 0xff;
        let g = (self.background_color >> 8) & 0xff;
        let b = self.background_color & 0xff;
        format!("rgba({r}, {g}, {b}, 1)")
    }
}

/// Resolved visual properties for a single edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedEdgeStyle {
    /// Stroke colour as `0x00RRGGBB`.
    pub line_color: u32,
    /// Opacity in `0.0..=1.0`.
    pub opacity: f64,
    /// Edge width in model units.
    pub width: f64,
    /// Draw-order `z-index`.
    pub z_index: i32,
    /// Edge routing policy (`straight` or `bezier`).
    pub curve_style: CurveStyle,
    /// Target endpoint arrowhead shape.
    pub target_arrow_shape: ArrowShape,
    /// Source endpoint arrowhead shape.
    pub source_arrow_shape: ArrowShape,
}

impl Default for ResolvedEdgeStyle {
    fn default() -> Self {
        Self {
            line_color: DEFAULT_EDGE_COLOR,
            opacity: 1.0,
            width: DEFAULT_EDGE_WIDTH,
            z_index: 0,
            curve_style: CurveStyle::Straight,
            target_arrow_shape: ArrowShape::None,
            source_arrow_shape: ArrowShape::None,
        }
    }
}

/// Property and class dependencies extracted at stylesheet compile time.
///
/// Separates paint dependencies from geometry dependencies and nodes from edges
/// so views only recompute and invalidate what a mutation can actually affect.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StyleDependencies {
    /// Node data keys that affect node paint (`background-color`, `opacity`) or node selectors.
    pub node_paint_data: BTreeSet<String>,
    /// Node classes that affect node paint.
    pub node_paint_classes: BTreeSet<String>,
    /// Node data keys that affect node geometry (`width`, `height`).
    pub node_geometry_data: BTreeSet<String>,
    /// Node classes that affect node geometry.
    pub node_geometry_classes: BTreeSet<String>,
    /// Edge data keys that affect edge paint (`line-color`, `opacity`) or edge selectors.
    pub edge_paint_data: BTreeSet<String>,
    /// Edge classes that affect edge paint.
    pub edge_paint_classes: BTreeSet<String>,
    /// Edge data keys that affect edge geometry (`width`).
    pub edge_geometry_data: BTreeSet<String>,
    /// Edge classes that affect edge geometry.
    pub edge_geometry_classes: BTreeSet<String>,
}

impl StyleDependencies {
    /// Returns `true` if changing `class` can affect edge paint or edge geometry.
    pub fn class_affects_edges(&self, class: &str) -> bool {
        self.edge_paint_classes.contains(class) || self.edge_geometry_classes.contains(class)
    }

    /// Returns `true` if changing `class` can affect node geometry (`width`/`height`).
    pub fn class_affects_node_geometry(&self, class: &str) -> bool {
        self.node_geometry_classes.contains(class)
    }

    /// Returns `true` if changing `key` can affect node geometry (`width`/`height`).
    pub fn data_affects_node_geometry(&self, key: &str) -> bool {
        self.node_geometry_data.contains(key)
    }

    /// Returns `true` if changing `key` can affect edge paint or edge geometry.
    pub fn data_affects_edges(&self, key: &str) -> bool {
        self.edge_paint_data.contains(key) || self.edge_geometry_data.contains(key)
    }
}

/// Evaluation and invalidation counters tracked per scene.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StyleStats {
    /// Number of node style evaluation passes.
    pub node_evals: u64,
    /// Number of edge style evaluation passes.
    pub edge_evals: u64,
    /// Number of updates that changed node or edge geometry (invalidating hit grid & edges).
    pub geometry_invalidations: u64,
    /// Number of updates that changed paint only without invalidating geometry.
    pub paint_only_updates: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetKind {
    Any,
    Node,
    Edge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CmpOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AttrValue {
    Number(f64),
    String(String),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AttrPredicate {
    Present(String),
    Missing(String),
    Compare {
        field: String,
        op: CmpOp,
        rhs: AttrValue,
    },
}

impl AttrPredicate {
    fn field(&self) -> &str {
        match self {
            AttrPredicate::Present(f)
            | AttrPredicate::Missing(f)
            | AttrPredicate::Compare { field: f, .. } => f.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Selector {
    pub(crate) target: TargetKind,
    pub(crate) classes: Vec<String>,
    pub(crate) attrs: Vec<AttrPredicate>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ColorExpr {
    Literal(u32),
    Data(String),
    MapData {
        field: String,
        lo: f64,
        hi: f64,
        c1: [f64; 3],
        c2: [f64; 3],
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NumberExpr {
    Literal(f64),
    Data(String),
    MapData {
        field: String,
        lo: f64,
        hi: f64,
        out_lo: f64,
        out_hi: f64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TextExpr {
    Literal(String),
    Data(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Declaration {
    BackgroundColor(ColorExpr),
    LineColor(ColorExpr),
    Opacity(NumberExpr),
    Width(NumberExpr),
    Height(NumberExpr),
    Shape(NodeShape),
    TargetArrowShape(ArrowShape),
    SourceArrowShape(ArrowShape),
    CurveStyle(CurveStyle),
    Label(TextExpr),
    FontSize(NumberExpr),
    TextColor(ColorExpr),
    ZIndex(i32),
}

impl Declaration {
    fn is_geometry(&self) -> bool {
        matches!(
            self,
            Declaration::Width(_)
                | Declaration::Height(_)
                | Declaration::Shape(_)
                | Declaration::TargetArrowShape(_)
                | Declaration::SourceArrowShape(_)
                | Declaration::CurveStyle(_)
                | Declaration::ZIndex(_)
        )
    }

    pub(crate) fn applies_to_nodes(&self) -> bool {
        matches!(
            self,
            Declaration::BackgroundColor(_)
                | Declaration::Opacity(_)
                | Declaration::Width(_)
                | Declaration::Height(_)
                | Declaration::Shape(_)
                | Declaration::Label(_)
                | Declaration::FontSize(_)
                | Declaration::TextColor(_)
                | Declaration::ZIndex(_)
        )
    }

    pub(crate) fn applies_to_edges(&self) -> bool {
        matches!(
            self,
            Declaration::LineColor(_)
                | Declaration::Opacity(_)
                | Declaration::Width(_)
                | Declaration::TargetArrowShape(_)
                | Declaration::SourceArrowShape(_)
                | Declaration::CurveStyle(_)
                | Declaration::ZIndex(_)
        )
    }

    fn referenced_data_field(&self) -> Option<&str> {
        match self {
            Declaration::BackgroundColor(ColorExpr::Data(k))
            | Declaration::BackgroundColor(ColorExpr::MapData { field: k, .. })
            | Declaration::LineColor(ColorExpr::Data(k))
            | Declaration::LineColor(ColorExpr::MapData { field: k, .. })
            | Declaration::TextColor(ColorExpr::Data(k))
            | Declaration::TextColor(ColorExpr::MapData { field: k, .. })
            | Declaration::Opacity(NumberExpr::Data(k))
            | Declaration::Opacity(NumberExpr::MapData { field: k, .. })
            | Declaration::Width(NumberExpr::Data(k))
            | Declaration::Width(NumberExpr::MapData { field: k, .. })
            | Declaration::Height(NumberExpr::Data(k))
            | Declaration::Height(NumberExpr::MapData { field: k, .. })
            | Declaration::FontSize(NumberExpr::Data(k))
            | Declaration::FontSize(NumberExpr::MapData { field: k, .. })
            | Declaration::Label(TextExpr::Data(k)) => Some(k.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StyleRule {
    pub(crate) selectors: Vec<Selector>,
    pub(crate) declarations: Vec<Declaration>,
}

/// Compiled Cytoscape.js stylesheet preserving exact declaration precedence
/// and precomputed paint/geometry dependencies.
///
/// # Example
/// ```
/// use cytoscapers::{Graph, Stylesheet};
///
/// let sheet = Stylesheet::parse(r#"
///   node { background-color: mapData(score, 0, 1, #2b83ba, #d7191c); }
///   .dim { opacity: 0.15; }
///   .faded { opacity: 0.12; }
/// "#)?;
///
/// let g = Graph::from_elements_json_str(r#"[
///   { "data": { "id": "a", "score": 0.25 }, "classes": "dim faded" }
/// ]"#)?;
/// let view = g.read();
/// let a = view.node_by_id("a").unwrap();
/// let resolved = sheet.resolve_node(view, a)?;
/// assert_eq!(resolved.background_color_rgba_string(), "rgba(86, 105, 147, 1)");
/// assert_eq!(resolved.opacity, 0.12);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Stylesheet {
    pub(crate) rules: Vec<StyleRule>,
    dependencies: StyleDependencies,
}

impl Stylesheet {
    /// Parses a CSS-like Cytoscape.js stylesheet into a compiled [`Stylesheet`].
    pub fn parse(source: &str) -> Result<Self, StyleError> {
        let mut parser = Parser::new(source);
        let rules = parser.parse_stylesheet()?;
        let dependencies = compute_dependencies(&rules);
        Ok(Self {
            rules,
            dependencies,
        })
    }

    /// Returns the default explorer stylesheet parsed through [`Stylesheet::parse`]
    /// (zero hard-coded class precedence).
    pub fn explorer_default() -> Self {
        Self::parse(
            r#"
            node {
              width: 8;
              height: 8;
              background-color: mapData(score, 0, 1, #2b83ba, #d7191c);
            }
            edge {
              width: 1;
              line-color: #b4b4b4;
            }
            node.dim { opacity: 0.15; }
            .faded { opacity: 0.12; }
            node.hops {
              background-color: mapData(hops, 0, 8, #1c4f8c, #c6dbef);
            }
            "#,
        )
        .expect("built-in explorer stylesheet is valid")
    }

    /// Number of parsed rule blocks.
    #[inline]
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Returns the precomputed dependency summary for this stylesheet.
    #[inline]
    pub const fn dependencies(&self) -> &StyleDependencies {
        &self.dependencies
    }

    /// Resolves the final visual properties for a single live `node` in declaration order.
    pub fn resolve_node(
        &self,
        view: GraphRead<'_>,
        node: NodeId,
    ) -> Result<ResolvedNodeStyle, crate::error::GraphError> {
        let row = view.node_row(node)?;
        let data = view.node_data(node)?;
        let mut out = ResolvedNodeStyle::default();
        for rule in &self.rules {
            let matched = rule.selectors.iter().any(|sel| {
                if sel.target == TargetKind::Edge {
                    return false;
                }
                if !sel
                    .classes
                    .iter()
                    .all(|c| view.has_class(node, c).unwrap_or(false))
                {
                    return false;
                }
                sel.attrs
                    .iter()
                    .all(|pred| match_attr_node(pred, view, row, data))
            });
            if !matched {
                continue;
            }
            for decl in &rule.declarations {
                match decl {
                    Declaration::BackgroundColor(expr) => {
                        if let Some(c) = eval_color_node(expr, view, row, data) {
                            out.background_color = c;
                        }
                    }
                    Declaration::Opacity(expr) => {
                        if let Some(v) = eval_number_node(expr, view, row, data) {
                            out.opacity = v.clamp(0.0, 1.0);
                        }
                    }
                    Declaration::Width(expr) => {
                        if let Some(v) = eval_number_node(expr, view, row, data)
                            && v > 0.0
                        {
                            out.width = v;
                        }
                    }
                    Declaration::Height(expr) => {
                        if let Some(v) = eval_number_node(expr, view, row, data)
                            && v > 0.0
                        {
                            out.height = v;
                        }
                    }
                    Declaration::Shape(shape) => {
                        out.shape = *shape;
                    }
                    Declaration::ZIndex(z) => {
                        out.z_index = *z;
                    }
                    Declaration::Label(expr) => {
                        out.label = eval_text_node(expr, view, row, data);
                    }
                    Declaration::FontSize(expr) => {
                        if let Some(v) = eval_number_node(expr, view, row, data)
                            && v > 0.0
                        {
                            out.font_size = v;
                        }
                    }
                    Declaration::TextColor(expr) => {
                        if let Some(c) = eval_color_node(expr, view, row, data) {
                            out.text_color = c;
                        }
                    }
                    Declaration::LineColor(_)
                    | Declaration::TargetArrowShape(_)
                    | Declaration::SourceArrowShape(_)
                    | Declaration::CurveStyle(_) => {}
                }
            }
        }
        Ok(out)
    }

    /// Resolves the final visual properties for a single live `edge` in declaration order.
    pub fn resolve_edge(
        &self,
        view: GraphRead<'_>,
        edge: EdgeId,
    ) -> Result<ResolvedEdgeStyle, crate::error::GraphError> {
        let row = view.edge_row(edge)?;
        let data = view.edge_data(edge)?;
        let mut out = ResolvedEdgeStyle::default();
        for rule in &self.rules {
            let matched = rule.selectors.iter().any(|sel| {
                if sel.target == TargetKind::Node {
                    return false;
                }
                if !sel
                    .classes
                    .iter()
                    .all(|c| view.has_class(edge, c).unwrap_or(false))
                {
                    return false;
                }
                sel.attrs
                    .iter()
                    .all(|pred| match_attr_edge(pred, view, row, data))
            });
            if !matched {
                continue;
            }
            for decl in &rule.declarations {
                match decl {
                    Declaration::LineColor(expr) => {
                        if let Some(c) = eval_color_edge(expr, view, row, data) {
                            out.line_color = c;
                        }
                    }
                    Declaration::Opacity(expr) => {
                        if let Some(v) = eval_number_edge(expr, view, row, data) {
                            out.opacity = v.clamp(0.0, 1.0);
                        }
                    }
                    Declaration::Width(expr) => {
                        if let Some(v) = eval_number_edge(expr, view, row, data)
                            && v > 0.0
                        {
                            out.width = v;
                        }
                    }
                    Declaration::ZIndex(z) => {
                        out.z_index = *z;
                    }
                    Declaration::CurveStyle(cs) => {
                        out.curve_style = *cs;
                    }
                    Declaration::TargetArrowShape(a) => {
                        out.target_arrow_shape = *a;
                    }
                    Declaration::SourceArrowShape(a) => {
                        out.source_arrow_shape = *a;
                    }
                    Declaration::BackgroundColor(_)
                    | Declaration::Height(_)
                    | Declaration::Shape(_)
                    | Declaration::Label(_)
                    | Declaration::FontSize(_)
                    | Declaration::TextColor(_) => {}
                }
            }
        }
        Ok(out)
    }
}

fn compute_dependencies(rules: &[StyleRule]) -> StyleDependencies {
    let mut deps = StyleDependencies::default();
    for rule in rules {
        let has_node_paint = rule
            .declarations
            .iter()
            .any(|d| d.applies_to_nodes() && !d.is_geometry());
        let has_node_geom = rule
            .declarations
            .iter()
            .any(|d| d.applies_to_nodes() && d.is_geometry());
        let has_edge_paint = rule
            .declarations
            .iter()
            .any(|d| d.applies_to_edges() && !d.is_geometry());
        let has_edge_geom = rule
            .declarations
            .iter()
            .any(|d| d.applies_to_edges() && d.is_geometry());

        for sel in &rule.selectors {
            let matches_node = sel.target != TargetKind::Edge;
            let matches_edge = sel.target != TargetKind::Node;

            if matches_node {
                for cls in &sel.classes {
                    if has_node_paint {
                        deps.node_paint_classes.insert(cls.clone());
                    }
                    if has_node_geom {
                        deps.node_geometry_classes.insert(cls.clone());
                    }
                }
                for attr in &sel.attrs {
                    if has_node_paint {
                        deps.node_paint_data.insert(attr.field().to_owned());
                    }
                    if has_node_geom {
                        deps.node_geometry_data.insert(attr.field().to_owned());
                    }
                }
                for decl in &rule.declarations {
                    if let Some(field) = decl.referenced_data_field()
                        && decl.applies_to_nodes()
                    {
                        if decl.is_geometry() {
                            deps.node_geometry_data.insert(field.to_owned());
                        } else {
                            deps.node_paint_data.insert(field.to_owned());
                        }
                    }
                }
            }
            if matches_edge {
                for cls in &sel.classes {
                    if has_edge_paint {
                        deps.edge_paint_classes.insert(cls.clone());
                    }
                    if has_edge_geom {
                        deps.edge_geometry_classes.insert(cls.clone());
                    }
                }
                for attr in &sel.attrs {
                    if has_edge_paint {
                        deps.edge_paint_data.insert(attr.field().to_owned());
                    }
                    if has_edge_geom {
                        deps.edge_geometry_data.insert(attr.field().to_owned());
                    }
                }
                for decl in &rule.declarations {
                    if let Some(field) = decl.referenced_data_field()
                        && decl.applies_to_edges()
                    {
                        if decl.is_geometry() {
                            deps.edge_geometry_data.insert(field.to_owned());
                        } else {
                            deps.edge_paint_data.insert(field.to_owned());
                        }
                    }
                }
            }
        }
    }
    deps
}

// ---------- Value evaluation helpers ----------

pub(crate) fn lookup_node_text(
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
    field: &str,
) -> Option<String> {
    if let Some(val) = data.get(field) {
        return match val {
            Value::Null => None,
            Value::String(s) => (!s.is_empty()).then(|| s.clone()),
            Value::Bool(b) => Some(b.to_string()),
            Value::Int(i) => Some(i.to_string()),
            Value::Float(f) => Some(format!("{f}")),
            _ => None,
        };
    }
    if field == "id" {
        let id = view.node_external_id_row(row);
        return (!id.is_empty()).then(|| id.to_owned());
    }
    None
}

pub(crate) fn eval_text_node(
    expr: &TextExpr,
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
) -> Option<String> {
    match expr {
        TextExpr::Literal(s) => (!s.is_empty()).then(|| s.clone()),
        TextExpr::Data(field) => lookup_node_text(view, row, data, field),
    }
}

pub(crate) fn lookup_node_f64(
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
    field: &str,
) -> Option<f64> {
    if let Some(col) = view.f64_column(field) {
        return col.get(row).copied();
    }
    if let Some(col) = view.u32_column(field) {
        return col.get(row).map(|&v| f64::from(v));
    }
    if let Some(col) = view.i64_column(field) {
        return col.get(row).map(|&v| v as f64);
    }
    data.get(field)?.as_f64()
}

fn lookup_edge_f64(
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
    field: &str,
) -> Option<f64> {
    if let Some(col) = view.edge_f64_column(field) {
        return col.get(row).copied();
    }
    data.get(field)?.as_f64()
}

pub(crate) fn eval_map_number(v: f64, lo: f64, hi: f64, out_lo: f64, out_hi: f64) -> f64 {
    if !v.is_finite() {
        return if v.is_sign_positive() { out_hi } else { out_lo };
    }
    let p = if (hi - lo).abs() <= f64::EPSILON {
        if v <= lo { 0.0 } else { 1.0 }
    } else {
        ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
    };
    out_lo + (out_hi - out_lo) * p
}

pub(crate) fn eval_map_color(v: f64, lo: f64, hi: f64, c1: [f64; 3], c2: [f64; 3]) -> u32 {
    if !v.is_finite() {
        let c = if v.is_sign_positive() { c2 } else { c1 };
        return (js_round(c[0]) << 16) | (js_round(c[1]) << 8) | js_round(c[2]);
    }
    if (hi - lo).abs() <= f64::EPSILON {
        let c = if v <= lo { c1 } else { c2 };
        return (js_round(c[0]) << 16) | (js_round(c[1]) << 8) | js_round(c[2]);
    }
    map_color_rgb(v, lo, hi, c1, c2)
}

fn eval_color_node(
    expr: &ColorExpr,
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
) -> Option<u32> {
    match expr {
        ColorExpr::Literal(c) => Some(*c),
        ColorExpr::Data(field) => parse_color_literal(data.get(field)?.as_str()?),
        ColorExpr::MapData {
            field,
            lo,
            hi,
            c1,
            c2,
        } => {
            let v = lookup_node_f64(view, row, data, field)?;
            Some(eval_map_color(v, *lo, *hi, *c1, *c2))
        }
    }
}

fn eval_color_edge(
    expr: &ColorExpr,
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
) -> Option<u32> {
    match expr {
        ColorExpr::Literal(c) => Some(*c),
        ColorExpr::Data(field) => parse_color_literal(data.get(field)?.as_str()?),
        ColorExpr::MapData {
            field,
            lo,
            hi,
            c1,
            c2,
        } => {
            let v = lookup_edge_f64(view, row, data, field)?;
            Some(eval_map_color(v, *lo, *hi, *c1, *c2))
        }
    }
}

fn eval_number_node(
    expr: &NumberExpr,
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
) -> Option<f64> {
    match expr {
        NumberExpr::Literal(v) => Some(*v),
        NumberExpr::Data(field) => lookup_node_f64(view, row, data, field),
        NumberExpr::MapData {
            field,
            lo,
            hi,
            out_lo,
            out_hi,
        } => {
            let v = lookup_node_f64(view, row, data, field)?;
            Some(eval_map_number(v, *lo, *hi, *out_lo, *out_hi))
        }
    }
}

fn eval_number_edge(
    expr: &NumberExpr,
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
) -> Option<f64> {
    match expr {
        NumberExpr::Literal(v) => Some(*v),
        NumberExpr::Data(field) => lookup_edge_f64(view, row, data, field),
        NumberExpr::MapData {
            field,
            lo,
            hi,
            out_lo,
            out_hi,
        } => {
            let v = lookup_edge_f64(view, row, data, field)?;
            Some(eval_map_number(v, *lo, *hi, *out_lo, *out_hi))
        }
    }
}

pub(crate) fn compare_f64(lhs: f64, op: CmpOp, rhs: f64) -> bool {
    match op {
        CmpOp::Lt => lhs < rhs,
        CmpOp::Le => lhs <= rhs,
        CmpOp::Gt => lhs > rhs,
        CmpOp::Ge => lhs >= rhs,
        CmpOp::Eq => (lhs - rhs).abs() == 0.0,
        CmpOp::Ne => (lhs - rhs).abs() != 0.0,
    }
}

pub(crate) fn match_attr_node(
    pred: &AttrPredicate,
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
) -> bool {
    match pred {
        AttrPredicate::Present(f) => {
            lookup_node_f64(view, row, data, f).is_some()
                || data.get(f).is_some_and(|v| !v.is_null())
        }
        AttrPredicate::Missing(f) => {
            lookup_node_f64(view, row, data, f).is_none()
                && data.get(f).is_none_or(Value::is_null)
        }
        AttrPredicate::Compare { field, op, rhs } => match rhs {
            AttrValue::Number(n) => {
                lookup_node_f64(view, row, data, field).is_some_and(|lhs| compare_f64(lhs, *op, *n))
            }
            AttrValue::String(s) => match (data.get(field).and_then(Value::as_str), op) {
                (Some(lhs), CmpOp::Eq) => lhs == s,
                (Some(lhs), CmpOp::Ne) => lhs != s,
                (None, CmpOp::Ne) => true,
                _ => false,
            },
            AttrValue::Bool(b) => match (data.get(field).and_then(Value::as_bool), op) {
                (Some(lhs), CmpOp::Eq) => lhs == *b,
                (Some(lhs), CmpOp::Ne) => lhs != *b,
                (None, CmpOp::Ne) => true,
                _ => false,
            },
        },
    }
}

pub(crate) fn match_attr_edge(
    pred: &AttrPredicate,
    view: GraphRead<'_>,
    row: usize,
    data: &BTreeMap<String, Value>,
) -> bool {
    match pred {
        AttrPredicate::Present(f) => {
            lookup_edge_f64(view, row, data, f).is_some()
                || data.get(f).is_some_and(|v| !v.is_null())
        }
        AttrPredicate::Missing(f) => {
            lookup_edge_f64(view, row, data, f).is_none()
                && data.get(f).is_none_or(Value::is_null)
        }
        AttrPredicate::Compare { field, op, rhs } => match rhs {
            AttrValue::Number(n) => {
                lookup_edge_f64(view, row, data, field).is_some_and(|lhs| compare_f64(lhs, *op, *n))
            }
            AttrValue::String(s) => match (data.get(field).and_then(Value::as_str), op) {
                (Some(lhs), CmpOp::Eq) => lhs == s,
                (Some(lhs), CmpOp::Ne) => lhs != s,
                (None, CmpOp::Ne) => true,
                _ => false,
            },
            AttrValue::Bool(b) => match (data.get(field).and_then(Value::as_bool), op) {
                (Some(lhs), CmpOp::Eq) => lhs == *b,
                (Some(lhs), CmpOp::Ne) => lhs != *b,
                (None, CmpOp::Ne) => true,
                _ => false,
            },
        },
    }
}

// ---------- Parser ----------

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn line_col(&self, byte_pos: usize) -> (usize, usize) {
        let mut line = 1usize;
        let mut col = 1usize;
        for b in self.src.as_bytes()[..byte_pos.min(self.src.len())].iter() {
            if *b == b'\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    fn err_at(&self, byte_pos: usize, message: impl Into<String>) -> StyleError {
        let (line, column) = self.line_col(byte_pos);
        StyleError {
            line,
            column,
            message: message.into(),
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), StyleError> {
        loop {
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.rest().starts_with("/*") {
                let start = self.pos;
                self.pos += 2;
                if let Some(end) = self.rest().find("*/") {
                    self.pos += end + 2;
                } else {
                    return Err(self.err_at(start, "unterminated block comment"));
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    fn parse_stylesheet(&mut self) -> Result<Vec<StyleRule>, StyleError> {
        let mut rules = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            if self.pos >= self.src.len() {
                break;
            }
            rules.push(self.parse_rule()?);
        }
        Ok(rules)
    }

    fn parse_rule(&mut self) -> Result<StyleRule, StyleError> {
        let selectors = self.parse_selector_list()?;
        self.skip_ws_and_comments()?;
        if self.peek() != Some(b'{') {
            return Err(self.err_at(self.pos, "expected '{' to start rule declarations"));
        }
        self.pos += 1;
        let declarations = self.parse_declarations()?;
        Ok(StyleRule {
            selectors,
            declarations,
        })
    }

    fn parse_selector_list(&mut self) -> Result<Vec<Selector>, StyleError> {
        let mut list = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            list.push(self.parse_single_selector()?);
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'{') => break,
                Some(other) => {
                    return Err(self.err_at(
                        self.pos,
                        format!(
                            "unsupported selector syntax near '{}': combinators and extra selector tokens are not supported",
                            other as char
                        ),
                    ));
                }
                None => return Err(self.err_at(self.pos, "unexpected end of input in selector")),
            }
        }
        Ok(list)
    }

    fn parse_single_selector(&mut self) -> Result<Selector, StyleError> {
        let start = self.pos;
        let mut target = TargetKind::Any;
        let mut classes = Vec::new();
        let mut attrs = Vec::new();
        let mut parsed_any = false;

        if let Some(b) = self.peek() {
            if b == b'*' {
                self.pos += 1;
                parsed_any = true;
            } else if b.is_ascii_alphabetic() {
                let ident_start = self.pos;
                let ident = self.read_ident();
                target = match ident {
                    "node" => TargetKind::Node,
                    "edge" => TargetKind::Edge,
                    other => {
                        return Err(self.err_at(
                            ident_start,
                            format!("unsupported element selector '{other}' (expected 'node', 'edge', or '*')"),
                        ));
                    }
                };
                parsed_any = true;
            }
        }

        while let Some(b) = self.peek() {
            match b {
                b'.' => {
                    self.pos += 1;
                    let c_start = self.pos;
                    let cls = self.read_ident();
                    if cls.is_empty() {
                        return Err(self.err_at(c_start, "expected class name after '.'"));
                    }
                    classes.push(cls.to_owned());
                    parsed_any = true;
                }
                b'[' => {
                    attrs.push(self.parse_attr_predicate()?);
                    parsed_any = true;
                }
                b':' => {
                    return Err(self.err_at(
                        self.pos,
                        "unsupported pseudo-class/state selector ':' (use classes or data predicates in M3)",
                    ));
                }
                b'#' => {
                    return Err(self.err_at(
                        self.pos,
                        "unsupported '#id' selector (use [id = \"...\"] or class selectors)",
                    ));
                }
                b'>' | b'+' | b'~' => {
                    return Err(self.err_at(
                        self.pos,
                        format!("unsupported selector combinator '{}'", b as char),
                    ));
                }
                b',' | b'{' => break,
                x if x.is_ascii_whitespace() => break,
                other => {
                    return Err(self.err_at(
                        self.pos,
                        format!("unexpected character '{}' in selector", other as char),
                    ));
                }
            }
        }

        if !parsed_any {
            return Err(self.err_at(start, "empty selector"));
        }

        Ok(Selector {
            target,
            classes,
            attrs,
        })
    }

    fn parse_attr_predicate(&mut self) -> Result<AttrPredicate, StyleError> {
        let open = self.pos;
        debug_assert_eq!(self.peek(), Some(b'['));
        self.pos += 1;
        self.skip_ws_and_comments()?;

        let negated_missing = if self.peek() == Some(b'^') {
            self.pos += 1;
            self.skip_ws_and_comments()?;
            true
        } else {
            false
        };

        let field_start = self.pos;
        let field = self.read_ident();
        if field.is_empty() {
            return Err(self.err_at(field_start, "expected attribute name inside '[...]'"));
        }
        let field = field.to_owned();
        self.skip_ws_and_comments()?;

        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(if negated_missing {
                AttrPredicate::Missing(field)
            } else {
                AttrPredicate::Present(field)
            });
        }
        if negated_missing {
            return Err(self.err_at(open, "'[^field]' cannot be combined with a comparison operator"));
        }

        let op_start = self.pos;
        let op = if self.rest().starts_with("<=") {
            self.pos += 2;
            CmpOp::Le
        } else if self.rest().starts_with(">=") {
            self.pos += 2;
            CmpOp::Ge
        } else if self.rest().starts_with("!=") {
            self.pos += 2;
            CmpOp::Ne
        } else if self.rest().starts_with("==") {
            self.pos += 2;
            CmpOp::Eq
        } else if self.peek() == Some(b'<') {
            self.pos += 1;
            CmpOp::Lt
        } else if self.peek() == Some(b'>') {
            self.pos += 1;
            CmpOp::Gt
        } else if self.peek() == Some(b'=') {
            self.pos += 1;
            CmpOp::Eq
        } else {
            return Err(self.err_at(
                op_start,
                "unsupported attribute operator (expected <, <=, >, >=, =, !=)",
            ));
        };

        self.skip_ws_and_comments()?;
        let val_start = self.pos;
        let rhs = match self.peek() {
            Some(b'"') | Some(b'\'') => AttrValue::String(self.parse_quoted_string()?),
            Some(_) => {
                let raw = self.read_until_ws_or(b']');
                if raw == "true" {
                    AttrValue::Bool(true)
                } else if raw == "false" {
                    AttrValue::Bool(false)
                } else if let Ok(num) = raw.parse::<f64>()
                    && num.is_finite()
                {
                    AttrValue::Number(num)
                } else {
                    return Err(self.err_at(
                        val_start,
                        format!("invalid attribute comparison value '{raw}'"),
                    ));
                }
            }
            None => return Err(self.err_at(open, "unterminated attribute predicate '['")),
        };

        self.skip_ws_and_comments()?;
        if self.peek() != Some(b']') {
            return Err(self.err_at(self.pos, "expected ']' to close attribute predicate"));
        }
        self.pos += 1;

        Ok(AttrPredicate::Compare { field, op, rhs })
    }

    fn parse_declarations(&mut self) -> Result<Vec<Declaration>, StyleError> {
        let mut decls = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                Some(b';') => {
                    self.pos += 1;
                    continue;
                }
                None => return Err(self.err_at(self.pos, "unterminated rule block (missing '}')")),
                Some(_) => {}
            }

            let prop_start = self.pos;
            let prop = self.read_ident();
            if prop.is_empty() {
                return Err(self.err_at(prop_start, "expected style property name"));
            }
            self.skip_ws_and_comments()?;
            if self.peek() != Some(b':') {
                return Err(self.err_at(self.pos, format!("expected ':' after property '{prop}'")));
            }
            self.pos += 1;
            self.skip_ws_and_comments()?;

            let val_start = self.pos;
            let raw_val = self.read_declaration_value()?;
            let trimmed = raw_val.trim();
            if trimmed.is_empty() {
                return Err(self.err_at(val_start, format!("empty value for property '{prop}'")));
            }

            let decl = match prop {
                "background-color" => {
                    Declaration::BackgroundColor(self.parse_color_expr(trimmed, val_start)?)
                }
                "line-color" => Declaration::LineColor(self.parse_color_expr(trimmed, val_start)?),
                "opacity" => Declaration::Opacity(self.parse_number_expr(trimmed, val_start)?),
                "width" => Declaration::Width(self.parse_number_expr(trimmed, val_start)?),
                "height" => Declaration::Height(self.parse_number_expr(trimmed, val_start)?),
                "shape" => Declaration::Shape(self.parse_node_shape(trimmed, val_start)?),
                "target-arrow-shape" => {
                    Declaration::TargetArrowShape(self.parse_arrow_shape(trimmed, val_start)?)
                }
                "source-arrow-shape" => {
                    Declaration::SourceArrowShape(self.parse_arrow_shape(trimmed, val_start)?)
                }
                "curve-style" => {
                    Declaration::CurveStyle(self.parse_curve_style(trimmed, val_start)?)
                }
                "label" => Declaration::Label(self.parse_text_expr(trimmed, val_start)?),
                "font-size" => Declaration::FontSize(self.parse_number_expr(trimmed, val_start)?),
                "color" => Declaration::TextColor(self.parse_color_expr(trimmed, val_start)?),
                "z-index" => {
                    let z = trimmed.parse::<i32>().map_err(|_| {
                        self.err_at(val_start, format!("invalid integer z-index '{trimmed}'"))
                    })?;
                    Declaration::ZIndex(z)
                }
                other => {
                    return Err(self.err_at(
                        prop_start,
                        format!(
                            "unsupported style property '{other}' (supported: background-color, line-color, opacity, width, height, shape, target-arrow-shape, source-arrow-shape, curve-style, label, font-size, color, z-index)"
                        ),
                    ));
                }
            };
            decls.push(decl);
        }
        Ok(decls)
    }

    fn read_declaration_value(&mut self) -> Result<&'a str, StyleError> {
        let start = self.pos;
        let mut depth = 0usize;
        let mut quote: Option<u8> = None;
        while let Some(b) = self.peek() {
            if let Some(q) = quote {
                self.pos += 1;
                if b == q {
                    quote = None;
                }
                continue;
            }
            match b {
                b'"' | b'\'' => {
                    quote = Some(b);
                    self.pos += 1;
                }
                b'(' => {
                    depth += 1;
                    self.pos += 1;
                }
                b')' => {
                    if depth == 0 {
                        return Err(self.err_at(self.pos, "unmatched ')' in declaration value"));
                    }
                    depth -= 1;
                    self.pos += 1;
                }
                b';' if depth == 0 => {
                    let s = &self.src[start..self.pos];
                    self.pos += 1;
                    return Ok(s);
                }
                b'}' if depth == 0 => {
                    return Ok(&self.src[start..self.pos]);
                }
                _ => self.pos += 1,
            }
        }
        if quote.is_some() {
            return Err(self.err_at(start, "unterminated string in declaration value"));
        }
        if depth > 0 {
            return Err(self.err_at(start, "unterminated '(' in declaration value"));
        }
        Ok(&self.src[start..self.pos])
    }

    fn parse_color_expr(&self, raw: &str, err_pos: usize) -> Result<ColorExpr, StyleError> {
        if let Some(inner) = strip_call(raw, "data") {
            let field = inner.trim();
            if !is_valid_field_name(field) {
                return Err(self.err_at(err_pos, format!("invalid field name '{field}' in data()")));
            }
            return Ok(ColorExpr::Data(field.to_owned()));
        }
        if let Some(inner) = strip_call(raw, "mapData") {
            let args = split_top_level_args(inner);
            if args.len() != 5 {
                return Err(self.err_at(
                    err_pos,
                    format!("mapData() expects 5 arguments, found {}", args.len()),
                ));
            }
            let field = args[0].trim();
            if !is_valid_field_name(field) {
                return Err(self.err_at(err_pos, format!("invalid field name '{field}' in mapData()")));
            }
            let lo = parse_finite_f64(args[1].trim())
                .ok_or_else(|| self.err_at(err_pos, format!("invalid mapData lower bound '{}'", args[1].trim())))?;
            let hi = parse_finite_f64(args[2].trim())
                .ok_or_else(|| self.err_at(err_pos, format!("invalid mapData upper bound '{}'", args[2].trim())))?;
            let c1 = parse_color_literal(args[3].trim())
                .ok_or_else(|| self.err_at(err_pos, format!("invalid mapData start colour '{}'", args[3].trim())))?;
            let c2 = parse_color_literal(args[4].trim())
                .ok_or_else(|| self.err_at(err_pos, format!("invalid mapData end colour '{}'", args[4].trim())))?;
            return Ok(ColorExpr::MapData {
                field: field.to_owned(),
                lo,
                hi,
                c1: unpack_rgb_f64(c1),
                c2: unpack_rgb_f64(c2),
            });
        }
        if let Some(c) = parse_color_literal(raw) {
            return Ok(ColorExpr::Literal(c));
        }
        Err(self.err_at(err_pos, format!("invalid or unsupported colour expression '{raw}'")))
    }

    fn parse_number_expr(&self, raw: &str, err_pos: usize) -> Result<NumberExpr, StyleError> {
        if let Some(inner) = strip_call(raw, "data") {
            let field = inner.trim();
            if !is_valid_field_name(field) {
                return Err(self.err_at(err_pos, format!("invalid field name '{field}' in data()")));
            }
            return Ok(NumberExpr::Data(field.to_owned()));
        }
        if let Some(inner) = strip_call(raw, "mapData") {
            let args = split_top_level_args(inner);
            if args.len() != 5 {
                return Err(self.err_at(
                    err_pos,
                    format!("mapData() expects 5 arguments, found {}", args.len()),
                ));
            }
            let field = args[0].trim();
            if !is_valid_field_name(field) {
                return Err(self.err_at(err_pos, format!("invalid field name '{field}' in mapData()")));
            }
            let lo = parse_finite_f64(args[1].trim())
                .ok_or_else(|| self.err_at(err_pos, format!("invalid mapData lower bound '{}'", args[1].trim())))?;
            let hi = parse_finite_f64(args[2].trim())
                .ok_or_else(|| self.err_at(err_pos, format!("invalid mapData upper bound '{}'", args[2].trim())))?;
            let out_lo = parse_numeric_px_or_unitless(args[3].trim())
                .ok_or_else(|| self.err_at(err_pos, format!("invalid mapData start value '{}'", args[3].trim())))?;
            let out_hi = parse_numeric_px_or_unitless(args[4].trim())
                .ok_or_else(|| self.err_at(err_pos, format!("invalid mapData end value '{}'", args[4].trim())))?;
            return Ok(NumberExpr::MapData {
                field: field.to_owned(),
                lo,
                hi,
                out_lo,
                out_hi,
            });
        }
        if let Some(v) = parse_numeric_px_or_unitless(raw) {
            return Ok(NumberExpr::Literal(v));
        }
        Err(self.err_at(err_pos, format!("invalid or unsupported numeric expression '{raw}'")))
    }

    fn parse_node_shape(&self, raw: &str, err_pos: usize) -> Result<NodeShape, StyleError> {
        match raw.to_ascii_lowercase().as_str() {
            "ellipse" => Ok(NodeShape::Ellipse),
            "rectangle" => Ok(NodeShape::Rectangle),
            "round-rectangle" | "roundrectangle" => Ok(NodeShape::RoundRectangle),
            "diamond" => Ok(NodeShape::Diamond),
            other => Err(self.err_at(
                err_pos,
                format!(
                    "unsupported node shape '{other}' (supported: ellipse, rectangle, round-rectangle, diamond)"
                ),
            )),
        }
    }

    fn parse_arrow_shape(&self, raw: &str, err_pos: usize) -> Result<ArrowShape, StyleError> {
        match raw.to_ascii_lowercase().as_str() {
            "none" => Ok(ArrowShape::None),
            "triangle" => Ok(ArrowShape::Triangle),
            "vee" => Ok(ArrowShape::Vee),
            other => Err(self.err_at(
                err_pos,
                format!("unsupported arrow shape '{other}' (supported: none, triangle, vee)"),
            )),
        }
    }

    fn parse_curve_style(&self, raw: &str, err_pos: usize) -> Result<CurveStyle, StyleError> {
        match raw.to_ascii_lowercase().as_str() {
            "straight" => Ok(CurveStyle::Straight),
            "bezier" => Ok(CurveStyle::Bezier),
            other => Err(self.err_at(
                err_pos,
                format!("unsupported curve-style '{other}' (supported: straight, bezier)"),
            )),
        }
    }

    fn parse_text_expr(&self, raw: &str, err_pos: usize) -> Result<TextExpr, StyleError> {
        if let Some(inner) = strip_call(raw, "data") {
            let field = inner.trim();
            if !is_valid_field_name(field) {
                return Err(self.err_at(err_pos, format!("invalid field name '{field}' in data()")));
            }
            return Ok(TextExpr::Data(field.to_owned()));
        }
        if (raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2)
            || (raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2)
        {
            return Ok(TextExpr::Literal(raw[1..raw.len() - 1].to_owned()));
        }
        Ok(TextExpr::Literal(raw.to_owned()))
    }

    fn parse_quoted_string(&mut self) -> Result<String, StyleError> {
        let start = self.pos;
        let quote = self.peek().unwrap();
        self.pos += 1;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == quote {
                return Ok(out);
            }
            if b == b'\\' {
                let next = self
                    .peek()
                    .ok_or_else(|| self.err_at(start, "unterminated escape in string"))?;
                self.pos += 1;
                out.push(next as char);
            } else {
                out.push(b as char);
            }
        }
        Err(self.err_at(start, "unterminated string literal"))
    }

    fn read_ident(&mut self) -> &'a str {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        &self.src[start..self.pos]
    }

    fn read_until_ws_or(&mut self, stop: u8) -> &'a str {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() || b == stop {
                break;
            }
            self.pos += 1;
        }
        &self.src[start..self.pos]
    }
}

fn strip_call<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    let rest = raw.strip_prefix(name)?;
    let rest = rest.strip_prefix('(')?;
    rest.strip_suffix(')')
}

fn split_top_level_args(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

fn is_valid_field_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_finite_f64(s: &str) -> Option<f64> {
    let v = s.parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

fn parse_numeric_px_or_unitless(s: &str) -> Option<f64> {
    let stripped = s.strip_suffix("px").unwrap_or(s).trim();
    parse_finite_f64(stripped)
}

fn unpack_rgb_f64(rgb: u32) -> [f64; 3] {
    [
        ((rgb >> 16) & 0xff) as f64,
        ((rgb >> 8) & 0xff) as f64,
        (rgb & 0xff) as f64,
    ]
}

/// Parses hex (`#rgb`, `#rrggbb`), `rgb(r, g, b)`, `rgba(r, g, b, a)`, or basic CSS named colours.
pub(crate) fn parse_color_literal(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 {
            return u32::from_str_radix(hex, 16).ok();
        }
        if hex.len() == 3 {
            let bytes = hex.as_bytes();
            let nib = |b: u8| -> Option<u32> {
                let d = match b {
                    b'0'..=b'9' => (b - b'0') as u32,
                    b'a'..=b'f' => (b - b'a' + 10) as u32,
                    b'A'..=b'F' => (b - b'A' + 10) as u32,
                    _ => return None,
                };
                Some((d << 4) | d)
            };
            let r = nib(bytes[0])?;
            let g = nib(bytes[1])?;
            let b = nib(bytes[2])?;
            return Some((r << 16) | (g << 8) | b);
        }
        return None;
    }
    if let Some(inner) = strip_call(s, "rgb").or_else(|| strip_call(s, "rgba")) {
        let args = split_top_level_args(inner);
        if args.len() == 3 || args.len() == 4 {
            let ch = |a: &str| -> Option<u32> {
                let v = parse_finite_f64(a.trim())?;
                Some(js_round(v.clamp(0.0, 255.0)))
            };
            let r = ch(args[0])?;
            let g = ch(args[1])?;
            let b = ch(args[2])?;
            return Some((r << 16) | (g << 8) | b);
        }
        return None;
    }
    match s.to_ascii_lowercase().as_str() {
        "white" => Some(0xffffff),
        "black" => Some(0x000000),
        "red" => Some(0xff0000),
        "green" => Some(0x008000),
        "blue" => Some(0x0000ff),
        "grey" | "gray" => Some(0x808080),
        _ => None,
    }
}
