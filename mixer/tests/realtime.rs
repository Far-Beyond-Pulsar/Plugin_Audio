//! The mixer allocates and frees nothing, whatever plays: a device's thread
//! that waits for the allocator is heard as a crackle.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use audio_mixer::voice::Start;
use audio_mixer::{Clip, Mixer, Output, RATE, Sound, StereoGain, Voice, VoiceControl};

thread_local! {
    /// Calls to the allocator while it is watched.
    static CALLS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct Watched;

fn count() {
    CALLS.with(|calls| calls.set(calls.get().map(|n| n + 1)));
}

// SAFETY: every call is the system allocator's own.
unsafe impl GlobalAlloc for Watched {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Watched = Watched;

#[test]
fn mixing_never_calls_the_allocator() {
    let (mut mixer, handle) = Mixer::new(512);
    handle.set_most_heard(32);
    let clip = Arc::new(Clip::new(&[&vec![0.1; RATE as usize / 20]]));
    let mut controls = Vec::new();
    let mut output = Output::new(44_100, 2);
    let mut out = vec![0.0; 2048];
    for round in 0..200u32 {
        for i in 0..3 {
            let gain = StereoGain::centred((i + 1) as f32 * 0.1);
            let control = VoiceControl::new(gain, 0.5 + (round % 7) as f32 * 0.3, 1.0);
            let start = Start {
                looping: round % 5 == 0,
                ..Start::default()
            };
            controls.push(Arc::clone(&control));
            handle.play(Voice::new(control, Sound::Clip(Arc::clone(&clip)), start));
        }
        if round % 10 == 9 {
            controls.drain(..10).for_each(|control| control.stop(0.0));
        }
        CALLS.set(Some(0));
        output.fill(&mut mixer, &mut out);
        assert_eq!(CALLS.take(), Some(0), "round {round}");
    }
}
