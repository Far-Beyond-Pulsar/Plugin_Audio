//! Whether the system's default output is worn on the head.

/// `false` where the system does not say.
#[cfg(not(any(windows, target_os = "android", target_os = "ios")))]
pub fn is_default_output() -> bool {
    false
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub use crate::phone::is_worn as is_default_output;

/// `false` where the system does not say. For the thread that opened the
/// output.
#[cfg(windows)]
pub fn is_default_output() -> bool {
    let kind = kind().inspect_err(|error| {
        tracing::debug!("audio: the system does not say what kind of output it has: {error}");
    });
    use windows::Win32::Media::Audio::{Headphones, Headset};
    kind.is_ok_and(|kind| [Headphones.0, Headset.0].contains(&(kind as i32)))
}

/// The default output's kind, one of Windows' `EndpointFormFactor`.
#[cfg(windows)]
fn kind() -> windows::core::Result<u32> {
    use windows::Win32::Media::Audio::PKEY_AudioEndpoint_FormFactor;
    use windows::Win32::System::Com::STGM_READ;
    // SAFETY: plain calls, with what the ones before them gave.
    unsafe {
        let properties = default_output()?.OpenPropertyStore(STGM_READ)?;
        let kind = properties.GetValue(&PKEY_AudioEndpoint_FormFactor)?;
        u32::try_from(&kind)
    }
}

/// The system's default output.
#[cfg(windows)]
pub fn default_output() -> windows::core::Result<windows::Win32::Media::Audio::IMMDevice> {
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    // SAFETY: plain calls, with what the ones before them gave. `cpal`
    // started COM on the thread that opened the output, and keeps it until the
    // thread ends; where it is not started, the first call says so.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices.GetDefaultAudioEndpoint(eRender, eConsole)
    }
}
