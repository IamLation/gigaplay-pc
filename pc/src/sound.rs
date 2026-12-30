use anyhow::Result;
use tracing::{info, warn};
use windows::Win32::{
    Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
    Foundation::BOOL,
    Media::Audio::{
        DEVICE_STATE_ACTIVE,
        Endpoints::{IAudioEndpointVolume, IAudioMeterInformation},
        IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
    },
    System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, STGM_READ},
};

const VIRTUAL: &[&str] = &["steam streaming speakers"];
const HEARD: f32 = 0.002;
const NAME_MOST: usize = 40;

pub struct Playing {
    pub name: String,
    pub broken: bool,
}

/// Sunshine captures Steam Streaming Speakers after their Windows volume.
pub fn run() {
    match std::panic::catch_unwind(ensure_full) {
        Ok(Ok(())) => {}
        Ok(Err(err)) => warn!("stream sound: {err:#}"),
        Err(_) => warn!("stream sound: failed"),
    }
}

/// The output that plays now, the loudest of them. Reads its level alone, never the sound.
pub fn playing() -> Result<Option<Playing>> {
    let mut loudest = (HEARD, None);
    let (seen, mut failed) = each_output(|device, name| {
        let peak = unsafe { device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)?.GetPeakValue()? };
        if peak > loudest.0 {
            loudest = (peak, Some(name.to_string()));
        }
        Ok(())
    })?;
    if seen == 0
        && let Some(err) = failed.pop()
    {
        return Err(err);
    }
    let Some(name) = loudest.1 else { return Ok(None) };
    let only = seen == 1 && failed.is_empty();
    let broken = only || is_virtual(&name) || crate::sunshine::log_tail(64 * 1024).is_ok_and(|log| crate::sunshine::says_no_sound(&log));
    Ok(Some(Playing { name: short(&name), broken }))
}

fn is_virtual(name: &str) -> bool {
    let lower = name.to_lowercase();
    VIRTUAL.iter().any(|v| lower.contains(v))
}

fn short(name: &str) -> String {
    let own = name.split(" (").next().map(str::trim).filter(|own| !own.is_empty()).unwrap_or(name);
    own.chars().take(NAME_MOST).collect()
}

fn each_output(mut see: impl FnMut(&IMMDevice, &str) -> Result<()>) -> Result<(usize, Vec<anyhow::Error>)> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let result = (|| {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            let (mut seen, mut failed) = (0, Vec::new());
            for i in 0..devices.GetCount()? {
                let looked = devices.Item(i).map_err(Into::into).and_then(|device| {
                    let name = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
                    see(&device, &name)
                });
                match looked {
                    Ok(()) => seen += 1,
                    Err(err) => failed.push(err),
                }
            }
            Ok((seen, failed))
        })();
        CoUninitialize();
        result
    }
}

fn ensure_full() -> Result<()> {
    let mut found = false;
    let (_, failed) = each_output(|device, name| unsafe {
        let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
        let level = volume.GetMasterVolumeLevelScalar()?;
        let muted = volume.GetMute()?.as_bool();
        if !is_virtual(name) {
            info!(level, muted, "output device");
            return Ok(());
        }
        if muted {
            volume.SetMute(BOOL::from(false), std::ptr::null())?;
        }
        if level < 0.999 {
            volume.SetMasterVolumeLevelScalar(1.0, std::ptr::null())?;
        }
        info!(was_level = level, was_muted = muted, "the stream's output device: full volume");
        found = true;
        Ok(())
    })?;
    for err in failed {
        warn!("an output device: {err:#}");
    }
    if !found {
        warn!("no virtual output device (Steam Streaming Speakers): Sunshine captures the PC's speakers, and the car's sound follows their volume");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{is_virtual, short};

    #[test]
    fn only_steams_device() {
        assert!(is_virtual("Speakers (Steam Streaming Speakers)"));
        assert!(!is_virtual("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(!is_virtual("Speakers (Realtek(R) Audio)"));
        assert!(!is_virtual("LG ULTRAGEAR (NVIDIA High Definition Audio)"));
    }

    #[test]
    fn names_as_windows_shows_them_first() {
        assert_eq!(short("Headphones (Realtek(R) Audio)"), "Headphones");
        assert_eq!(short("LG ULTRAGEAR (NVIDIA High Definition Audio)"), "LG ULTRAGEAR");
        assert_eq!(short("(odd)"), "(odd)");
        assert_eq!(short(&"x".repeat(90)).len(), 40);
    }
}
