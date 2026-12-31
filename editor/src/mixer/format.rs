//! A mixer as an assistant is told of it.

use std::path::Path;

use audio_component::mixer::{
    self, BusFile, ChangeFile, CompressorFile, DuckFile, Fault, MixFile, MixerFile, Place, check,
};
use plugin_editor_api::AssetProblem;
use serde_json::{Value, json};

use crate::fields::{BRIEF, HERTZ, LESS, LEVEL, MAKEUP, RATIO, SECONDS, TONE, VOLUME};
use crate::format::{Field, RANGES, Written, as_saved, error, fields, warning};

const FILE: [Field; 4] = [
    ("version", "The version of the format.", None),
    (
        "buses",
        "The first is what is heard: every other plays into it in the end. Left out, it is the \
         buses of a new mixer, `if_left_out`.",
        None,
    ),
    (
        "mixes",
        "Saved mixes, which a game switches on and off. All that are on add up. Left out, it is \
         those of a new mixer, `if_left_out`; write [] for none.",
        None,
    ),
    (
        "ducking",
        "Lowers one bus while another is loud. Left out, it is one item with the defaults; write \
         [] for none.",
        None,
    ),
];

const BUS: [Field; 11] = [
    (
        "name",
        "What sounds, scripts and this file call it. Capitals do not matter, and no two are the \
         same.",
        None,
    ),
    (
        "into",
        "The name of the bus it plays into. The first bus plays into none.",
        None,
    ),
    (
        "volume",
        "The fader. At the least nothing is heard.",
        Some(VOLUME),
    ),
    ("muted", "Nothing of it is heard.", None),
    ("high_pass", "Little under it is heard.", Some(HERTZ)),
    ("low_pass", "Little over it is heard.", Some(HERTZ)),
    ("low", "More or less of the bass.", Some(TONE)),
    ("middle", "More or less of the middle.", Some(TONE)),
    ("middle_hz", "Where the middle is.", Some(HERTZ)),
    ("high", "More or less of the treble.", Some(TONE)),
    (
        "compressor",
        "null, or what brings loud sounds closer to the others.",
        None,
    ),
];

const COMPRESSOR: [Field; 5] = [
    ("above", "What is louder than this is lowered.", Some(LEVEL)),
    ("ratio", "Decibels over it that come to one.", Some(RATIO)),
    ("attack", "How fast it begins.", Some(BRIEF)),
    ("release", "How fast it ends.", Some(BRIEF)),
    ("makeup", "Added after it.", Some(MAKEUP)),
];

const MIX: [Field; 4] = [
    ("name", "What a game switches it on by.", None),
    ("fade_in", "How long it takes to come on.", Some(SECONDS)),
    ("fade_out", "How long it takes to go off.", Some(SECONDS)),
    ("changes", "What it does to buses.", None),
];

const CHANGE: [Field; 5] = [
    (
        "bus",
        "The name of the bus. All that plays into it is changed too.",
        None,
    ),
    ("volume", "Added to its fader.", Some(VOLUME)),
    ("high_pass", "Little under it is heard.", Some(HERTZ)),
    ("low_pass", "Little over it is heard.", Some(HERTZ)),
    (
        "pauses",
        "Its sounds stand still while the mix is on.",
        None,
    ),
];

const DUCK: [Field; 7] = [
    ("listens", "The name of the bus that is listened to.", None),
    (
        "lowers",
        "The name of the bus that is lowered meanwhile.",
        None,
    ),
    ("by", "How much it is lowered.", Some(LESS)),
    ("above", "From where on the first one is loud.", Some(LEVEL)),
    ("attack", "How long it takes to be lowered.", Some(BRIEF)),
    (
        "hold",
        "How long it stays so after the last loud sound.",
        Some(BRIEF),
    ),
    ("release", "How long it takes to come back.", Some(BRIEF)),
];

/// A mixer with one of everything, as each is by itself.
fn plain() -> MixerFile {
    MixerFile {
        buses: vec![BusFile::default()],
        mixes: vec![MixFile {
            changes: vec![ChangeFile::default()],
            ..MixFile::default()
        }],
        ducking: vec![DuckFile::default()],
        ..MixerFile::default()
    }
}

/// [`plain`], with a compressor.
fn whole() -> MixerFile {
    let mut mixer = plain();
    mixer.buses[0].compressor = Some(CompressorFile::default());
    mixer
}

/// A small mixer: speech that is heard over music, and a pause.
fn example() -> Value {
    json!({
        "version": mixer::VERSION,
        "buses": [
            {"name": "Master"},
            {"name": "Music", "into": "Master", "volume": -4},
            {"name": "Effects", "into": "Master"},
            {"name": "Voice", "into": "Master", "compressor": {"above": -20, "ratio": 4}},
        ],
        "mixes": [{
            "name": "Paused", "fade_in": 0.2,
            "changes": [
                {"bus": "Effects", "pauses": true},
                {"bus": "Music", "volume": -6, "low_pass": 1200},
            ],
        }],
        "ducking": [{"listens": "Voice", "lowers": "Music", "by": 9}],
    })
}

impl Written for MixerFile {
    const EXTENSION: &'static str = mixer::EXTENSION;
    const TITLE: &'static str = "Audio mixer";
    const SUMMARY: &'static str = "The buses that a project's sounds play into, the saved mixes a \
         game switches on, and which bus is lowered while another is loud.";

