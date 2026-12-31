//! Hearing a sound graph or music while it is edited, without a game: as a
//! game plays it, with parameters that are tried out.

use std::sync::Arc;
use std::time::{Duration, Instant};

use audio_component::cue::{Cue, Playing};
use audio_component::engine::{AudioEngine, Listening};
use audio_component::graph::{Parameters, Value, key};
use gpui::*;
use quasar_audio::Placed;

use crate::document::Content;

const FRAME: Duration = Duration::from_millis(16);

/// A document that can be heard.
pub trait Audible: Content {
    /// It, ready to be played.
    type Made: 'static;
    /// What is shown of it while it plays.
    type Heard: Default + PartialEq + 'static;

    fn make(&self) -> Self::Made;

    fn cue(made: Arc<Self::Made>) -> Cue;

    fn heard(cue: &Cue) -> Self::Heard;

    /// Let `cue` go on as `made`, which is a changed version of what it
    /// plays, if it can.
    fn change(_cue: &mut Cue, _made: Arc<Self::Made>) {}
}

pub struct Preview<C: Audible> {
    /// Opened with the first play and kept while the tab is.
    engine: Option<AudioEngine>,
    cue: Option<Cue>,
    /// What was played last: its random picks and its turns go on while
    /// nothing is changed.
    made: Option<(C, Arc<C::Made>)>,
    dice: u64,
    /// What is tried out instead of the parameters' own values.
    tried: Parameters,
    /// It is played again whenever it is over.
    pub again: bool,
    heard: C::Heard,
    _follow: Option<Task<()>>,
}

impl<C: Audible> Preview<C> {
    pub fn new() -> Self {
        use std::hash::BuildHasher as _;
        Self {
            engine: None,
            cue: None,
            made: None,
            dice: std::hash::RandomState::new().hash_one(0),
            tried: Parameters::new(),
            again: false,
            heard: C::Heard::default(),
            _follow: None,
        }
    }

    pub fn is_playing(&self) -> bool {
        self.cue.is_some()
    }

    pub fn heard(&self) -> &C::Heard {
        &self.heard
    }

    pub fn tried(&self, parameter: &str) -> Option<&Value> {
        self.tried.get(&key(parameter))
    }

    pub fn try_out(&mut self, parameter: &str, value: Value, cx: &mut Context<Self>) {
        self.tried.insert(key(parameter), value);
        cx.notify();
    }

    /// Take the parameter's own value again.
    pub fn let_go(&mut self, parameter: &str, cx: &mut Context<Self>) {
        self.tried.remove(&key(parameter));
        cx.notify();
    }

    fn made(&mut self, content: &C) -> Arc<C::Made> {
        let made = self.made.take().filter(|(of, _)| of == content);
        let made = made.unwrap_or_else(|| (content.clone(), Arc::new(content.make())));
        Arc::clone(&self.made.insert(made).1)
    }

    /// What plays was edited.
    pub fn follow(&mut self, content: &C) {
        if self.made.as_ref().is_some_and(|(of, _)| of != content) {
            let made = self.made(content);
            if let Some(cue) = &mut self.cue {
                C::change(cue, made);
            }
        }
    }

    /// Play what `now` gives, and that again if it is to be: as it is then.
    pub fn play(&mut self, now: impl Fn(&App) -> Option<C> + 'static, cx: &mut Context<Self>) {
        self.stop(cx);
        let Some(content) = now(cx) else {
            return;
        };
        self.cue = Some(C::cue(self.made(&content)));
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
                        this.cue = next.map(|content| C::cue(this.made(&content)));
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
        self.heard = C::Heard::default();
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
            doppler: 1.0,
            priority: 1.0,
            bus: 0,
            channel: 0,
            mono: false,
            beat: &|_| None,
        });
        for part in cue.parts() {
            part.control.place(Placed::centred(part.gain));
        }
        engine.play_together(starting);
        let heard = C::heard(cue);
        if heard != self.heard {
            self.heard = heard;
            cx.notify();
        }
        goes_on
    }
}

impl<C: Audible> Drop for Preview<C> {
    fn drop(&mut self) {
        if let Some(cue) = &mut self.cue {
            cue.stop(0.02);
        }
    }
}
