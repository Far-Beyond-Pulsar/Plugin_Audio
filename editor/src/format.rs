//! What an assistant is told about the files of the plugin, and what is wrong
//! with one that it writes. What is particular to one is in its own `format`.

use std::path::Path;

use audio_component::graph::{Parameter, SoundGraph, is_made};
use audio_component::mixer::MixerFile;
use audio_component::music::Music;
use plugin_editor_api::{
    AssetEditor, AssetFile, AssetFormat, AssetProblem, CheckedAsset, ProblemLevel,
};
use serde_json::{Map, Value, json};

use crate::document::{Content, Document};
use crate::fields::Range;
use crate::form::{Parametric, SMOOTH};

/// A file that an assistant can write. All that it is told is in English.
pub trait Written: Content {
    const EXTENSION: &'static str;
    const TITLE: &'static str;
    const SUMMARY: &'static str;

    /// How it is laid out ([`AssetFormat::describe`]).
    fn describe() -> Value;

    /// What is wrong with it, as a file of the project in the folder `project`.
    fn problems(&self, project: &Path) -> Vec<AssetProblem>;

    /// Fill in what the text left open. Nothing is wrong with it.
    fn complete(&mut self) {}
}

/// What the plugin, whose root is `origin`, registers for assistants.
pub fn formats(origin: &'static str) -> [AssetFormat; 3] {
    [
        format::<MixerFile>(origin),
        format::<SoundGraph>(origin),
        format::<Music>(origin),
    ]
}

fn format<C: Written>(origin: &'static str) -> AssetFormat {
    AssetFormat {
        origin,
        extension: C::EXTENSION,
        title: C::TITLE,
        summary: C::SUMMARY,
        describe: || C::describe().to_string(),
        check: check::<C>,
        editor: Some(AssetEditor::of::<Document<C>>()),
    }
}

fn check<C: Written>(at: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    // As it is after an undo, too: the tools refuse a text for a field that is
    // not in what is returned.
    let shared = C::parse(text)
        .map_err(|why| with_place(text, why))?
        .shared();
    let given: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if let Some(at) = too_large(&given, &shared, "") {
        return Err(format!("the number at `{at}` is too large"));
    }
    let mut content = C::from_shared(shared)?;
    let mut problems = content.problems(&at.project);
    let told = C::describe();
    let (kinds, file) = (&told["kinds"], &told["file"]);
    unknown(kinds, file, &as_saved(&content), "", &mut problems);
    problems.sort_by_key(|problem| problem.level);
    if !problems.iter().any(|p| p.level == ProblemLevel::Error) {
        content.complete();
    }
    Ok(CheckedAsset {
        text: content.to_text(),
        problems,
    })
}

/// `why` the text could not be read. Where the parser refuses a number that is
/// too large, it does not say which field has it.
fn with_place(text: &str, why: String) -> String {
    if !why.contains("number out of range") {
        return why;
    }
    let given = serde_json::from_str::<Value>(text).unwrap_or_default();
    match beyond_f32(&given, "") {
        Some(at) => format!("the number at `{at}` is too large"),
        None => why,
    }
}

/// Where `given` has the first number that is beyond what an `f32` holds.
fn beyond_f32(given: &Value, at: &str) -> Option<String> {
    match given {
        Value::Number(number) => {
            let number = number.as_f64()?;
            (number.abs() > f64::from(f32::MAX)).then(|| at.to_owned())
        }
        Value::Object(fields) => fields
            .iter()
            .find_map(|(name, field)| beyond_f32(field, &format!("{at}/{}", escaped(name)))),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(n, item)| beyond_f32(item, &format!("{at}/{n}"))),
        _ => None,
    }
}

/// Where `given` has a number that `held`, which was read from it, has none for:
/// it is beyond what an `f32` holds, and would be saved as nothing.
fn too_large(given: &Value, held: &Value, at: &str) -> Option<String> {
    match (given, held) {
        (Value::Number(_), Value::Null) => Some(at.to_owned()),
        (Value::Object(given), Value::Object(held)) => given.iter().find_map(|(name, given)| {
            let at = format!("{at}/{}", escaped(name));
            too_large(given, held.get(name)?, &at)
        }),
        (Value::Array(given), Value::Array(held)) => {
            let mut items = given.iter().zip(held).enumerate();
            items.find_map(|(n, (given, held))| too_large(given, held, &format!("{at}/{n}")))
        }
        _ => None,
    }
}

