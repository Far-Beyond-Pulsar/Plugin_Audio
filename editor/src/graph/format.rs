//! A sound graph as an assistant is told of it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use audio_component::graph::{self, Fault, Kind, Problem, SoundGraph, check};
use audio_component::recorded::Bank;
use plugin_editor_api::AssetProblem;
use serde_json::{Value, json};

use super::edit::{self, OUTPUT};
use super::properties::{QUIETER, SHIFT, TIMES, WAIT, WEIGHT};
use crate::fields::{PITCH, VOLUME};
use crate::format::{
    Field, RANGES, Written, as_saved, error, escaped, fields, missing, parameter, parameters,
    warning,
};

const FILE: [Field; 4] = [
    ("version", "The version of the format.", None),
    (
        "parameters",
        "Values of the game that the sound follows. The engine sets those in \
         `engine_parameters` by itself, where a file has them.",
        None,
    ),
    ("output", "What is heard in the end.", None),
    (
        "nodes",
        "An object: each node under an id of your choice. What is connected to the output, by \
         way of others or not, is heard.",
        None,
    ),
];

const OUT: [Field; 3] = [
    ("from", "The id of the node that is heard.", None),
    ("volume", "How loud all of it is.", Some(VOLUME)),
    ("at", PLACE, None),
];

const PLACE: &str = "Where the editor shows it: [x, y]. Sound goes from left to right. Leave it \
     out everywhere, and all are put in their places.";

const FROM: Field = ("from", "The id of the node it plays.", None);

/// What a node of a kind does, its fields, and those of each item of its list.
struct About {
    kind: &'static str,
    what: &'static str,
    fields: &'static [Field],
    list: Option<(&'static str, &'static [Field])>,
}

const fn about(
    kind: &'static str,
    what: &'static str,
    fields: &'static [Field],
    list: Option<(&'static str, &'static [Field])>,
) -> About {
    About {
        kind,
        what,
        fields,
        list,
    }
}

const BRANCHES: Field = ("branches", "What it plays.", None);

const KINDS: [About; 12] = [
    about(
        "file",
        "A sound file of the project.",
        &[
            ("file", "Its path from the project's folder.", None),
            ("volume", "How loud it is.", Some(VOLUME)),
            ("pitch", "How high it is, in semitones.", Some(PITCH)),
            ("looping", "It plays without an end.", None),
        ],
        None,
    ),
    about(
        "recording",
        "A recording that comes with the engine, another take each time.",
        &[
            ("recording", "One of `recordings`.", None),
            ("volume", "How loud it is.", Some(VOLUME)),
            ("pitch", "How high it is, in semitones.", Some(PITCH)),
        ],
        None,
    ),
    about(
        "random",
        "One of its branches, by chance. A branch without `from` is silence.",
        &[
            BRANCHES,
            ("repeats", "The same one may come twice in a row.", None),
        ],
        Some((
            "branches",
            &[
                FROM,
                (
                    "weight",
                    "Twice as much is picked twice as often.",
                    Some(WEIGHT),
                ),
            ],
        )),
    ),
    about(
        "turns",
        "The next of its branches each time it is played.",
        &[BRANCHES],
        Some(("branches", &[FROM])),
    ),
    about(
        "row",
        "Its branches one after the other, without a gap.",
        &[BRANCHES],
        Some(("branches", &[FROM])),
    ),
    about(
        "layers",
        "All its branches at once.",
        &[BRANCHES],
        Some((
            "branches",
            &[FROM, ("volume", "How loud it is.", Some(VOLUME))],
        )),
    ),
    about(
        "switch",
        "The branch that a text parameter names as the sound starts.",
        &[
            ("by", "The name of a parameter that holds a text.", None),
            BRANCHES,
            ("otherwise", "The id of the node for any other text.", None),
        ],
        Some((
            "branches",
            &[FROM, ("is", "The text that it is played for.", None)],
        )),
    ),
    about(
        "blend",
        "All its branches at once, each as loud as a number parameter says at any time: an \
         engine by its speed.",
        &[
            ("by", "The name of a parameter that holds a number.", None),
            BRANCHES,
        ],
        Some((
            "branches",
            &[
                FROM,
                ("within", "[from, to] of the number: heard in full.", None),
                (
                    "fade",
                    "How far beyond them it is still heard, less and less.",
                    None,
                ),
            ],
        )),
    ),
    about(
        "vary",
        "What it plays a little different each time.",
        &[
            FROM,
            ("volume", "Up to so much quieter.", Some(QUIETER)),
            (
                "pitch",
                "Up to so many semitones higher or lower.",
                Some(SHIFT),
            ),
        ],
        None,
    ),
    about(
        "follow",
        "How loud and how high it is follows a number parameter at any time.",
        &[
            FROM,
            ("by", "The name of a parameter that holds a number.", None),
            (
                "points",
                "In between it goes evenly from one to the next.",
                None,
            ),
        ],
        Some((
            "points",
            &[
                ("at", "The number that the parameter has.", None),
                ("volume", "How loud it is there.", Some(VOLUME)),
                ("pitch", "How high it is there, in semitones.", Some(PITCH)),
            ],
        )),
    ),
    about(
        "delay",
        "What it plays some seconds later.",
        &[
            FROM,
            (
                "seconds",
                "[least, most]: another time in between, each time.",
                Some(WAIT),
            ),
        ],
        None,
    ),
    about(
        "repeat",
        "What it plays again and again, picked anew each time.",
        &[
            FROM,
            ("times", "How often. 0 is without an end.", Some(TIMES)),
            (
                "gap",
                "[least, most] seconds of silence between two of them.",
                Some(WAIT),
            ),
        ],
        None,
    ),
];

