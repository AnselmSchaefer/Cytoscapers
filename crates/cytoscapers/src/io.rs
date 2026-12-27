//! Cytoscape.js Elements JSON import and export (flat array and grouped object formats).

use std::collections::BTreeMap;

use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::edit::{EdgeSpec, NodeSpec};
use crate::error::GraphError;
use crate::graph::Graph;
use crate::value::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElementKind {
    Node,
    Edge,
}

enum ParsedElement {
    Node(NodeSpec),
    Edge(EdgeSpec),
}

fn parse_classes(raw: Option<&JsonValue>, ctx: &str) -> Result<Vec<String>, GraphError> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    match val {
        JsonValue::Null => Ok(Vec::new()),
        JsonValue::String(s) => Ok(s.split_whitespace().map(str::to_owned).collect()),
        JsonValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let s = item.as_str().ok_or_else(|| GraphError::InvalidElement {
                    message: format!("{ctx}: class list entries must be strings"),
                })?;
                for token in s.split_whitespace() {
                    out.push(token.to_owned());
                }
            }
            Ok(out)
        }
        _ => Err(GraphError::InvalidElement {
            message: format!("{ctx}: 'classes' must be a string or array of strings"),
        }),
    }
}

fn parse_position(raw: Option<&JsonValue>, node_id: &str) -> Result<Option<(f64, f64)>, GraphError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let obj = val.as_object().ok_or_else(|| GraphError::InvalidElement {
        message: format!("node '{node_id}': 'position' must be an object with numeric x and y"),
    })?;
    let x = obj
        .get("x")
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| GraphError::InvalidElement {
            message: format!("node '{node_id}': position.x must be a number"),
        })?;
    let y = obj
        .get("y")
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| GraphError::InvalidElement {
            message: format!("node '{node_id}': position.y must be a number"),
        })?;
    if !x.is_finite() || !y.is_finite() {
        return Err(GraphError::NonFinitePosition {
            node: node_id.to_owned(),
        });
    }
    Ok(Some((x, y)))
}

fn parse_id_string(val: Option<&JsonValue>, ctx: &str) -> Result<String, GraphError> {
    match val {
        Some(JsonValue::String(s)) if !s.is_empty() => Ok(s.clone()),
        Some(JsonValue::Number(n)) => Ok(n.to_string()),
        Some(JsonValue::String(_)) | Some(JsonValue::Null) | None => Err(GraphError::MissingId {
            context: ctx.to_owned(),
        }),
        Some(_) => Err(GraphError::InvalidElement {
            message: format!("{ctx}: data.id must be a string or number"),
        }),
    }
}

fn parse_endpoint_string(
    val: Option<&JsonValue>,
    edge_id: &str,
    field: &str,
) -> Result<String, GraphError> {
    match val {
        Some(JsonValue::String(s)) if !s.is_empty() => Ok(s.clone()),
        Some(JsonValue::Number(n)) => Ok(n.to_string()),
        _ => Err(GraphError::InvalidElement {
            message: format!("edge '{edge_id}': missing or invalid data.{field}"),
        }),
    }
}

fn parse_element(
    item: &JsonValue,
    forced_kind: Option<ElementKind>,
    index: usize,
) -> Result<ParsedElement, GraphError> {
    let ctx = match forced_kind {
        Some(ElementKind::Node) => format!("nodes[{index}]"),
        Some(ElementKind::Edge) => format!("edges[{index}]"),
        None => format!("elements[{index}]"),
    };
    let obj = item.as_object().ok_or_else(|| GraphError::InvalidElement {
        message: format!("{ctx}: expected JSON object"),
    })?;
    let data_obj = obj
        .get("data")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| GraphError::InvalidElement {
            message: format!("{ctx}: missing object field 'data'"),
        })?;

    let group_kind = match obj.get("group") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(g)) if g == "nodes" => Some(ElementKind::Node),
        Some(JsonValue::String(g)) if g == "edges" => Some(ElementKind::Edge),
        Some(other) => {
            return Err(GraphError::InvalidElement {
                message: format!("{ctx}: invalid group {other}"),
            });
        }
    };

    if let (Some(forced), Some(explicit)) = (forced_kind, group_kind)
        && forced != explicit
    {
        return Err(GraphError::InvalidElement {
            message: format!("{ctx}: group conflicts with grouped container"),
        });
    }

    let kind = forced_kind.or(group_kind).unwrap_or_else(|| {
        if data_obj.contains_key("source") || data_obj.contains_key("target") {
            ElementKind::Edge
        } else {
            ElementKind::Node
        }
    });

    let id = parse_id_string(data_obj.get("id"), &ctx)?;
    let classes = parse_classes(obj.get("classes"), &ctx)?;

    match kind {
        ElementKind::Node => {
            if let Some(parent_val) = data_obj.get("parent")
                && !parent_val.is_null()
            {
                let parent = parent_val
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| parent_val.to_string());
                return Err(GraphError::UnsupportedCompoundParent {
                    node_id: id,
                    parent,
                });
            }
            let position = parse_position(obj.get("position"), &id)?;
            let mut data = BTreeMap::new();
            for (k, v) in data_obj {
                if k == "id" {
                    continue;
                }
                data.insert(k.clone(), Value::from_json(v));
            }
            Ok(ParsedElement::Node(NodeSpec {
                id,
                position,
                classes,
                data,
            }))
        }
        ElementKind::Edge => {
            let source = parse_endpoint_string(data_obj.get("source"), &id, "source")?;
            let target = parse_endpoint_string(data_obj.get("target"), &id, "target")?;
            let mut data = BTreeMap::new();
            for (k, v) in data_obj {
                if k == "id" || k == "source" || k == "target" {
                    continue;
                }
                data.insert(k.clone(), Value::from_json(v));
            }
            Ok(ParsedElement::Edge(EdgeSpec {
                id,
                source: source.into(),
                target: target.into(),
                classes,
                data,
            }))
        }
    }
}