/// Finds the fields of `held` that `told` ([`Written::describe`]) does not
/// have: a newer engine's, or one that is misspelled. They are kept. `kinds` are
/// what else the things that are under an id of their own have.
fn unknown(kinds: &Value, told: &Value, held: &Value, at: &str, problems: &mut Vec<AssetProblem>) {
    for (name, held) in held.as_object().into_iter().flatten() {
        let at = format!("{at}/{}", escaped(name));
        let Some(field) = told.get(name) else {
            let why = format!("There is no field `{name}` here: it is kept, and does nothing.");
            problems.push(warning(at, why));
            continue;
        };
        if let Some(each) = field.get("each") {
            for (n, item) in held.as_array().into_iter().flatten().enumerate() {
                unknown(kinds, each, item, &format!("{at}/{n}"), problems);
            }
        }
        if let Some(fields) = field.get("fields") {
            unknown(kinds, fields, held, &at, problems);
        }
        if let Some(common) = field.get("under_each_id").and_then(Value::as_object) {
            for (id, item) in held.as_object().into_iter().flatten() {
                let mut told = common.clone();
                let kind = item["kind"].as_str().unwrap_or_default();
                told.extend(
                    kinds[kind]["fields"]
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                );
                let at = format!("{at}/{}", escaped(id));
                unknown(kinds, &Value::Object(told), item, &at, problems);
            }
        }
    }
}

