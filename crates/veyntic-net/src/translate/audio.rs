//! 純 Rust WASAPI Loopback 系統音訊擷取與 16kHz Mono PCM 重取樣
//! 透過 Windows COM (`IMMDeviceEnumerator` + `IAudioClient` + `AUDCLNT_STREAMFLAGS_LOOPBACK`)
//! 擷取預設播放輸出音訊，混音為單聲道、重取樣至 16kHz 16-bit Little-Endian PCM，
//! 每 80ms（1280 samples）搭配靜音門檻打包送出。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

/// 目標取樣率：16kHz
pub const TARGET_SAMPLE_RATE: u32 = 16_000;
/// 每幀封包樣本數：80ms @ 16kHz = 1280 samples
pub const TARGET_BATCH_SAMPLES: usize = 1280;
/// 判斷有聲的 RMS 門檻（與既有實作一致）
const SILENCE_RMS_THRESHOLD: f32 = 0.004;
/// 講者停頓時保留的尾段靜音幀數（22 × 80ms ≈ 1.76 秒），避免換氣被過早硬斷句
const TRAILING_SILENT_BATCHES: usize = 22;

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// 送往 Gemini Live WebSocket 的音訊封包
#[derive(Debug, Clone)]
pub enum AudioPacket {
    /// 16kHz 16-bit signed Little-Endian Mono PCM 位元組
    Pcm16 { bytes: Vec<u8>, audible: bool },
    /// 連續靜音超過門檻，通知遠端結束目前語音段落以節省額度
    StreamEnd,
}

/// 將多聲道浮點樣本混音為單聲道，並線性重取樣至 16kHz
pub fn mix_and_resample_to_16k(
    interleaved: &[f32],
    channels: usize,
    src_rate: u32,
) -> Vec<f32> {
    if interleaved.is_empty() || channels == 0 || src_rate == 0 {
        return Vec::new();
    }
    let frame_count = interleaved.len() / channels;
    if frame_count == 0 {
        return Vec::new();
    }

    // 1. 混音成單聲道
    let mut mono = Vec::with_capacity(frame_count);
    let inv_ch = 1.0 / channels as f32;
    for frame in interleaved.chunks_exact(channels) {
        let mut sum = 0.0f32;
        for &s in frame {
            sum += s;
        }
        mono.push((sum * inv_ch).clamp(-1.0, 1.0));
    }

    if src_rate == TARGET_SAMPLE_RATE {
        return mono;
    }

    // 2. 線性插值重取樣至 16kHz
    let ratio = src_rate as f64 / TARGET_SAMPLE_RATE as f64;
    let out_len = ((frame_count as f64) / ratio).floor().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx0 = (pos.floor() as usize).min(frame_count - 1);
        let idx1 = (idx0 + 1).min(frame_count - 1);
        let frac = (pos - idx0 as f64) as f32;
        let sample = mono[idx0] * (1.0 - frac) + mono[idx1] * frac;
        out.push(sample.clamp(-1.0, 1.0));
    }
    out
}