    fn describe() -> Value {
        let (saved, whole) = (as_saved(&plain()), as_saved(&whole()));
        let mix = &saved["mixes"][0];
        let mut file = fields(&json!({"version": mixer::VERSION}), &FILE);
        file["buses"]["each"] = fields(&saved["buses"][0], &BUS);
        file["buses"]["each"]["compressor"]["fields"] =
            fields(&whole["buses"][0]["compressor"], &COMPRESSOR);
        file["mixes"]["each"] = fields(mix, &MIX);
        file["mixes"]["each"]["changes"]["default"] = json!([]);
        file["mixes"]["each"]["changes"]["each"] = fields(&mix["changes"][0], &CHANGE);
        file["ducking"]["each"] = fields(&saved["ducking"][0], &DUCK);
        let new = Self::default();
        let buses: Vec<&str> = new.buses.iter().map(|bus| bus.name.as_str()).collect();
        let mixes: Vec<&str> = new.mixes.iter().map(|mix| mix.name.as_str()).collect();
        file["buses"]["if_left_out"] = json!(buses);
        file["mixes"]["if_left_out"] = json!(mixes);
        json!({
            "file": file,
            "ranges": RANGES,
            "in_use": "A project plays through the mixer that its Audio settings name.",
            "example": example(),
        })
    }

    fn problems(&self, _: &Path) -> Vec<AssetProblem> {
        let problems = check(self).into_iter().map(|problem| {
            let at = match problem.at {
                Place::Mixer => "/buses".to_owned(),
                Place::Bus(at) => format!("/buses/{at}"),
                Place::Mix(at) => format!("/mixes/{at}"),
                Place::Change(at, n) => format!("/mixes/{at}/changes/{n}"),
                Place::Duck(at) => format!("/ducking/{at}"),
            };
            // What it plays into is then the first; what a mix or ducking says of
            // no bus is left out.
            let tell = match problem.what {
                Fault::Empty | Fault::NoName | Fault::SameName(_) => error,
                Fault::NoBus(_) | Fault::Circle => warning,
            };
            let what = match problem.what {
                Fault::Empty => "A mixer needs a bus: the first is what is heard.".to_owned(),
                Fault::NoName => "It has no name.".to_owned(),
                Fault::SameName(name) => {
                    format!("Another one before it is called `{name}` too.")
                }
                Fault::NoBus(name) if matches!(problem.at, Place::Bus(_)) => {
                    format!("There is no bus called `{name}`: it plays into the first one.")
                }
                Fault::NoBus(name) => {
                    format!("There is no bus called `{name}`: this does nothing.")
                }
                Fault::Circle => {
                    "It would play into itself, by way of `into`: it plays into the first one."
                        .to_owned()
                }
            };
            tell(at, what)
        });
        problems.collect()
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::*;
    use crate::document::tests::assert_unknown_is_kept;
    use crate::format::tests::{assert_describes, errors, warnings};

    #[test]
    fn it_says_what_every_field_is() {
        let told = MixerFile::describe();
        assert_describes(&told["file"], &as_saved(&whole()), "");
        let bus = &told["file"]["buses"]["each"];
        assert_eq!(bus["volume"]["range"], json!([-80, 12]));
        assert_eq!(bus["name"].get("default"), None, "it has to be given");
        let release = &bus["compressor"]["fields"]["release"];
        assert_eq!(release["default"], json!(0.2));
    }

    #[test]
    fn only_what_makes_a_mixer_useless_or_ambiguous_is_refused() {
        for level in [errors::<MixerFile>, warnings::<MixerFile>] {
            assert_eq!(level(&json!({})), [""; 0]);
        }
        let wrong = json!({
            "buses": [{"name": "Out"}, {"name": "A", "into": "Outt"}, {"name": "a", "into": "Out"}],
            "mixes": [{"name": "Quiet", "changes": [{"bus": "Musik"}]}],
            "ducking": [{"listens": "A", "lowers": "B"}],
        });
        assert_eq!(errors::<MixerFile>(&wrong), ["/buses/2"]);
        let want = ["/buses/1", "/ducking/0", "/mixes/0/changes/0"];
        assert_eq!(warnings::<MixerFile>(&wrong), want);
        let round = json!({
            "buses": [{"name": "Out"}, {"name": "A", "into": "B"}, {"name": "B", "into": "A"}],
            "mixes": [], "ducking": [],
        });
        assert_eq!(errors::<MixerFile>(&round), [""; 0]);
        assert_eq!(warnings::<MixerFile>(&round), ["/buses/1", "/buses/2"]);
        // The mixes and the ducking that it leaves out name other buses.
        let own = json!({"buses": [{"name": "Master"}, {"name": "Sfx"}]});
        assert_eq!(errors::<MixerFile>(&own), [""; 0]);
        assert!(!warnings::<MixerFile>(&own).is_empty());
        let empty = json!({"buses": [], "mixes": [], "ducking": []});
        assert_eq!(errors::<MixerFile>(&empty), ["/buses"]);
    }

    #[gpui::test]
    fn what_nobody_knows_is_kept_by_the_editor_in_every_part(cx: &mut gpui::TestAppContext) {
        let mut mixer = whole();
        mixer.buses[0].name = "Master".to_owned();
        mixer.mixes[0].name = "Quiet".to_owned();
        let change = |mixer: &mut MixerFile| {
            mixer.rename_bus(0, "Out");
            mixer.ducking[0].by = 3.0;
        };
        assert_unknown_is_kept(&mixer, &[], change, cx);
    }
}
