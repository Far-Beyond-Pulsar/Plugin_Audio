//! What is done to a sound graph: adding nodes and branches, the parameters
//! that the engine sets, and putting nodes in their places.

use std::collections::{BTreeMap, BTreeSet};

use audio_component::graph::{
    self, Band, Case, Chance, Input, Kind, Layer, Parameter, Plain, Point, SoundGraph, Value,
};
use audio_component::recorded::Bank;
use audio_component::surface::Surface;
use serde_json::{Map, json};

/// What names the output where nodes are named. No node of a file is called
/// so.
pub const OUTPUT: &str = "@output";
/// Before the name of a recording of the engine's in what [`made`] takes.
const RECORDING: &str = "recording:";

/// What a node is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Sounds,
    Choose,
    Combine,
    Change,
}

/// The kinds of nodes, as a file names them.
pub const GROUPS: [(Group, &[&str]); 4] = [
    (Group::Sounds, &["file"]),
    (Group::Choose, &["random", "turns", "switch"]),
    (Group::Combine, &["layers", "row", "blend"]),
    (Group::Change, &["vary", "follow", "delay", "repeat"]),
];

pub fn group_of(kind: &str) -> Option<Group> {
    if kind == "recording" {
        return Some(Group::Sounds);
    }
    let mut groups = GROUPS.iter();
    let of = groups.find(|(_, kinds)| kinds.contains(&kind));
    of.map(|(group, _)| *group)
}

/// How a file names the kind.
pub fn id(kind: &Kind) -> &'static str {
    match kind {
        Kind::File { .. } => "file",
        Kind::Recording { .. } => "recording",
        Kind::Random { .. } => "random",
        Kind::Turns { .. } => "turns",
        Kind::Row { .. } => "row",
        Kind::Layers { .. } => "layers",
        Kind::Switch { .. } => "switch",
        Kind::Blend { .. } => "blend",
        Kind::Vary { .. } => "vary",
        Kind::Follow { .. } => "follow",
        Kind::Delay { .. } => "delay",
        Kind::Repeat { .. } => "repeat",
    }
}

/// The recordings that come with the engine, as [`made`] takes them.
pub fn recordings() -> impl Iterator<Item = String> {
    let banks = Bank::ALL.iter();
    banks.map(|bank| format!("{RECORDING}{}", bank.name()))
}

/// A new node: one of the [`GROUPS`], or of the [`recordings`].
pub fn made(definition: &str) -> Kind {
    if let Some(recording) = definition.strip_prefix(RECORDING) {
        return Kind::Recording {
            recording: recording.to_owned(),
            volume: 0.0,
            pitch: 0.0,
            extra: Map::new(),
        };
    }
    let kind = serde_json::from_value(json!({"kind": definition}));
    let mut kind = kind.unwrap_or(Kind::Layers {
        branches: Vec::new(),
        extra: Map::new(),
    });
    // What changes a sound does something from the start.
    match &mut kind {
        Kind::Vary { volume, pitch, .. } => (*volume, *pitch) = (2.0, 1.0),
        Kind::Delay { seconds, .. } => *seconds = [0.5; 2],
        Kind::Repeat { times, .. } => *times = 3,
        _ => {}
    }
    kind
}

/// Have `kind`, which was just made, go by a parameter of `graph` that it
/// can, with a branch or a point for what that can be.
pub fn follow_first(kind: &mut Kind, graph: &SoundGraph) {
    let Some((_, is_text)) = kind.follows() else {
        return;
    };
    let mut parameters = graph.parameters.iter();
    let fits = |p: &&Parameter| matches!(p.value, Value::Text(_)) == is_text;
    if let Some(parameter) = parameters.find(fits) {
        follow(kind, parameter);
    }
}

/// Have `kind` go by `parameter`.
pub fn follow(kind: &mut Kind, parameter: &Parameter) {
    let [low, high] = parameter.range.unwrap_or([0.0, 1.0]);
    let middle = (low + high) * 0.5;
    match kind {
        Kind::Switch { by, branches, .. } => {
            parameter.name.clone_into(by);
            if branches.is_empty() {
                let cases = parameter.choices.iter();
                branches.extend(cases.map(|is| Case {
                    from: None,
                    is: is.clone(),
                    ..Case::default()
                }));
            }
        }
        Kind::Blend { by, branches, .. } => {
            parameter.name.clone_into(by);
            if branches.is_empty() {
                let fade = (high - low) * 0.25;
                branches.extend([[low, middle], [middle, high]].map(|within| Band {
                    from: None,
                    within,
                    fade,
                    ..Band::default()
                }));
            }
        }
        Kind::Follow { by, points, .. } => {
            parameter.name.clone_into(by);
            if points.is_empty() {
                points.extend([low, high].map(|at| Point {
                    at,
                    ..Point::default()
                }));
            }
        }
        _ => {}
    }
}

