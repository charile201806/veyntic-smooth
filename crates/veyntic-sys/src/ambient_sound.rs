//! #28 純 Rust 白噪音／專注環境音輕量生成器（粉紅噪音／棕噪音／雨聲，零外部音檔）。

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmbientPreset {
    Off = 0,
    PinkNoise = 1,
    BrownNoise = 2,
    Rain = 3,
}

impl AmbientPreset {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::PinkNoise,
            2 => Self::BrownNoise,
            3 => Self::Rain,
            _ => Self::Off,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "關閉",
            Self::PinkNoise => "粉紅噪音",
            Self::BrownNoise => "深棕噪音",
            Self::Rain => "輕柔雨聲",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::PinkNoise,
            Self::PinkNoise => Self::BrownNoise,
            Self::BrownNoise => Self::Rain,
            Self::Rain => Self::Off,
        }
    }
}

/// 純 Rust 輕量環境音合成器（零配置、零外部音檔）。
pub struct AmbientSynth {
    seed: u64,
    b0: f32,
    b1: f32,
    b2: f32,
    b3: f32,
    b4: f32,
    b5: f32,
    b6: f32,
    brown: f32,
    drop_env: f32,
}

impl Default for AmbientSynth {
    fn default() -> Self {
        Self {
            seed: 0x9E37_79B9_7F4A_7C15,
            b0: 0.0, b1: 0.0, b2: 0.0, b3: 0.0, b4: 0.0, b5: 0.0, b6: 0.0,
            brown: 0.0,
            drop_env: 0.0,
        }
    }
}

impl AmbientSynth {
    fn next_white(&mut self) -> f32 {
        let mut x = self.seed;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.seed = x;
        ((x as f32) / (u64::MAX as f32)) * 2.0 - 1.0
    }

    pub fn next_sample(&mut self, preset: AmbientPreset, gain: f32) -> f32 {
        let w = self.next_white();
        let raw = match preset {
            AmbientPreset::Off => 0.0,
            AmbientPreset::PinkNoise => {
                self.b0 = 0.99886 * self.b0 + w * 0.0555179;
                self.b1 = 0.99332 * self.b1 + w * 0.0750759;
                self.b2 = 0.96900 * self.b2 + w * 0.1538520;
                self.b3 = 0.86650 * self.b3 + w * 0.3104856;
                self.b4 = 0.55000 * self.b4 + w * 0.5329522;
                self.b5 = -0.7616 * self.b5 - w * 0.0168980;
                let p = (self.b0 + self.b1 + self.b2 + self.b3 + self.b4 + self.b5 + self.b6 + w * 0.5362) * 0.11;
                self.b6 = w * 0.115926;
                p
            }
            AmbientPreset::BrownNoise => {
                self.brown = (self.brown + 0.02 * w).clamp(-1.0, 1.0) * 0.996;
                self.brown * 1.4
            }
            AmbientPreset::Rain => {
                self.brown = (self.brown + 0.08 * w).clamp(-1.0, 1.0) * 0.92;
                if w > 0.9985 {
                    self.drop_env = 0.45;
                }
                self.drop_env *= 0.995;
                self.brown * 0.55 + w * self.drop_env * 0.35
            }
        };
        (raw * gain.clamp(0.0, 1.0)).clamp(-0.8, 0.8)
    }
}

