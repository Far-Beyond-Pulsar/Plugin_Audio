//! Windows' spatial sound: a home cinema with Dolby Atmos or DTS:X, or
//! headphones that Windows, Dolby or DTS places sounds on, when the player
//! turned one of them on in the system's settings.
//!
//! Such an output is not told what each of its speakers plays, but where
//! sounds are. The mix is played on the speakers a home cinema may have
//! ([`Surround::Sixteen`]), each handed over as a sound of its own: twelve of
//! them have a fixed place that every such system knows, the others stand
//! still where that speaker would be. A room that has all of them plays each
//! on its own; for any other, the system knows where they should have been.

use std::time::Duration;

use quasar_audio::{RATE, Surround};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Error, Result, w};

use crate::worn::default_output;

/// The speakers of [`Surround::Twenty`], in its order, that have a fixed
/// place. `None`: it is a sound that stands still.
const FIXED: [Option<AudioObjectType>; 20] = [
    Some(AudioObjectType_FrontLeft),
    Some(AudioObjectType_FrontRight),
    Some(AudioObjectType_FrontCenter),
    Some(AudioObjectType_LowFrequency),
    Some(AudioObjectType_BackLeft),
    Some(AudioObjectType_BackRight),
    Some(AudioObjectType_SideLeft),
    Some(AudioObjectType_SideRight),
    Some(AudioObjectType_TopFrontLeft),
    Some(AudioObjectType_TopFrontRight),
    Some(AudioObjectType_TopBackLeft),
    Some(AudioObjectType_TopBackRight),
    None,
    None,
    None,
    None,
    Some(AudioObjectType_BottomFrontLeft),
    Some(AudioObjectType_BottomFrontRight),
    Some(AudioObjectType_BottomBackLeft),
    Some(AudioObjectType_BottomBackRight),
];

/// How long the system may ask for nothing before it counts as gone.
const PATIENCE: Duration = Duration::from_secs(2);
/// How often it is looked whether to close, while it asks for nothing.
const LOOK: Duration = Duration::from_millis(100);

/// Whether the default output places sounds itself. For a thread that has COM.
pub fn is_on() -> bool {
    client()
        .and_then(|client| unsafe {
            // SAFETY: a plain call.
            client.GetMaxDynamicObjectCount()
        })
        .is_ok_and(|most| most >= moving(&FIXED))
}

/// How many of `speakers` have no fixed place.
fn moving(speakers: &[Option<AudioObjectType>]) -> u32 {
    speakers.iter().filter(|fixed| fixed.is_none()).count() as u32
}

fn client() -> Result<ISpatialAudioClient> {
    // SAFETY: a plain call.
    unsafe { default_output()?.Activate(CLSCTX_ALL, None) }
}

/// The default output, open for sounds in places.
pub struct Stream {
    stream: ISpatialAudioObjectRenderStream,
    /// Set when the system wants more.
    event: Event,
    speakers: Surround,
    /// How far away the speakers stand, in metres.
    far: f32,
    most_frames: u32,
}

