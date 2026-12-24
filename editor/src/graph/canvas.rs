//! A sound graph on the shared graph canvas.
//!
//! [`show`] makes the canvas' graph from the sound's, and [`read`] takes back
//! what became of it, whatever was done: dragging, wiring, deleting, pasting.
//! The canvas holds no fact of its own. Sound goes from the left to the right
//! and ends in the output.

use std::collections::BTreeSet;

use audio_component::graph::{Node, SoundGraph};
use graphy::{
    Compatibility, Connection, ConnectionType, DataType, GraphDescription, NodeInstance,
    PinInstance, PinRef, Position, TypeResolver,
};
use graphy_gpui::canvas::GpuiProfile;
use graphy_gpui::profile::default_can_connect;
use graphy_gpui::{CatalogEntry, DragMatch, GraphProfile};
use graphy_render::geom::{Color, rgba};
use graphy_render::presenter::{NodePresentation, PinStyle, Presenter};
use graphy_render::{PinShape, PinSide};
use serde_json::{Value as Json, json};

use super::edit::{
    self, GROUPS, Group, OUTPUT, add_branch, group_of, has_branches, made, recordings,
};
use super::words;

const SOUND: &str = "sound";
const OUT: &str = "out";
/// The pin that takes one more branch.
const MORE: &str = "more";

/// What to say about nodes beside what they are.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    /// Nodes with something to fix.
    pub bad: BTreeSet<String>,
    /// Nodes that are heard right now.
    pub heard: BTreeSet<String>,
}

fn color(group: Group) -> Color {
    let [r, g, b] = match group {
        Group::Sounds => [0x3A, 0xA7, 0xD9],
        Group::Choose => [0xC0, 0x84, 0xFC],
        Group::Combine => [0x4A, 0xDE, 0x80],
        Group::Change => [0xFB, 0xBF, 0x24],
    };
    rgba(r, g, b, 1.0)
}

fn in_pin(at: usize) -> String {
    format!("in{at}")
}

fn wire(from: &str, to: &str, pin: String) -> Connection {
    Connection::new(from, OUT, to, pin, ConnectionType::Data)
}

fn node(id: &str, node: &Node, marks: &Marks) -> NodeInstance {
    let at = Position::new(f64::from(node.at[0]), f64::from(node.at[1]));
    let mut shown = NodeInstance::new(id, edit::id(&node.kind), at);
    let labels = words::inputs(&node.kind);
    for pin in 0..labels.len() {
        shown.add_input_pin(in_pin(pin), DataType::typed(SOUND));
    }
    if has_branches(&node.kind) {
        shown.add_input_pin(MORE, DataType::typed(SOUND));
    }
    shown.add_output_pin(OUT, DataType::typed(SOUND));
    let mut say = |key: &str, value: Json| drop(shown.properties.insert(key.into(), value));
    say("node", serde_json::to_value(node).unwrap_or_default());
    say("title", json!(words::title(&node.kind)));
    say("about", json!(words::about(&node.kind)));
    say("labels", json!(labels));
    say("bad", json!(marks.bad.contains(id)));
    say("heard", json!(marks.heard.contains(id)));
    shown
}

pub fn show(graph: &SoundGraph, marks: &Marks) -> GraphDescription {
    let mut shown = GraphDescription::new("sound");
    let at = graph.output.at.map(f64::from);
    let mut output = NodeInstance::new(OUTPUT, OUTPUT, Position::new(at[0], at[1]));
    output.add_input_pin(in_pin(0), DataType::typed(SOUND));
    let mut say = |key: &str, value: Json| drop(output.properties.insert(key.into(), value));
    say("title", json!(words::output()));
    say("labels", json!([words::volume(graph.output.volume)]));
    say("bad", json!(marks.bad.contains(OUTPUT)));
    shown.nodes.insert(OUTPUT.into(), output);
    let is_there = |from: &&String| graph.nodes.contains_key(*from);
    if let Some(from) = graph.output.from.as_ref().filter(is_there) {
        shown.connections.push(wire(from, OUTPUT, in_pin(0)));
    }
    for (id, held) in &graph.nodes {
        shown.nodes.insert(id.clone(), node(id, held, marks));
        for (at, input) in held.kind.inputs().into_iter().enumerate() {
            if let Some(from) = input.as_ref().filter(is_there) {
                shown.connections.push(wire(from, id, in_pin(at)));
            }
        }
    }
    shown
}

