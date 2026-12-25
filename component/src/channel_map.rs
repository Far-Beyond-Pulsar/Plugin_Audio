//! Which speaker each channel of the output is, as the system says it: ALSA's
//! channel map on Linux, the preferred channel layout on macOS. Windows has one
//! order for all (that of the mixer), and the others are not asked.
//!
//! `None` where the system does not say, or names a channel that no speaker is
//! known for.
//!
//! `cpal` opens ALSA devices as stereo whatever they have, so
//! [`surround_of_default_output`] also says which larger layouts they name.

#[cfg(any(
    test,
    target_os = "linux",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd"
))]
use quasar_dsp::ChannelRemap;
use quasar_dsp::Speaker;

/// The channel counts above stereo, most first, that the default output names
/// speakers for. Empty where the system is not ALSA or it names none, as a
/// sound server may. A converting device takes any count, so what it takes says
/// nothing.
pub(crate) fn surround_of_default_output(name: &str) -> Vec<usize> {
    #[cfg(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd"
    ))]
    {
        use std::fmt::Write as _;

        let Ok(pcm) = alsa::PCM::new(name, alsa::Direction::Playback, true) else {
            return Vec::new();
        };
        let maps: Vec<Vec<Speaker>> = pcm
            .query_chmaps()
            .filter_map(|(_, map)| {
                let mut text = String::new();
                write!(text, "{map}").ok()?;
                parse_speakers(&text)
            })
            .collect();
        surround_counts(&maps)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd"
    )))]
    {
        let _ = name;
        Vec::new()
    }
}

/// Of `maps`, the counts above stereo that the mixer can play on, most first.
#[cfg(any(
    test,
    target_os = "linux",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd"
))]
fn surround_counts(maps: &[Vec<Speaker>]) -> Vec<usize> {
    let fits = |count: &usize| {
        let mut maps = maps.iter().filter(|map| map.len() == *count);
        maps.any(|map| ChannelRemap::from_speakers(map).is_ok())
    };
    [8, 6, 4].into_iter().filter(fits).collect()
}

/// The speakers of the default output opened with so many channels, in the
/// order of its channels. `name` and `rate` are those it is opened with.
pub(crate) fn of_default_output(name: &str, channels: usize, rate: u32) -> Option<Vec<Speaker>> {
    #[cfg(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd"
    ))]
    let map = alsa_map(name, channels, rate);
    #[cfg(target_os = "macos")]
    let map = core_audio_map();
    #[cfg(not(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "macos"
    )))]
    let map = None;
    // Not every system is asked by them.
    let _ = (name, channels, rate);
    map
}

#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd"
))]
fn alsa_map(name: &str, channels: usize, rate: u32) -> Option<Vec<Speaker>> {
    use std::fmt::Write as _;

    use alsa::pcm::{Access, HwParams};

    let pcm = alsa::PCM::new(name, alsa::Direction::Playback, true).ok()?;
    let wanted = HwParams::any(&pcm).ok()?;
    wanted.set_access(Access::RWInterleaved).ok()?;
    wanted.set_channels(u32::try_from(channels).ok()?).ok()?;
    wanted.set_rate(rate, alsa::ValueOr::Nearest).ok()?;
    pcm.hw_params(&wanted).ok()?;
    // As text: the crate's list of positions leaves some out, and converting
    // one of those panics. `to_string` would panic where ALSA refuses.
    let mut map = String::new();
    write!(map, "{}", pcm.get_chmap().ok()?).ok()?;
    parse_speakers(&map)
}

