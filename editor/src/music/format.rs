//! Music as an assistant is told of it.

use std::path::Path;

use audio_component::music::{self, Blend, Case, Fault, Layer, Music, Place, Section, Time, check};
use plugin_editor_api::AssetProblem;
use serde_json::{Value, json};

use super::properties::{BARS, BEATS, EVERY, FADE, PICKUP, RING, TEMPO, TIMES};
use crate::fields::VOLUME;
use crate::format::{
    Field, RANGES, Written, as_saved, error, fields, missing, parameter, parameters, warning,
};

const FILE: [Field; 10] = [
    ("version", "The version of the format.", None),
    (
        "tempo",
        "Beats a minute, where a section has no tempo of its own.",
        Some(TEMPO),
    ),
    (
        "beats",
        "Beats in a bar, where a section has none of its own.",
        Some(BEATS),
    ),
    ("volume", "How loud all of it is.", Some(VOLUME)),
    (
        "start",
        "Optional: the name of the section it begins with. Left out, it is the one that is \
         called for, or the first.",
        None,
    ),
    (
        "parameters",
        "Values of the game that the music follows.",
        None,
    ),
    (
        "layers",
        "How layers come and go as the game changes.",
        None,
    ),
    (
        "change",
        "How it goes from one section to another, where no rule says otherwise.",
        None,
    ),
    (
        "rules",
        "Changes between two sections. The first that fits counts.",
        None,
    ),
    (
        "sections",
        "The parts of the piece, such as calm and fight. It needs one.",
        None,
    ),
];

const BLEND: [Field; 2] = [
    ("on", ON, None),
    ("fade", "Seconds a layer fades in or out over.", Some(FADE)),
];

const ON: &str = "When it happens: one of `times`.";

const CHANGE: [Field; 6] = [
    ("on", ON, None),
    (
        "every",
        "On every so many beats or bars of the section it leaves.",
        Some(EVERY),
    ),
    (
        "fade_out",
        "How long the section it leaves fades out. At its end it rings out instead.",
        Some(FADE),
    ),
    ("fade_in", "How long the next one fades in.", Some(FADE)),
    (
        "through",
        "Optional: the name of a section that plays once in between.",
        None,
    ),
    (
        "same_place",
        "The next one begins at the bar and beat where the other was left. Left out, it is false.",
        None,
    ),
];

/// Before those of its [`CHANGE`].
const RULE: [Field; 2] = [
    (
        "from",
        "Optional: the name of the section it leaves. Left out, it is any.",
        None,
    ),
    (
        "to",
        "Optional: the name of the section it goes to. Left out, it is any.",
        None,
    ),
];

const SECTION: [Field; 10] = [
    (
        "name",
        "What the file and scripts call it. Capitals do not matter, and no two are the same.",
        None,
    ),
    ("tempo", "Optional: beats a minute of its own.", Some(TEMPO)),
    ("beats", "Optional: beats in a bar of its own.", Some(BEATS)),
    (
        "bars",
        "How long it is. At 0 it is as long as its longest recording.",
        Some(BARS),
    ),
    (
        "pickup",
        "How much of its recordings comes before the first bar. Left out, it is 0.",
        Some(PICKUP),
    ),
    (
        "tail",
        "How long its recordings may ring on after the last bar.",
        Some(RING),
    ),
    (
        "when",
        "Optional: when the game calls for it. One without is only led to by others, or named by \
         a script.",
        None,
    ),
    (
        "times",
        "How often it plays. 0 is until another one is called for.",
        Some(TIMES),
    ),
    (
        "then",
        "What follows when it has played that often: \"called\" (the one that the game calls \
         for), \"stop\" (the music is over) or {\"section\": its name}.",
        None,
    ),
    ("layers", "Its recordings, which all begin with it.", None),
];

const LAYER: [Field; 5] = [
    ("name", "Optional: what the editor calls it.", None),
    (
        "files",
        "Paths of sound files from the project's folder. One of them plays each time, not the \
         same twice in a row.",
        None,
    ),
    ("volume", "How loud it is.", Some(VOLUME)),
    (
        "when",
        "Optional: when it is heard. One without always is.",
        None,
    ),
    (
        "beyond",
        "How far beyond the numbers of `when` it is still heard, less and less. Left out, it is 0.",
        None,
    ),
];

const CASE: [Field; 3] = [
    ("by", "The name of a parameter.", None),
    ("is", "Of a parameter that holds a text: that text.", None),
    (
        "within",
        "Of a parameter that holds a number: [from, to].",
        None,
    ),
];

