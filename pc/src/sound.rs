use tracing::warn;

const VIRTUAL: &[&str] = &["steam streaming speakers"];

/// Sunshine captures Steam Streaming Speakers after their Windows volume.
pub fn run() {
    match std::panic::catch_unwind(ensure_full) {
        Ok(Ok(())) => {}
        Ok(Err(err)) => warn!("stream sound: {err:#}"),
        Err(_) => warn!("stream sound: failed"),
    }
}

fn is_virtual(name: &str) -> bool {
    let lower = name.to_lowercase();
    VIRTUAL.iter().any(|v| lower.contains(v))
}

fn ensure_full() -> anyhow::Result<()> {
    use tracing::info;
    use windows::Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::BOOL,
        Media::Audio::{DEVICE_STATE_ACTIVE, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator, MMDeviceEnumerator, eRender},
        System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, STGM_READ},
    };

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let result = (|| -> anyhow::Result<()> {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            let full = |i| -> anyhow::Result<bool> {
                let device = devices.Item(i)?;
                let name = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
                let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
                let level = volume.GetMasterVolumeLevelScalar()?;
                let muted = volume.GetMute()?.as_bool();
                if !is_virtual(&name) {
                    info!(level, muted, "output device");
                    return Ok(false);
                }
                if muted {
                    volume.SetMute(BOOL::from(false), std::ptr::null())?;
                }
                if level < 0.999 {
                    volume.SetMasterVolumeLevelScalar(1.0, std::ptr::null())?;
                }
                info!(was_level = level, was_muted = muted, "the stream's output device: full volume");
                Ok(true)
            };
            let mut found = false;
            for i in 0..devices.GetCount()? {
                found |= full(i).unwrap_or_else(|err| {
                    warn!("an output device: {err:#}");
                    false
                });
            }
            if !found {
                warn!("no virtual output device (Steam Streaming Speakers): Sunshine captures the PC's speakers, and the car's sound follows their volume");
            }
            Ok(())
        })();
        CoUninitialize();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::is_virtual;

    #[test]
    fn only_steams_device() {
        assert!(is_virtual("Speakers (Steam Streaming Speakers)"));
        assert!(!is_virtual("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(!is_virtual("Speakers (Realtek(R) Audio)"));
        assert!(!is_virtual("LG ULTRAGEAR (NVIDIA High Definition Audio)"));
    }
}
