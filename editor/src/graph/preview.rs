//! Hearing a sound graph while it is edited, without a game: as a game plays
//! it, with parameters that are tried out.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use audio_component::cue::{Cue, Graph, Playing};
use audio_component::engine::{AudioEngine, Listening};
use audio_component::graph::{Parameters, SoundGraph, Value, key};
use gpui::*;
use quasar_audio::Placed;

const FRAME: Duration = Duration::from_millis(16);

pub struct Preview {
    /// Opened with the first play and kept while the tab is.
    engine: Option<AudioEngine>,
    cue: Option<Cue>,
    /// What was played last: its random picks and its turns go on while
    /// nothing is changed.
    made: Option<(SoundGraph, Arc<Graph>)>,
    dice: u64,
    /// What is tried out instead of the parameters' own values.
    tried: Parameters,
    /// It is played again whenever it is over.
    pub again: bool,
    heard: BTreeSet<String>,
    _follow: Option<Task<()>>,
}

impl Preview {
    pub fn new() -> Self {
        use std::hash::BuildHasher as _;
        Self {
            engine: None,
            cue: None,
            made: None,
            dice: std::hash::RandomState::new().hash_one(0),
            tried: Parameters::new(),
            again: false,
            heard: BTreeSet::new(),
            _follow: None,
        }
    }

    pub fn is_playing(&self) -> bool {
        self.cue.is_some()
    }

    /// The nodes that are heard now.
    pub fn heard(&self) -> &BTreeSet<String> {
        &self.heard
    }

    pub fn tried(&self, parameter: &str) -> Option<&Value> {
        self.tried.get(&key(parameter))
    }

    pub fn try_out(&mut self, parameter: &str, value: Value, cx: &mut Context<Self>) {
        self.tried.insert(key(parameter), value);
        cx.notify();
    }

    fn cue(&mut self, graph: &SoundGraph) -> Cue {
        let made = self.made.take().filter(|(of, _)| of == graph);
        let (_, made) = self
            .made
            .insert(made.unwrap_or_else(|| (graph.clone(), Arc::new(Graph::new(graph)))));
        Cue::of(Arc::clone(made))
    }

    /// Play what `now` gives, and that again if it is to be: as it is then.
    pub fn play(
        &mut self,
        now: impl Fn(&App) -> Option<SoundGraph> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.stop(cx);
        let Some(graph) = now(cx) else {
            return;
        };
        self.cue = Some(self.cue(&graph));
        self.engine
            .get_or_insert_with(|| AudioEngine::start(Listening::Device));
        self._follow = Some(cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                let passed = last.elapsed().as_secs_f32();
                last = Instant::now();
                let goes_on = this.update(cx, |this, cx| {
                    if !this.tick(passed, cx) {
                        let next = this.again.then(|| now(cx)).flatten();
                        this.cue = next.map(|graph| this.cue(&graph));
                        cx.notify();
                    }
                    this.cue.is_some()
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
                cx.background_executor().timer(FRAME).await;
            }
        }));
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(mut cue) = self.cue.take() {
            cue.stop(0.02);
        }
        self._follow = None;
        self.heard.clear();
        cx.notify();
    }

    /// False once it is over.
    fn tick(&mut self, seconds: f32, cx: &mut Context<Self>) -> bool {
        let (Some(cue), Some(engine)) = (&mut self.cue, &self.engine) else {
            return false;
        };
        let mut starting = Vec::new();
        let tried = &self.tried;
        let goes_on = cue.tick(&mut Playing {
            engine,
            dice: &mut self.dice,
            starting: &mut starting,
            seconds,
            parameter: &|name| tried.get(name).cloned(),
            pitch: 1.0,
            priority: 1.0,
            bus: 0,
            channel: 0,
            mono: false,
        });
        for part in cue.parts() {
            part.control.place(Placed::centred(part.gain));
        }
        engine.play_together(starting);
        let heard: BTreeSet<String> = cue.nodes().into_iter().map(str::to_owned).collect();
        if heard != self.heard {
            self.heard = heard;
            cx.notify();
        }
        goes_on
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        if let Some(cue) = &mut self.cue {
            cue.stop(0.02);
        }
    }
}
