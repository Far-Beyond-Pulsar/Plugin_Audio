//! Whether the system's default output is worn on the head.

/// `false` where the system does not say.
#[cfg(not(windows))]
pub fn is_default_output() -> bool {
    false
}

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
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, PKEY_AudioEndpoint_FormFactor, eConsole, eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
    // SAFETY: plain calls, with what the ones before them gave. `cpal`
    // started COM on this thread to open the output, and keeps it until the
    // thread ends; where it is not started, the first call says so.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let properties = device.OpenPropertyStore(STGM_READ)?;
        let kind = properties.GetValue(&PKEY_AudioEndpoint_FormFactor)?;
        u32::try_from(&kind)
    }
}