impl Graph {
    /// Parses a Cytoscape.js Elements JSON string into a validated [`Graph`].
    ///
    /// Accepts both flat element arrays (`[ { "data": { "id": "a" } }, ... ]`)
    /// and grouped element objects (`{ "nodes": [...], "edges": [...] }`),
    /// including edge-first element ordering.
    ///
    /// # Example
    /// ```
    /// use cytoscapers::Graph;
    ///
    /// let json = r#"[
    ///   { "data": { "id": "e0", "source": "a", "target": "b" } },
    ///   { "data": { "id": "a", "score": 0.25 }, "position": { "x": 0, "y": 0 } },
    ///   { "data": { "id": "b", "score": 0.75 }, "position": { "x": 60, "y": 0 } }
    /// ]"#;
    /// let graph = Graph::from_elements_json_str(json)?;
    /// let view = graph.read();
    /// assert_eq!(view.node_count(), 2);
    /// assert_eq!(view.edge_count(), 1);
    /// # Ok::<(), cytoscapers::GraphError>(())
    /// ```
    pub fn from_elements_json_str(json: &str) -> Result<Self, GraphError> {
        let value: JsonValue = serde_json::from_str(json).map_err(|err| GraphError::JsonParse {
            message: err.to_string(),
        })?;
        Self::from_elements_json_value(&value)
    }

    /// Parses a Cytoscape.js Elements `serde_json::Value` into a validated [`Graph`].
    ///
    /// Accepts both flat arrays and `{ "nodes": [...], "edges": [...] }` objects.
    pub fn from_elements_json_value(value: &JsonValue) -> Result<Self, GraphError> {
        let mut parsed = Vec::new();
        match value {
            JsonValue::Array(items) => {
                parsed.reserve(items.len());
                for (i, item) in items.iter().enumerate() {
                    parsed.push(parse_element(item, None, i)?);
                }
            }
            JsonValue::Object(map) => {
                if let Some(nodes_val) = map.get("nodes") {
                    let nodes =
                        nodes_val
                            .as_array()
                            .ok_or_else(|| GraphError::InvalidElement {
                                message: "grouped elements 'nodes' must be an array".to_owned(),
                            })?;
                    for (i, item) in nodes.iter().enumerate() {
                        parsed.push(parse_element(item, Some(ElementKind::Node), i)?);
                    }
                }
                if let Some(edges_val) = map.get("edges") {
                    let edges =
                        edges_val
                            .as_array()
                            .ok_or_else(|| GraphError::InvalidElement {
                                message: "grouped elements 'edges' must be an array".to_owned(),
                            })?;
                    for (i, item) in edges.iter().enumerate() {
                        parsed.push(parse_element(item, Some(ElementKind::Edge), i)?);
                    }
                }
                if !map.contains_key("nodes") && !map.contains_key("edges") && !map.is_empty() {
                    return Err(GraphError::InvalidElement {
                        message: "elements object must contain 'nodes' and/or 'edges' arrays"
                            .to_owned(),
                    });
                }
            }
            _ => {
                return Err(GraphError::InvalidElement {
                    message: "elements JSON must be an array or an object with 'nodes'/'edges'"
                        .to_owned(),
                });
            }
        }

        let mut graph = Graph::new();
        if parsed.is_empty() {
            return Ok(graph);
        }
        let mut batch = graph.batch();
        for elem in parsed {
            match elem {
                ParsedElement::Node(spec) => {
                    batch.add_node(spec);
                }
                ParsedElement::Edge(spec) => {
                    batch.add_edge(spec);
                }
            }
        }
        graph.commit(batch)?;
        // Imported graphs start cleanly at Revision::INITIAL.
        graph.revision = crate::id::Revision::INITIAL;
        Ok(graph)
    }