/// A piece with one of everything, as each is by itself.
fn plain() -> Music {
    Music {
        rules: vec![music::Rule::default()],
        sections: vec![Section {
            layers: vec![Layer::default()],
            ..Section::default()
        }],
        ..Music::default()
    }
}

/// How a file names the time.
fn named(on: Time) -> Value {
    let music = Music {
        layers: Blend {
            on,
            ..Blend::default()
        },
        ..Music::default()
    };
    as_saved(&music)["layers"]["on"].take()
}

/// A small piece: calm, and a fight with brass where it is worst.
fn example() -> Value {
    json!({
        "version": music::VERSION,
        "tempo": 96,
        "beats": 4,
        "parameters": [{"name": "danger", "value": 0, "range": [0, 1]}],
        "rules": [{"from": "Fight", "to": "Calm", "on": "end", "fade_out": 2}],
        "sections": [
            {
                "name": "Calm", "bars": 8,
                "when": {"by": "danger", "within": [0, 0.5]},
                "layers": [{"name": "Strings", "files": ["assets/audio/strings.ogg"]}],
            },
            {
                "name": "Fight", "bars": 4,
                "when": {"by": "danger", "within": [0.5, 1]},
                "layers": [
                    {"name": "Drums", "files": ["assets/audio/drums.ogg"]},
                    {
                        "name": "Brass", "files": ["assets/audio/brass.ogg"],
                        "volume": -3, "when": {"by": "danger", "within": [0.8, 1]},
                        "beyond": 0.1,
                    },
                ],
            },
        ],
    })
}

impl Written for Music {
    const EXTENSION: &'static str = music::EXTENSION;
    const TITLE: &'static str = "Music";
    const SUMMARY: &'static str = "Music that follows the game: its sections, the layers of each, \
         and when it goes from one to another.";

    fn describe() -> Value {
        let saved = as_saved(&plain());
        let section = &saved["sections"][0];
        let case = |told: &mut Value| told["when"]["fields"] = fields(&json!({}), &CASE);
        let mut file = fields(&as_saved(&Self::default()), &FILE);
        file["parameters"]["each"] = parameter();
        file["layers"]["fields"] = fields(&saved["layers"], &BLEND);
        file["change"]["fields"] = fields(&saved["change"], &CHANGE);
        let rule: Vec<Field> = RULE.into_iter().chain(CHANGE).collect();
        file["rules"]["each"] = fields(&saved["rules"][0], &rule);
        let mut layer = fields(&section["layers"][0], &LAYER);
        case(&mut layer);
        let mut each = fields(section, &SECTION);
        case(&mut each);
        each["layers"]["default"] = json!([]);
        each["layers"]["each"] = layer;
        file["sections"]["each"] = each;
        json!({
            "file": file,
            "times": Time::ALL.map(named),
            "ranges": RANGES,
            "script": format!(
                "A script goes to a section by setting the parameter `{}` to its name. The file \
                 does not list that parameter.",
                music::SECTION
            ),
            "example": example(),
        })
    }

