//! What phones and tablets do about sound that `cpal` does not: the player is
//! asked for their microphone, and the system says whether the output is worn
//! on the head.

pub use system::*;

#[cfg(target_os = "android")]
mod system {
    use jni::objects::{JObject, JObjectArray, JValue};
    use jni::vm::JavaVM;
    use jni::{Env, jni_sig, jni_str};

    const MICROPHONE: &str = "android.permission.RECORD_AUDIO";
    /// `AudioManager.GET_DEVICES_OUTPUTS`.
    const OUTPUTS: i32 = 2;
    /// The kinds of `AudioDeviceInfo` that are worn: headsets and headphones
    /// with a wire, by USB and by Bluetooth.
    const WORN: [i32; 6] = [3, 4, 7, 8, 22, 26];

    /// Do `work` with the game's activity.
    fn with_activity<T>(
        work: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> jni::errors::Result<T>,
    ) -> jni::errors::Result<T> {
        let context = ndk_context::android_context();
        // SAFETY: the game's host put both there before any other thread was
        // (`pulsar_game::android`), and they stay as long as it runs. The
        // object is only borrowed: a `JObject` deletes nothing.
        let vm = unsafe { JavaVM::from_raw(context.vm().cast()) };
        vm.attach_current_thread(|env| {
            // SAFETY: as above.
            let activity = unsafe { JObject::from_raw(env, context.context().cast()) };
            let done = env.with_local_frame(32, |env| work(env, &activity));
            if done.is_err() && env.exception_check() {
                env.exception_clear();
            }
            done
        })
    }

    /// The player's leave to listen.
    #[derive(Default)]
    pub struct Microphone {
        asked: bool,
    }

    impl Microphone {
        /// Whether the player allows it. They are asked once, and may answer
        /// much later: ask again then.
        pub fn is_allowed(&mut self) -> bool {
            let is_first = !std::mem::replace(&mut self.asked, true);
            let is_allowed = with_activity(|env, activity| {
                let permission = JObject::from(env.new_string(MICROPHONE)?);
                let granted = env
                    .call_method(
                        activity,
                        jni_str!("checkSelfPermission"),
                        jni_sig!("(Ljava/lang/String;)I"),
                        &[JValue::Object(&permission)],
                    )?
                    .i()?;
                if granted != 0 && is_first {
                    let list =
                        env.new_object_array(1, jni_str!("java/lang/String"), &permission)?;
                    env.call_method(
                        activity,
                        jni_str!("requestPermissions"),
                        jni_sig!("([Ljava/lang/String;I)V"),
                        &[JValue::Object(&list), JValue::Int(1)],
                    )?;
                }
                Ok(granted == 0)
            });
            is_allowed.unwrap_or_else(|error| {
                tracing::warn!("audio: could not ask for the microphone: {error}");
                false
            })
        }
    }

    /// Whether a headset or headphones are connected: those are what plays.
    pub fn is_worn() -> bool {
        let is_worn = with_activity(|env, activity| {
            let name = JObject::from(env.new_string("audio")?);
            let manager = env
                .call_method(
                    activity,
                    jni_str!("getSystemService"),
                    jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                    &[JValue::Object(&name)],
                )?
                .l()?;
            let devices = env
                .call_method(
                    &manager,
                    jni_str!("getDevices"),
                    jni_sig!("(I)[Landroid/media/AudioDeviceInfo;"),
                    &[JValue::Int(OUTPUTS)],
                )?
                .l()?;
            let devices = env.cast_local::<JObjectArray>(devices)?;
            for at in 0..devices.len(env)? {
                let device = devices.get_element(env, at)?;
                let kind = env
                    .call_method(&device, jni_str!("getType"), jni_sig!("()I"), &[])?
                    .i()?;
                env.delete_local_ref(device);
                if WORN.contains(&kind) {
                    return Ok(true);
                }
            }
            Ok(false)
        });
        is_worn.unwrap_or_else(|error| {
            tracing::debug!("audio: the system does not say what is connected: {error}");
            false
        })
    }
}

#[cfg(target_os = "ios")]
mod system {
    use objc2_avf_audio::{
        AVAudioSession, AVAudioSessionCategory, AVAudioSessionCategoryOptions,
        AVAudioSessionCategoryPlayAndRecord, AVAudioSessionCategorySoloAmbient,
        AVAudioSessionModeDefault, AVAudioSessionPortBluetoothA2DP, AVAudioSessionPortBluetoothHFP,
        AVAudioSessionPortBluetoothLE, AVAudioSessionPortHeadphones,
    };

    /// The microphone can be opened as long as this is there. The system asks
    /// the player itself as it is, and gives silence until they agreed.
    pub struct Recording(());

    impl Recording {
        pub fn begin() -> Self {
            // SAFETY: a constant of the system's.
            let both = unsafe { AVAudioSessionCategoryPlayAndRecord };
            // Not through the small speaker one holds to the ear.
            let options = AVAudioSessionCategoryOptions::DefaultToSpeaker
                | AVAudioSessionCategoryOptions::AllowBluetoothHFP;
            set(both, options);
            Self(())
        }
    }

    impl Drop for Recording {
        /// The output has its full quality again.
        fn drop(&mut self) {
            // SAFETY: a constant of the system's.
            let usual = unsafe { AVAudioSessionCategorySoloAmbient };
            set(usual, AVAudioSessionCategoryOptions::empty());
        }
    }

    fn set(category: Option<&AVAudioSessionCategory>, options: AVAudioSessionCategoryOptions) {
        // SAFETY: plain calls on the app's one session, which any thread may
        // make, with constants of the system's.
        let done = unsafe {
            let (Some(category), Some(mode)) = (category, AVAudioSessionModeDefault) else {
                return;
            };
            let session = AVAudioSession::sharedInstance();
            session
                .setCategory_mode_options_error(category, mode, options)
                .and_then(|()| session.setActive_error(true))
        };
        if let Err(error) = done {
            tracing::warn!("audio: the system did not take what the game does: {error}");
        }
    }

    /// Whether the sound goes to a headset or headphones.
    pub fn is_worn() -> bool {
        // SAFETY: plain calls on the app's one session, and constants of the
        // system's.
        unsafe {
            let worn = [
                AVAudioSessionPortHeadphones,
                AVAudioSessionPortBluetoothA2DP,
                AVAudioSessionPortBluetoothHFP,
                AVAudioSessionPortBluetoothLE,
            ];
            let outputs = AVAudioSession::sharedInstance().currentRoute().outputs();
            outputs.iter().any(|output| {
                let port = output.portType();
                worn.into_iter().flatten().any(|worn| *port == *worn)
            })
        }
    }
}