/// `name` as a part of a JSON pointer.
pub fn escaped(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

// ── What is wrong ───────────────────────────────────────────────────────────

/// The whole file is of no use, or what it says has two meanings: it is not
/// written.
pub fn error(at: impl Into<String>, message: impl Into<String>) -> AssetProblem {
    AssetProblem {
        level: ProblemLevel::Error,
        at: at.into(),
        message: message.into(),
    }
}

/// A part of it does nothing, and the rest plays.
pub fn warning(at: impl Into<String>, message: impl Into<String>) -> AssetProblem {
    AssetProblem {
        level: ProblemLevel::Warning,
        ..error(at, message)
    }
}

/// What is wrong with the names of the parameters.
pub fn parameters(content: &impl Parametric) -> Vec<AssetProblem> {
    let mut problems = Vec::new();
    for (at, Parameter { name, .. }) in content.parameters().iter().enumerate() {
        let here = format!("/parameters/{at}/name");
        if name.trim().is_empty() {
            problems.push(error(here, "The parameter has no name."));
        } else if content.find(name) != Some(at) {
            let why = format!("Another parameter before it is called `{name}` too.");
            problems.push(error(here, why));
        }
    }
    problems
}

/// Says so when the project has no recording `file`, which is named at `at`. It
/// is looked for where a game does.
pub fn missing(project: &Path, file: &str, at: String) -> Option<AssetProblem> {
    let file = file.trim();
    if file.is_empty() || is_made(file) {
        return None;
    }
    let places = [project.join(file), project.join("assets").join(file)];
    let is_there = |path: &std::path::PathBuf| engine_fs::virtual_fs::is_file(path);
    let is_missing = !places.iter().any(is_there);
    is_missing.then(|| {
        let why = format!("The project has no file `{file}`. It is silent until there is one.");
        warning(at, why)
    })
}

// ── How it is laid out ──────────────────────────────────────────────────────

/// A field: its name, what it is, and how far the editor's control of it goes.
pub type Field = (&'static str, &'static str, Option<Range>);

/// What holds for the numbers of every format.
pub const RANGES: &str = "A `range` is what the editor offers. A number outside it is kept in the \
     file, and is brought to what can be played where that is needed.";

/// `content` as it is saved.
pub fn as_saved(content: &impl Content) -> Value {
    serde_json::from_str(&content.to_text()).unwrap_or_default()
}

/// As it is written, not as its nearest `f64`.
fn plain(number: f32) -> Value {
    serde_json::from_str(&number.to_string()).unwrap_or_default()
}

/// The fields `of` something, which is `defaults` when nothing is said.
pub fn fields(defaults: &Value, of: &[Field]) -> Value {
    let told = of.iter().map(|(name, what, range)| {
        let mut field = Map::from_iter([("what".to_owned(), json!(what))]);
        // A text without a default has to be given.
        let default = defaults.get(*name).filter(|default| **default != json!(""));
        if let Some(default) = default {
            field.insert("default".into(), default.clone());
        }
        if let Some(range) = range {
            let ends = json!([plain(range.min), plain(range.max)]);
            field.insert("range".into(), ends);
            if !range.unit.is_empty() {
                field.insert("unit".into(), json!(range.unit));
            }
        }
        ((*name).to_owned(), Value::Object(field))
    });
    Value::Object(told.collect())
}

/// The fields of a parameter, of a sound graph or music.
pub fn parameter() -> Value {
    let graph = SoundGraph {
        parameters: vec![Parameter::default()],
        ..SoundGraph::default()
    };
    fields(
        &as_saved(&graph)["parameters"][0],
        &[
            (
                "name",
                "What the file and the game call it. Capitals do not matter.",
                None,
            ),
            (
                "value",
                "What it is until the game sets it: a number or a text. That also says which of \
                 the two it holds.",
                None,
            ),
            (
                "range",
                "Optional, of a number: [least, most] that the editor offers. The game may set \
                 any number.",
                None,
            ),
            (
                "smooth",
                "Of a number: seconds in which most of a change is taken over.",
                Some(SMOOTH),
            ),
            (
                "choices",
                "Of a text: the texts it can be, for the editor to offer.",
                None,
            ),
        ],
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use core::prelude::v1::test;

    use super::*;

    /// Check `text` as a file of a project that is empty.
    pub fn checked<C: Written>(text: &Value) -> Result<CheckedAsset, String> {
        let dir = tempfile::tempdir().unwrap();
        let relative = format!("assets/a.{}", C::EXTENSION);
        let file = AssetFile {
            project: dir.path().to_path_buf(),
            path: dir.path().join(&relative),
            relative,
        };
        check::<C>(&file, &text.to_string())
    }

    fn found<C: Written>(text: &Value, level: ProblemLevel) -> Vec<String> {
        let problems = checked::<C>(text).unwrap().problems.into_iter();
        let mut at: Vec<String> = problems
            .filter(|problem| problem.level == level)
            .map(|problem| problem.at)
            .collect();
        at.sort();
        at
    }

    /// Where the errors of `text` are, sorted.
    pub fn errors<C: Written>(text: &Value) -> Vec<String> {
        found::<C>(text, ProblemLevel::Error)
    }

    /// Where the warnings of `text` are, sorted.
    pub fn warnings<C: Written>(text: &Value) -> Vec<String> {
        found::<C>(text, ProblemLevel::Warning)
    }

    /// Whether `told` describes the fields that `saved` has, and no others.
    pub fn assert_describes(told: &Value, saved: &Value, at: &str) {
        let names = |of: &Value| -> Vec<String> {
            let of = of.as_object().unwrap_or_else(|| panic!("{at}: {of}"));
            let mut names: Vec<String> = of.keys().cloned().collect();
            names.sort();
            names
        };
        assert_eq!(names(told), names(saved), "{at}");
        for (name, value) in saved.as_object().unwrap() {
            let (field, at) = (&told[name], format!("{at}/{name}"));
            if let Some(each) = field.get("each") {
                for item in value.as_array().unwrap() {
                    assert_describes(each, item, &at);
                }
            }
            if let Some(fields) = field.get("fields") {
                assert_describes(fields, value, &at);
            }
        }
    }

    /// The example is right, and stays as it is when it is written twice.
    pub fn assert_example<C: Written>() {
        let example = &C::describe()["example"];
        let once = checked::<C>(example).unwrap();
        assert!(once.works(), "{:?}", once.problems);
        let again: Value = serde_json::from_str(&once.text).unwrap();
        assert_eq!(checked::<C>(&again).unwrap().text, once.text);
    }

    #[test]
    fn every_file_of_the_plugin_that_is_edited_has_a_format() {
        let formats = formats("audio_plugin");
        let extensions = formats.each_ref().map(|format| format.extension);
        assert_eq!(extensions, ["mixer", "sound", "music"]);
        for format in formats {
            let told: Value = serde_json::from_str(&(format.describe)()).unwrap();
            assert!(told["file"].is_object() && told["example"].is_object());
        }
        assert_example::<MixerFile>();
        assert_example::<SoundGraph>();
        assert_example::<Music>();
    }

    #[test]
    fn a_text_that_is_no_such_file_is_refused_with_the_reason() {
        let newer = json!({"version": 99});
        for why in [
            checked::<MixerFile>(&newer),
            checked::<SoundGraph>(&newer),
            checked::<Music>(&newer),
        ] {
            assert!(why.unwrap_err().contains("newer version"));
        }
        let kind = json!({"nodes": {"a": {"kind": "echo"}}});
        assert!(checked::<SoundGraph>(&kind).unwrap_err().contains("echo"));
        let text = json!({"tempo": "fast"});
        assert!(checked::<Music>(&text).unwrap_err().contains("fast"));
    }

    #[test]
    fn a_number_that_would_be_saved_as_none_is_refused() {
        // The second may be left out: it would be gone without a word.
        for (at, music) in [
            ("/volume", json!({"volume": 1.0e39})),
            (
                "/sections/0/tempo",
                json!({"sections": [{"name": "A", "tempo": 1.0e39}]}),
            ),
        ] {
            let why = checked::<Music>(&music).unwrap_err();
            assert!(why.contains(at) && why.contains("too large"), "{why}");
        }
        // What this build does not know is kept as it is.
        let unknown = json!({"sections": [{"name": "A"}], "seed": 1.0e39});
        assert!(checked::<Music>(&unknown).unwrap().works());
    }

    /// The tools refuse a text for a field that is not in what is returned.
    #[test]
    fn a_field_that_nobody_knows_is_kept_and_is_said() {
        fn assert_said<C: Written>(text: &Value, at: &[&str]) {
            let checked = checked::<C>(text).unwrap();
            let kept: Value = serde_json::from_str(&checked.text).unwrap();
            let said = checked.problems.iter();
            let said = said.filter(|problem| problem.message.contains("no field"));
            let mut said: Vec<&str> = said.map(|problem| problem.at.as_str()).collect();
            said.sort_unstable();
            assert_eq!(said, at);
            for at in at {
                assert_eq!(kept.pointer(at), text.pointer(at), "{at}");
            }
            assert!(checked.works(), "{:?}", checked.problems);
        }
        assert_said::<MixerFile>(
            &json!({
                "buses": [{"name": "Master", "id": 7, "compressor": {"knee": 2}}],
                "mixes": [{"name": "Quiet", "changes": [{"bus": "Master", "volum": -3}]}],
                "ducking": [], "scenes": [{"id": 1}],
            }),
            &[
                "/buses/0/compressor/knee",
                "/buses/0/id",
                "/mixes/0/changes/0/volum",
                "/scenes",
            ],
        );
        assert_said::<SoundGraph>(
            &json!({
                "made by": "me", "output": {"from": "a/b", "echo": true},
                "parameters": [{"name": "speed", "id": 1, "unit": "m/s"}],
                "nodes": {
                    "a/b": {"kind": "random", "weight": 1,
                        "branches": [{"from": "c", "weigth": 2.5}]},
                    "c": {"kind": "recording", "recording": "step_wood", "looping": true},
                },
            }),
            &[
                "/made by",
                "/nodes/a~1b/branches/0/weigth",
                "/nodes/a~1b/weight",
                "/nodes/c/looping",
                "/output/echo",
                "/parameters/0/id",
                "/parameters/0/unit",
            ],
        );
        assert_said::<Music>(
            &json!({
                "layers": {"curve": "slow"}, "change": {"fadeout": 1},
                "parameters": [{"name": "danger"}],
                "rules": [{"to": "A", "fade_ot": 1}],
                "sections": [{
                    "name": "A", "id": "x", "when": {"by": "danger", "over": 1},
                    "layers": [{"file": "a.ogg", "when": {"by": "danger", "under": 1}}],
                }],
            }),
            &[
                "/change/fadeout",
                "/layers/curve",
                "/rules/0/fade_ot",
                "/sections/0/id",
                "/sections/0/layers/0/file",
                "/sections/0/layers/0/when/under",
                "/sections/0/when/over",
            ],
        );
    }

    #[test]
    fn a_recording_is_looked_for_where_a_game_does() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("assets/audio");
        engine_fs::virtual_fs::create_dir_all(&folder).unwrap();
        engine_fs::virtual_fs::write_file(&folder.join("rain.ogg"), b"").unwrap();
        let missing = |file: &str| missing(dir.path(), file, String::new()).is_some();
        assert!(!missing("assets/audio/rain.ogg") && !missing("audio/rain.ogg"));
        assert!(missing("audio/wind.ogg"));
        // What is wrong with these is said elsewhere.
        assert!(!missing(" ") && !missing("other.sound"));
    }

    #[test]
    fn parameters_have_names_of_their_own() {
        let parameters = json!([{"name": "Speed"}, {"name": " speed"}, {"name": ""}]);
        let found = ["/parameters/1/name", "/parameters/2/name"];
        let graph = json!({
            "parameters": parameters, "output": {"from": "a"},
            "nodes": {"a": {"kind": "recording", "recording": "step_wood"}},
        });
        assert_eq!(errors::<SoundGraph>(&graph), found);
        let music = json!({"parameters": parameters, "sections": [{"name": "A"}]});
        assert_eq!(errors::<Music>(&music), found);
    }
}