impl Stream {
    /// Open it, on the thread that will play on it and does nothing else.
    pub fn open() -> Result<Self> {
        // SAFETY: a plain call. It is never undone: the thread ends after.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let client = client()?;
        let bytes = size_of::<f32>() as u16;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: 1,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * u32::from(bytes),
            nBlockAlign: bytes,
            wBitsPerSample: 8 * bytes,
            cbSize: 0,
        };
        // SAFETY: plain calls, whose pointers are to what lives here.
        unsafe {
            client.IsAudioObjectFormatSupported(&format)?;
            // One that does not say has the usual ones.
            let has = client.GetNativeStaticObjectTypeMask().unwrap_or_default();
            // Headphones have speakers below, home cinemas do not.
            let below = FIXED[16..].iter().flatten();
            let speakers = if below.clone().all(|kind| has.0 & kind.0 != 0) {
                Surround::Twenty
            } else {
                Surround::Sixteen
            };
            let kinds = &FIXED[..speakers.places().len()];
            let fixed = kinds.iter().flatten().fold(0, |all, kind| all | kind.0);
            let (mut x, mut y, mut z) = (0.0f32, 0.0, 0.0);
            let _ =
                client.GetStaticObjectPosition(AudioObjectType_FrontLeft, &mut x, &mut y, &mut z);
            let far = (x * x + y * y + z * z).sqrt();
            let event = Event(CreateEventW(None, false, false, None)?);
            let mut wanted = SpatialAudioObjectRenderStreamActivationParams {
                ObjectFormat: &format,
                StaticObjectTypeMask: AudioObjectType(fixed),
                MinDynamicObjectCount: moving(kinds),
                MaxDynamicObjectCount: moving(kinds),
                Category: AudioCategory_GameEffects,
                EventHandle: event.0,
                NotifyObject: std::mem::ManuallyDrop::new(None),
            };
            // It borrows `wanted`: dropping it would free that.
            let wanted = std::mem::ManuallyDrop::new(PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_BLOB,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: PROPVARIANT_0_0_0 {
                            blob: BLOB {
                                cbSize: size_of_val(&wanted) as u32,
                                pBlobData: (&raw mut wanted).cast(),
                            },
                        },
                    }),
                },
            });
            Ok(Self {
                stream: client.ActivateSpatialAudioStream(&*wanted)?,
                event,
                speakers,
                far: if far > 0.0 { far } else { 1.0 },
                most_frames: client.GetMaxFrameCount(&format)?,
            })
        }
    }

    /// The speakers it is played on.
    pub fn speakers(&self) -> Surround {
        self.speakers
    }

    /// Play until `closes`. `fill` gives the next samples, one for each of the
    /// speakers in turn.
    pub fn play(&self, mut fill: impl FnMut(&mut [f32]), closes: impl Fn() -> bool) -> Result<()> {
        let _urgent = Urgent::now();
        let speakers = self.speakers.places().len();
        let mut samples = Vec::with_capacity(self.most_frames as usize * speakers);
        let mut objects = Vec::with_capacity(speakers);
        // SAFETY: a plain call.
        unsafe { self.stream.Start()? };
        let mut waited = Duration::ZERO;
        while !closes() {
            if self.asks() {
                waited = Duration::ZERO;
                self.answer(&mut objects, &mut samples, &mut fill)?;
            } else {
                waited += LOOK;
                if waited >= PATIENCE {
                    let gone = AUDCLNT_E_DEVICE_INVALIDATED;
                    return Err(Error::new(gone, "it asks for no sound"));
                }
            }
        }
        Ok(())
    }

    /// Wait until the system wants more, for [`LOOK`] at most.
    fn asks(&self) -> bool {
        // SAFETY: the event is open as long as `self`.
        unsafe { WaitForSingleObject(self.event.0, LOOK.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    /// Give the system what it wants.
    fn answer(
        &self,
        objects: &mut Vec<ISpatialAudioObject>,
        samples: &mut Vec<f32>,
        fill: &mut impl FnMut(&mut [f32]),
    ) -> Result<()> {
        let mut frames = 0;
        // SAFETY: plain calls, whose pointers are to what lives here.
        unsafe { self.stream.BeginUpdatingAudioObjects(&mut 0, &mut frames)? };
        if objects.is_empty() {
            self.place(objects)?;
        }
        let (frames, speakers) = (frames as usize, objects.len());
        // It was told how many there can be: this grows nothing.
        samples.resize(frames * speakers, 0.0);
        fill(samples);
        for (at, object) in objects.iter().enumerate() {
            let (mut out, mut bytes) = (std::ptr::null_mut(), 0);
            // SAFETY: between the beginning and the end of the update the
            // object's buffer is this thread's, has so many bytes, and is for
            // the `f32`s the stream was opened with.
            let out = unsafe {
                object.GetBuffer(&mut out, &mut bytes)?;
                std::slice::from_raw_parts_mut(out.cast::<f32>(), bytes as usize / size_of::<f32>())
            };
            let from = samples.iter().skip(at).step_by(speakers);
            for (out, sample) in out.iter_mut().zip(from) {
                *out = *sample;
            }
        }
        // SAFETY: a plain call.
        unsafe { self.stream.EndUpdatingAudioObjects() }
    }

    /// Put a sound where each speaker is.
    fn place(&self, objects: &mut Vec<ISpatialAudioObject>) -> Result<()> {
        for ([x, y, z], fixed) in self.speakers.places().into_iter().zip(FIXED) {
            // SAFETY: plain calls.
            unsafe {
                let kind = fixed.unwrap_or(AudioObjectType_Dynamic);
                let object = self.stream.ActivateSpatialAudioObject(kind)?;
                if fixed.is_none() {
                    object.SetPosition(x * self.far, y * self.far, z * self.far)?;
                    object.SetVolume(1.0)?;
                }
                objects.push(object);
            }
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: plain calls. One that was not started, or is gone, says so,
        // and there is nothing to do about it.
        unsafe {
            let _ = self.stream.Stop();
            let _ = self.stream.Reset();
        }
    }
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: it was opened here, and nothing has it any more: a stream's
        // event goes after the stream.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// This thread goes before the others, as one that sound waits for.
struct Urgent(Option<HANDLE>);

impl Urgent {
    fn now() -> Self {
        // SAFETY: a plain call. Without it sound may only stutter sooner.
        Self(unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0).ok() })
    }
}

impl Drop for Urgent {
    fn drop(&mut self) {
        if let Some(task) = self.0 {
            // SAFETY: what the call before gave, on the same thread.
            let _ = unsafe { AvRevertMmThreadCharacteristics(task) };
        }
    }
}