    /// Exports the graph as a flat Cytoscape.js Elements JSON array, preserving
    /// observable order, positions, classes, and arbitrary application data.
    pub fn to_flat_elements_json(&self) -> JsonValue {
        let view = self.read();
        let mut items = Vec::with_capacity(view.node_count() + view.edge_count());
        for node in view.nodes() {
            items.push(self.export_node_json(node));
        }
        for edge in view.edges() {
            items.push(self.export_edge_json(edge));
        }
        JsonValue::Array(items)
    }

    /// Exports the graph as a grouped Cytoscape.js Elements JSON object
    /// (`{ "nodes": [...], "edges": [...] }`).
    pub fn to_grouped_elements_json(&self) -> JsonValue {
        let view = self.read();
        let nodes: Vec<JsonValue> = view.nodes().map(|n| self.export_node_json(n)).collect();
        let edges: Vec<JsonValue> = view.edges().map(|e| self.export_edge_json(e)).collect();
        let mut root = JsonMap::with_capacity(2);
        root.insert("nodes".to_owned(), JsonValue::Array(nodes));
        root.insert("edges".to_owned(), JsonValue::Array(edges));
        JsonValue::Object(root)
    }

    /// Serializes the flat Elements JSON representation to a string.
    pub fn to_flat_elements_json_string(&self) -> String {
        serde_json::to_string(&self.to_flat_elements_json()).expect("JSON serialization is infallible")
    }

    /// Serializes the grouped Elements JSON representation to a string.
    pub fn to_grouped_elements_json_string(&self) -> String {
        serde_json::to_string(&self.to_grouped_elements_json())
            .expect("JSON serialization is infallible")
    }

    fn export_node_json(&self, node: crate::id::NodeId) -> JsonValue {
        let view = self.read();
        let row = view.node_row(node).unwrap();
        let ext_id = view.node_external_id(node).unwrap();
        let mut data = JsonMap::new();
        data.insert("id".to_owned(), JsonValue::String(ext_id.to_owned()));
        for (k, v) in view.node_data(node).unwrap() {
            data.insert(k.clone(), v.to_json());
        }
        self.node_columns.export_row_missing_keys(row, &mut data);
        let mut obj = JsonMap::new();
        obj.insert("group".to_owned(), JsonValue::String("nodes".to_owned()));
        obj.insert("data".to_owned(), JsonValue::Object(data));
        if let Some((x, y)) = view.node_position(node).unwrap() {
            let mut pos = JsonMap::with_capacity(2);
            pos.insert("x".to_owned(), serde_json::json!(x));
            pos.insert("y".to_owned(), serde_json::json!(y));
            obj.insert("position".to_owned(), JsonValue::Object(pos));
        }
        let classes = view.node_classes(node).unwrap();
        if !classes.is_empty() {
            obj.insert("classes".to_owned(), JsonValue::String(classes.join(" ")));
        }
        JsonValue::Object(obj)
    }

    fn export_edge_json(&self, edge: crate::id::EdgeId) -> JsonValue {
        let view = self.read();
        let ext_id = view.edge_external_id(edge).unwrap();
        let (src, dst) = view.edge_endpoints(edge).unwrap();
        let mut data = JsonMap::new();
        data.insert("id".to_owned(), JsonValue::String(ext_id.to_owned()));
        data.insert(
            "source".to_owned(),
            JsonValue::String(view.node_external_id(src).unwrap().to_owned()),
        );
        data.insert(
            "target".to_owned(),
            JsonValue::String(view.node_external_id(dst).unwrap().to_owned()),
        );
        for (k, v) in view.edge_data(edge).unwrap() {
            data.insert(k.clone(), v.to_json());
        }
        let mut obj = JsonMap::new();
        obj.insert("group".to_owned(), JsonValue::String("edges".to_owned()));
        obj.insert("data".to_owned(), JsonValue::Object(data));
        let classes = view.edge_classes(edge).unwrap();
        if !classes.is_empty() {
            obj.insert("classes".to_owned(), JsonValue::String(classes.join(" ")));
        }
        JsonValue::Object(obj)
    }
}
