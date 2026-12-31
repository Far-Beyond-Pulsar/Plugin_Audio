//! What the music editor does to a piece.

use audio_component::graph::{Parameter, Value, key};
use audio_component::music::{Case, Layer, Music, Rule, Section, Time};
use rust_i18n::t;

use crate::parameters::free_name;

/// A new piece: calm and tense music that a number of the game chooses
/// between. What they play is chosen next.
pub fn new() -> serde_json::Value {
    let danger = t!("Audio.Music.Danger").to_string();
    let section = |name: &str, within| Section {
        name: name.to_owned(),
        when: Some(Case {
            by: danger.clone(),
            within: Some(within),
            ..Case::default()
        }),
        ..Section::default()
    };
    let music = Music {
        parameters: vec![Parameter {
            name: danger.clone(),
            range: Some([0.0, 1.0]),
            ..Parameter::default()
        }],
        sections: vec![
            section(&t!("Audio.Music.Calm"), [0.0, 0.5]),
            section(&t!("Audio.Music.Tense"), [0.5, 1.0]),
        ],
        ..Music::default()
    };
    serde_json::to_value(music).unwrap_or_default()
}

/// What a file is called, without where it is and its ending.
pub fn stem(file: &str) -> String {
    let name = file.rsplit(['/', '\\']).next().unwrap_or_default();
    name.rsplit_once('.').map_or(name, |(stem, _)| stem).into()
}

/// Add a section called like `name`, and give its place.
pub fn add_section(music: &mut Music, name: &str) -> usize {
    let name = free_name(name, |name| music.section(name).is_some());
    music.sections.push(Section {
        name,
        ..Section::default()
    });
    music.sections.len() - 1
}

/// Add a layer of `file` to the section at `at`, and give its place.
pub fn add_layer(music: &mut Music, at: usize, file: Option<&str>) -> Option<usize> {
    let section = music.sections.get_mut(at)?;
    section.layers.push(Layer {
        name: file.map(stem).unwrap_or_default(),
        files: vec![file.unwrap_or_default().to_owned()],
        ..Layer::default()
    });
    Some(section.layers.len() - 1)
}

/// Let another recording of the layer play in turn, in place of one that was
/// not chosen yet.
pub fn add_file(layer: &mut Layer, file: &str) {
    match layer.files.iter_mut().find(|file| file.trim().is_empty()) {
        Some(empty) => file.clone_into(empty),
        None => layer.files.push(file.to_owned()),
    }
    if layer.name.is_empty() {
        layer.name = stem(file);
    }
}

/// Add a rule between the last two sections, and give its place.
pub fn add_rule(music: &mut Music) -> usize {
    let name = |at: usize| music.sections.get(at).map(|section| section.name.clone());
    let rule = Rule {
        from: name(0),
        to: name(1),
        change: music.change.clone(),
    };
    music.rules.push(rule);
    music.rules.len() - 1
}

/// Whether the choice of `on` can be told to wait for every so many.
pub fn counts(on: Time) -> bool {
    matches!(on, Time::Beat | Time::Bar)
}

/// The case that something goes by `parameter`, as far as `before` did.
pub fn follow(parameter: &Parameter, before: Option<&Case>) -> Case {
    let same = before.filter(|case| key(&case.by) == key(&parameter.name));
    if let Some(same) = same {
        return same.clone();
    }
    let mut case = Case {
        by: parameter.name.clone(),
        extra: before.map(|case| case.extra.clone()).unwrap_or_default(),
        ..Case::default()
    };
    match &parameter.value {
        Value::Number(_) => case.within = Some(parameter.range.unwrap_or([0.0, 1.0])),
        Value::Text(text) => {
            let first = parameter.choices.first();
            case.is = first.unwrap_or(text).clone();
        }
    }
    case
}

/// `music`, beginning with the section at `at`.
pub fn from_section(music: &Music, at: usize) -> Music {
    let start = music.sections.get(at).map(|section| section.name.clone());
    Music {
        start: start.or_else(|| music.start.clone()),
        ..music.clone()
    }
}

#[cfg(test)]
mod tests {
    use audio_component::music::{Fault, check};

    use super::*;

    #[test]
    fn a_new_piece_only_lacks_its_recordings() {
        let mut music = Music::parse(&new().to_string()).unwrap();
        assert_eq!(check(&music), []);
        assert_eq!(add_layer(&mut music, 1, None), Some(0));
        let faults: Vec<_> = check(&music).into_iter().map(|p| p.what).collect();
        assert_eq!(faults, [Fault::NoFile]);
        add_file(&mut music.sections[1].layers[0], "audio/Low Drums.ogg");
        add_file(&mut music.sections[1].layers[0], "audio/more.ogg");
        assert_eq!(check(&music), []);
        let layer = &music.sections[1].layers[0];
        assert_eq!((layer.name.as_str(), layer.files.len()), ("Low Drums", 2));
        let name = music.sections[0].name.clone();
        let added = add_section(&mut music, &name);
        assert_eq!(music.section(&music.sections[added].name), Some(added));
        assert_eq!(add_rule(&mut music), 0);
        assert_eq!(check(&music), []);
    }
}