/// A node of `kind` as it is saved, with one item in its `list`.
fn node(kind: &str, list: Option<&str>) -> Value {
    let mut node = json!({"kind": kind});
    if let Some(list) = list {
        node[list] = json!([{}]);
    }
    let graph = json!({"nodes": {"it": node}}).to_string();
    let graph = SoundGraph::parse(&graph).unwrap_or_default();
    as_saved(&graph)["nodes"]["it"].take()
}

fn kinds() -> Value {
    let told = KINDS.iter().map(|about| {
        let mut told = fields(&node(about.kind, None), about.fields);
        if let Some((list, each)) = about.list {
            let one = node(about.kind, Some(list));
            told[list]["each"] = fields(&one[list][0], each);
        }
        let told = json!({"what": about.what, "fields": told});
        (about.kind.to_owned(), told)
    });
    Value::Object(told.collect())
}

/// The nodes that play something. Those that go by a parameter that there is none
/// of are silent, and so is a circle.
fn sounding(graph: &SoundGraph) -> BTreeSet<&str> {
    let mut sounding = BTreeSet::new();
    loop {
        let before = sounding.len();
        for (id, node) in &graph.nodes {
            let sounds = match &node.kind {
                Kind::File { file, .. } => !file.trim().is_empty() && !graph::is_made(file),
                Kind::Recording { recording, .. } => Bank::named(recording).is_some(),
                kind => {
                    let follows = kind.follows().is_none_or(|(by, is_text)| {
                        let held = graph.parameter(by).map(|at| &graph.parameters[at].value);
                        held.is_some_and(|value| matches!(value, graph::Value::Text(_)) == is_text)
                    });
                    let mut inputs = kind.inputs().into_iter().flatten();
                    follows && inputs.any(|from| sounding.contains(from.as_str()))
                }
            };
            if sounds {
                sounding.insert(id.as_str());
            }
        }
        if sounding.len() == before {
            return sounding;
        }
    }
}

fn fault(graph: &SoundGraph, problem: &Problem) -> String {
    let kind = problem.node.as_ref().and_then(|id| graph.nodes.get(id));
    match (&problem.what, kind.map(|node| &node.kind)) {
        (Fault::Unconnected, None) => {
            "The output plays nothing: `from` is the id of a node in `nodes`.".to_owned()
        }
        (Fault::Unconnected, _) => {
            "It plays nothing: none of its `from` is the id of a node.".to_owned()
        }
        (Fault::Circle, _) => "It would play itself, by way of `from`.".to_owned(),
        (Fault::NoFile, Some(Kind::Recording { recording, .. })) => {
            format!("The engine has no recording `{recording}`: `recordings` lists them.")
        }
        (Fault::NoFile, _) => "It names no `file`.".to_owned(),
        (Fault::GraphInGraph, _) => {
            "A graph plays recordings, not another graph or music.".to_owned()
        }
        (Fault::NoParameter(by), _) => format!("There is no parameter called `{by}`."),
        (Fault::OtherParameter(by), _) => {
            format!(
                "`{by}` holds the wrong thing: a switch goes by a text, the others by a number."
            )
        }
    }
}

