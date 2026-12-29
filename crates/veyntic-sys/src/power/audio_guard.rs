//! WASAPI 正在發聲程序偵測模組
//! 透過 Windows Audio Session API (`IAudioSessionManager2` / `IAudioSessionControl2`)
//! 動態列舉所有正在輸出音訊 (`AudioSessionStateActive`) 的程序 PID，
//! 確保智慧省電背景降權絕不誤傷正在播放音樂、影片或語音通話的程式。

use std::collections::HashSet;
use windows::core::Interface;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::Audio::{
    eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

/// 查詢目前所有正在輸出音訊（`AudioSessionStateActive`）的程序 PID 集合。
/// 若系統無音訊裝置或 COM 存取受限，安全回傳空集合而不崩潰。
pub fn active_audio_session_pids() -> HashSet<u32> {
    let mut pids = HashSet::new();
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = hr.is_ok();
        // 若執行緒已以 STA 初始化（RPC_E_CHANGED_MODE），仍可安全繼續呼叫 COM 介面
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return pids;
        }

        let _ = collect_active_pids(&mut pids);

        if should_uninit {
            CoUninitialize();
        }
    }
    pids
}

unsafe fn collect_active_pids(out: &mut HashSet<u32>) -> windows::core::Result<()> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let endpoints = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
    let device_count = endpoints.GetCount()?;

    for idx in 0..device_count {
        let Ok(device) = endpoints.Item(idx) else {
            continue;
        };
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            continue;
        };
        let Ok(session_enum) = manager.GetSessionEnumerator() else {
            continue;
        };
        let Ok(session_count) = session_enum.GetCount() else {
            continue;
        };
        for s_idx in 0..session_count {
            let Ok(ctrl) = session_enum.GetSession(s_idx) else {
                continue;
            };
            let Ok(state) = ctrl.GetState() else {
                continue;
            };
            if state != AudioSessionStateActive {
                continue;
            }
            if let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() {
                if let Ok(pid) = ctrl2.GetProcessId() {
                    if pid != 0 {
                        out.insert(pid);
                    }
                }
            }
        }
    }
    Ok(())
}