    fn problems(&self, project: &Path) -> Vec<AssetProblem> {
        let mut problems = parameters(self);
        problems.extend(check(self).into_iter().map(|problem| {
            let at = match (problem.at, &problem.what) {
                (Place::Piece, Fault::Empty) => "/sections".to_owned(),
                (Place::Piece, Fault::NoSection(name)) if self.start.as_ref() == Some(name) => {
                    "/start".to_owned()
                }
                (Place::Piece, _) => "/change/through".to_owned(),
                (Place::Section(at), _) => format!("/sections/{at}"),
                (Place::Layer(at, layer), _) => format!("/sections/{at}/layers/{layer}"),
                (Place::Rule(at), _) => format!("/rules/{at}"),
            };
            // All else is left out as it plays.
            let tell = match problem.what {
                Fault::Empty | Fault::SameName(_) => error,
                _ => warning,
            };
            let what = match problem.what {
                Fault::Empty => "It has no section.".to_owned(),
                Fault::SameName(name) => {
                    format!("Another section before it is called `{name}` too.")
                }
                Fault::NoFile => "It names no file in `files`.".to_owned(),
                Fault::NoRecording => {
                    "It plays recordings, not a sound graph or other music.".to_owned()
                }
                Fault::NoSection(name) => format!("There is no section called `{name}`."),
                Fault::NoParameter(by) => format!("There is no parameter called `{by}`."),
            };
            tell(at, what)
        }));
        for (at, section) in self.sections.iter().enumerate() {
            if section.name.trim().is_empty() {
                let at = format!("/sections/{at}/name");
                problems.push(error(at, "The section has no name."));
            }
            for (layer, Layer { files, .. }) in section.layers.iter().enumerate() {
                problems.extend(files.iter().enumerate().filter_map(|(n, file)| {
                    let at = format!("/sections/{at}/layers/{layer}/files/{n}");
                    missing(project, file, at)
                }));
            }
        }
        problems
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use audio_component::graph::Parameter;
    use audio_component::music::{Change, Rule, Then};

    use super::super::edit;
    use super::*;
    use crate::document::tests::assert_unknown_is_kept;
    use crate::format::tests::{assert_describes, checked, errors, warnings};

    /// A piece that says all that can be left out.
    fn whole() -> Music {
        let name = || Some("A".to_owned());
        let case = || {
            Some(Case {
                by: "a".into(),
                is: "b".into(),
                within: Some([0.0, 1.0]),
                ..Case::default()
            })
        };
        let change = || Change {
            through: name(),
            same_place: true,
            ..Change::default()
        };
        Music {
            start: name(),
            parameters: vec![Parameter {
                range: Some([0.0, 1.0]),
                smooth: 1.0,
                choices: vec!["b".into()],
                ..Parameter::default()
            }],
            change: change(),
            rules: vec![Rule {
                from: name(),
                to: name(),
                change: change(),
            }],
            sections: vec![Section {
                tempo: Some(90.0),
                beats: Some(3),
                pickup: 1.0,
                when: case(),
                layers: vec![Layer {
                    when: case(),
                    beyond: 1.0,
                    ..Layer::default()
                }],
                ..Section::default()
            }],
            ..Music::default()
        }
    }

    #[test]
    fn it_says_what_every_field_is() {
        let told = Music::describe();
        assert_describes(&told["file"], &as_saved(&whole()), "");
        assert_eq!(told["times"], json!(["now", "beat", "bar", "end"]));
        assert_eq!(told["file"]["tempo"]["default"], json!(120.0));
    }

    #[test]
    fn only_what_makes_a_piece_useless_or_ambiguous_is_refused() {
        let wrong = json!({
            "start": "Nowhere",
            "change": {"through": "Gone"},
            "rules": [{"to": "Gone"}],
            "sections": [
                {"name": "A", "layers": [{"files": []}]},
                {"name": "", "when": {"by": "mood"}},
            ],
        });
        assert_eq!(errors::<Music>(&wrong), ["/sections/1/name"]);
        let want = [
            "/change/through",
            "/rules/0",
            "/sections/0/layers/0",
            "/sections/1",
            "/start",
        ];
        assert_eq!(warnings::<Music>(&wrong), want);
        let twice = json!({"sections": [{"name": "A"}, {"name": "a"}]});
        assert_eq!(errors::<Music>(&twice), ["/sections/1"]);
        assert_eq!(errors::<Music>(&json!({})), ["/sections"]);
    }

    #[test]
    fn what_the_add_buttons_make_can_be_written() {
        let mut music = Music::parse(&edit::new().to_string()).unwrap();
        let section = edit::add_section(&mut music, "Section");
        // A layer without a recording yet.
        edit::add_layer(&mut music, section, None);
        edit::add_rule(&mut music);
        let checked = checked::<Music>(&as_saved(&music)).unwrap();
        assert!(checked.works(), "{:?}", checked.problems);
        assert_eq!(checked.problems.len(), 1);
    }

    #[gpui::test]
    fn what_nobody_knows_is_kept_by_the_editor_in_every_part(cx: &mut gpui::TestAppContext) {
        let mut music = whole();
        music.parameters[0].name = "mood".to_owned();
        music.sections[0].name = "A".to_owned();
        music.sections[0].then = Then::Section("A".to_owned());
        music.sections.push(Section {
            name: "B".to_owned(),
            ..Section::default()
        });
        let change = |music: &mut Music| {
            music.volume = -3.0;
            music.rename_parameter(0, "Mood");
            music.rename_section(0, "Calm");
            music.sections.swap(0, 1);
            // Another parameter for what was so by one before.
            let when = &mut music.sections[1].when;
            *when = Some(edit::follow(&music.parameters[0], when.as_ref()));
        };
        assert_unknown_is_kept(&music, &["then"], change, cx);
    }
}