/// 將 `[-1.0, 1.0]` 浮點樣本轉換為 16-bit Little-Endian signed PCM 位元組
pub fn float_to_pcm16(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &raw in samples {
        let v = if raw.is_finite() {
            raw.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let s = (v * 32767.0) as i16;
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// 計算音訊片段 RMS 能量以判定是否超過靜音門檻
pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// 啟動 WASAPI Loopback 音訊擷取迴圈（阻塞於專屬背景執行緒，直到 `stop_flag` 設為 `true`）
pub fn run_wasapi_loopback(
    stop_flag: Arc<AtomicBool>,
    tx: SyncSender<AudioPacket>,
) -> Result<(), String> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let com_inited = hr.is_ok();
        let result = run_wasapi_loopback_inner(&stop_flag, &tx);
        if com_inited {
            CoUninitialize();
        }
        result
    }
}

unsafe fn run_wasapi_loopback_inner(
    stop_flag: &AtomicBool,
    tx: &SyncSender<AudioPacket>,
) -> Result<(), String> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| format!("無法建立音訊裝置列舉器：{:?}", e))?;

    let device = enumerator
        .GetDefaultAudioEndpoint(eRender, eConsole)
        .map_err(|e| format!("找不到預設播放輸出音訊裝置：{:?}", e))?;

    let audio_client: IAudioClient = device
        .Activate(CLSCTX_ALL, None)
        .map_err(|e| format!("無法啟用 WASAPI AudioClient：{:?}", e))?;

    let mix_fmt_ptr = audio_client
        .GetMixFormat()
        .map_err(|e| format!("無法取得系統音訊混音格式：{:?}", e))?;

    let fmt = *mix_fmt_ptr;
    let channels = fmt.nChannels as usize;
    let sample_rate = fmt.nSamplesPerSec;
    let bits_per_sample = fmt.wBitsPerSample;
    let is_float = detect_is_ieee_float(mix_fmt_ptr, &fmt);

    if channels == 0 || sample_rate == 0 {
        CoTaskMemFree(Some(mix_fmt_ptr as *const _));
        return Err("偵測到無效的系統音訊格式（聲道數或取樣率為 0）。".to_string());
    }

    // 100ms 緩衝（單位：100ns）
    let hns_buffer_duration: i64 = 1_000_000;
    let init_res = audio_client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
        hns_buffer_duration,
        0,
        mix_fmt_ptr,
        None,
    );
    CoTaskMemFree(Some(mix_fmt_ptr as *const _));
    init_res.map_err(|e| format!("初始化 WASAPI Loopback 失敗：{:?}", e))?;

    let capture_client: IAudioCaptureClient = audio_client
        .GetService()
        .map_err(|e| format!("無法取得 IAudioCaptureClient：{:?}", e))?;

    audio_client
        .Start()
        .map_err(|e| format!("啟動 WASAPI Loopback 擷取失敗：{:?}", e))?;

    let mut batch = Vec::<f32>::with_capacity(TARGET_BATCH_SAMPLES * 2);
    let mut stream_active = false;
    let mut trailing_silent = 0usize;

    while !stop_flag.load(Ordering::Relaxed) {
        let mut packet_frames = match capture_client.GetNextPacketSize() {
            Ok(n) => n,
            Err(_) => {
                let _ = audio_client.Stop();
                return Err("音訊輸出裝置已變更，請重新開啟即時字幕".to_string());
            }
        };

        if packet_frames == 0 {
            thread::sleep(Duration::from_millis(12));
            continue;
        }

        while packet_frames > 0 && !stop_flag.load(Ordering::Relaxed) {
            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut num_frames: u32 = 0;
            let mut flags: u32 = 0;

            if capture_client
                .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                .is_err()
            {
                break;
            }

            let frames = num_frames as usize;
            if frames > 0 {
                let interleaved = if (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                    || data_ptr.is_null()
                {
                    vec![0.0f32; frames * channels]
                } else {
                    decode_capture_buffer(data_ptr, frames, channels, bits_per_sample, is_float)
                };

                let resampled = mix_and_resample_to_16k(&interleaved, channels, sample_rate);
                batch.extend_from_slice(&resampled);

                while batch.len() >= TARGET_BATCH_SAMPLES {
                    let chunk: Vec<f32> = batch.drain(..TARGET_BATCH_SAMPLES).collect();
                    let audible = compute_rms(&chunk) >= SILENCE_RMS_THRESHOLD;

                    if audible {
                        stream_active = true;
                        trailing_silent = 0;
                        let _ = tx.try_send(AudioPacket::Pcm16 {
                            bytes: float_to_pcm16(&chunk),
                            audible: true,
                        });
                    } else if stream_active {
                        trailing_silent += 1;
                        if trailing_silent <= TRAILING_SILENT_BATCHES {
                            let _ = tx.try_send(AudioPacket::Pcm16 {
                                bytes: float_to_pcm16(&chunk),
                                audible: false,
                            });
                        } else {
                            stream_active = false;
                            let _ = tx.try_send(AudioPacket::StreamEnd);
                        }
                    }
                }
            }

            let _ = capture_client.ReleaseBuffer(num_frames);
            packet_frames = match capture_client.GetNextPacketSize() {
                Ok(n) => n,
                Err(_) => {
                    let _ = audio_client.Stop();
                    return Err("音訊輸出裝置已變更，請重新開啟即時字幕".to_string());
                }
            };
        }
    }

    let _ = audio_client.Stop();
    Ok(())
}