/// A small graph: a step that depends on the ground, a little different each time.
fn example() -> Value {
    json!({
        "version": graph::VERSION,
        "parameters": [
            {"name": "surface", "value": "stone", "choices": ["stone", "wood"]},
        ],
        "output": {"from": "a little different"},
        "nodes": {
            "a little different": {
                "kind": "vary", "from": "by surface", "volume": 2, "pitch": 1,
            },
            "by surface": {
                "kind": "switch", "by": "surface",
                "branches": [{"from": "wood", "is": "wood"}], "otherwise": "stone",
            },
            "wood": {"kind": "recording", "recording": Bank::StepWood.name()},
            "stone": {"kind": "recording", "recording": Bank::StepStone.name()},
        },
    })
}

impl Written for SoundGraph {
    const EXTENSION: &'static str = graph::EXTENSION;
    const TITLE: &'static str = "Sound graph";
    const SUMMARY: &'static str = "Which recordings make up a sound each time it is played, and \
         how they are picked, layered and varied.";

    fn describe() -> Value {
        let saved = as_saved(&Self::default());
        let mut file = fields(&saved, &FILE);
        file["parameters"]["each"] = parameter();
        file["output"]["fields"] = fields(&saved["output"], &OUT);
        let common: [Field; 2] = [
            ("kind", "One of `kinds`, which says what else it has.", None),
            ("at", PLACE, None),
        ];
        file["nodes"]["under_each_id"] = fields(&json!({}), &common);
        let engine = Self {
            parameters: edit::of_the_engine(),
            ..Self::default()
        };
        let recordings: Vec<&str> = Bank::ALL.iter().map(|bank| bank.name()).collect();
        json!({
            "file": file,
            "kinds": kinds(),
            "recordings": recordings,
            "engine_parameters": as_saved(&engine)["parameters"],
            "ranges": RANGES,
            "example": example(),
        })
    }

    fn problems(&self, project: &Path) -> Vec<AssetProblem> {
        let heard = |id: &str| {
            let from = self.output.from.as_ref();
            from.is_some_and(|from| self.reaches(from, id))
        };
        // The rest of the graph plays without it.
        let of = |id: &str, what: String| {
            let mut problem = warning(format!("/nodes/{}", escaped(id)), what);
            if !heard(id) {
                problem.message += " Nothing that is heard is connected to it.";
            }
            problem
        };
        let mut problems = parameters(self);
        let found = check(self);
        problems.extend(found.iter().map(|problem| {
            let what = fault(self, problem);
            match &problem.node {
                Some(id) => of(id, what),
                None => error("/output/from", what),
            }
        }));
        let from = self.output.from.as_ref();
        let from = from.filter(|from| self.nodes.contains_key(*from));
        if from.is_some_and(|from| !sounding(self).contains(from.as_str())) {
            let what = "Nothing is heard: see what is wrong with the nodes that it plays.";
            problems.push(error("/output/from", what));
        }
        for (id, node) in &self.nodes {
            if id.trim().is_empty() || id == OUTPUT {
                let what = "A node cannot have this id. Choose another one.";
                problems.push(error(format!("/nodes/{}", escaped(id)), what));
            }
            for from in node.kind.inputs().into_iter().flatten() {
                if !self.nodes.contains_key(from) {
                    problems.push(of(id, format!("It plays `{from}`, which is no node.")));
                }
            }
            if let Kind::File { file, .. } = &node.kind {
                let at = format!("/nodes/{}/file", escaped(id));
                problems.extend(missing(project, file, at));
            }
        }
        problems
    }