/// Make `graph` what the canvas holds now.
pub fn read(shown: &GraphDescription, graph: &mut SoundGraph) {
    let at = |node: &NodeInstance| [node.position.x as f32, node.position.y as f32];
    graph.nodes.clear();
    for (id, node) in &shown.nodes {
        let held = node.properties.get("node").cloned();
        let held = held.and_then(|held| serde_json::from_value::<Node>(held).ok());
        if let Some(mut held) = held {
            held.at = at(node);
            held.kind.inputs_mut().into_iter().for_each(|i| *i = None);
            graph.nodes.insert(id.clone(), held);
        }
    }
    if let Some(output) = shown.nodes.get(OUTPUT) {
        graph.output.at = at(output);
    }
    graph.output.from = None;
    // Wires that go through a bend of the canvas' own come from what is
    // behind it.
    let source = |wire: &Connection| {
        let mut from = wire.source_node.clone();
        for _ in 0..shown.nodes.len() {
            if graph.nodes.contains_key(&from) {
                return Some(from);
            }
            let behind = shown.connections.iter().find(|w| w.target_node == from)?;
            from = behind.source_node.clone();
        }
        None
    };
    let mut wires: Vec<_> = shown
        .connections
        .iter()
        .filter_map(|wire| Some((source(wire)?, &wire.target_node, wire.target_pin.as_str())))
        .collect();
    // One more branch is added after those that are there are connected.
    wires.sort_by_key(|(_, _, pin)| *pin == MORE);
    for (from, to, pin) in wires {
        let from = Some(from);
        if to == OUTPUT {
            graph.output.from = from;
            continue;
        }
        let Some(node) = graph.nodes.get_mut(to) else {
            continue;
        };
        if pin == MORE {
            add_branch(&mut node.kind, from);
            continue;
        }
        let at = pin.strip_prefix("in").and_then(|at| at.parse().ok());
        if let Some(input) = at.and_then(|at: usize| node.kind.inputs_mut().into_iter().nth(at)) {
            *input = from;
        }
    }
}

/// Everything that can be added: `definition` is what [`made`] takes.
pub fn catalog() -> Vec<CatalogEntry> {
    let entry = |definition: &str, group: Group| {
        let kind = made(definition);
        let inputs = if group == Group::Sounds { 0 } else { 1 };
        CatalogEntry {
            definition: definition.to_owned(),
            title: words::offered(definition),
            category: words::group(group),
            description: words::help(&kind),
            color: Some(color(group)),
            inputs: Some(vec![DataType::typed(SOUND); inputs]),
            ..CatalogEntry::default()
        }
    };
    let kinds = GROUPS
        .iter()
        .flat_map(|(group, kinds)| kinds.iter().map(|kind| entry(kind, *group)));
    kinds
        .chain(recordings().map(|definition| entry(&definition, Group::Sounds)))
        .collect()
}

struct Resolver;

impl TypeResolver for Resolver {
    fn compatibility(&self, _: &DataType, _: &DataType) -> Compatibility {
        Compatibility::Exact
    }
}

struct Nodes;

fn text<'a>(node: &'a NodeInstance, key: &str) -> &'a str {
    let text = node.properties.get(key).and_then(Json::as_str);
    text.unwrap_or_default()
}

fn is(node: &NodeInstance, key: &str) -> bool {
    let is = node.properties.get(key).and_then(Json::as_bool);
    is.unwrap_or_default()
}

fn label<'a>(node: &'a NodeInstance, pin: &str) -> &'a str {
    let labels = node.properties.get("labels").and_then(Json::as_array);
    let at = pin.strip_prefix("in").and_then(|at| at.parse().ok());
    let label = labels
        .zip(at)
        .and_then(|(labels, at)| labels.get::<usize>(at));
    label.and_then(Json::as_str).unwrap_or_default()
}

impl Presenter for Nodes {
    fn node(&self, node: &NodeInstance) -> NodePresentation {
        let accent = if is(node, "bad") {
            rgba(0xEF, 0x44, 0x44, 1.0)
        } else {
            let group = group_of(&node.node_type);
            group.map_or(rgba(0x8B, 0x8B, 0x8B, 1.0), color)
        };
        let mut card = NodePresentation::card(text(node, "title"), accent);
        card.subtitle = Some(text(node, "about").to_owned()).filter(|about| !about.is_empty());
        card.icon = is(node, "bad").then_some('!');
        card.active = is(node, "heard");
        card.header_output = (!node.outputs.is_empty()).then_some(0);
        let chars = |text: &str| text.chars().count() as f32;
        let about = card.subtitle.as_deref().unwrap_or_default();
        let head = chars(&card.title) * 7.5 + chars(about) * 6.5 + 64.0;
        let labels = node.inputs.iter().map(|pin| chars(label(node, &pin.id)));
        card.min_width = head.max(labels.fold(0.0, f32::max) * 6.4 + 44.0);
        card
    }

    fn pin(&self, _: &NodeInstance, pin: &PinInstance, _: PinSide) -> PinStyle {
        PinStyle {
            shape: PinShape::Circle,
            ringed: false,
            color: if pin.id == MORE {
                rgba(0x71, 0x71, 0x7A, 1.0)
            } else {
                color(Group::Sounds)
            },
        }
    }