unsafe fn detect_is_ieee_float(ptr: *const WAVEFORMATEX, fmt: &WAVEFORMATEX) -> bool {
    if fmt.wFormatTag == WAVE_FORMAT_IEEE_FLOAT {
        return true;
    }
    if fmt.wFormatTag == WAVE_FORMAT_EXTENSIBLE && fmt.cbSize >= 22 {
        let ext = &*(ptr as *const WAVEFORMATEXTENSIBLE);
        // KSDATAFORMAT_SUBTYPE_IEEE_FLOAT = {00000003-0000-0010-8000-00aa00389b71}
        let sub = ext.SubFormat;
        return sub.data1 == 0x0000_0003 && sub.data2 == 0x0000 && sub.data3 == 0x0010;
    }
    fmt.wFormatTag != WAVE_FORMAT_PCM && fmt.wBitsPerSample == 32
}

unsafe fn decode_capture_buffer(
    ptr: *const u8,
    frames: usize,
    channels: usize,
    bits_per_sample: u16,
    is_float: bool,
) -> Vec<f32> {
    let total_samples = frames * channels;
    let mut out = Vec::with_capacity(total_samples);
    if is_float && bits_per_sample == 32 {
        let bytes = std::slice::from_raw_parts(ptr, total_samples * 4);
        for chunk in bytes.chunks_exact(4) {
            out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
    } else if bits_per_sample == 16 {
        let bytes = std::slice::from_raw_parts(ptr, total_samples * 2);
        for chunk in bytes.chunks_exact(2) {
            let s = i16::from_le_bytes([chunk[0], chunk[1]]);
            out.push((s as f32) / 32768.0);
        }
    } else if bits_per_sample == 32 {
        let bytes = std::slice::from_raw_parts(ptr, total_samples * 4);
        for chunk in bytes.chunks_exact(4) {
            let s = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            out.push((s as f32) / 2147483648.0);
        }
    } else {
        out.resize(total_samples, 0.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48khz_stereo_to_16khz_mono_80ms_batch() {
        // 48kHz 雙聲道 80ms = 3840 frames = 7680 samples
        let mut stereo = Vec::with_capacity(3840 * 2);
        for _ in 0..3840 {
            stereo.push(0.5f32);
            stereo.push(-0.1f32);
        }
        let mono16k = mix_and_resample_to_16k(&stereo, 2, 48_000);
        assert_eq!(mono16k.len(), TARGET_BATCH_SAMPLES);
        assert!((mono16k[0] - 0.2).abs() < 1e-4);

        let pcm16 = float_to_pcm16(&mono16k);
        assert_eq!(pcm16.len(), TARGET_BATCH_SAMPLES * 2);
        assert!(compute_rms(&mono16k) > SILENCE_RMS_THRESHOLD);
    }

    #[test]
    fn clamps_and_handles_non_finite_samples() {
        let pcm = float_to_pcm16(&[2.5, -2.5, f32::NAN, 0.0]);
        assert_eq!(i16::from_le_bytes([pcm[0], pcm[1]]), 32767);
        assert_eq!(i16::from_le_bytes([pcm[2], pcm[3]]), -32767);
        assert_eq!(i16::from_le_bytes([pcm[4], pcm[5]]), 0);
        assert_eq!(i16::from_le_bytes([pcm[6], pcm[7]]), 0);
    }
}