pub struct AmbientPlayer {
    preset: Arc<AtomicU8>,
    volume_pct: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Default for AmbientPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AmbientPlayer {
    pub fn new() -> Self {
        Self {
            preset: Arc::new(AtomicU8::new(AmbientPreset::Off as u8)),
            volume_pct: Arc::new(AtomicU8::new(35)),
            stop: Arc::new(AtomicBool::new(false)),
            handle: Mutex::new(None),
        }
    }

    pub fn current_preset(&self) -> AmbientPreset {
        AmbientPreset::from_u8(self.preset.load(Ordering::Relaxed))
    }

    pub fn set_preset(&self, p: AmbientPreset) {
        self.preset.store(p as u8, Ordering::Relaxed);
        if p == AmbientPreset::Off {
            self.stop();
            return;
        }
        let mut h = match self.handle.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if h.is_some() {
            return;
        }
        self.stop.store(false, Ordering::SeqCst);
        let p_arc = Arc::clone(&self.preset);
        let v_arc = Arc::clone(&self.volume_pct);
        let s_arc = Arc::clone(&self.stop);
        *h = thread::Builder::new()
            .name("veyntic-ambient-audio".into())
            .spawn(move || unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                let inited = hr.is_ok();
                let _ = run_wasapi_render(&p_arc, &v_arc, &s_arc);
                if inited {
                    CoUninitialize();
                }
            })
            .ok();
    }

    pub fn stop(&self) {
        self.preset.store(AmbientPreset::Off as u8, Ordering::Relaxed);
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut h) = self.handle.lock() {
            if let Some(j) = h.take() {
                let _ = j.join();
            }
        }
    }
}

impl Drop for AmbientPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe fn run_wasapi_render(
    preset: &AtomicU8,
    vol_pct: &AtomicU8,
    stop: &AtomicBool,
) -> Result<(), String> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| format!("{e:?}"))?;
    let device = enumerator
        .GetDefaultAudioEndpoint(eRender, eConsole)
        .map_err(|e| format!("{e:?}"))?;
    let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(|e| format!("{e:?}"))?;
    let fmt_ptr = client.GetMixFormat().map_err(|e| format!("{e:?}"))?;
    let fmt = *fmt_ptr;
    let channels = fmt.nChannels as usize;
    let bits = fmt.wBitsPerSample;
    let is_float = if fmt.wFormatTag == 3 {
        true
    } else if fmt.wFormatTag == 0xFFFE && fmt.cbSize >= 22 {
        let ext = &*(fmt_ptr as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        sub == windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71)
    } else {
        false
    };
    let init = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, fmt_ptr, None);
    CoTaskMemFree(Some(fmt_ptr as *const _));
    init.map_err(|e| format!("{e:?}"))?;
    let buf_frames = client.GetBufferSize().map_err(|e| format!("{e:?}"))?;
    let render: IAudioRenderClient = client.GetService().map_err(|e| format!("{e:?}"))?;
    client.Start().map_err(|e| format!("{e:?}"))?;

    let mut synth = AmbientSynth::default();
    while !stop.load(Ordering::Relaxed) {
        let cur = AmbientPreset::from_u8(preset.load(Ordering::Relaxed));
        if cur == AmbientPreset::Off {
            break;
        }
        let gain = vol_pct.load(Ordering::Relaxed) as f32 / 100.0;
        let pad = client.GetCurrentPadding().unwrap_or(buf_frames);
        let avail = buf_frames.saturating_sub(pad);
        if avail > 0 {
            if let Ok(data) = render.GetBuffer(avail) {
                for f in 0..avail as usize {
                    let sample = synth.next_sample(cur, gain);
                    for c in 0..channels {
                        let idx = f * channels + c;
                        if is_float && bits == 32 {
                            *(data as *mut f32).add(idx) = sample;
                        } else if bits == 16 {
                            *(data as *mut i16).add(idx) = (sample * 32767.0) as i16;
                        }
                    }
                }
                let _ = render.ReleaseBuffer(avail, 0);
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = client.Stop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambient_synth_outputs_finite_non_silent_bounded_samples() {
        for p in [AmbientPreset::PinkNoise, AmbientPreset::BrownNoise, AmbientPreset::Rain] {
            let mut s = AmbientSynth::default();
            let mut energy = 0.0f64;
            for _ in 0..2000 {
                let v = s.next_sample(p, 0.5);
                assert!(v.is_finite() && v.abs() <= 0.8);
                energy += (v as f64) * (v as f64);
            }
            assert!(energy > 0.001, "preset {p:?} should produce sound");
        }
    }
}