/// The speakers of a channel map as `snd_pcm_chmap_print` writes it, which is
/// also how the Channel Order setting is written (commas and small letters do).
pub(crate) fn parse_speakers(map: &str) -> Option<Vec<Speaker>> {
    use Speaker::*;
    map.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|name| !name.is_empty())
        .map(|name| {
            let name = name.to_ascii_uppercase();
            Some(match name.trim_end_matches("[INV]") {
                "FL" => FrontLeft,
                "FR" => FrontRight,
                "FC" => FrontCentre,
                "LFE" => Lfe,
                "RL" => BackLeft,
                "RR" => BackRight,
                "SL" => SideLeft,
                "SR" => SideRight,
                "RC" => BackCentre,
                "FLC" => FrontLeftOfCentre,
                "FRC" => FrontRightOfCentre,
                "FLW" => WideLeft,
                "FRW" => WideRight,
                "TC" => TopCentre,
                "TFL" => TopFrontLeft,
                "TFR" => TopFrontRight,
                "TFC" => TopFrontCentre,
                "TRL" => TopBackLeft,
                "TRR" => TopBackRight,
                "TRC" => TopBackCentre,
                "TSL" => TopSideLeft,
                "TSR" => TopSideRight,
                _ => return None,
            })
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn core_audio_map() -> Option<Vec<Speaker>> {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use objc2_core_audio::{
        AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
        AudioObjectPropertyAddress, kAudioDevicePropertyPreferredChannelLayout,
        kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
        kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
    };
    use objc2_core_audio_types::{AudioChannelDescription, AudioChannelLayout};

    let mut address = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyDefaultOutputDevice,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut device: AudioObjectID = 0;
    let mut bytes = size_of::<AudioObjectID>() as u32;
    // SAFETY: the address and the sizes are of what lives here.
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut bytes),
            NonNull::from(&mut device).cast::<c_void>(),
        )
    };
    if status != 0 || device == 0 {
        return None;
    }

    address.mSelector = kAudioDevicePropertyPreferredChannelLayout;
    address.mScope = kAudioObjectPropertyScopeOutput;
    // SAFETY: as above.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            device,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut bytes),
        )
    };
    let header = std::mem::offset_of!(AudioChannelLayout, mChannelDescriptions);
    if status != 0 || (bytes as usize) < header {
        return None;
    }
    // Of `u32`s, as the layout is aligned; one at least as large as the type.
    let room = (bytes as usize).max(size_of::<AudioChannelLayout>());
    let mut buffer = vec![0u32; room.div_ceil(size_of::<u32>())];
    let start = buffer.as_mut_ptr().cast::<u8>();
    // SAFETY: the buffer has the bytes the system asked for.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut bytes),
            NonNull::new(start)?.cast::<c_void>(),
        )
    };
    if status != 0 {
        return None;
    }
    // SAFETY: the buffer is aligned, zeroed where not written and as large as
    // the type at least.
    let layout = unsafe { &*start.cast::<AudioChannelLayout>() };
    let (tag, bitmap) = (layout.mChannelLayoutTag, layout.mChannelBitmap.0);
    let count = layout.mNumberChannelDescriptions as usize;
    let held = (room - header) / size_of::<AudioChannelDescription>();
    let labels = (0..count.min(held)).map(|at| {
        // SAFETY: within the buffer, by `held`.
        unsafe {
            start
                .add(header + at * size_of::<AudioChannelDescription>())
                .cast::<AudioChannelDescription>()
                .read()
                .mChannelLabel
        }
    });
    core_audio_layout(tag, bitmap, &labels.collect::<Vec<_>>())
}

/// The speakers of an `AudioChannelLayout`: by its tag, its bitmap, or the
/// label of each channel.
#[cfg(any(test, target_os = "macos"))]
fn core_audio_layout(tag: u32, bitmap: u32, labels: &[u32]) -> Option<Vec<Speaker>> {
    const DESCRIPTIONS: u32 = 0;
    const BITMAP: u32 = 1 << 16;
    // The layout tags of the usual orders, as labels.
    const fn tag_of(number: u32, channels: u32) -> u32 {
        (number << 16) | channels
    }
    const STEREO: u32 = tag_of(101, 2);
    const QUADRAPHONIC: u32 = tag_of(108, 4);
    const MPEG_5_1_A: u32 = tag_of(121, 6);
    const MPEG_5_1_B: u32 = tag_of(122, 6);
    const MPEG_7_1_C: u32 = tag_of(128, 8);
    let labels: &[u32] = match tag {
        DESCRIPTIONS => labels,
        // Its bits are those of a Windows channel mask.
        BITMAP => return Some(Speaker::from_windows_mask(bitmap)),
        STEREO => &[1, 2],
        QUADRAPHONIC => &[1, 2, 5, 6],
        MPEG_5_1_A => &[1, 2, 3, 4, 5, 6],
        MPEG_5_1_B => &[1, 2, 5, 6, 3, 4],
        MPEG_7_1_C => &[1, 2, 3, 4, 5, 6, 33, 34],
        _ => return None,
    };
    core_audio_speakers(labels)
}