/// The parameters that the engine sets by itself.
pub fn of_the_engine() -> Vec<Parameter> {
    let number = |name: &str, value: f32, most: f32| Parameter {
        name: name.to_owned(),
        value: Value::Number(value),
        range: Some([0.0, most]),
        ..Parameter::default()
    };
    let surface = |name: &str| Parameter {
        name: name.to_owned(),
        value: Value::Text(Surface::default().name().to_owned()),
        choices: Surface::ALL.iter().map(|s| s.name().to_owned()).collect(),
        ..Parameter::default()
    };
    vec![
        surface(graph::SURFACE),
        surface(graph::OTHER_SURFACE),
        number(graph::SPEED, 3.0, 10.0),
        number(graph::SIZE, 1.0, 10.0),
        number(graph::DISTANCE, 0.0, 100.0),
    ]
}

/// Whether branches can be added to it.
pub fn has_branches(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Random { .. }
            | Kind::Turns { .. }
            | Kind::Row { .. }
            | Kind::Layers { .. }
            | Kind::Switch { .. }
            | Kind::Blend { .. }
    )
}

/// Give `kind` one more branch, connected to `from`.
pub fn add_branch(kind: &mut Kind, from: Input) {
    match kind {
        Kind::Random { branches, .. } => branches.push(Chance {
            from,
            ..Chance::default()
        }),
        Kind::Turns { branches, .. } | Kind::Row { branches, .. } => branches.push(Plain {
            from,
            ..Plain::default()
        }),
        Kind::Layers { branches, .. } => branches.push(Layer {
            from,
            ..Layer::default()
        }),
        Kind::Switch { branches, .. } => branches.push(Case {
            from,
            ..Case::default()
        }),
        Kind::Blend { branches, .. } => {
            // Where the last one ends.
            let last = branches.last().cloned().unwrap_or_default();
            let width = last.within[1] - last.within[0];
            branches.push(Band {
                from,
                within: [last.within[1], last.within[1] + width],
                fade: last.fade,
                ..Band::default()
            });
        }
        _ => {}
    }
}

/// Take the branch at `at` away.
pub fn remove_branch(kind: &mut Kind, at: usize) {
    fn remove<T>(branches: &mut Vec<T>, at: usize) {
        if at < branches.len() {
            branches.remove(at);
        }
    }
    match kind {
        Kind::Random { branches, .. } => remove(branches, at),
        Kind::Turns { branches, .. } | Kind::Row { branches, .. } => remove(branches, at),
        Kind::Layers { branches, .. } => remove(branches, at),
        Kind::Switch { branches, .. } => remove(branches, at),
        Kind::Blend { branches, .. } => remove(branches, at),
        _ => {}
    }
}

/// Have the branch at `at`, of a kind that plays them in turn, play before the
/// one above.
pub fn raise_branch(kind: &mut Kind, at: usize) {
    if let Kind::Turns { branches, .. } | Kind::Row { branches, .. } = kind
        && at > 0
        && at < branches.len()
    {
        branches.swap(at - 1, at);
    }
}

/// An id that no node of `graph` has. People may add nodes at the same time:
/// they do not come up with the same one.
pub fn free_id(graph: &SoundGraph, kind: &str) -> String {
    use std::hash::BuildHasher as _;
    let mut dice = std::hash::RandomState::new().hash_one(kind);
    loop {
        let bits = audio_component::cue::roll(&mut dice) as u16;
        let id = format!("{kind}_{bits:04x}");
        if !graph.nodes.contains_key(&id) {
            return id;
        }
    }
}

/// Whether nobody has put the nodes anywhere: a file that a tool or a person
/// wrote.
pub fn is_unplaced(graph: &SoundGraph) -> bool {
    let mut places = graph.nodes.values().map(|node| node.at);
    !graph.nodes.is_empty() && places.all(|at| at == graph.output.at)
}

