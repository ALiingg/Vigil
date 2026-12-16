use std::collections::{HashMap, HashSet};
use std::mem::ManuallyDrop;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, PROPERTYKEY};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync, DEVICE_STATE_ACTIVE,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eConsole,
    eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, IAgileObject, IAgileObject_Impl, STGM_READ,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{GUID, HSTRING, Interface, Ref, Result as WinResult, implement};

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u16 = 2;
pub const AUDIO_BITS_PER_SAMPLE: u16 = 16;

// PKEY_Device_FriendlyName = {a45c254e-df1c-4efd-8020-67d146a850e0}, pid = 14
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Enumerate all active Windows microphone (capture) endpoints with friendly names.
pub fn list_mic_devices() -> Vec<AudioDeviceInfo> {
    let mut out = Vec::new();
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let _ = (|| -> Result<(), String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| e.to_string())?;

        let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
            .ok()
            .and_then(|dev| get_device_id(&dev))
            .unwrap_or_default();

        let collection =
            unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) }
                .map_err(|e| e.to_string())?;
        let count = unsafe { collection.GetCount() }.unwrap_or(0);

        for i in 0..count {
            let Ok(dev) = (unsafe { collection.Item(i) }) else {
                continue;
            };
            let Some(id) = get_device_id(&dev) else {
                continue;
            };
            let name = get_device_friendly_name(&dev).unwrap_or_else(|| format!("麦克风 #{}", i + 1));
            let is_default = !default_id.is_empty() && id == default_id;
            out.push(AudioDeviceInfo {
                id,
                name,
                is_default,
            });
        }
        Ok(())
    })();
    unsafe { CoUninitialize() };
    // Put default device first
    out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
    out
}

fn get_device_id(dev: &IMMDevice) -> Option<String> {
    let pwstr = unsafe { dev.GetId() }.ok()?;
    let s = unsafe { pwstr.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
    s
}

fn get_device_friendly_name(dev: &IMMDevice) -> Option<String> {
    let store = unsafe { dev.OpenPropertyStore(STGM_READ) }.ok()?;
    let prop = unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) }.ok()?;
    let s = prop.to_string();
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Find root PIDs for each target executable name (case-insensitive).
/// For multi-process apps like Discord.exe (Electron spawns 5+ child processes), picking only
/// root PIDs whose parent is NOT the same exe avoids double-capturing audio when using
/// `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`.
pub fn find_root_pids_for_exes(target_exes: &[String]) -> Vec<u32> {
    if target_exes.is_empty() {
        return Vec::new();
    }
    let targets: HashSet<String> = target_exes
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }

    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };

    let mut pid_info: HashMap<u32, (u32, String)> = HashMap::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
            if !exe.is_empty() {
                pid_info.insert(entry.th32ProcessID, (entry.th32ParentProcessID, exe));
            }
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }
    let _ = unsafe { CloseHandle(snap) };

    let mut roots = Vec::new();
    for (&pid, (ppid, exe)) in &pid_info {
        if !targets.contains(exe) {
            continue;
        }
        let parent_same_exe = pid_info
            .get(ppid)
            .map(|(_, pexe)| pexe == exe)
            .unwrap_or(false);
        if !parent_same_exe {
            roots.push(pid);
        }
    }
    roots.sort_unstable();
    roots
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ActivationHandler {
    done: Arc<(Mutex<Option<Result<IAudioClient, String>>>, Condvar)>,
}

impl IAgileObject_Impl for ActivationHandler_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        activate_operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> WinResult<()> {
        let result = (|| -> Result<IAudioClient, String> {
            let op = activate_operation
                .as_ref()
                .ok_or_else(|| "ActivateAudioInterfaceAsync 操作为空".to_string())?;
            let mut activate_hr = windows::core::HRESULT(0);
            let mut unk = None;
            unsafe { op.GetActivateResult(&mut activate_hr, &mut unk) }
                .map_err(|e| format!("GetActivateResult 失败: {e}"))?;
            activate_hr
                .ok()
                .map_err(|e| format!("进程音频激活 HRESULT 失败: {e}"))?;
            let unk = unk.ok_or_else(|| "激活返回的 IUnknown 为空".to_string())?;
            unk.cast::<IAudioClient>()
                .map_err(|e| format!("转换 IAudioClient 失败: {e}"))
        })();

        let (lock, cv) = &*self.done;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(result);
            cv.notify_all();
        }
        Ok(())
    }
}

pub struct WasapiCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl WasapiCapture {
    pub fn open_system_loopback() -> Result<Self, String> {
        Self::open_endpoint(true, "")
    }

    /// Open a specific microphone by device ID, or the system default microphone if `device_id` is empty.
    /// Falls back to default microphone if the configured device was unplugged.
    pub fn open_microphone(device_id: &str) -> Result<Self, String> {
        let trimmed = device_id.trim();
        if !trimmed.is_empty() {
            if let Ok(cap) = Self::open_endpoint(false, trimmed) {
                return Ok(cap);
            }
        }
        Self::open_endpoint(false, "")
    }