/// The speakers of `AudioChannelLabel`s.
#[cfg(any(test, target_os = "macos"))]
fn core_audio_speakers(labels: &[u32]) -> Option<Vec<Speaker>> {
    use Speaker::*;
    // "Left surround" is the back pair of 5.1 and quad, and the side pair of a
    // 7.1 that names a rear pair too. One that names a direct pair instead
    // means the back by it.
    let has_direct = labels.contains(&10);
    labels
        .iter()
        .map(|label| {
            Some(match label {
                1 => FrontLeft,
                2 => FrontRight,
                3 => FrontCentre,
                4 => Lfe,
                5 if has_direct => BackLeft,
                6 if has_direct => BackRight,
                5 => SideLeft,
                6 => SideRight,
                7 => FrontLeftOfCentre,
                8 => FrontRightOfCentre,
                9 => BackCentre,
                10 => SideLeft,
                11 => SideRight,
                12 => TopCentre,
                13 => TopFrontLeft,
                14 => TopFrontCentre,
                15 => TopFrontRight,
                16 => TopBackLeft,
                17 => TopBackCentre,
                18 => TopBackRight,
                33 => BackLeft,
                34 => BackRight,
                35 => WideLeft,
                36 => WideRight,
                _ => return None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use quasar_dsp::DeviceChannelOrder;

    use super::*;

    fn order(speakers: Option<Vec<Speaker>>) -> ChannelRemap {
        ChannelRemap::from_speakers(&speakers.unwrap()).unwrap()
    }

    #[test]
    fn an_alsa_map_is_read_as_it_is_printed() {
        let usual = order(parse_speakers("FL FR RL RR FC LFE SL SR"));
        assert_eq!(
            usual,
            ChannelRemap::new(DeviceChannelOrder::Alsa, 8).unwrap()
        );
        assert_eq!(parse_speakers("FL FR NA"), None);
    }

    #[test]
    fn an_order_written_by_hand_is_read_and_surround_is_found() {
        let typed = parse_speakers("fl, fr, rl, rr, fc, lfe").unwrap();
        assert_eq!(
            order(Some(typed.clone())),
            ChannelRemap::new(DeviceChannelOrder::Alsa, 6).unwrap()
        );
        let stereo = parse_speakers("FL FR").unwrap();
        let eight = parse_speakers("FL FR RL RR FC LFE SL SR").unwrap();
        assert_eq!(surround_counts(&[stereo, typed, eight]), [8, 6]);
    }

    #[test]
    fn a_core_audio_layout_is_read_by_tag_and_by_labels() {
        let by_tag = order(core_audio_layout((128 << 16) | 8, 0, &[]));
        let table = ChannelRemap::new(DeviceChannelOrder::CoreAudio, 8).unwrap();
        assert_eq!(by_tag, table);
        let by_labels = order(core_audio_layout(0, 0, &[1, 2, 3, 4, 5, 6]));
        assert!(by_labels.is_identity());
        // 7.1 whose surrounds are called direct.
        let direct = order(core_audio_layout(0, 0, &[1, 2, 3, 4, 5, 6, 10, 11]));
        assert!(direct.is_identity());
        // A channel nobody named.
        assert_eq!(core_audio_layout(0, 0, &[0, 0]), None);
    }
}