    fn pin_label(&self, node: &NodeInstance, pin: &PinInstance, side: PinSide) -> String {
        match side {
            PinSide::Output => String::new(),
            PinSide::Input if pin.id == MORE => "+".to_owned(),
            PinSide::Input => label(node, &pin.id).to_owned(),
        }
    }

    fn pin_tooltip(&self, _: &NodeInstance, pin: &PinInstance, _: PinSide) -> Option<String> {
        (pin.id == MORE).then(words::more)
    }
}

/// What the canvas asks about sound graphs.
pub struct SoundProfile {
    pub catalog: Vec<CatalogEntry>,
}

impl GraphProfile for SoundProfile {
    fn id(&self) -> &str {
        "sound"
    }

    fn presenter(&self) -> &dyn Presenter {
        &Nodes
    }

    fn type_resolver(&self) -> &dyn TypeResolver {
        &Resolver
    }

    fn can_connect(
        &self,
        graph: &GraphDescription,
        from: &PinRef,
        to: &PinRef,
    ) -> Result<(), String> {
        default_can_connect(&Resolver, graph, from, to)?;
        let (mut seen, mut open) = (BTreeSet::new(), vec![from.node.as_str()]);
        while let Some(at) = open.pop() {
            if at == to.node {
                return Err(words::circle());
            }
            if seen.insert(at) {
                let wires = graph.connections.iter().filter(|w| w.target_node == at);
                open.extend(wires.map(|wire| wire.source_node.as_str()));
            }
        }
        Ok(())
    }

    fn catalog(&self) -> Vec<CatalogEntry> {
        self.catalog.clone()
    }

    fn drag_match(&self, entry: &CatalogEntry, _: &DataType) -> Option<DragMatch> {
        let takes = entry.inputs.as_ref().is_some_and(|pins| !pins.is_empty());
        takes.then_some(DragMatch::Exact)
    }

    fn is_deletable(&self, node: &NodeInstance) -> bool {
        node.id != OUTPUT
    }
}

impl GpuiProfile for SoundProfile {}

#[cfg(test)]
pub(super) mod tests {
    use audio_component::graph::Kind;

    use super::*;

    pub fn steps() -> SoundGraph {
        SoundGraph::parse(
            &json!({
                "parameters": [{"name": "Surface", "value": "wood"}],
                "output": {"from": "pick", "volume": -3.0},
                "nodes": {
                    "pick": {"kind": "switch", "by": "Surface", "otherwise": "wood",
                        "branches": [{"from": "wood", "is": "wood"}, {"is": "grass"}]},
                    "wood": {"kind": "random", "branches": [{"from": "a"}, {"from": "b", "weight": 2.0}]},
                    "a": {"kind": "file", "file": "assets/a.wav"},
                    "b": {"kind": "recording", "recording": "step_wood"},
                    "alone": {"kind": "vary", "pitch": 1.0},
                },
            })
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn a_graph_survives_the_canvas() {
        let graph = steps();
        let shown = show(&graph, &Marks::default());
        let mut back = graph.clone();
        read(&shown, &mut back);
        assert_eq!(back, graph);

        // One more branch, through a bend that the canvas put in the wire.
        let mut more = shown.clone();
        let mut bend = NodeInstance::new("bend", "reroute", Position::new(5.0, 5.0));
        bend.add_input_pin("in", DataType::typed(SOUND));
        bend.add_output_pin(OUT, DataType::typed(SOUND));
        more.nodes.insert("bend".into(), bend);
        more.connections.push(wire("alone", "bend", "in".into()));
        more.connections.push(wire("bend", "pick", MORE.into()));
        read(&more, &mut back);
        let Kind::Switch {
            branches,
            otherwise,
            ..
        } = &back.nodes["pick"].kind
        else {
            panic!("{back:?}");
        };
        assert_eq!(branches.len(), 3);
        assert_eq!(branches[2].from.as_deref(), Some("alone"));
        assert_eq!(otherwise.as_deref(), Some("wood"));

        // A node that is taken away leaves silence where it was.
        let mut less = shown;
        less.nodes.remove("wood");
        less.connections
            .retain(|w| w.source_node != "wood" && w.target_node != "wood");
        read(&less, &mut back);
        assert_eq!(back.nodes["pick"].kind.inputs(), [&None, &None, &None]);
        assert_eq!(back.nodes.len(), 4);
    }

    #[test]
    fn a_node_cannot_go_into_what_it_is_made_of() {
        let profile = SoundProfile {
            catalog: Vec::new(),
        };
        let shown = show(&steps(), &Marks::default());
        let can = |from: &str, to: &str, pin: &str| {
            profile
                .can_connect(&shown, &PinRef::new(from, OUT), &PinRef::new(to, pin))
                .is_ok()
        };
        assert!(can("alone", "pick", "in1"));
        assert!(can("a", "alone", "in0"), "one can go into several");
        assert!(!can("pick", "alone", "out"));
        assert!(!can("pick", "wood", MORE));
        assert!(!can("wood", "wood", "in0"));
    }
}