    /// Open a Windows 10 2004+ / Win11 WASAPI Process Loopback capture for a specific PID + its process tree.
    /// Never opens the target process handle (100% anti-cheat safe, same API as OBS Application Audio Capture).
    pub fn open_process_loopback(pid: u32) -> Result<Self, String> {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };

        // Wrap stack-owned `params` in a ManuallyDrop<PROPVARIANT> so Drop never calls PropVariantClear on stack memory!
        let prop = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                            pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS)
                                .cast::<u8>(),
                        },
                    },
                }),
            },
        });

        let done = Arc::new((Mutex::new(None), Condvar::new()));
        let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler {
            done: done.clone(),
        }
        .into();

        let _op = unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*prop as *const PROPVARIANT),
                &handler,
            )
        }
        .map_err(|e| format!("ActivateAudioInterfaceAsync(PID={pid}) 失败: {e}"))?;

        let (lock, cv) = &*done;
        let client = {
            let guard = lock
                .lock()
                .map_err(|_| "进程音频锁异常".to_string())?;
            let (mut guard, _) = cv
                .wait_timeout_while(guard, Duration::from_secs(3), |res| res.is_none())
                .map_err(|_| "等待进程音频激活失败".to_string())?;
            guard
                .take()
                .ok_or_else(|| format!("激活进程音频超时 (PID={pid})"))??
        };

        Self::init_client(client, true)
    }

    fn open_endpoint(is_loopback: bool, device_id: &str) -> Result<Self, String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| format!("创建 WASAPI 设备枚举器失败: {e}"))?;

        let device = if !is_loopback && !device_id.is_empty() {
            let wid = HSTRING::from(device_id);
            unsafe { enumerator.GetDevice(&wid) }
                .map_err(|e| format!("打开指定麦克风失败: {e}"))?
        } else {
            let flow = if is_loopback { eRender } else { eCapture };
            unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
                .map_err(|e| format!("获取默认音频设备失败: {e}"))?
        };

        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("激活 IAudioClient 失败: {e}"))?;

        Self::init_client(client, is_loopback)
    }

    fn init_client(client: IAudioClient, is_loopback: bool) -> Result<Self, String> {
        let block_align = AUDIO_CHANNELS * (AUDIO_BITS_PER_SAMPLE / 8);
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: AUDIO_CHANNELS,
            nSamplesPerSec: AUDIO_SAMPLE_RATE,
            nAvgBytesPerSec: AUDIO_SAMPLE_RATE * (block_align as u32),
            nBlockAlign: block_align,
            wBitsPerSample: AUDIO_BITS_PER_SAMPLE,
            cbSize: 0,
        };

        let mut flags =
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if is_loopback {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }

        // 100ms buffer in 100-nanosecond units
        let buffer_duration = 1_000_000i64;
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                buffer_duration,
                0,
                &format,
                None,
            )
        }
        .map_err(|e| format!("初始化 WASAPI 音频流失败: {e}"))?;

        let capture: IAudioCaptureClient = unsafe { client.GetService() }
            .map_err(|e| format!("获取 IAudioCaptureClient 失败: {e}"))?;

        unsafe { client.Start() }.map_err(|e| format!("启动 WASAPI 捕获失败: {e}"))?;

        Ok(Self { client, capture })
    }

    /// Drain all currently buffered PCM samples as interleaved stereo i16.
    /// Returns `Err(hresult)` if the audio endpoint was invalidated/disconnected so the caller can reconnect.
    pub fn read_samples(&self, out: &mut Vec<i16>) -> Result<(), i32> {
        loop {
            let packet_len = match unsafe { self.capture.GetNextPacketSize() } {
                Ok(0) => break,
                Ok(len) => len,
                Err(e) => return Err(e.code().0),
            };

            let mut data_ptr = std::ptr::null_mut();
            let mut num_frames = 0u32;
            let mut flags = 0u32;

            if let Err(e) = unsafe {
                self.capture
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
            } {
                return Err(e.code().0);
            }

            let sample_count = (num_frames as usize) * (AUDIO_CHANNELS as usize);
            // AUDCLNT_BUFFERFLAGS_SILENT == 0x2
            if (flags & 0x2) != 0 || data_ptr.is_null() {
                out.extend(std::iter::repeat_n(0i16, sample_count));
            } else {
                let slice =
                    unsafe { std::slice::from_raw_parts(data_ptr as *const i16, sample_count) };
                out.extend_from_slice(slice);
            }

            let _ = unsafe { self.capture.ReleaseBuffer(num_frames) };
            if packet_len == 0 {
                break;
            }
        }
        Ok(())
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}