    /// Where nobody put the nodes anywhere, they are put in their places, about
    /// as large as they are drawn.
    fn complete(&mut self) {
        if !edit::is_unplaced(self) {
            return;
        }
        let nodes = self.nodes.iter();
        let inputs: BTreeMap<String, usize> = nodes
            .map(|(id, node)| (id.clone(), node.kind.inputs().len()))
            .collect();
        edit::arrange(self, &|id| {
            let inputs = inputs.get(id).copied().unwrap_or(1);
            [160.0, 40.0 + 22.0 * inputs as f32]
        });
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::super::canvas;
    use super::*;
    use crate::document::tests::{assert_unknown_is_kept, with_text};
    use crate::format::tests::{assert_describes, checked, errors, warnings};

    /// A graph with a node of the kind called `it`, with every input connected:
    /// those that are not are left out.
    fn connected(about: &About) -> SoundGraph {
        let mut node = json!({"kind": about.kind});
        if let Some((list, _)) = about.list {
            node[list] = json!([{}]);
        }
        let graph = json!({"nodes": {"it": node}}).to_string();
        let mut graph = SoundGraph::parse(&graph).unwrap();
        for node in graph.nodes.values_mut() {
            for input in node.kind.inputs_mut() {
                *input = Some("x".to_owned());
            }
        }
        graph
    }

    #[test]
    fn it_says_what_every_field_of_every_kind_is() {
        let told = SoundGraph::describe();
        let of_the_editor = edit::GROUPS
            .iter()
            .flat_map(|(_, kinds)| kinds.iter().copied());
        let mut kinds: Vec<&str> = of_the_editor.chain(["recording"]).collect();
        kinds.sort_unstable();
        let mut described: Vec<&str> = KINDS.iter().map(|about| about.kind).collect();
        described.sort_unstable();
        assert_eq!(described, kinds);

        for about in &KINDS {
            let mut saved = as_saved(&connected(about));
            let saved = saved["nodes"]["it"].as_object_mut().unwrap();
            for common in ["kind", "at"] {
                assert!(saved.remove(common).is_some());
                let told = &told["file"]["nodes"]["under_each_id"];
                assert!(told[common].is_object());
            }
            let told = &told["kinds"][about.kind]["fields"];
            assert_describes(told, &json!(saved), about.kind);
        }

        let graph = json!({
            "parameters": [{"name": "a", "range": [0, 1], "smooth": 1, "choices": ["b"]}],
            "output": {"from": "it"},
        });
        let graph = SoundGraph::parse(&graph.to_string()).unwrap();
        assert_describes(&told["file"], &as_saved(&graph), "");
        assert_eq!(
            told["kinds"]["random"]["fields"]["repeats"]["default"],
            json!(false)
        );
        let engine = told["engine_parameters"].as_array().unwrap();
        assert!(
            engine
                .iter()
                .any(|parameter| parameter["name"] == graph::SPEED)
        );
    }

    #[test]
    fn a_graph_is_refused_when_nothing_of_it_is_heard() {
        let mut graph = json!({
            "output": {"from": "all"},
            "nodes": {
                "all": {"kind": "layers", "branches": [
                    {"from": "a/b"}, {"from": "gone"}, {"from": "moon"}, {"from": "text"},
                    {"from": "round"},
                ]},
                "a/b": {"kind": "file"},
                "moon": {"kind": "recording", "recording": "step_moon"},
                // It has something to play, and no parameter to go by.
                "text": {"kind": "switch", "by": "surface", "otherwise": "wood"},
                "wood": {"kind": "recording", "recording": "step_wood"},
                "round": {"kind": "vary", "from": "round"},
            },
        });
        let faults = [
            "/nodes/all",
            "/nodes/a~1b",
            "/nodes/moon",
            "/nodes/round",
            "/nodes/text",
        ];
        let mut faults = faults.map(str::to_owned);
        faults.sort();
        assert_eq!(errors::<SoundGraph>(&graph), ["/output/from"]);
        assert_eq!(warnings::<SoundGraph>(&graph), faults);
        // With one branch that sounds, the others may wait.
        graph["nodes"]["all"]["branches"][1]["from"] = json!("wood");
        assert_eq!(errors::<SoundGraph>(&graph), [""; 0]);
        faults.sort_by_key(|at| at == "/nodes/all");
        assert_eq!(warnings::<SoundGraph>(&graph), faults[..4]);
        assert_eq!(errors::<SoundGraph>(&json!({})), ["/output/from"]);
    }

    #[test]
    fn what_the_add_buttons_make_can_be_written() {
        let mut graph = SoundGraph::parse(&example().to_string()).unwrap();
        graph.parameters.extend(edit::of_the_engine().pop());
        // One of each, connected to what is heard, with nothing chosen yet.
        let kinds = edit::GROUPS.iter().flat_map(|(_, kinds)| kinds.iter());
        let mut all = edit::made("layers");
        edit::add_branch(&mut all, graph.output.from.take());
        for kind in kinds {
            let mut made = edit::made(kind);
            edit::follow_first(&mut made, &graph);
            edit::add_branch(&mut made, None);
            edit::add_branch(&mut all, Some((*kind).to_owned()));
            let node = graph::Node {
                at: [0.0, 0.0],
                kind: made,
            };
            graph.nodes.insert((*kind).to_owned(), node);
        }
        let node = graph::Node {
            at: [0.0, 0.0],
            kind: all,
        };
        graph.nodes.insert("all".to_owned(), node);
        graph.output.from = Some("all".to_owned());
        let checked = checked::<SoundGraph>(&as_saved(&graph)).unwrap();
        assert!(checked.works(), "{:?}", checked.problems);
        assert!(!checked.problems.is_empty());
    }

    #[test]
    fn a_fault_that_nobody_hears_and_a_file_to_come_stop_nothing() {
        let graph = json!({
            "output": {"from": "rain"},
            "nodes": {
                "rain": {"kind": "file", "file": "audio/rain.ogg"},
                "loose": {"kind": "random"},
            },
        });
        let checked = checked::<SoundGraph>(&graph).unwrap();
        assert!(checked.works());
        let mut at: Vec<&str> = checked.problems.iter().map(|p| p.at.as_str()).collect();
        at.sort_unstable();
        assert_eq!(at, ["/nodes/loose", "/nodes/rain/file"]);
    }

    #[test]
    fn nodes_that_nobody_placed_are_placed_and_others_stay() {
        let mut graph = SoundGraph::describe()["example"].take();
        let text = checked::<SoundGraph>(&graph).unwrap().text;
        assert!(!edit::is_unplaced(&SoundGraph::parse(&text).unwrap()));
        graph["nodes"]["wood"]["at"] = json!([5.0, 6.0]);
        let text = checked::<SoundGraph>(&graph).unwrap().text;
        let placed = SoundGraph::parse(&text).unwrap();
        assert_eq!(placed.nodes["wood"].at, [5.0, 6.0]);
        assert_eq!(placed.nodes["stone"].at, [0.0, 0.0]);
    }

    #[gpui::test]
    fn what_nobody_knows_is_kept_by_the_editor_in_every_part(cx: &mut gpui::TestAppContext) {
        let mut graph = SoundGraph {
            parameters: edit::of_the_engine(),
            ..SoundGraph::default()
        };
        for about in &KINDS {
            let node = connected(about).nodes.remove("it").unwrap();
            graph.nodes.insert(about.kind.to_owned(), node);
        }
        let turns = &mut graph.nodes.get_mut("turns").unwrap().kind;
        edit::add_branch(turns, None);
        let change = |graph: &mut SoundGraph| {
            graph.output.volume = -3.0;
            graph.rename_parameter(0, "Ground");
            graph.parameters.swap(0, 1);
            let turns = &mut graph.nodes.get_mut("turns").unwrap().kind;
            edit::raise_branch(turns, 1);
            // As the canvas gives it back, which is also how nodes are pasted.
            let shown = canvas::show(graph, &canvas::Marks::default());
            canvas::read(&shown, graph);
        };
        assert_unknown_is_kept(&graph, &["nodes"], change, cx);
    }

    #[test]
    fn a_branch_that_is_raised_takes_all_it_has_along() {
        for kind in ["turns", "row"] {
            let mut graph = json!({"nodes": {"it": {
                "kind": kind, "branches": [{"from": "a", "later": 1}, {"from": "b", "later": 2}],
            }}});
            let mut raised = SoundGraph::parse(&graph.to_string()).unwrap();
            edit::raise_branch(&mut raised.nodes.get_mut("it").unwrap().kind, 1);
            let branches = &mut graph["nodes"]["it"]["branches"];
            branches.as_array_mut().unwrap().reverse();
            assert_eq!(as_saved(&raised)["nodes"]["it"]["branches"], *branches);
        }
    }

    #[gpui::test]
    fn a_file_with_a_kind_that_nobody_knows_is_left_alone(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Later.sound");
        let text = r#"{"nodes": {"a": {"kind": "echo", "seconds": 1}}}"#;
        let (document, cx) = with_text::<SoundGraph>(&path, text, cx);
        document.update(cx, |document, cx| {
            assert!(!document.can_edit());
            assert!(document.trouble().is_some_and(|why| why.contains("echo")));
            document.edit("volume", cx, |graph| graph.output.volume = -3.0);
            document.save(cx);
            assert!(!document.is_changed(), "nothing is written");
        });
        let there = engine_fs::virtual_fs::read_to_string(&path).unwrap();
        assert_eq!(there, text);
    }
}
