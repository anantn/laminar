//! The viewer's microphone, open only while it is on or dictating.
use anyhow::{Context, Result};
use laminar_live::viewer::Viewer;
use sdl3::audio::{AudioDevice, AudioFormat, AudioSpec, AudioStreamOwner};
use std::time::{Duration, Instant};

/// Why there is nothing to hear, in the words every viewer has for it. Only
/// looks: no microphone opens, and the system asks nobody.
#[cfg(windows)]
pub fn lacking(_: Option<&sdl3::Sdl>) -> Option<&'static str> {
    use windows_sys::Win32::System::Registry::*;
    if unsafe { windows_sys::Win32::Media::Audio::waveInGetNumDevs() } == 0 {
        return Some(none());
    }
    // Windows' own switches: for everyone, for this person, and for desktop apps.
    let key = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone";
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let refused = |root, key: &str| {
        let (mut text, mut size) = ([0u16; 16], 32);
        let got = unsafe {
            RegGetValueW(root, wide(key).as_ptr(), wide("Value").as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), text.as_mut_ptr().cast(), &mut size) // English
        };
        got == 0 && text.starts_with(&wide("Deny")) // English
    };
    let desktop = format!("{key}\\NonPackaged");
    (refused(HKEY_LOCAL_MACHINE, key) || refused(HKEY_CURRENT_USER, key) || refused(HKEY_CURRENT_USER, &desktop)).then(|| tr!("Allow microphone access in Settings."))
}
#[cfg(not(windows))]
pub fn lacking(sdl: Option<&sdl3::Sdl>) -> Option<&'static str> {
    let any = |a: sdl3::AudioSubsystem| a.audio_recording_device_ids().is_ok_and(|all| !all.is_empty());
    (!sdl?.audio().is_ok_and(any)).then(none)
}
fn none() -> &'static str {
    tr!("No microphone found.")
}

/// The device, the last pass, and when voice may go out.
pub struct Mic(AudioStreamOwner, Instant, Instant);

/// Voice that waited longer than this is dropped.
const LATE: Duration = Duration::from_millis(200);

impl Mic {
    /// The person's default microphone. A test names another device.
    pub fn open(sdl: &sdl3::Sdl, name: Option<&str>) -> Result<Self> {
        let audio = sdl.audio()?;
        let device = match name {
            None => audio.default_recording_device(),
            Some(name) => {
                let ids = audio.audio_recording_device_ids()?;
                let id = ids.into_iter().find(|d| d.name().is_ok_and(|n| n.contains(name)));
                AudioDevice::new(id.context("no such microphone")?, audio.clone())
            }
        };
        let voice =
            AudioSpec { freq: Some(48000), channels: Some(1), format: Some(AudioFormat::F32LE) };
        let mic = device.open_device_stream(Some(&voice))?;
        mic.resume()?;
        Ok(Self(mic, Instant::now(), Instant::now()))
    }
    /// Forget what was said while there was no session.
    pub fn clear(&self) -> Result<()> {
        Ok(self.0.clear()?)
    }
    /// To the host's apps, to its dictation, or both. What was said while the
    /// viewer hung is not for the apps: another one may be listening by now, or
    /// none. The system hands over the rest of it within the next moments, so
    /// voice goes on a little later. Dictation wants every word.
    pub fn send(&mut self, viewer: &mut Viewer, voice: bool, dictating: bool) -> Result<()> {
        let now = Instant::now();
        let waiting = Duration::from_micros(self.0.available_bytes()?.max(0) as u64 * 1_000_000 / (48000 * 4));
        if now - self.1 > LATE || waiting > LATE {
            self.2 = now + LATE;
        }
        self.1 = now;
        let voice = voice && now >= self.2;
        let mut pcm = [0.; 960];
        while self.0.available_bytes()? >= 4 {
            let n = self.0.read_f32_samples(&mut pcm)?;
            if n == 0 {
                break;
            }
            if voice {
                viewer.speak(&pcm[..n])?;
            }
            if dictating {
                viewer.say(&pcm[..n])?;
            }
        }
        Ok(())
    }
}