/// Put every node in a column by how far it is from the output, each beside
/// what it goes into. `size` says how large one is shown.
pub fn arrange(graph: &mut SoundGraph, size: &dyn Fn(&str) -> [f32; 2]) {
    const GAP: [f32; 2] = [70.0, 24.0];
    // The longest way to the output.
    let mut columns: BTreeMap<String, usize> = BTreeMap::new();
    let mut open: Vec<(String, usize)> = Vec::new();
    let mut roots: Vec<String> = graph.output.from.iter().cloned().collect();
    let used: BTreeSet<&String> = graph
        .nodes
        .values()
        .flat_map(|node| node.kind.inputs())
        .flatten()
        .collect();
    let loose = graph.nodes.keys().filter(|id| !used.contains(id));
    let loose: Vec<String> = loose.filter(|id| !roots.contains(id)).cloned().collect();
    roots.extend(loose);
    open.extend(roots.iter().map(|root| (root.clone(), 1)));
    while let Some((id, column)) = open.pop() {
        // A circle would go on without an end.
        let is_known = columns.get(&id).is_some_and(|known| *known >= column);
        if is_known || column > graph.nodes.len() {
            continue;
        }
        if let Some(node) = graph.nodes.get(&id) {
            columns.insert(id, column);
            let inputs = node.kind.inputs().into_iter().flatten();
            open.extend(inputs.map(|from| (from.clone(), column + 1)));
        }
    }
    let mut widths = vec![size(OUTPUT)[0]];
    for (id, column) in &columns {
        widths.resize(widths.len().max(column + 1), 0.0);
        widths[*column] = widths[*column].max(size(id)[0]);
    }
    let left = |column: usize| -> f32 {
        let widths = &widths[1..=column];
        -widths.iter().map(|width| width + GAP[0]).sum::<f32>()
    };

    struct Placing<'a> {
        graph: &'a SoundGraph,
        columns: &'a BTreeMap<String, usize>,
        size: &'a dyn Fn(&str) -> [f32; 2],
        /// The first free height of each column.
        free: Vec<f32>,
        tops: BTreeMap<String, f32>,
    }
    impl Placing<'_> {
        /// Place `id` and what goes into it; its middle.
        fn place(&mut self, id: &str) -> Option<f32> {
            let height = (self.size)(id)[1];
            if let Some(top) = self.tops.get(id) {
                return Some(top + height * 0.5);
            }
            let column = *self.columns.get(id)?;
            // Known before it is: a circle ends here.
            self.tops.insert(id.to_owned(), self.free[column]);
            let inputs = self.graph.nodes.get(id)?.kind.inputs();
            // Those that are drawn elsewhere pull nothing here.
            let own: Vec<f32> = inputs
                .into_iter()
                .flatten()
                .filter(|from| {
                    let is_next = self.columns.get(*from) == Some(&(column + 1));
                    is_next && !self.tops.contains_key(*from)
                })
                .collect::<Vec<_>>()
                .into_iter()
                .filter_map(|from| self.place(from))
                .collect();
            let middle = match (own.first(), own.last()) {
                (Some(first), Some(last)) => (first + last) * 0.5,
                _ => self.free[column] + height * 0.5,
            };
            let top = (middle - height * 0.5).max(self.free[column]);
            self.free[column] = top + height + GAP[1];
            self.tops.insert(id.to_owned(), top);
            // What is further from the output goes no higher than this.
            Some(top + height * 0.5)
        }
    }
    let mut placing = Placing {
        graph,
        columns: &columns,
        size,
        free: vec![0.0; widths.len() + 1],
        tops: BTreeMap::new(),
    };
    let mut middle = None;
    for root in &roots {
        let placed = placing.place(root);
        // The next one, with all that goes into it, is below this one.
        let lowest = placing.free.iter().copied().fold(0.0, f32::max);
        placing.free.fill(lowest);
        middle = middle.or(placed);
    }
    let tops = placing.tops;
    let is_connected = graph.output.from.is_some();
    let middle = middle.filter(|_| is_connected).unwrap_or(0.0);
    graph.output.at = [0.0, middle - size(OUTPUT)[1] * 0.5];
    for (id, node) in &mut graph.nodes {
        if let (Some(column), Some(top)) = (columns.get(id), tops.get(id)) {
            node.at = [left(*column), *top];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::canvas::tests::steps;
    use super::*;

    #[test]
    fn every_kind_is_made_and_is_what_it_was_called() {
        for (group, kinds) in GROUPS {
            for kind in kinds {
                assert_eq!(id(&made(kind)), *kind);
                assert_eq!(group_of(kind), Some(group));
            }
        }
        for recording in recordings() {
            assert!(matches!(made(&recording), Kind::Recording { .. }));
        }
    }

    #[test]
    fn what_goes_by_a_parameter_starts_with_what_that_can_be() {
        let mut graph = SoundGraph::default();
        let mut switch = made("switch");
        follow_first(&mut switch, &graph);
        assert!(switch.inputs().len() == 1, "there is no parameter yet");
        graph.parameters = of_the_engine();
        follow_first(&mut switch, &graph);
        assert_eq!(switch.follows(), Some((graph::SURFACE, true)));
        assert_eq!(switch.inputs().len(), Surface::ALL.len() + 1);
        let mut blend = made("blend");
        follow_first(&mut blend, &graph);
        assert_eq!(blend.follows(), Some((graph::SPEED, false)));
        assert_eq!(blend.inputs().len(), 2);
    }

    #[test]
    fn arranged_nodes_go_from_left_to_right_and_none_covers_another() {
        let mut graph = steps();
        assert!(is_unplaced(&graph));
        let size = |id: &str| {
            if id == "pick" {
                [160.0, 90.0]
            } else {
                [120.0, 50.0]
            }
        };
        arrange(&mut graph, &size);
        assert!(!is_unplaced(&graph));
        let at = |id: &str| graph.nodes[id].at;
        for (from, to) in [("a", "wood"), ("b", "wood"), ("wood", "pick")] {
            assert!(at(from)[0] + size(from)[0] < at(to)[0], "{from} {to}");
        }
        assert!(at("pick")[0] + 160.0 < graph.output.at[0]);
        let nodes: Vec<&String> = graph.nodes.keys().collect();
        for (n, one) in nodes.iter().enumerate() {
            for other in &nodes[n + 1..] {
                let apart = |axis: usize| {
                    at(one)[axis] + size(one)[axis] <= at(other)[axis]
                        || at(other)[axis] + size(other)[axis] <= at(one)[axis]
                };
                assert!(apart(0) || apart(1), "{one} {other}");
            }
        }
    }
}
