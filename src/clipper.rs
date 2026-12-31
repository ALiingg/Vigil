use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gpui_kit::RenderImage;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMF2DBuffer, IMFAttributes, IMFDXGIDeviceManager, IMFMediaType, IMFSample,
    IMFSinkWriter, IMFSourceReader, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MAX_KEYFRAME_SPACING, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE,
    MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_PD_DURATION,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_D3D_MANAGER,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes, MFCreateDXGIDeviceManager,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video, MFNominalRange_0_255,
    MFNominalRange_16_235, MFSampleExtension_CleanPoint, MFShutdown, MFStartup, MFSTARTUP_NOSOCKET,
    MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709,
    MFVideoTransFunc_709, MFVideoTransFunc_sRGB, MFVideoTransferMatrix_BT709,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentThread, INFINITE,
    SetThreadPriority, SetWaitableTimer, THREAD_PRIORITY_ABOVE_NORMAL,
    THREAD_PRIORITY_BELOW_NORMAL, TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::DROPFILES;
use windows::core::{GUID, HSTRING, Interface, PCWSTR};

const CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE: GUID =
    GUID::from_u128(0x1c0608e9_370c_4710_8a58_cb6181c42423);
const CODECAPI_AVENC_COMMON_MEAN_BITRATE: GUID =
    GUID::from_u128(0xf7222374_2144_4815_b550_a37f8e12ee52);
const CODECAPI_AVENC_COMMON_MAX_BITRATE: GUID =
    GUID::from_u128(0x9651eae4_39b9_4ebf_85ef_d7f444ec7465);
const CODECAPI_AVENC_COMMON_BUFFER_SIZE: GUID =
    GUID::from_u128(0x0db96574_b6a4_4c8b_8106_3773de0310cd);
const CODECAPI_AVENC_MPV_GOP_SIZE: GUID =
    GUID::from_u128(0x95f31b26_95a4_41aa_9303_246a7fc6eef1);

#[inline]
fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

#[inline]
fn clamp_sample_dur(raw_dur: i64, is_video: bool) -> i64 {
    if raw_dur > 0 && raw_dur <= 1_000_000 {
        raw_dur
    } else if is_video {
        166_667
    } else {
        213_333
    }
}

/// Attach the existing `IMFMediaBuffer`(s) from `src` onto a brand-new `IMFSample` (zero-copy
/// COM AddRef) with rebased timestamp/duration and NO inherited source attributes.
/// Prevents `MFSampleExtension_DecodeTimestamp` from the source file leaking into `IMFSinkWriter`,
/// which otherwise writes the source file's absolute end timestamp into audio `mdhd`/`tkhd` & `mvhd`.
fn clone_clean_sample(
    src: &IMFSample,
    out_ts: i64,
    out_dur: i64,
    is_video: bool,
) -> Result<IMFSample, String> {
    let out = unsafe { MFCreateSample() }.map_err(|e| format!("创建输出样本失败: {e}"))?;
    let count =
        unsafe { src.GetBufferCount() }.map_err(|e| format!("读取样本缓冲数失败: {e}"))?;
    for i in 0..count {
        let buf = unsafe { src.GetBufferByIndex(i) }
            .map_err(|e| format!("读取样本缓冲失败: {e}"))?;
        unsafe { out.AddBuffer(&buf) }.map_err(|e| format!("附加输出缓冲失败: {e}"))?;
    }
    unsafe {
        let _ = out.SetSampleTime(out_ts);
        let _ = out.SetSampleDuration(out_dur);
        if is_video && src.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0 {
            let _ = out.SetUINT32(&MFSampleExtension_CleanPoint, 1);
        }
    }
    Ok(out)
}

/// Build a clean PCM audio `IMFSample` with optional in-place volume gain / mute and zero leaked
/// source attributes (e.g. `MFSampleExtension_DecodeTimestamp`).
fn clone_clean_pcm_audio_sample(
    src: &IMFSample,
    out_ts: i64,
    out_dur: i64,
    gain: f32,
) -> Result<IMFSample, String> {
    if (gain - 1.0).abs() <= 0.01 {
        return clone_clean_sample(src, out_ts, out_dur, false);
    }
    let buf = unsafe { src.ConvertToContiguousBuffer() }
        .map_err(|e| format!("获取音频样本缓冲失败: {e}"))?;
    let mut ptr = std::ptr::null_mut();
    let mut cur_len = 0u32;
    if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_ok() {
        if !ptr.is_null() && cur_len >= 2 {
            let samples = unsafe {
                std::slice::from_raw_parts_mut(ptr as *mut i16, (cur_len as usize) / 2)
            };
            if gain <= 0.001 {
                samples.fill(0);
            } else {
                for s in samples.iter_mut() {
                    *s = (*s as f32 * gain)
                        .round()
                        .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                }
            }
        }
        let _ = unsafe { buf.Unlock() };
    }
    let out = unsafe { MFCreateSample() }.map_err(|e| format!("创建音频输出样本失败: {e}"))?;
    unsafe {
        out.AddBuffer(&buf)
            .map_err(|e| format!("附加音频输出缓冲失败: {e}"))?;
        let _ = out.SetSampleTime(out_ts);
        let _ = out.SetSampleDuration(out_dur);
    }
    Ok(out)
}

const CF_HDROP: u32 = 15;

/// Read the duration (in seconds) of an MP4 file using Windows Media Foundation.
pub fn get_mp4_duration_sec(path: &str) -> Option<f64> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let started = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_ok();
    if !started {
        unsafe { CoUninitialize() };
        return None;
    }

    let res = (|| -> Option<f64> {
        let url = HSTRING::from(path);
        let reader: IMFSourceReader =
            unsafe { MFCreateSourceReaderFromURL(&url, None) }.ok()?;
        let prop: PROPVARIANT = unsafe {
            reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
        }
        .ok()?;
        let hns: u64 = (&prop).try_into().ok()?;
        Some(hns as f64 / 10_000_000.0)
    })();

    let _ = unsafe { MFShutdown() };
    unsafe { CoUninitialize() };
    res
}

/// Losslessly trim `[start_sec, end_sec]` from an MP4 into a new MP4 file using
/// Windows Media Foundation stream copy (zero re-encoding, zero external ffmpeg).
pub fn trim_mp4_lossless(
    input_path: &str,
    start_sec: f64,
    end_sec: f64,
) -> Result<PathBuf, String> {
    if end_sec <= start_sec + 0.2 {
        return Err("结束时间必须大于开始时间至少 0.2 秒".to_string());
    }

    let in_p = Path::new(input_path);
    let parent = in_p.parent().unwrap_or_else(|| Path::new("."));
    let stem = in_p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");
    let base_name = format!(
        "clip_{:.1}s-{:.1}s_{stem}",
        start_sec.max(0.0),
        end_sec
    );
    let mut out_path = parent.join(format!("{base_name}.mp4"));
    let mut suffix = 2u32;
    while out_path.exists() {
        out_path = parent.join(format!("{base_name}_{suffix}.mp4"));
        suffix += 1;
    }
    let out_str = out_path.to_string_lossy().to_string();

    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
        .map_err(|e| format!("初始化 Media Foundation 失败: {e}"))?;

    let result = trim_inner(input_path, &out_str, start_sec.max(0.0), end_sec);

    let _ = unsafe { MFShutdown() };
    unsafe { CoUninitialize() };

    if result.is_err() {
        let _ = std::fs::remove_file(&out_path);
    }
    result.map(|()| out_path)
}

fn trim_inner(input_path: &str, output_path: &str, start_sec: f64, end_sec: f64) -> Result<(), String> {
    let in_url = HSTRING::from(input_path);
    let reader: IMFSourceReader = unsafe { MFCreateSourceReaderFromURL(&in_url, None) }
        .map_err(|e| format!("打开源视频失败: {e}"))?;

    let out_url = HSTRING::from(output_path);
    let writer: IMFSinkWriter = unsafe { MFCreateSinkWriterFromURL(&out_url, None, None) }
        .map_err(|e| format!("创建裁剪输出文件失败: {e}"))?;

    // Map exact reader stream indices -> (writer stream index, is_video) for compressed stream copy.
    let mut stream_map: Vec<(u32, u32, bool)> = Vec::new();
    let mut has_video = false;

    for r_idx in 0u32..4 {
        let Ok(media_type): Result<IMFMediaType, _> =
            (unsafe { reader.GetNativeMediaType(r_idx, 0) })
        else {
            break;
        };
        let Ok(major) = (unsafe { media_type.GetGUID(&MF_MT_MAJOR_TYPE) }) else {
            continue;
        };
        if major == MFMediaType_Video || major == MFMediaType_Audio {
            if let Ok(w_idx) = unsafe { writer.AddStream(&media_type) } {
                if unsafe { writer.SetInputMediaType(w_idx, &media_type, None) }.is_ok() {
                    let is_vid = major == MFMediaType_Video;
                    if is_vid {
                        has_video = true;
                    }
                    stream_map.push((r_idx, w_idx, is_vid));
                }
            }
        }
    }

    if !has_video {
        return Err("源文件不包含有效视频流".to_string());
    }

    // Seek to start_sec (in 100-ns units)
    let start_hns = (start_sec * 10_000_000.0) as i64;
    let end_hns = (end_sec * 10_000_000.0) as i64;
    let video_slot = stream_map
        .iter()
        .position(|&(_, _, is_v)| is_v)
        .ok_or_else(|| "源文件不包含有效视频流".to_string())?;
    let video_r_idx = stream_map[video_slot].0;

    // Phase 1: Discover the exact preceding video keyframe timestamp (`kf_ts`).
    // Seeking directly to `start_hns` positions video at keyframe `K <= start_hns` while
    // positioning audio at `start_hns`, which leaves a 1–2s audio gap at the start that MF's
    // MP4 muxer drops onto `soun` ctts (causing permanent A/V desync in players).
    let pos_prop = PROPVARIANT::from(start_hns);
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &pos_prop) }
        .map_err(|e| format!("定位裁剪起点失败: {e}"))?;

    let mut target_kf_ts: Option<i64> = None;
    loop {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample_opt: Option<IMFSample> = None;
        unsafe {
            reader.ReadSample(
                video_r_idx,
                0,
                None,
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample_opt),
            )
        }
        .map_err(|e| format!("探测关键帧失败: {e}"))?;
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
            break;
        }
        if let Some(sample) = sample_opt {
            let is_kf = unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
            if is_kf {
                target_kf_ts = Some(ts);
                break;
            }
        }
    }
    let target_kf_ts = target_kf_ts.ok_or_else(|| "指定时间段内没有可裁剪的关键帧视频".to_string())?;

    // Phase 2: Re-seek ALL streams together to `target_kf_ts` so audio starts at the exact same
    // timestamp as the first video keyframe (zero initial A/V offset, zero bogus audio ctts).
    let _ = unsafe { reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32) };
    let kf_prop = PROPVARIANT::from(target_kf_ts.max(0));
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &kf_prop) }
        .map_err(|e| format!("对齐音画关键帧失败: {e}"))?;

    unsafe { writer.BeginWriting() }.map_err(|e| format!("开始写入裁剪文件失败: {e}"))?;

    let n_streams = stream_map.len();
    let mut stream_done = vec![false; n_streams];
    let mut stream_origin: Vec<Option<i64>> = vec![None; n_streams];
    let mut stream_last_raw_ts = vec![target_kf_ts; n_streams];
    let mut last_out_ts = vec![-1i64; n_streams];
    let mut written_samples = 0u64;

    // Prime video stream to the exact `target_kf_ts` keyframe and write it at t = 0.
    let exact_video_origin: i64 = loop {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample_opt: Option<IMFSample> = None;
        unsafe {
            reader.ReadSample(
                video_r_idx,
                0,
                None,
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample_opt),
            )
        }
        .map_err(|e| format!("读取视频帧失败: {e}"))?;
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
            return Err("指定时间段内没有可裁剪的关键帧视频".to_string());
        }
        let Some(sample) = sample_opt else { continue };
        let is_kf = unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
        if !is_kf || ts < target_kf_ts - 50_000 {
            continue;
        }
        let dur_hns = clamp_sample_dur(unsafe { sample.GetSampleDuration() }.unwrap_or(0), true);
        let clean = clone_clean_sample(&sample, 0, dur_hns, true)?;
        unsafe {
            writer
                .WriteSample(stream_map[video_slot].1, &clean)
                .map_err(|e| format!("写入裁剪样本失败: {e}"))?;
        }
        stream_origin[video_slot] = Some(ts);
        stream_last_raw_ts[video_slot] = ts;
        last_out_ts[video_slot] = 0;
        written_samples += 1;
        break ts;
    };

    // Prime each audio stream to the first packet within half an AAC frame (~10.7ms) of
    // `exact_video_origin`, rebasing its own origin to t = 0 so the MP4 muxer writes zero ctts.
    for slot in 0..n_streams {
        if slot == video_slot {
            continue;
        }
        let (r_idx, w_idx, _) = stream_map[slot];
        loop {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            unsafe {
                reader.ReadSample(
                    r_idx,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("读取音频帧失败: {e}"))?;
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                stream_done[slot] = true;
                break;
            }
            let Some(sample) = sample_opt else { continue };
            if ts < exact_video_origin - 106_667 {
                continue;
            }
            let dur_hns = clamp_sample_dur(unsafe { sample.GetSampleDuration() }.unwrap_or(0), false);
            let clean = clone_clean_sample(&sample, 0, dur_hns, false)?;
            unsafe {
                writer
                    .WriteSample(w_idx, &clean)
                    .map_err(|e| format!("写入裁剪样本失败: {e}"))?;
            }
            stream_origin[slot] = Some(ts);
            stream_last_raw_ts[slot] = ts;
            last_out_ts[slot] = 0;
            written_samples += 1;
            break;
        }
    }

    // Interleaved pull loop: always read from whichever unfinished stream has the smallest timestamp.
    loop {
        let Some(slot) = (0..n_streams)
            .filter(|&i| !stream_done[i])
            .min_by_key(|&i| stream_last_raw_ts[i])
        else {
            break;
        };
        let (r_idx, writer_stream, is_video) = stream_map[slot];
        let mut flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample_opt: Option<IMFSample> = None;

        unsafe {
            reader.ReadSample(
                r_idx,
                0,
                None,
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample_opt),
            )
        }
        .map_err(|e| format!("读取视频帧失败: {e}"))?;

        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || timestamp > end_hns {
            stream_done[slot] = true;
            continue;
        }
        let Some(sample) = sample_opt else {
            continue;
        };

        let origin = stream_origin[slot].unwrap_or(exact_video_origin);
        let mut adj_ts = (timestamp - origin).max(0);
        if adj_ts <= last_out_ts[slot] {
            adj_ts = last_out_ts[slot] + 1;
        }
        last_out_ts[slot] = adj_ts;
        stream_last_raw_ts[slot] = timestamp;
        let raw_dur = unsafe { sample.GetSampleDuration() }.unwrap_or(0);
        let dur_hns = clamp_sample_dur(raw_dur, is_video);
        let clean = clone_clean_sample(&sample, adj_ts, dur_hns, is_video)?;
        unsafe {
            writer
                .WriteSample(writer_stream, &clean)
                .map_err(|e| format!("写入裁剪样本失败: {e}"))?;
        }
        written_samples += 1;
    }

    if written_samples == 0 {
        return Err("指定时间段内没有可裁剪的关键帧视频".to_string());
    }

    unsafe { writer.Finalize() }.map_err(|e| format!("封装裁剪 MP4 失败: {e}"))?;
    Ok(())
}

/// Put the video file onto the Windows clipboard as `CF_HDROP`, so the user can
/// immediately press `Ctrl+V` in WeChat, QQ, Discord, or Explorer to share it!
pub fn copy_file_to_clipboard(path: &str) -> Result<(), String> {
    let wide: Vec<u16> = path.encode_utf16().chain([0, 0]).collect();
    let header_size = std::mem::size_of::<DROPFILES>();
    let total_bytes = header_size + wide.len() * 2;

    unsafe {
        OpenClipboard(None).map_err(|e| format!("打开剪贴板失败: {e}"))?;
        let _ = EmptyClipboard();

        let hglobal = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes)
            .map_err(|e| {
                let _ = CloseClipboard();
                format!("分配剪贴板内存失败: {e}")
            })?;

        let ptr = GlobalLock(hglobal) as *mut u8;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Err("锁定剪贴板内存失败".to_string());
        }

        let df = ptr as *mut DROPFILES;
        (*df).pFiles = header_size as u32;
        (*df).fWide = windows::core::BOOL(1);

        let dst_wide = ptr.add(header_size) as *mut u16;
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst_wide, wide.len());
        let _ = GlobalUnlock(hglobal);

        let res = SetClipboardData(CF_HDROP, Some(HANDLE(hglobal.0)));
        let _ = CloseClipboard();
        res.map_err(|e| format!("写入剪贴板失败: {e}"))?;
    }

    Ok(())
}

/// Decoded BGRA frame ready to wrap directly into GPUI's `RenderImage` (zero PNG overhead).
#[derive(Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl DecodedFrame {
    #[allow(dead_code)]
    pub fn to_render_image(&self) -> Option<Arc<RenderImage>> {
        let img = image::RgbaImage::from_raw(self.width, self.height, self.bgra.clone())?;
        let frame = image::Frame::new(img);
        Some(Arc::new(RenderImage::new(vec![frame])))
    }

    /// Zero-copy conversion consuming `self.bgra` (avoids cloning multi-MB frames on the UI thread).
    pub fn into_render_image(self) -> Option<Arc<RenderImage>> {
        let img = image::RgbaImage::from_raw(self.width, self.height, self.bgra)?;
        let frame = image::Frame::new(img);
        Some(Arc::new(RenderImage::new(vec![frame])))
    }
}

/// Decode a single video frame at `time_sec` (downscaled to `max_w`) via Windows Media Foundation.
#[allow(dead_code)]
pub fn decode_preview_frame(path: &str, time_sec: f64, max_w: u32) -> Result<DecodedFrame, String> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mf_res = if unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_ok() {
        let res = (|| -> Result<DecodedFrame, String> {
            let (reader, src_w, src_h, stride) = open_rgb32_reader(path)?;
            let fast = time_sec <= 0.05;
            read_frame_at(&reader, time_sec, src_w, src_h, stride, max_w, fast)
        })();
        let _ = unsafe { MFShutdown() };
        res
    } else {
        Err("MFStartup 失败".to_string())
    };
    unsafe { CoUninitialize() };

    if mf_res.is_ok() {
        return mf_res;
    }

    // Fallback to FFmpeg software decode (e.g. when Windows HEVC MFT / AMD MF SourceReader fails
    // on a completely valid HEVC MP4).
    decode_preview_frame_ffmpeg(path, time_sec, max_w).or(mf_res)
}

fn decode_preview_frame_ffmpeg(
    path: &str,
    time_sec: f64,
    max_w: u32,
) -> Result<DecodedFrame, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let dst_w = max_w.clamp(64, 1920) & !1;
    let dst_h = ((dst_w as u64 * 9) / 16).max(36) as u32 & !1;
    let expected_len = (dst_w as usize) * (dst_h as usize) * 4;
    let vf = format!(
        "scale={dst_w}:{dst_h}:force_original_aspect_ratio=decrease,pad={dst_w}:{dst_h}:(ow-iw)/2:(oh-ih)/2:color=black"
    );

    let out = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-ss",
            &format!("{:.3}", time_sec.max(0.0)),
            "-i",
            path,
            "-frames:v",
            "1",
            "-vf",
            &vf,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "pipe:1",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("ffmpeg 预览解码启动失败: {e}"))?;

    if !out.status.success() || out.stdout.len() < expected_len {
        return Err("ffmpeg 预览解码失败".to_string());
    }
    let mut bgra = out.stdout;
    bgra.truncate(expected_len);
    Ok(DecodedFrame {
        width: dst_w,
        height: dst_h,
        bgra,
    })
}

/// Extract `count` evenly spaced thumbnail frames across `[0, duration_sec]` in a single reader pass.
/// Uses keyframe-fast seeking (1 decoded frame per thumbnail) so multi-GB 2K/4K MP4s finish in < 1s.
#[allow(dead_code)]
pub fn extract_filmstrip(
    path: &str,
    duration_sec: f64,
    count: usize,
    thumb_w: u32,
) -> Vec<(f64, DecodedFrame)> {
    let mut out = Vec::new();
    if count == 0 || duration_sec <= 0.1 {
        return out;
    }

    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_err() {
        unsafe { CoUninitialize() };
        return out;
    }

    if let Ok((reader, src_w, src_h, stride)) = open_rgb32_reader(path) {
        let span = (duration_sec - 0.15).max(0.1);
        for i in 0..count {
            let t = if count == 1 {
                0.0
            } else {
                (i as f64 / (count - 1) as f64) * span
            };
            if let Ok(frame) = read_frame_at(&reader, t, src_w, src_h, stride, thumb_w, true) {
                out.push((t, frame));
            }
        }
    }

    let _ = unsafe { MFShutdown() };
    unsafe { CoUninitialize() };
    out
}

fn open_rgb32_reader(path: &str) -> Result<(IMFSourceReader, u32, u32, i32), String> {
    let mut attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut attrs, 2) }.map_err(|e| format!("创建属性失败: {e}"))?;
    let attrs = attrs.ok_or_else(|| "MF 属性为空".to_string())?;
    unsafe {
        attrs
            .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
            .map_err(|e| format!("启用视频解码处理失败: {e}"))?;
        let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
    }

    let url = HSTRING::from(path);
    let reader: IMFSourceReader = unsafe { MFCreateSourceReaderFromURL(&url, &attrs) }
        .map_err(|e| format!("打开视频预览失败: {e}"))?;

    let v_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        let _ = reader.SetStreamSelection(v_stream, true);
    }
    let rgb_type: IMFMediaType =
        unsafe { MFCreateMediaType() }.map_err(|e| format!("创建解码类型失败: {e}"))?;
    unsafe {
        rgb_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("设置解码 MajorType 失败: {e}"))?;
        rgb_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| format!("设置 RGB32 解码失败: {e}"))?;
        reader
            .SetCurrentMediaType(v_stream, None, &rgb_type)
            .map_err(|e| format!("切换 RGB32 解码流失败: {e}"))?;
    }

    let cur_type: IMFMediaType = unsafe { reader.GetCurrentMediaType(v_stream) }
        .map_err(|e| format!("读取当前视频尺寸失败: {e}"))?;
    let packed = unsafe { cur_type.GetUINT64(&MF_MT_FRAME_SIZE) }
        .map_err(|e| format!("读取分辨率失败: {e}"))?;
    let w = (packed >> 32) as u32;
    let h = (packed & 0xFFFF_FFFF) as u32;
    let stride = unsafe { cur_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .map(|v| v as i32)
        .unwrap_or((w * 4) as i32);

    Ok((reader, w.max(2), h.max(2), stride))
}

fn read_frame_at(
    reader: &IMFSourceReader,
    time_sec: f64,
    src_w: u32,
    src_h: u32,
    default_stride: i32,
    max_w: u32,
    fast_keyframe: bool,
) -> Result<DecodedFrame, String> {
    let v_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let target_hns = (time_sec.max(0.0) * 10_000_000.0) as i64;
    let prop = PROPVARIANT::from(target_hns);
    let _ = unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &prop) };

    let max_reads = if fast_keyframe { 4 } else { 24 };
    let mut chosen_sample: Option<IMFSample> = None;
    for _ in 0..max_reads {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample_opt: Option<IMFSample> = None;
        unsafe {
            reader.ReadSample(
                v_stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample_opt),
            )
        }
        .map_err(|e| format!("解码预览帧失败: {e}"))?;

        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            break;
        }
        if let Some(s) = sample_opt {
            chosen_sample = Some(s);
            // In fast keyframe mode, stop on the very first decoded frame after seeking.
            if fast_keyframe || ts >= target_hns - 500_000 {
                break;
            }
        }
    }

    let sample = chosen_sample.ok_or_else(|| "未能解码到视频帧".to_string())?;
    sample_to_decoded_frame(&sample, src_w, src_h, default_stride, max_w)
}

fn sample_to_decoded_frame(
    sample: &IMFSample,
    src_w: u32,
    src_h: u32,
    default_stride: i32,
    max_w: u32,
) -> Result<DecodedFrame, String> {
    let buf = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|e| format!("获取帧缓冲失败: {e}"))?;

    let (dst_w, dst_h) = if src_w > max_w {
        let h = ((src_h as u64 * max_w as u64) / src_w as u64).max(2) as u32;
        (max_w, h)
    } else {
        (src_w, src_h)
    };

    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];

    if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
        let mut ptr = std::ptr::null_mut();
        let mut pitch = 0i32;
        unsafe { buf2d.Lock2D(&mut ptr, &mut pitch) }
            .map_err(|e| format!("Lock2D 失败: {e}"))?;
        // Per MF IMF2DBuffer::Lock2D contract, `ptr` always points to logical row 0 even if `pitch < 0`.
        downscale_bgra_scan0(ptr, pitch as isize, src_w, src_h, &mut out, dst_w, dst_h);
        let _ = unsafe { buf2d.Unlock2D() };
    } else {
        let mut ptr = std::ptr::null_mut();
        let mut cur_len = 0u32;
        unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }
            .map_err(|e| format!("Lock 缓冲失败: {e}"))?;
        let stride = default_stride as isize;
        let abs_stride = stride.unsigned_abs();
        let needed = abs_stride.saturating_mul(src_h as usize);
        if (cur_len as usize) >= needed && !ptr.is_null() {
            let scan0 = if stride < 0 {
                unsafe { ptr.add((src_h as usize - 1) * abs_stride) }
            } else {
                ptr
            };
            downscale_bgra_scan0(scan0, stride, src_w, src_h, &mut out, dst_w, dst_h);
        }
        let _ = unsafe { buf.Unlock() };
    }

    Ok(DecodedFrame {
        width: dst_w,
        height: dst_h,
        bgra: out,
    })
}

/// Sub-millisecond Windows waitable timer (~0.5ms resolution, 0% CPU while sleeping).
/// Prevents Windows' default 15.6ms `thread::sleep`/`Condvar::wait_timeout` granularity from
/// starving WASAPI refill ticks or causing uneven 60fps video pacing.
struct PreviewHighResTimer {
    handle: Option<HANDLE>,
}

impl PreviewHighResTimer {
    fn new() -> Self {
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
        };
        Self { handle }
    }

    fn sleep_for(&self, dur: Duration) {
        if dur.is_zero() {
            return;
        }
        if let Some(h) = self.handle {
            let hns = -((dur.as_nanos() / 100).max(1) as i64);
            if unsafe { SetWaitableTimer(h, &hns, 0, None, None, false) }.is_ok() {
                unsafe {
                    let _ = WaitForSingleObject(h, INFINITE);
                }
                return;
            }
        }
        thread::sleep(dur);
    }
}

impl Drop for PreviewHighResTimer {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Decoupled dual-thread hardware-accelerated preview player.
///
/// Audio runs on its own elevated-priority `IMFSourceReader` + WASAPI render thread with a 300ms
/// ring buffer and 150ms pre-buffer before `IAudioClient::Start()`, completely immune to 2K/4K
/// video decode latency, CPU downscaling, or MP4 A/V chunk interleaving. Video runs on a separate
/// video-only `IMFSourceReader` thread locked strictly to the live WASAPI audio master clock.
pub struct PreviewPlayer {
    shared: Arc<PreviewShared>,
    video_handle: Option<JoinHandle<()>>,
    audio_handle: Option<JoinHandle<()>>,
}

struct AudioClock {
    active: bool,
    epoch: u64,
    /// Media timestamp (seconds) currently reaching the speaker output at `updated_at`.
    sec: f64,
    updated_at: Instant,
}

struct PlaybackControl {
    playing: bool,
    /// Monotonic epoch bumped on play start/resume or seek-while-playing so audio & video realign.
    play_epoch: u64,
    /// Target start timestamp for the audio thread when starting `play_epoch`.
    audio_start_sec: f64,
    /// Pending video seek `(target_sec, fast_keyframe)`. Newer requests overwrite older ones.
    seek_req: Option<(f64, bool)>,
    /// True while video is seeking to a new target; audio pre-buffers immediately and starts
    /// WASAPI the instant video lands on the seek frame (zero startup A/V skew).
    video_seeking: bool,
    /// Monotonic seek counter so in-flight video seeks abort immediately on rapid scrubbing.
    seek_seq: u64,
    /// Last known playback/displayed media position so pause -> resume stays exact.
    position_sec: f64,
}

struct PreviewShared {
    stop: AtomicBool,
    eof: AtomicBool,
    /// Playback volume stored as `f32::to_bits()` in `0.0..=1.5`.
    volume_bits: AtomicU32,
    /// Diagnostic counters for automated underrun & buffer-health verification.
    audio_underruns: AtomicU64,
    audio_min_pad_frames: AtomicU32,
    audio_max_pad_frames: AtomicU32,
    audio_writes: AtomicU64,
    ctrl: Mutex<PlaybackControl>,
    wake: Condvar,
    audio_clock: Mutex<AudioClock>,
    /// Single-slot mailbox holding only the newest decoded `(timestamp_sec, frame)`.
    latest_frame: Mutex<Option<(f64, DecodedFrame)>>,
}

impl PreviewPlayer {
    pub fn open(path: String, max_w: u32, initial_volume: f32) -> Self {
        let shared = Arc::new(PreviewShared {
            stop: AtomicBool::new(false),
            eof: AtomicBool::new(false),
            volume_bits: AtomicU32::new(initial_volume.clamp(0.0, 1.5).to_bits()),
            audio_underruns: AtomicU64::new(0),
            audio_min_pad_frames: AtomicU32::new(u32::MAX),
            audio_max_pad_frames: AtomicU32::new(0),
            audio_writes: AtomicU64::new(0),
            ctrl: Mutex::new(PlaybackControl {
                playing: false,
                play_epoch: 0,
                audio_start_sec: 0.0,
                seek_req: Some((0.0, true)),
                video_seeking: true,
                seek_seq: 1,
                position_sec: 0.0,
            }),
            wake: Condvar::new(),
            audio_clock: Mutex::new(AudioClock {
                active: false,
                epoch: 0,
                sec: 0.0,
                updated_at: Instant::now(),
            }),
            latest_frame: Mutex::new(None),
        });

        let sv = shared.clone();
        let pv = path.clone();
        let video_handle = thread::Builder::new()
            .name("vigil-preview-video".into())
            .spawn(move || video_preview_worker(pv, max_w, sv))
            .ok();

        let sa = shared.clone();
        let audio_handle = thread::Builder::new()
            .name("vigil-preview-audio".into())
            .spawn(move || audio_preview_worker(path, sa))
            .ok();

        Self {
            shared,
            video_handle,
            audio_handle,
        }
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared
            .volume_bits
            .store(volume.clamp(0.0, 1.5).to_bits(), Ordering::Relaxed);
    }

    pub fn seek(&self, sec: f64, fast_keyframe: bool) {
        let clamped = sec.max(0.0);
        self.shared.eof.store(false, Ordering::Release);
        if let Ok(mut g) = self.shared.ctrl.lock() {
            g.seek_seq = g.seek_seq.wrapping_add(1);
            // A pending frame belongs to the previous request, even if paused.
            if let Ok(mut slot) = self.shared.latest_frame.lock() {
                *slot = None;
            }
            g.seek_req = Some((clamped, fast_keyframe));
            g.video_seeking = true;
            g.position_sec = clamped;
            if g.playing {
                g.play_epoch = g.play_epoch.wrapping_add(1);
                g.audio_start_sec = clamped;
            }
            self.shared.wake.notify_all();
        }
    }

    pub fn set_playing(&self, playing: bool) {
        if playing {
            self.shared.eof.store(false, Ordering::Release);
        }
        if let Ok(mut g) = self.shared.ctrl.lock() {
            if playing && !g.playing {
                g.playing = true;
                g.play_epoch = g.play_epoch.wrapping_add(1);
                g.audio_start_sec = g.seek_req.map(|(t, _)| t).unwrap_or(g.position_sec).max(0.0);
            } else if !playing && g.playing {
                g.playing = false;
                if g.seek_req.is_none() {
                    if let Ok(clk) = self.shared.audio_clock.lock() {
                        if clk.active && clk.epoch == g.play_epoch {
                            let est = clk.sec + clk.updated_at.elapsed().as_secs_f64().min(0.04);
                            g.position_sec = est.max(0.0);
                        }
                    }
                }
            }
            self.shared.wake.notify_all();
        }
    }

    pub fn is_eof(&self) -> bool {
        self.shared.eof.load(Ordering::Acquire)
    }

    pub fn take_latest_frame(&self) -> Option<(f64, DecodedFrame)> {
        self.shared.latest_frame.lock().ok()?.take()
    }
}

impl Drop for PreviewPlayer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Ok(mut g) = self.shared.ctrl.lock() {
            g.playing = false;
            g.video_seeking = false;
            self.shared.wake.notify_all();
        }
        // Never block the main GPUI UI thread waiting for Media Foundation / WASAPI COM teardown
        // (which can stall for seconds during a deep seek or GPU driver flush -> Windows "Not Responding").
        let audio_h = self.audio_handle.take();
        let video_h = self.video_handle.take();
        if audio_h.is_some() || video_h.is_some() {
            let _ = thread::Builder::new()
                .name("vigil-preview-reaper".into())
                .spawn(move || {
                    if let Some(h) = audio_h {
                        let _ = h.join();
                    }
                    if let Some(h) = video_h {
                        let _ = h.join();
                    }
                });
        }
    }
}

/// Gentle soft-knee limiter above ~92% full scale so volume boosts (>100%) never hard-clip/buzz.
#[inline]
fn soft_limit_preview_sample(val: f32) -> i16 {
    const KNEE: f32 = 30_000.0;
    const LIMIT: f32 = 32_767.0;
    const HEADROOM: f32 = LIMIT - KNEE;
    let abs = val.abs();
    let shaped = if abs <= KNEE {
        val
    } else {
        let excess = abs - KNEE;
        let compressed = KNEE + HEADROOM * (excess / (excess + HEADROOM));
        compressed.copysign(val)
    };
    shaped.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreviewAudioFormat {
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    block_align: u16,
}

/// Dedicated WASAPI shared-mode PCM render output with deep pre-buffering, smooth gain ramping,
/// click-free fade-in, soft limiting, and device-invalidation detection.
struct WasapiPreviewAudio {
    client: IAudioClient,
    render: IAudioRenderClient,
    buffer_frames: u32,
    sample_rate: u32,
    channels: u16,
    running: bool,
    frames_written: u64,
    current_gain: f32,
    fade_in_remaining: u32,
    fade_in_total: u32,
}

impl WasapiPreviewAudio {
    fn open(sample_rate: u32, channels: u16) -> Option<Self> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.ok()?;

        let channels = channels.clamp(1, 8);
        let sample_rate = sample_rate.clamp(8_000, 192_000);
        let bits: u16 = 16;
        let block_align = channels * (bits / 8);
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * (block_align as u32),
            nBlockAlign: block_align,
            wBitsPerSample: bits,
            cbSize: 0,
        };

        let flags =
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // 300ms render ring buffer so scheduler jitter or game load can never cause underruns
        unsafe {
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 3_000_000, 0, &format, None)
                .ok()?;
        }
        let buffer_frames = unsafe { client.GetBufferSize() }.ok()?;
        if buffer_frames == 0 {
            return None;
        }
        let render: IAudioRenderClient = unsafe { client.GetService() }.ok()?;
        let fade_total = (sample_rate / 200).max(1); // 5ms click-free fade-in
        Some(Self {
            client,
            render,
            buffer_frames,
            sample_rate,
            channels,
            running: false,
            frames_written: 0,
            current_gain: 1.0,
            fade_in_remaining: fade_total,
            fade_in_total: fade_total,
        })
    }

    fn current_padding(&self) -> Result<u32, i32> {
        unsafe { self.client.GetCurrentPadding() }.map_err(|e| e.code().0)
    }

    fn start(&mut self) -> Result<(), i32> {
        if !self.running {
            unsafe { self.client.Start() }.map_err(|e| e.code().0)?;
            self.running = true;
        }
        Ok(())
    }

    fn reset_stream(&mut self, initial_gain: f32) {
        if self.running {
            let _ = unsafe { self.client.Stop() };
            self.running = false;
        }
        let _ = unsafe { self.client.Reset() };
        self.frames_written = 0;
        self.current_gain = initial_gain.clamp(0.0, 1.5);
        self.fade_in_total = (self.sample_rate / 200).max(1); // 5ms
        self.fade_in_remaining = self.fade_in_total;
    }

    fn trigger_recovery_fade(&mut self) {
        self.fade_in_total = (self.sample_rate / 500).max(1); // 2ms
        self.fade_in_remaining = self.fade_in_total;
    }

    fn flush_stop(&mut self) {
        if self.running {
            let _ = unsafe { self.client.Stop() };
            let _ = unsafe { self.client.Reset() };
            self.running = false;
        }
        self.frames_written = 0;
    }

    /// Write up to `max_frames` interleaved `i16` frames from `fifo` into the WASAPI buffer.
    /// Applies smooth per-frame volume ramping, start fade-in, and soft-knee limiting.
    fn write_from_fifo(
        &mut self,
        fifo: &mut VecDeque<i16>,
        max_frames: usize,
        target_gain: f32,
    ) -> Result<usize, i32> {
        let ch = self.channels as usize;
        let fifo_frames = fifo.len() / ch;
        if max_frames == 0 || fifo_frames == 0 {
            return Ok(0);
        }
        let padding = self.current_padding()?;
        let avail = self.buffer_frames.saturating_sub(padding) as usize;
        let to_write = avail.min(max_frames).min(fifo_frames);
        if to_write == 0 {
            return Ok(0);
        }

        let dst_ptr = unsafe { self.render.GetBuffer(to_write as u32) }.map_err(|e| e.code().0)?;
        let dst_samples =
            unsafe { std::slice::from_raw_parts_mut(dst_ptr as *mut i16, to_write * ch) };

        let target_gain = target_gain.clamp(0.0, 1.5);
        // ~10ms linear volume ramp prevents zipper noise or pops when dragging the volume slider
        let ramp_step = 1.0f32 / ((self.sample_rate as f32) * 0.010).max(1.0);
        let fade_total_f = self.fade_in_total.max(1) as f32;

        for f in 0..to_write {
            let diff = target_gain - self.current_gain;
            if diff.abs() <= ramp_step {
                self.current_gain = target_gain;
            } else {
                self.current_gain += ramp_step.copysign(diff);
            }

            let eff_gain = if self.fade_in_remaining > 0 {
                let done = self.fade_in_total.saturating_sub(self.fade_in_remaining);
                self.fade_in_remaining -= 1;
                self.current_gain * ((done as f32) / fade_total_f)
            } else {
                self.current_gain
            };

            let base = f * ch;
            if eff_gain <= 0.0005 {
                for c in 0..ch {
                    let _ = fifo.pop_front();
                    dst_samples[base + c] = 0;
                }
            } else if (eff_gain - 1.0).abs() <= 0.001 {
                for c in 0..ch {
                    dst_samples[base + c] = fifo.pop_front().unwrap_or(0);
                }
            } else {
                for c in 0..ch {
                    let raw = fifo.pop_front().unwrap_or(0) as f32;
                    dst_samples[base + c] = soft_limit_preview_sample(raw * eff_gain);
                }
            }
        }

        unsafe { self.render.ReleaseBuffer(to_write as u32, 0) }.map_err(|e| e.code().0)?;
        self.frames_written = self.frames_written.saturating_add(to_write as u64);
        Ok(to_write)
    }
}

impl Drop for WasapiPreviewAudio {
    fn drop(&mut self) {
        self.flush_stop();
    }
}

fn read_audio_format(reader: &IMFSourceReader, a_idx: u32) -> Option<PreviewAudioFormat> {
    let mt = unsafe { reader.GetCurrentMediaType(a_idx) }.ok()?;
    let sample_rate = unsafe { mt.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.ok()?;
    let channels = unsafe { mt.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.ok()? as u16;
    let bits_per_sample = unsafe { mt.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE) }.ok()? as u16;
    let block_align = unsafe { mt.GetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT) }
        .ok()
        .map(|v| v as u16)
        .unwrap_or_else(|| channels.saturating_mul(bits_per_sample / 8));
    if sample_rate == 0 || channels == 0 || bits_per_sample != 16 || block_align == 0 {
        return None;
    }
    Some(PreviewAudioFormat {
        sample_rate,
        channels,
        bits_per_sample,
        block_align,
    })
}

fn read_video_geometry(reader: &IMFSourceReader, v_idx: u32) -> Option<(u32, u32, i32)> {
    let cur_type: IMFMediaType = unsafe { reader.GetCurrentMediaType(v_idx) }.ok()?;
    let packed = unsafe { cur_type.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
    let w = ((packed >> 32) as u32).max(2);
    let h = ((packed & 0xFFFF_FFFF) as u32).max(2);
    let stride = unsafe { cur_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .map(|v| v as i32)
        .unwrap_or((w * 4) as i32);
    Some((w, h, stride))
}

/// Holds the video `IMFSourceReader` plus its optional D3D11 device & DXGI device manager.
/// Field declaration order guarantees `reader` drops BEFORE `_dxgi_mgr` and `_d3d_dev`.
struct VideoPreviewReader {
    reader: IMFSourceReader,
    _dxgi_mgr: Option<IMFDXGIDeviceManager>,
    _d3d_dev: Option<ID3D11Device>,
    src_w: u32,
    src_h: u32,
    stride: i32,
    v_stream: u32,
}

fn open_video_preview_reader_inner(
    path: &str,
    use_d3d11: bool,
) -> Result<VideoPreviewReader, String> {
    let (d3d_dev, dxgi_mgr) = if use_d3d11 {
        let mut dev: Option<ID3D11Device> = None;
        let fls = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let created = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&fls),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                None,
            )
        };
        if created.is_err() {
            return Err("D3D11CreateDevice 失败".to_string());
        }
        let dev = dev.ok_or_else(|| "D3D11Device 为空".to_string())?;
        if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
        let mut reset_token = 0u32;
        let mut mgr: Option<IMFDXGIDeviceManager> = None;
        unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr) }
            .map_err(|e| format!("创建 DXGI Manager 失败: {e}"))?;
        let mgr = mgr.ok_or_else(|| "DXGI Manager 为空".to_string())?;
        unsafe { mgr.ResetDevice(&dev, reset_token) }
            .map_err(|e| format!("绑定 D3D11 到 DXGI Manager 失败: {e}"))?;
        (Some(dev), Some(mgr))
    } else {
        (None, None)
    };

    let mut attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut attrs, 4) }.map_err(|e| format!("创建属性失败: {e}"))?;
    let attrs = attrs.ok_or_else(|| "MF 属性为空".to_string())?;
    unsafe {
        if let Some(ref mgr) = dxgi_mgr {
            attrs
                .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
                .map_err(|e| format!("启用硬件高级视频处理失败: {e}"))?;
            attrs
                .SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, mgr)
                .map_err(|e| format!("绑定 D3D Manager 失败: {e}"))?;
        } else {
            attrs
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(|e| format!("启用视频解码处理失败: {e}"))?;
        }
        let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
    }

    let url = HSTRING::from(path);
    let reader: IMFSourceReader = unsafe { MFCreateSourceReaderFromURL(&url, &attrs) }
        .map_err(|e| format!("打开视频预览失败: {e}"))?;

    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
    }

    let mut video_idx: Option<u32> = None;
    for i in 0u32..8 {
        let Ok(mt) = (unsafe { reader.GetNativeMediaType(i, 0) }) else {
            break;
        };
        if let Ok(major) = unsafe { mt.GetGUID(&MF_MT_MAJOR_TYPE) } {
            if major == MFMediaType_Video {
                video_idx = Some(i);
                break;
            }
        }
    }

    let v_idx = video_idx.unwrap_or(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32);
    unsafe {
        let _ = reader.SetStreamSelection(v_idx, true);
    }
    let rgb_type: IMFMediaType =
        unsafe { MFCreateMediaType() }.map_err(|e| format!("创建解码类型失败: {e}"))?;
    unsafe {
        rgb_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("设置解码 MajorType 失败: {e}"))?;
        rgb_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| format!("设置 RGB32 解码失败: {e}"))?;
        reader
            .SetCurrentMediaType(v_idx, None, &rgb_type)
            .map_err(|e| format!("切换 RGB32 解码流失败: {e}"))?;
    }

    let (src_w, src_h, stride) = read_video_geometry(&reader, v_idx)
        .ok_or_else(|| "读取当前视频尺寸失败".to_string())?;
    Ok(VideoPreviewReader {
        reader,
        _dxgi_mgr: dxgi_mgr,
        _d3d_dev: d3d_dev,
        src_w,
        src_h,
        stride,
        v_stream: v_idx,
    })
}

fn open_video_preview_reader(path: &str) -> Result<VideoPreviewReader, String> {
    // Prefer D3D11 DXVA2/Advanced Video Processing (~5.5x faster GPU HEVC/H.264 decode + NV12->RGB32),
    // falling back seamlessly to CPU Video Processing if D3D11/AdvVP is unavailable.
    open_video_preview_reader_inner(path, true)
        .or_else(|_| open_video_preview_reader_inner(path, false))
}

fn open_audio_preview_reader(path: &str) -> Option<(IMFSourceReader, u32, PreviewAudioFormat)> {
    let url = HSTRING::from(path);
    let reader: IMFSourceReader = unsafe { MFCreateSourceReaderFromURL(&url, None) }.ok()?;

    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
    }

    let mut audio_idx: Option<u32> = None;
    let mut native_sr = 48_000u32;
    let mut native_ch = 2u32;
    for i in 0u32..8 {
        let Ok(mt) = (unsafe { reader.GetNativeMediaType(i, 0) }) else {
            break;
        };
        if let Ok(major) = unsafe { mt.GetGUID(&MF_MT_MAJOR_TYPE) } {
            if major == MFMediaType_Audio {
                audio_idx = Some(i);
                native_sr = unsafe { mt.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }
                    .unwrap_or(48_000)
                    .clamp(8_000, 192_000);
                native_ch = unsafe { mt.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }
                    .unwrap_or(2)
                    .clamp(1, 2);
                break;
            }
        }
    }

    let a_idx = audio_idx?;
    unsafe {
        reader.SetStreamSelection(a_idx, true).ok()?;
    }

    // Try 48kHz stereo 16-bit PCM first, then native sample rate/channels 16-bit PCM,
    // and finally minimal PCM subtype so any valid AAC/MP3/PCM MP4 decodes cleanly.
    let mut configured = false;
    for &(sr, ch) in &[(48_000u32, 2u32), (native_sr, native_ch)] {
        if let Ok(pcm) = unsafe { MFCreateMediaType() } {
            let ba = ch * 2;
            let ok = unsafe {
                pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                    && pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, ch).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sr).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, ba).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, sr * ba).is_ok()
                    && reader.SetCurrentMediaType(a_idx, None, &pcm).is_ok()
            };
            if ok {
                configured = true;
                break;
            }
        }
    }
    if !configured {
        if let Ok(pcm) = unsafe { MFCreateMediaType() } {
            let ok = unsafe {
                pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                    && pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).is_ok()
                    && reader.SetCurrentMediaType(a_idx, None, &pcm).is_ok()
            };
            if !ok {
                return None;
            }
        } else {
            return None;
        }
    }

    let fmt = read_audio_format(&reader, a_idx)?;
    Some((reader, a_idx, fmt))
}

/// Align an incoming decoded PCM packet to the audio FIFO timeline:
/// - Trims pre-roll samples that precede `stream_origin_sec` after seeking.
/// - Prepends silence when the MP4 audio stream begins after `0.0s` (e.g. +0.35s..+0.48s) or
///   across genuine mid-recording gaps (>35ms) so audio stays sample-locked to video timestamps.
fn push_aligned_pcm_packet(
    fifo: &mut VecDeque<i16>,
    pcm_samples: &[i16],
    pkt_sec: f64,
    stream_origin_sec: f64,
    queued_end_frames: &mut u64,
    first_pkt_after_seek: &mut bool,
    sample_rate: u32,
    channels: usize,
) {
    let pkt_frames = pcm_samples.len() / channels;
    if pkt_frames == 0 || sample_rate == 0 || channels == 0 {
        return;
    }

    let sr_f = sample_rate as f64;
    let expected_sec = stream_origin_sec + (*queued_end_frames as f64) / sr_f;
    let delta_sec = pkt_sec - expected_sec;

    if *first_pkt_after_seek {
        if delta_sec < -0.002 {
            let skip_frames = ((-delta_sec) * sr_f).round() as usize;
            if skip_frames >= pkt_frames {
                // Entire packet precedes the seek target; wait for the overlapping packet.
                return;
            }
            *first_pkt_after_seek = false;
            let keep = pkt_frames - skip_frames;
            fifo.extend(&pcm_samples[skip_frames * channels..(skip_frames + keep) * channels]);
            *queued_end_frames = queued_end_frames.saturating_add(keep as u64);
            return;
        }
        *first_pkt_after_seek = false;
        if delta_sec > 0.015 {
            // Prepend exact silence for initial audio offset (capped at 5s for safety)
            let pad_frames = (delta_sec.min(5.0) * sr_f).round() as usize;
            fifo.extend(std::iter::repeat_n(0i16, pad_frames * channels));
            *queued_end_frames = queued_end_frames.saturating_add(pad_frames as u64);
        }
        fifo.extend(&pcm_samples[..pkt_frames * channels]);
        *queued_end_frames = queued_end_frames.saturating_add(pkt_frames as u64);
        return;
    }

    // Continuous playback: ignore sub-35ms timestamp jitter (e.g. 100ns AAC rounding),
    // but bridge genuine mid-stream gaps and trim severe overlaps.
    if delta_sec > 0.035 && delta_sec <= 5.0 {
        let pad_frames = (delta_sec * sr_f).round() as usize;
        fifo.extend(std::iter::repeat_n(0i16, pad_frames * channels));
        *queued_end_frames = queued_end_frames.saturating_add(pad_frames as u64);
    } else if delta_sec < -0.050 {
        let skip_frames = ((-delta_sec) * sr_f).round() as usize;
        if skip_frames >= pkt_frames {
            return;
        }
        let keep = pkt_frames - skip_frames;
        fifo.extend(&pcm_samples[skip_frames * channels..(skip_frames + keep) * channels]);
        *queued_end_frames = queued_end_frames.saturating_add(keep as u64);
        return;
    }

    fifo.extend(&pcm_samples[..pkt_frames * channels]);
    *queued_end_frames = queued_end_frames.saturating_add(pkt_frames as u64);
}

fn audio_preview_worker(path: String, shared: Arc<PreviewShared>) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_err() {
        unsafe { CoUninitialize() };
        return;
    }

    let Some((reader, a_stream, mut fmt)) = open_audio_preview_reader(&path) else {
        let _ = unsafe { MFShutdown() };
        unsafe { CoUninitialize() };
        return;
    };

    let mut audio_out = WasapiPreviewAudio::open(fmt.sample_rate, fmt.channels);
    let timer = PreviewHighResTimer::new();
    let mut fifo: VecDeque<i16> =
        VecDeque::with_capacity((fmt.sample_rate as usize) * (fmt.channels as usize));
    let mut active_epoch: u64 = 0;
    let mut epoch_started_at = Instant::now();
    let mut stream_origin_sec: f64 = 0.0;
    let mut queued_end_frames: u64 = 0;
    let mut first_pkt_after_seek = true;
    let mut audio_eof = false;
    let mut drained_epoch: u64 = 0;
    let mut last_reconnect_try = Instant::now() - Duration::from_secs(1);

    let clear_audio_clock = |shared: &PreviewShared| {
        if let Ok(mut clk) = shared.audio_clock.lock() {
            clk.active = false;
        }
    };

    while !shared.stop.load(Ordering::Acquire) {
        let (playing, epoch, start_sec) = match shared.ctrl.lock() {
            Ok(g) => (g.playing, g.play_epoch, g.audio_start_sec),
            Err(_) => break,
        };

        if !playing {
            if let Some(ref mut ao) = audio_out {
                ao.flush_stop();
            }
            clear_audio_clock(&shared);
            fifo.clear();
            active_epoch = 0;
            drained_epoch = 0;

            if let Ok(g) = shared.ctrl.lock() {
                if !g.playing && !shared.stop.load(Ordering::Acquire) {
                    let _ = shared.wake.wait_timeout(g, Duration::from_millis(200));
                }
            }
            continue;
        }

        // If audio already finished draining for this epoch, stay idle until epoch/play changes
        if drained_epoch == epoch && epoch != 0 {
            if let Ok(g) = shared.ctrl.lock() {
                if g.playing && g.play_epoch == epoch && !shared.stop.load(Ordering::Acquire) {
                    let _ = shared.wake.wait_timeout(g, Duration::from_millis(100));
                }
            }
            continue;
        }

        // Handle new play start, resume, or seek-while-playing
        if epoch != active_epoch {
            active_epoch = epoch;
            epoch_started_at = Instant::now();
            drained_epoch = 0;
            fifo.clear();
            stream_origin_sec = start_sec.max(0.0);
            queued_end_frames = 0;
            first_pkt_after_seek = true;
            audio_eof = false;
            clear_audio_clock(&shared);

            let init_vol = f32::from_bits(shared.volume_bits.load(Ordering::Relaxed));
            if audio_out.is_none() {
                audio_out = WasapiPreviewAudio::open(fmt.sample_rate, fmt.channels);
            }
            if let Some(ref mut ao) = audio_out {
                ao.reset_stream(init_vol);
            }

            // Seek slightly earlier than target (-100ms) so AAC frame priming never misses the start
            let seek_hns = ((stream_origin_sec - 0.10).max(0.0) * 10_000_000.0) as i64;
            let prop = PROPVARIANT::from(seek_hns);
            let _ = unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &prop) };
        }

        // Auto-reconnect WASAPI render endpoint if device switched/unplugged
        if audio_out.is_none() {
            if last_reconnect_try.elapsed() >= Duration::from_millis(500) {
                last_reconnect_try = Instant::now();
                if let Some(mut ao) = WasapiPreviewAudio::open(fmt.sample_rate, fmt.channels) {
                    let init_vol = f32::from_bits(shared.volume_bits.load(Ordering::Relaxed));
                    ao.reset_stream(init_vol);
                    audio_out = Some(ao);
                }
            }
            if audio_out.is_none() {
                timer.sleep_for(Duration::from_millis(20));
                continue;
            }
        }

        // 1. Decode audio-only packets ahead into a ~500ms RAM FIFO (zero video contention!)
        let ch = fmt.channels as usize;
        let target_fifo_frames = (fmt.sample_rate as usize / 2).max(4096);
        let mut format_reopened = false;
        while !audio_eof && (fifo.len() / ch) < target_fifo_frames {
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
            let aborted = shared
                .ctrl
                .lock()
                .map(|g| !g.playing || g.play_epoch != active_epoch)
                .unwrap_or(true);
            if aborted {
                break;
            }

            let mut flags = 0u32;
            let mut ts_hns = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            let ok = unsafe {
                reader.ReadSample(
                    a_stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts_hns),
                    Some(&mut sample_opt),
                )
            }
            .is_ok();
            if !ok {
                audio_eof = true;
                break;
            }
            if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                if let Some(new_fmt) = read_audio_format(&reader, a_stream) {
                    if new_fmt != fmt {
                        fmt = new_fmt;
                        fifo.clear();
                        let init_vol = f32::from_bits(shared.volume_bits.load(Ordering::Relaxed));
                        audio_out = WasapiPreviewAudio::open(fmt.sample_rate, fmt.channels);
                        if let Some(ref mut ao) = audio_out {
                            ao.reset_stream(init_vol);
                        }
                        format_reopened = true;
                        break;
                    }
                }
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                audio_eof = true;
                break;
            }
            if let Some(sample) = sample_opt {
                if let Ok(buf) = unsafe { sample.ConvertToContiguousBuffer() } {
                    let mut ptr = std::ptr::null_mut();
                    let mut cur_len = 0u32;
                    if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_ok() {
                        let sample_count = (cur_len as usize) / 2;
                        if !ptr.is_null() && sample_count >= ch {
                            let pcm = unsafe {
                                std::slice::from_raw_parts(ptr as *const i16, sample_count)
                            };
                            let pkt_sec = (ts_hns as f64 / 10_000_000.0).max(0.0);
                            push_aligned_pcm_packet(
                                &mut fifo,
                                pcm,
                                pkt_sec,
                                stream_origin_sec,
                                &mut queued_end_frames,
                                &mut first_pkt_after_seek,
                                fmt.sample_rate,
                                ch,
                            );
                        }
                        let _ = unsafe { buf.Unlock() };
                    }
                }
            }
        }
        if format_reopened {
            continue;
        }

        // Re-check play/epoch before touching WASAPI
        let still_valid = !shared.stop.load(Ordering::Acquire)
            && shared
                .ctrl
                .lock()
                .map(|g| g.playing && g.play_epoch == active_epoch)
                .unwrap_or(false);
        if !still_valid {
            continue;
        }

        // 2. Keep WASAPI ring buffer smoothly filled at 150ms..225ms (never let padding hit 0!)
        let mut device_lost = false;
        if let Some(ref mut ao) = audio_out {
            let prebuffer_frames = (ao.buffer_frames / 2)
                .clamp(fmt.sample_rate / 12, fmt.sample_rate / 5)
                .min(ao.buffer_frames.saturating_sub(fmt.sample_rate / 50).max(1))
                as usize;
            let target_fill = ((ao.buffer_frames * 3) / 4)
                .max(prebuffer_frames as u32)
                .min(ao.buffer_frames) as usize;

            match ao.current_padding() {
                Ok(pad) => {
                    if ao.running {
                        let _ = shared.audio_min_pad_frames.fetch_min(pad, Ordering::Relaxed);
                        let _ = shared.audio_max_pad_frames.fetch_max(pad, Ordering::Relaxed);
                        if pad == 0 && !audio_eof {
                            shared.audio_underruns.fetch_add(1, Ordering::Relaxed);
                            ao.trigger_recovery_fade();
                        }
                    }

                    let want = target_fill.saturating_sub(pad as usize);
                    if want > 0 && !fifo.is_empty() {
                        let vol = f32::from_bits(shared.volume_bits.load(Ordering::Relaxed));
                        match ao.write_from_fifo(&mut fifo, want, vol) {
                            Ok(wrote) => {
                                if wrote > 0 {
                                    shared.audio_writes.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            Err(_) => {
                                device_lost = true;
                            }
                        }
                    }

                    // Pre-buffer gate: start WASAPI once ~150ms cushion is queued AND any
                    // concurrent video seek has landed (capped at 450ms wait so audio never hangs).
                    if !device_lost && !ao.running {
                        let filled = ao.frames_written as usize;
                        let video_still_seeking = shared
                            .ctrl
                            .lock()
                            .map(|g| g.video_seeking)
                            .unwrap_or(false)
                            && epoch_started_at.elapsed() < Duration::from_millis(450);
                        if !video_still_seeking
                            && (filled >= prebuffer_frames || (audio_eof && filled > 0))
                        {
                            if ao.start().is_err() {
                                device_lost = true;
                            }
                        } else if audio_eof && filled == 0 {
                            clear_audio_clock(&shared);
                            drained_epoch = active_epoch;
                            continue;
                        }
                    }

                    // Publish exact speaker-output Audio Master Clock for the video thread
                    if !device_lost && ao.running {
                        match ao.current_padding() {
                            Ok(cur_pad) => {
                                let played = ao.frames_written.saturating_sub(cur_pad as u64);
                                let clock_sec =
                                    stream_origin_sec + (played as f64) / (fmt.sample_rate as f64);
                                if audio_eof && fifo.is_empty() && cur_pad == 0 {
                                    ao.flush_stop();
                                    clear_audio_clock(&shared);
                                    drained_epoch = active_epoch;
                                    continue;
                                }
                                if let Ok(mut clk) = shared.audio_clock.lock() {
                                    clk.active = true;
                                    clk.epoch = active_epoch;
                                    clk.sec = clock_sec;
                                    clk.updated_at = Instant::now();
                                }
                            }
                            Err(_) => {
                                device_lost = true;
                            }
                        }
                    }
                }
                Err(_) => {
                    device_lost = true;
                }
            }
        }

        if device_lost {
            audio_out = None;
            clear_audio_clock(&shared);
            last_reconnect_try = Instant::now();
            // Advance stream_origin_sec to current playback position so reconnect stays in sync
            if let Ok(g) = shared.ctrl.lock() {
                stream_origin_sec = g.position_sec.max(0.0);
            }
            queued_end_frames = 0;
            first_pkt_after_seek = true;
            fifo.clear();
            let seek_hns = ((stream_origin_sec - 0.10).max(0.0) * 10_000_000.0) as i64;
            let _ = unsafe {
                reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(seek_hns))
            };
            continue;
        }

        // High-res 5ms wake cycle keeps WASAPI cushion steady (twice per 10ms audio engine period)
        timer.sleep_for(Duration::from_millis(5));
    }

    clear_audio_clock(&shared);
    drop(audio_out);
    drop(reader);
    let _ = unsafe { MFShutdown() };
    unsafe { CoUninitialize() };
}

fn video_preview_worker(path: String, max_w: u32, shared: Arc<PreviewShared>) {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_err() {
        unsafe { CoUninitialize() };
        return;
    }

    let Ok(v_reader) = open_video_preview_reader(&path) else {
        if let Ok(mut g) = shared.ctrl.lock() {
            g.video_seeking = false;
            shared.wake.notify_all();
        }
        let _ = unsafe { MFShutdown() };
        unsafe { CoUninitialize() };
        return;
    };
    let mut src_w = v_reader.src_w;
    let mut src_h = v_reader.src_h;
    let mut stride = v_reader.stride;
    let v_stream = v_reader.v_stream;
    let reader = &v_reader.reader;

    let timer = PreviewHighResTimer::new();
    let mut wall_anchor: Option<(Instant, f64)> = None;
    let mut last_emitted_ts: f64 = -1.0;
    let mut last_emit_wall = Instant::now();
    let mut last_play_epoch: u64 = 0;
    let mut current_reader_sec: f64 = -1.0;

    while !shared.stop.load(Ordering::Acquire) {
        // 1. Prioritize any pending seek (coalescing rapid slider drags)
        let pending_seek = shared.ctrl.lock().ok().and_then(|mut g| {
            g.seek_req.take().map(|(sec, fast)| (sec, fast, g.seek_seq))
        });

        if let Some((target_sec, fast, my_seq)) = pending_seek {
            wall_anchor = None;
            last_emitted_ts = -1.0;
            let target_hns = (target_sec.max(0.0) * 10_000_000.0) as i64;
            let prop = PROPVARIANT::from(target_hns);
            let _ = unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &prop) };

            // Dragging uses a keyframe. On release, decode forward instead of
            // committing a preroll sample when opening the file took >350ms.
            let max_reads = if fast { 4 } else { 1800 };
            let mut chosen: Option<(i64, IMFSample)> = None;
            for _ in 0..max_reads {
                if shared.stop.load(Ordering::Acquire) {
                    chosen = None;
                    break;
                }
                let superseded = shared
                    .ctrl
                    .lock()
                    .map(|g| g.seek_seq != my_seq)
                    .unwrap_or(true);
                if superseded {
                    chosen = None;
                    break;
                }
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample_opt: Option<IMFSample> = None;
                if unsafe {
                    reader.ReadSample(
                        v_stream,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample_opt),
                    )
                }
                .is_err()
                {
                    break;
                }
                if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                    if let Some((w, h, s)) = read_video_geometry(&reader, v_stream) {
                        src_w = w;
                        src_h = h;
                        stride = s;
                    }
                }
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    break;
                }
                if let Some(s) = sample_opt {
                    chosen = Some((ts, s));
                    if fast || ts >= target_hns - 10_000 {
                        break;
                    }
                }
            }
            let decoded = chosen.and_then(|(ts, sample)| {
                let sec = (ts as f64 / 10_000_000.0).max(0.0);
                if !fast && sec + 0.05 < target_sec {
                    return None;
                }
                sample_to_decoded_frame(&sample, src_w, src_h, stride, max_w)
                    .ok().map(|frame| (sec, frame))
            });
            if let Ok(mut g) = shared.ctrl.lock() {
                if g.seek_seq == my_seq {
                    if let Some((sec, frame)) = decoded {
                        current_reader_sec = sec;
                        last_emitted_ts = sec;
                        last_emit_wall = Instant::now();
                        if let Ok(mut slot) = shared.latest_frame.lock() {
                            *slot = Some((sec, frame));
                        }
                        if !g.playing {
                            g.position_sec = sec;
                        }
                    } else {
                        current_reader_sec = -1.0;
                    }
                    g.video_seeking = false;
                    shared.wake.notify_all();
                }
            }
            continue;
        }

        // 2. Check play state; sleep idle with 0% CPU when paused
        let (playing, epoch, start_sec, has_seek) = match shared.ctrl.lock() {
            Ok(g) => (g.playing, g.play_epoch, g.audio_start_sec, g.seek_req.is_some()),
            Err(_) => break,
        };
        if has_seek {
            continue;
        }
        if !playing {
            wall_anchor = None;
            if let Ok(g) = shared.ctrl.lock() {
                if !g.playing && g.seek_req.is_none() && !shared.stop.load(Ordering::Acquire) {
                    let _ = shared.wake.wait_timeout(g, Duration::from_millis(200));
                }
            }
            continue;
        }

        // On play start/resume, ensure video reader is aligned near `start_sec`
        if epoch != last_play_epoch {
            last_play_epoch = epoch;
            wall_anchor = None;
            if current_reader_sec < 0.0 || (current_reader_sec - start_sec).abs() > 0.20 {
                let target_hns = (start_sec.max(0.0) * 10_000_000.0) as i64;
                let _ = unsafe {
                    reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(target_hns))
                };
                current_reader_sec = start_sec;
                last_emitted_ts = -1.0;
            }
        }

        // 3. Sequential hardware video decode synchronized to the live WASAPI audio clock
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample_opt: Option<IMFSample> = None;
        let read_ok = unsafe {
            reader.ReadSample(
                v_stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample_opt),
            )
        }
        .is_ok();

        if !read_ok || (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            shared.eof.store(true, Ordering::Release);
            if let Ok(mut g) = shared.ctrl.lock() {
                g.playing = false;
                shared.wake.notify_all();
            }
            wall_anchor = None;
            continue;
        }

        if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
            if let Some((w, h, s)) = read_video_geometry(&reader, v_stream) {
                src_w = w;
                src_h = h;
                stride = s;
            }
        }

        let Some(sample) = sample_opt else {
            continue;
        };

        let sec = (ts as f64 / 10_000_000.0).max(0.0);
        current_reader_sec = sec;

        // Skip GOP pre-roll frames that precede `start_sec` without wasting CPU on downscaling
        if sec + 0.025 < start_sec && last_emitted_ts < 0.0 {
            continue;
        }

        // Allow full 60fps smooth playback (only decimate >75fps sources)
        if last_emitted_ts >= 0.0 && sec > last_emitted_ts && (sec - last_emitted_ts) < 0.013 {
            continue;
        }

        // Pace video to the live WASAPI audio master clock (or high-res wall clock if no audio)
        let mut aborted = false;
        let mut master_sec = sec;
        loop {
            if shared.stop.load(Ordering::Acquire) {
                aborted = true;
                break;
            }
            let valid = shared
                .ctrl
                .lock()
                .map(|g| g.playing && g.play_epoch == epoch && g.seek_req.is_none())
                .unwrap_or(false);
            if !valid {
                aborted = true;
                break;
            }

            let audio_clk_sec = shared.audio_clock.lock().ok().and_then(|clk| {
                if clk.active && clk.epoch == epoch {
                    Some(clk.sec + clk.updated_at.elapsed().as_secs_f64().min(0.025))
                } else {
                    None
                }
            });

            if let Some(ac) = audio_clk_sec {
                wall_anchor = None;
                master_sec = ac;
            } else {
                let (aw, asec) = *wall_anchor.get_or_insert((Instant::now(), sec));
                master_sec = asec + aw.elapsed().as_secs_f64();
            }

            let lead = sec - master_sec;
            if lead <= 0.002 {
                break;
            }
            if audio_clk_sec.is_none() && lead > 1.5 {
                wall_anchor = Some((Instant::now(), sec));
                master_sec = sec;
                break;
            }
            // Sub-millisecond wait in <= 8ms slices for instant pause/seek responsiveness
            let slice_s = (lead - 0.0005).clamp(0.0005, 0.008);
            timer.sleep_for(Duration::from_secs_f64(slice_s));
        }

        if aborted {
            continue;
        }

        // Drop late video frames (>45ms behind audio) instead of choking playback or falling out of sync;
        // if video ever falls >800ms behind (e.g. heavy 4K CPU fallback), jump forward to catch up.
        if master_sec > sec + 0.80 {
            let jump_hns = (master_sec.max(0.0) * 10_000_000.0) as i64;
            let _ = unsafe {
                reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(jump_hns))
            };
            last_emitted_ts = -1.0;
            continue;
        }
        if master_sec > sec + 0.045 && last_emit_wall.elapsed() < Duration::from_millis(120) {
            continue;
        }

        if let Ok(frame) = sample_to_decoded_frame(&sample, src_w, src_h, stride, max_w) {
            last_emitted_ts = sec;
            last_emit_wall = Instant::now();
            if let Ok(mut g) = shared.ctrl.lock() {
                if g.playing && g.play_epoch == epoch && g.seek_req.is_none() {
                    if let Ok(mut slot) = shared.latest_frame.lock() {
                        *slot = Some((sec, frame));
                    }
                    g.position_sec = sec;
                }
            }
        }
    }

    drop(v_reader);
    let _ = unsafe { MFShutdown() };
    unsafe { CoUninitialize() };
}

/// Hardware-accelerated compressed MP4 clip export targeting `target_max_mb` (e.g. 10 MB for Discord
/// or 25 MB for WeChat/QQ), using pure Windows Media Foundation (zero external ffmpeg).
/// Also scales exported audio by `audio_gain` (e.g. 0.0 = mute, 1.0 = original).
pub fn trim_mp4_compressed(
    input_path: &str,
    output_dir: Option<&str>,
    start_sec: f64,
    end_sec: f64,
    target_max_mb: f64,
    audio_gain: f32,
) -> Result<String, String> {
    if end_sec <= start_sec + 0.2 {
        return Err("结束时间必须大于开始时间至少 0.2 秒".into());
    }
    let in_path = Path::new(input_path);
    if !in_path.is_file() {
        return Err(format!("原视频不存在: {input_path}"));
    }

    let parent_dir = output_dir
        .filter(|d| !d.trim().is_empty() && Path::new(d.trim()).is_dir())
        .map(PathBuf::from)
        .unwrap_or_else(|| in_path.parent().unwrap_or_else(|| Path::new(".")).to_path_buf());
    let stem = in_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");
    let mb_tag = target_max_mb.round() as u32;
    let base_name = format!("clip_{:.1}s-{:.1}s-{}MB_{}", start_sec, end_sec, mb_tag, stem);
    let mut out_path = parent_dir.join(format!("{base_name}.mp4"));
    let mut dup_idx = 2u32;
    while out_path.exists() {
        out_path = parent_dir.join(format!("{base_name}_{dup_idx}.mp4"));
        dup_idx += 1;
    }
    let out_str = out_path.to_string_lossy().to_string();

    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
        .map_err(|e| format!("MFStartup 失败: {e}"))?;

    let result = trim_compressed_inner(
        input_path,
        &out_str,
        start_sec,
        end_sec,
        target_max_mb,
        audio_gain,
    );

    let _ = unsafe { MFShutdown() };
    unsafe { CoUninitialize() };

    if result.is_err() {
        let _ = std::fs::remove_file(&out_path);
    }
    result.map(|()| out_str)
}

fn trim_compressed_inner(
    input_path: &str,
    output_path: &str,
    start_sec: f64,
    end_sec: f64,
    target_max_mb: f64,
    audio_gain: f32,
) -> Result<(), String> {
    let mut r_attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut r_attrs, 2) }.map_err(|e| format!("创建属性失败: {e}"))?;
    let r_attrs = r_attrs.ok_or_else(|| "MF 属性为空".to_string())?;
    unsafe {
        let _ = r_attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
        let _ = r_attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
    }

    let in_url = HSTRING::from(input_path);
    let reader: IMFSourceReader = unsafe { MFCreateSourceReaderFromURL(&in_url, &r_attrs) }
        .map_err(|e| format!("打开原视频失败: {e}"))?;

    let mut video_idx: Option<u32> = None;
    let mut audio_idx: Option<u32> = None;
    for i in 0u32..8 {
        let Ok(mt) = (unsafe { reader.GetNativeMediaType(i, 0) }) else {
            break;
        };
        let Ok(major) = (unsafe { mt.GetGUID(&MF_MT_MAJOR_TYPE) }) else {
            continue;
        };
        if major == MFMediaType_Video && video_idx.is_none() {
            video_idx = Some(i);
        } else if major == MFMediaType_Audio && audio_idx.is_none() {
            audio_idx = Some(i);
        }
    }
    let v_idx = video_idx.ok_or_else(|| "原视频未找到视频轨".to_string())?;

    let native_v = unsafe { reader.GetNativeMediaType(v_idx, 0) }
        .map_err(|e| format!("读取原视频格式失败: {e}"))?;
    let packed_size = unsafe { native_v.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(pack_u64(1920, 1080));
    let src_w = ((packed_size >> 32) as u32).max(2);
    let src_h = ((packed_size & 0xFFFF_FFFF) as u32).max(2);
    let packed_fps = unsafe { native_v.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(pack_u64(60, 1));
    let fps_num = (packed_fps >> 32) as u32;
    let fps_den = ((packed_fps & 0xFFFF_FFFF) as u32).max(1);
    let raw_fps = if fps_num > 0 {
        (fps_num as f64 / fps_den as f64).round() as u32
    } else {
        60
    };
    let eff_fps = raw_fps.clamp(24, 60);

    // Compute strict video bitrate budget so output stays under `target_max_mb`
    let dur = (end_sec - start_sec).max(1.0);
    let audio_bps: u32 = if audio_idx.is_some() { 128_000 } else { 0 };
    let total_budget_bps = (target_max_mb * 0.90 * 8.0 * 1024.0 * 1024.0) / dur;
    let video_bps = ((total_budget_bps - audio_bps as f64).clamp(450_000.0, 12_000_000.0)) as u32;

    // Smart target resolution cap (720p for <2.5 Mbps, 1080p otherwise; never upscale)
    let (max_w, max_h) = if video_bps < 2_500_000 {
        (1280u32, 720u32)
    } else {
        (1920u32, 1080u32)
    };
    let scale = (max_w as f64 / src_w as f64)
        .min(max_h as f64 / src_h as f64)
        .min(1.0);
    let out_w = (((src_w as f64 * scale) as u32) & !1).max(2);
    let out_h = (((src_h as f64 * scale) as u32) & !1).max(2);

    // Configure reader video output to native-size RGB32 (never ask SourceReader to resize,
    // because MF decoders often ignore MF_MT_FRAME_SIZE overrides and emit full native stride
    // buffers, causing green UV plane offsets or diagonal stride tearing in SinkWriter).
    // Instead we read exact Lock2D pitch and pack/bilinear-scale into a tightly-packed top-down
    // RGB32 buffer of exact `out_w x out_h`.
    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        let _ = reader.SetStreamSelection(v_idx, true);
    }
    let dec_v: IMFMediaType =
        unsafe { MFCreateMediaType() }.map_err(|e| format!("创建视频解码类型失败: {e}"))?;
    unsafe {
        dec_v
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| e.to_string())?;
        dec_v
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| e.to_string())?;
        reader
            .SetCurrentMediaType(v_idx, None, &dec_v)
            .map_err(|e| format!("配置 RGB32 解码失败: {e}"))?;
    }
    let actual_v_in = unsafe { reader.GetCurrentMediaType(v_idx) }
        .map_err(|e| format!("读取解码视频格式失败: {e}"))?;
    let dec_packed_size =
        unsafe { actual_v_in.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(pack_u64(src_w, src_h));
    let dec_w = ((dec_packed_size >> 32) as u32).max(2);
    let dec_h = ((dec_packed_size & 0xFFFF_FFFF) as u32).max(2);
    let dec_default_stride = unsafe { actual_v_in.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .map(|v| v as i32)
        .unwrap_or((dec_w * 4) as i32);
    let writer_v_in = build_rgb32_writer_input_type(out_w, out_h, eff_fps)?;

    // Optional audio decoded to 48kHz stereo 16-bit PCM
    let mut enabled_a_idx = None;
    let mut actual_a_in: Option<IMFMediaType> = None;
    if let Some(a_idx) = audio_idx {
        if let Ok(pcm) = unsafe { MFCreateMediaType() } {
            let block_align: u32 = 4;
            let ok = unsafe {
                pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                    && pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align).is_ok()
                    && pcm
                        .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * block_align)
                        .is_ok()
                    && reader.SetStreamSelection(a_idx, true).is_ok()
                    && reader.SetCurrentMediaType(a_idx, None, &pcm).is_ok()
            };
            if ok {
                enabled_a_idx = Some(a_idx);
                actual_a_in = unsafe { reader.GetCurrentMediaType(a_idx) }.ok();
            }
        }
    }

    // Create hardware-accelerated SinkWriter
    let mut w_attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut w_attrs, 1) }.map_err(|e| e.to_string())?;
    let w_attrs = w_attrs.ok_or_else(|| "SinkWriter 属性为空".to_string())?;
    unsafe {
        let _ = w_attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
    }

    let out_url = HSTRING::from(output_path);
    let writer: IMFSinkWriter = unsafe { MFCreateSinkWriterFromURL(&out_url, None, &w_attrs) }
        .map_err(|e| format!("创建压缩输出 MP4 失败: {e}"))?;

    // Output H.264 stream
    let out_v: IMFMediaType =
        unsafe { MFCreateMediaType() }.map_err(|e| format!("创建输出视频格式失败: {e}"))?;
    let gop_frames = eff_fps.saturating_mul(2).max(24);
    unsafe {
        out_v.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
        out_v.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(|e| e.to_string())?;
        out_v.SetUINT32(&MF_MT_AVG_BITRATE, video_bps).map_err(|e| e.to_string())?;
        out_v
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| e.to_string())?;
        out_v
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(out_w, out_h))
            .map_err(|e| e.to_string())?;
        out_v
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(eff_fps, 1))
            .map_err(|e| e.to_string())?;
        out_v
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
            .map_err(|e| e.to_string())?;
        let _ = out_v.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        let _ = out_v.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
        let _ = out_v.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
        let _ = out_v.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
        let _ = out_v.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, gop_frames);
        let _ = out_v.SetUINT32(&MF_MT_MPEG2_PROFILE, 100);
    }
    let out_v_idx =
        unsafe { writer.AddStream(&out_v) }.map_err(|e| format!("添加压缩视频流失败: {e}"))?;

    let max_bps = video_bps.saturating_mul(110) / 100;
    let buf_bytes = (video_bps / 8).max(128_000);
    let mut enc_params: Option<IMFAttributes> = None;
    if unsafe { MFCreateAttributes(&mut enc_params, 5) }.is_ok() {
        if let Some(ref ep) = enc_params {
            unsafe {
                let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE, 2);
                let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_MEAN_BITRATE, video_bps);
                let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_MAX_BITRATE, max_bps);
                let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_BUFFER_SIZE, buf_bytes);
                let _ = ep.SetUINT32(&CODECAPI_AVENC_MPV_GOP_SIZE, gop_frames);
            }
        }
    }
    unsafe { writer.SetInputMediaType(out_v_idx, &writer_v_in, enc_params.as_ref()) }
        .map_err(|e| format!("绑定压缩视频输入失败: {e}"))?;

    // Also set ICodecAPI directly for drivers that prefer post-SetInputMediaType config
    let mut raw_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
    if unsafe {
        writer.GetServiceForStream(out_v_idx, &GUID::zeroed(), &ICodecAPI::IID, &mut raw_ptr)
    }
    .is_ok()
        && !raw_ptr.is_null()
    {
        let api = unsafe { ICodecAPI::from_raw(raw_ptr) };
        let rc = VARIANT::from(2u32);
        let mean = VARIANT::from(video_bps);
        let max = VARIANT::from(max_bps);
        let vbv = VARIANT::from(buf_bytes);
        let gop = VARIANT::from(gop_frames);
        unsafe {
            let _ = api.SetValue(&CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE, &rc);
            let _ = api.SetValue(&CODECAPI_AVENC_COMMON_MEAN_BITRATE, &mean);
            let _ = api.SetValue(&CODECAPI_AVENC_COMMON_MAX_BITRATE, &max);
            let _ = api.SetValue(&CODECAPI_AVENC_COMMON_BUFFER_SIZE, &vbv);
            let _ = api.SetValue(&CODECAPI_AVENC_MPV_GOP_SIZE, &gop);
        }
    }

    // Output AAC 128kbps audio stream
    let mut out_a_idx: Option<u32> = None;
    if let Some(ref a_in) = actual_a_in {
        if let Ok(out_a) = unsafe { MFCreateMediaType() } {
            let ok = unsafe {
                out_a.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                    && out_a.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).is_ok()
                    && out_a.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).is_ok()
                    && out_a.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).is_ok()
                    && out_a.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).is_ok()
                    && out_a.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000).is_ok() // 128 kbps
            };
            if ok {
                if let Ok(idx) = unsafe { writer.AddStream(&out_a) } {
                    if unsafe { writer.SetInputMediaType(idx, a_in, None) }.is_ok() {
                        out_a_idx = Some(idx);
                    }
                }
            }
        }
    }

    let start_hns = (start_sec.max(0.0) * 10_000_000.0) as i64;
    let end_hns = (end_sec * 10_000_000.0) as i64;
    let pos_prop = PROPVARIANT::from(start_hns);
    let _ = unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &pos_prop) };

    unsafe { writer.BeginWriting() }.map_err(|e| format!("BeginWriting 失败: {e}"))?;

    let mut last_v_ts: i64 = -1;
    let mut last_a_ts: i64 = -1;
    let mut video_done = false;
    let mut audio_done = out_a_idx.is_none() || enabled_a_idx.is_none();
    let mut wrote_any_video = false;
    let gain = audio_gain.clamp(0.0, 2.0);

    // Prime video explicitly first so GOP pre-roll skipping never causes ANY_STREAM to
    // consume and drop audio packets at `start_hns`.
    let mut v_origin: i64 = start_hns;
    let mut v_last_raw_ts: i64 = start_hns;
    loop {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample_opt: Option<IMFSample> = None;
        unsafe {
            reader.ReadSample(
                v_idx,
                0,
                None,
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample_opt),
            )
        }
        .map_err(|e| format!("压缩读取视频样本失败: {e}"))?;
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
            video_done = true;
            break;
        }
        let Some(sample) = sample_opt else { continue };
        if ts < start_hns {
            continue;
        }
        v_origin = ts;
        v_last_raw_ts = ts;
        last_v_ts = 0;
        let raw_dur = unsafe { sample.GetSampleDuration() }
            .unwrap_or((10_000_000 / eff_fps.max(1)) as i64);
        let sample_dur = clamp_sample_dur(raw_dur, true);
        let packed = repack_rgb32_sample(
            &sample,
            dec_w,
            dec_h,
            dec_default_stride,
            out_w,
            out_h,
            0,
            sample_dur,
        )?;
        unsafe {
            writer
                .WriteSample(out_v_idx, &packed)
                .map_err(|e| format!("写入压缩视频帧失败: {e}"))?;
        }
        wrote_any_video = true;
        break;
    }

    if !wrote_any_video {
        return Err("所选时间段内未能提取到有效视频帧，请调整起止时间".into());
    }

    // Prime audio explicitly to match `v_origin` within half an AAC frame (~10.7ms), starting at t = 0.
    let mut a_origin: i64 = v_origin;
    let mut a_last_raw_ts: i64 = v_origin;
    if let (Some(a_idx), Some(out_a)) = (enabled_a_idx, out_a_idx) {
        loop {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            unsafe {
                reader.ReadSample(
                    a_idx,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("压缩读取音频样本失败: {e}"))?;
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                audio_done = true;
                break;
            }
            let Some(sample) = sample_opt else { continue };
            if ts < v_origin - 106_667 {
                continue;
            }
            a_origin = ts;
            a_last_raw_ts = ts;
            last_a_ts = 0;
            let raw_dur = unsafe { sample.GetSampleDuration() }.unwrap_or(0);
            let dur_hns = clamp_sample_dur(raw_dur, false);
            if let Ok(clean_audio) = clone_clean_pcm_audio_sample(&sample, 0, dur_hns, gain) {
                unsafe {
                    let _ = writer.WriteSample(out_a, &clean_audio);
                }
            }
            break;
        }
    }

    // Interleaved pull loop: always read from whichever unfinished stream is behind in timestamp.
    loop {
        if video_done && audio_done {
            break;
        }
        let pull_video = !video_done && (audio_done || v_last_raw_ts <= a_last_raw_ts);
        if pull_video {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            unsafe {
                reader.ReadSample(
                    v_idx,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("压缩读取视频样本失败: {e}"))?;
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                video_done = true;
                continue;
            }
            let Some(sample) = sample_opt else { continue };
            v_last_raw_ts = ts;
            let mut shifted = (ts - v_origin).max(0);
            if shifted <= last_v_ts {
                shifted = last_v_ts + 1;
            }
            last_v_ts = shifted;
            let raw_dur = unsafe { sample.GetSampleDuration() }
                .unwrap_or((10_000_000 / eff_fps.max(1)) as i64);
            let sample_dur = clamp_sample_dur(raw_dur, true);
            let packed = repack_rgb32_sample(
                &sample,
                dec_w,
                dec_h,
                dec_default_stride,
                out_w,
                out_h,
                shifted,
                sample_dur,
            )?;
            unsafe {
                writer
                    .WriteSample(out_v_idx, &packed)
                    .map_err(|e| format!("写入压缩视频帧失败: {e}"))?;
            }
        } else if let (Some(a_idx), Some(out_a)) = (enabled_a_idx, out_a_idx) {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            unsafe {
                reader.ReadSample(
                    a_idx,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("压缩读取音频样本失败: {e}"))?;
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                audio_done = true;
                continue;
            }
            let Some(sample) = sample_opt else { continue };
            a_last_raw_ts = ts;
            let mut shifted = (ts - a_origin).max(0);
            if shifted <= last_a_ts {
                shifted = last_a_ts + 1;
            }
            last_a_ts = shifted;
            let raw_dur = unsafe { sample.GetSampleDuration() }.unwrap_or(0);
            let dur_hns = clamp_sample_dur(raw_dur, false);
            if let Ok(clean_audio) = clone_clean_pcm_audio_sample(&sample, shifted, dur_hns, gain) {
                unsafe {
                    let _ = writer.WriteSample(out_a, &clean_audio);
                }
            }
        } else {
            audio_done = true;
        }
    }
    unsafe { writer.Finalize() }.map_err(|e| format!("封装压缩 MP4 失败: {e}"))?;
    Ok(())
}

/// Stitch multiple `(start_sec, end_sec)` highlight segments from the same MP4 into one highlight reel.
/// - `target_max_mb == None`: fast lossless stream-copy stitching (keyframe-aligned, zero re-encoding).
/// - `target_max_mb == Some(mb)`: GPU hardware-compressed H.264/AAC stitching targeting `<= mb` MB.
pub fn stitch_mp4_segments(
    input_path: &str,
    output_dir: Option<&str>,
    segments: &[(f64, f64)],
    target_max_mb: Option<f64>,
    audio_gain: f32,
) -> Result<String, String> {
    stitch_with_offsets(input_path, output_dir, segments, target_max_mb, audio_gain, &mut Vec::new())
}

pub fn stitch_with_offsets(
    input_path: &str, output_dir: Option<&str>, segments: &[(f64, f64)],
    target_max_mb: Option<f64>, audio_gain: f32, offsets: &mut Vec<(i64,i64,i64)>
) -> Result<String,String> {
    offsets.clear();
    if segments.is_empty() {
        return Err("拼接队列为空，请先添加至少一个片段".into());
    }
    let valid: Vec<(f64, f64)> = segments
        .iter()
        .copied()
        .filter(|(s, e)| *e > *s + 0.2)
        .collect();
    if valid.is_empty() {
        return Err("所有片段时长都不足 0.2 秒".into());
    }
    let in_path = Path::new(input_path);
    if !in_path.is_file() {
        return Err(format!("原视频不存在: {input_path}"));
    }

    let parent_dir = output_dir
        .filter(|d| !d.trim().is_empty() && Path::new(d.trim()).is_dir())
        .map(PathBuf::from)
        .unwrap_or_else(|| in_path.parent().unwrap_or_else(|| Path::new(".")).to_path_buf());
    let stem = in_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");

    let tag = match target_max_mb {
        Some(mb) => format!("mix-{}segs-{}MB", valid.len(), mb.round() as u32),
        None => format!("mix-{}segs", valid.len()),
    };
    let base_name = format!("clip_{tag}_{stem}");
    let mut out_path = parent_dir.join(format!("{base_name}.mp4"));
    let mut dup_idx = 2u32;
    while out_path.exists() {
        out_path = parent_dir.join(format!("{base_name}_{dup_idx}.mp4"));
        dup_idx += 1;
    }
    let out_str = out_path.to_string_lossy().to_string();

    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
        .map_err(|e| format!("MFStartup 失败: {e}"))?;

    let result = match target_max_mb {
        None => stitch_lossless_inner(input_path, &out_str, &valid,offsets),
        Some(mb) => stitch_compressed_inner(input_path, &out_str, &valid, mb, audio_gain),
    };

    let _ = unsafe { MFShutdown() };
    unsafe { CoUninitialize() };

    if result.is_err() {
        let _ = std::fs::remove_file(&out_path);
    }
    result.map(|()| out_str)
}

fn stitch_lossless_inner(
    input_path: &str,
    output_path: &str,
    segments: &[(f64, f64)],
    offsets: &mut Vec<(i64,i64,i64)>,
) -> Result<(), String> {
    let in_url = HSTRING::from(input_path);
    let out_url = HSTRING::from(output_path);

    let reader: IMFSourceReader = unsafe { MFCreateSourceReaderFromURL(&in_url, None) }
        .map_err(|e| format!("打开原视频失败: {e}"))?;
    let writer: IMFSinkWriter = unsafe { MFCreateSinkWriterFromURL(&out_url, None, None) }
        .map_err(|e| format!("创建拼接输出文件失败: {e}"))?;

    let mut stream_map: Vec<(u32, u32, bool)> = Vec::new();
    for i in 0u32..8 {
        let Ok(media_type) = (unsafe { reader.GetNativeMediaType(i, 0) }) else {
            break;
        };
        let major = unsafe { media_type.GetGUID(&MF_MT_MAJOR_TYPE) }.ok();
        let is_video = major == Some(MFMediaType_Video);
        let is_audio = major == Some(MFMediaType_Audio);
        if !is_video && !is_audio {
            continue;
        }
        unsafe {
            let _ = reader.SetCurrentMediaType(i, None, &media_type);
        }
        if let Ok(out_idx) = unsafe { writer.AddStream(&media_type) } {
            if unsafe { writer.SetInputMediaType(out_idx, &media_type, None) }.is_ok() {
                stream_map.push((i, out_idx, is_video));
            }
        }
    }
    if stream_map.is_empty() {
        return Err("原视频中没有可拼接的音视频轨".into());
    }

    unsafe { writer.BeginWriting() }.map_err(|e| format!("BeginWriting 失败: {e}"))?;

    let mut timeline_offset_hns: i64 = 0;
    let mut last_out_ts: Vec<i64> = vec![-1; stream_map.len()];
    let mut next_audio_ts: Vec<i64> = vec![0; stream_map.len()];
    let mut total_wrote_video = 0u64;
    let video_slot_opt = stream_map.iter().position(|&(_, _, is_v)| is_v);

    for &(start_sec, end_sec) in segments {
        let start_hns = (start_sec.max(0.0) * 10_000_000.0) as i64;
        let end_hns = (end_sec * 10_000_000.0) as i64;
        let n_streams = stream_map.len();

        // Phase 1: Find exact preceding video keyframe so audio and video align on the same origin.
        let mut target_kf_ts = start_hns;
        if let Some(v_slot) = video_slot_opt {
            let v_r_idx = stream_map[v_slot].0;
            let _ = unsafe { reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32) };
            let _ = unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(start_hns)) };
            let mut found = None;
            loop {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample_opt: Option<IMFSample> = None;
                if unsafe {
                    reader.ReadSample(
                        v_r_idx,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample_opt),
                    )
                }
                .is_err()
                {
                    break;
                }
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                    break;
                }
                if let Some(sample) = sample_opt {
                    let is_kf =
                        unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
                    if is_kf {
                        found = Some(ts);
                        break;
                    }
                }
            }
            let Some(kf) = found else { continue };
            target_kf_ts = kf;
        }

        // Phase 2: Re-seek all streams to `target_kf_ts`.
        let _ = unsafe { reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32) };
        let _ = unsafe {
            reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(target_kf_ts.max(0)))
        };

        let mut seg_max_rel_end: i64 = 0;
        let mut stream_done: Vec<bool> = vec![false; n_streams];
        let mut stream_last_raw_ts: Vec<i64> = vec![target_kf_ts; n_streams];
        for (slot, &(_, _, is_v)) in stream_map.iter().enumerate() {
            if !is_v {
                next_audio_ts[slot] = timeline_offset_hns.max(last_out_ts[slot] + 1);
            }
        }

        // Prime video keyframe first
        let mut seg_v_origin = target_kf_ts;
        if let Some(v_slot) = video_slot_opt {
            let (v_r_idx, v_out_idx, _) = stream_map[v_slot];
            let mut primed = false;
            loop {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample_opt: Option<IMFSample> = None;
                unsafe {
                    reader.ReadSample(
                        v_r_idx,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample_opt),
                    )
                }
                .map_err(|e| format!("读取拼接片段失败: {e}"))?;
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                    stream_done[v_slot] = true;
                    break;
                }
                let Some(sample) = sample_opt else { continue };
                let is_kf =
                    unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
                if !is_kf || ts < target_kf_ts - 50_000 {
                    continue;
                }
                seg_v_origin = ts;
                stream_last_raw_ts[v_slot] = ts;
                let dur_hns = clamp_sample_dur(unsafe { sample.GetSampleDuration() }.unwrap_or(0), true);
                let mut out_ts = timeline_offset_hns;
                if out_ts <= last_out_ts[v_slot] {
                    out_ts = last_out_ts[v_slot] + 1;
                }
                last_out_ts[v_slot] = out_ts;
                seg_max_rel_end = seg_max_rel_end.max(dur_hns);
                let clean = clone_clean_sample(&sample, out_ts, dur_hns, true)?;
                unsafe {
                    writer
                        .WriteSample(v_out_idx, &clean)
                        .map_err(|e| format!("写入拼接帧失败: {e}"))?;
                }
                total_wrote_video += 1;
                primed = true;
                break;
            }
            if !primed {
                continue;
            }
        }

        // Prime each audio stream to `seg_v_origin` (within half an AAC frame)
        for slot in 0..n_streams {
            if Some(slot) == video_slot_opt {
                continue;
            }
            let (r_idx, out_idx, _) = stream_map[slot];
            loop {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample_opt: Option<IMFSample> = None;
                unsafe {
                    reader.ReadSample(
                        r_idx,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample_opt),
                    )
                }
                .map_err(|e| format!("读取拼接音频失败: {e}"))?;
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                    stream_done[slot] = true;
                    break;
                }
                let Some(sample) = sample_opt else { continue };
                if ts < seg_v_origin - 106_667 {
                    continue;
                }
                stream_last_raw_ts[slot] = ts;
                let dur_hns = clamp_sample_dur(unsafe { sample.GetSampleDuration() }.unwrap_or(0), false);
                let out_ts = next_audio_ts[slot];
                next_audio_ts[slot] = out_ts + dur_hns;
                last_out_ts[slot] = out_ts;
                let clean = clone_clean_sample(&sample, out_ts, dur_hns, false)?;
                unsafe {
                    writer
                        .WriteSample(out_idx, &clean)
                        .map_err(|e| format!("写入拼接音频失败: {e}"))?;
                }
                break;
            }
        }

        // Interleaved pull loop for the rest of this segment
        loop {
            let Some(slot) = (0..n_streams)
                .filter(|&i| !stream_done[i])
                .min_by_key(|&i| stream_last_raw_ts[i])
            else {
                break;
            };
            let (r_idx, out_idx, is_video) = stream_map[slot];
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            unsafe {
                reader.ReadSample(
                    r_idx,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("读取拼接片段失败: {e}"))?;

            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                stream_done[slot] = true;
                continue;
            }
            let Some(sample) = sample_opt else { continue };
            stream_last_raw_ts[slot] = ts;
            let rel_ts = (ts - seg_v_origin).max(0);
            let raw_dur = unsafe { sample.GetSampleDuration() }.unwrap_or(0);
            let dur_hns = clamp_sample_dur(raw_dur, is_video);

            let out_ts = if is_video {
                let mut t = timeline_offset_hns + rel_ts;
                if t <= last_out_ts[slot] {
                    t = last_out_ts[slot] + 1;
                }
                last_out_ts[slot] = t;
                if rel_ts + dur_hns > seg_max_rel_end {
                    seg_max_rel_end = rel_ts + dur_hns;
                }
                t
            } else {
                let t = next_audio_ts[slot];
                next_audio_ts[slot] = t + dur_hns;
                last_out_ts[slot] = t;
                t
            };

            let clean = clone_clean_sample(&sample, out_ts, dur_hns, is_video)?;
            unsafe {
                writer
                    .WriteSample(out_idx, &clean)
                    .map_err(|e| format!("写入拼接帧失败: {e}"))?;
            }
            if is_video {
                total_wrote_video += 1;
            }
        }

        if seg_max_rel_end > 0 {
            // Keep the actual keyframe start and mux offset, in 100 ns ticks.
            if let Some(base)=seg_base_ts { offsets.push((base,timeline_offset_hns,seg_max_rel_end)); }
            timeline_offset_hns += seg_max_rel_end;
        }
    }

    if total_wrote_video == 0 {
        return Err("拼接区间内未提取到有效视频帧".into());
    }
    unsafe { writer.Finalize() }.map_err(|e| format!("封装拼接 MP4 失败: {e}"))?;
    Ok(())
}

fn stitch_compressed_inner(
    input_path: &str,
    output_path: &str,
    segments: &[(f64, f64)],
    target_max_mb: f64,
    audio_gain: f32,
) -> Result<(), String> {
    let mut r_attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut r_attrs, 2) }.map_err(|e| format!("创建属性失败: {e}"))?;
    let r_attrs = r_attrs.ok_or_else(|| "MF 属性为空".to_string())?;
    unsafe {
        let _ = r_attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
        let _ = r_attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
    }

    let in_url = HSTRING::from(input_path);
    let reader: IMFSourceReader = unsafe { MFCreateSourceReaderFromURL(&in_url, &r_attrs) }
        .map_err(|e| format!("打开原视频失败: {e}"))?;

    let mut video_idx: Option<u32> = None;
    let mut audio_idx: Option<u32> = None;
    for i in 0u32..8 {
        let Ok(mt) = (unsafe { reader.GetNativeMediaType(i, 0) }) else {
            break;
        };
        let Ok(major) = (unsafe { mt.GetGUID(&MF_MT_MAJOR_TYPE) }) else {
            continue;
        };
        if major == MFMediaType_Video && video_idx.is_none() {
            video_idx = Some(i);
        } else if major == MFMediaType_Audio && audio_idx.is_none() {
            audio_idx = Some(i);
        }
    }
    let v_idx = video_idx.ok_or_else(|| "原视频未找到视频轨".to_string())?;

    let native_v = unsafe { reader.GetNativeMediaType(v_idx, 0) }
        .map_err(|e| format!("读取原视频格式失败: {e}"))?;
    let packed_size =
        unsafe { native_v.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(pack_u64(1920, 1080));
    let src_w = ((packed_size >> 32) as u32).max(2);
    let src_h = ((packed_size & 0xFFFF_FFFF) as u32).max(2);
    let packed_fps = unsafe { native_v.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(pack_u64(60, 1));
    let fps_num = (packed_fps >> 32) as u32;
    let fps_den = ((packed_fps & 0xFFFF_FFFF) as u32).max(1);
    let raw_fps = if fps_num > 0 {
        (fps_num as f64 / fps_den as f64).round() as u32
    } else {
        60
    };
    let eff_fps = raw_fps.clamp(24, 60);

    // Budget bitrate across the combined duration of ALL stitched segments
    let total_dur: f64 = segments.iter().map(|(s, e)| (e - s).max(0.2)).sum::<f64>().max(1.0);
    let audio_bps: u32 = if audio_idx.is_some() { 128_000 } else { 0 };
    let total_budget_bps = (target_max_mb * 0.90 * 8.0 * 1024.0 * 1024.0) / total_dur;
    let video_bps = ((total_budget_bps - audio_bps as f64).clamp(450_000.0, 12_000_000.0)) as u32;

    let (max_w, max_h) = if video_bps < 2_500_000 {
        (1280u32, 720u32)
    } else {
        (1920u32, 1080u32)
    };
    let scale = (max_w as f64 / src_w as f64)
        .min(max_h as f64 / src_h as f64)
        .min(1.0);
    let out_w = (((src_w as f64 * scale) as u32) & !1).max(2);
    let out_h = (((src_h as f64 * scale) as u32) & !1).max(2);

    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        let _ = reader.SetStreamSelection(v_idx, true);
    }
    let dec_v: IMFMediaType =
        unsafe { MFCreateMediaType() }.map_err(|e| format!("创建视频解码类型失败: {e}"))?;
    unsafe {
        dec_v
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| e.to_string())?;
        dec_v
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| e.to_string())?;
        reader
            .SetCurrentMediaType(v_idx, None, &dec_v)
            .map_err(|e| format!("配置 RGB32 解码失败: {e}"))?;
    }
    let actual_v_in = unsafe { reader.GetCurrentMediaType(v_idx) }
        .map_err(|e| format!("读取解码视频格式失败: {e}"))?;
    let dec_packed_size =
        unsafe { actual_v_in.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(pack_u64(src_w, src_h));
    let dec_w = ((dec_packed_size >> 32) as u32).max(2);
    let dec_h = ((dec_packed_size & 0xFFFF_FFFF) as u32).max(2);
    let dec_default_stride = unsafe { actual_v_in.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .map(|v| v as i32)
        .unwrap_or((dec_w * 4) as i32);
    let writer_v_in = build_rgb32_writer_input_type(out_w, out_h, eff_fps)?;

    let mut enabled_a_idx = None;
    let mut actual_a_in: Option<IMFMediaType> = None;
    if let Some(a_idx) = audio_idx {
        if let Ok(pcm) = unsafe { MFCreateMediaType() } {
            let block_align: u32 = 4;
            let ok = unsafe {
                pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                    && pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).is_ok()
                    && pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align).is_ok()
                    && pcm
                        .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * block_align)
                        .is_ok()
                    && reader.SetStreamSelection(a_idx, true).is_ok()
                    && reader.SetCurrentMediaType(a_idx, None, &pcm).is_ok()
            };
            if ok {
                enabled_a_idx = Some(a_idx);
                actual_a_in = unsafe { reader.GetCurrentMediaType(a_idx) }.ok();
            }
        }
    }

    let mut w_attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut w_attrs, 1) }.map_err(|e| e.to_string())?;
    let w_attrs = w_attrs.ok_or_else(|| "SinkWriter 属性为空".to_string())?;
    unsafe {
        let _ = w_attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
    }

    let out_url = HSTRING::from(output_path);
    let writer: IMFSinkWriter = unsafe { MFCreateSinkWriterFromURL(&out_url, None, &w_attrs) }
        .map_err(|e| format!("创建压缩拼接 MP4 失败: {e}"))?;

    let out_v: IMFMediaType =
        unsafe { MFCreateMediaType() }.map_err(|e| format!("创建输出视频格式失败: {e}"))?;
    let gop_frames = eff_fps.saturating_mul(2).max(24);
    unsafe {
        out_v.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
        out_v.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(|e| e.to_string())?;
        out_v.SetUINT32(&MF_MT_AVG_BITRATE, video_bps).map_err(|e| e.to_string())?;
        out_v
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| e.to_string())?;
        out_v
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(out_w, out_h))
            .map_err(|e| e.to_string())?;
        out_v
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(eff_fps, 1))
            .map_err(|e| e.to_string())?;
        out_v
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
            .map_err(|e| e.to_string())?;
        let _ = out_v.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        let _ = out_v.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
        let _ = out_v.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
        let _ = out_v.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
        let _ = out_v.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, gop_frames);
        let _ = out_v.SetUINT32(&MF_MT_MPEG2_PROFILE, 100);
    }
    let out_v_idx =
        unsafe { writer.AddStream(&out_v) }.map_err(|e| format!("添加压缩视频流失败: {e}"))?;

    let max_bps = video_bps.saturating_mul(110) / 100;
    let buf_bytes = (video_bps / 8).max(128_000);
    let mut enc_params: Option<IMFAttributes> = None;
    if unsafe { MFCreateAttributes(&mut enc_params, 5) }.is_ok() {
        if let Some(ref ep) = enc_params {
            unsafe {
                let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE, 2);
                let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_MEAN_BITRATE, video_bps);
                let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_MAX_BITRATE, max_bps);
                let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_BUFFER_SIZE, buf_bytes);
                let _ = ep.SetUINT32(&CODECAPI_AVENC_MPV_GOP_SIZE, gop_frames);
            }
        }
    }
    unsafe { writer.SetInputMediaType(out_v_idx, &writer_v_in, enc_params.as_ref()) }
        .map_err(|e| format!("绑定压缩视频输入失败: {e}"))?;

    let mut out_a_idx: Option<u32> = None;
    if let Some(ref a_in) = actual_a_in {
        if let Ok(out_a) = unsafe { MFCreateMediaType() } {
            let ok = unsafe {
                out_a.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                    && out_a.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).is_ok()
                    && out_a.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).is_ok()
                    && out_a.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).is_ok()
                    && out_a.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).is_ok()
                    && out_a.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000).is_ok()
            };
            if ok {
                if let Ok(idx) = unsafe { writer.AddStream(&out_a) } {
                    if unsafe { writer.SetInputMediaType(idx, a_in, None) }.is_ok() {
                        out_a_idx = Some(idx);
                    }
                }
            }
        }
    }

    unsafe { writer.BeginWriting() }.map_err(|e| format!("BeginWriting 失败: {e}"))?;

    let mut timeline_offset_hns: i64 = 0;
    let mut last_v_ts: i64 = -1;
    let mut last_a_ts: i64 = -1;
    let mut total_wrote_video = 0u64;
    let gain = audio_gain.clamp(0.0, 2.0);

    for &(start_sec, end_sec) in segments {
        let start_hns = (start_sec.max(0.0) * 10_000_000.0) as i64;
        let end_hns = (end_sec * 10_000_000.0) as i64;
        let _ = unsafe { reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32) };
        let pos_prop = PROPVARIANT::from(start_hns);
        let _ = unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &pos_prop) };

        let mut seg_max_rel_end: i64 = 0;
        let mut video_done = false;
        let mut audio_done = out_a_idx.is_none() || enabled_a_idx.is_none();

        // Prime video explicitly first so GOP pre-roll skipping never drops audio at `start_hns`.
        let mut seg_v_origin = start_hns;
        let mut v_last_raw_ts = start_hns;
        let mut primed_v = false;
        loop {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            unsafe {
                reader.ReadSample(
                    v_idx,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("压缩拼接读取视频失败: {e}"))?;
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                video_done = true;
                break;
            }
            let Some(sample) = sample_opt else { continue };
            if ts < start_hns {
                continue;
            }
            seg_v_origin = ts;
            v_last_raw_ts = ts;
            let dur_hns = clamp_sample_dur(unsafe { sample.GetSampleDuration() }.unwrap_or(0), true);
            let mut out_ts = timeline_offset_hns;
            if out_ts <= last_v_ts {
                out_ts = last_v_ts + 1;
            }
            last_v_ts = out_ts;
            seg_max_rel_end = seg_max_rel_end.max(dur_hns);
            let packed = repack_rgb32_sample(
                &sample,
                dec_w,
                dec_h,
                dec_default_stride,
                out_w,
                out_h,
                out_ts,
                dur_hns,
            )?;
            unsafe {
                writer
                    .WriteSample(out_v_idx, &packed)
                    .map_err(|e| format!("写入压缩拼接视频帧失败: {e}"))?;
            }
            total_wrote_video += 1;
            primed_v = true;
            break;
        }
        if !primed_v {
            continue;
        }

        // Prime audio explicitly to match `seg_v_origin` within half an AAC frame.
        let mut seg_a_origin = seg_v_origin;
        let mut a_last_raw_ts = seg_v_origin;
        if let (Some(a_idx), Some(out_a)) = (enabled_a_idx, out_a_idx) {
            loop {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample_opt: Option<IMFSample> = None;
                unsafe {
                    reader.ReadSample(
                        a_idx,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample_opt),
                    )
                }
                .map_err(|e| format!("压缩拼接读取音频失败: {e}"))?;
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                    audio_done = true;
                    break;
                }
                let Some(sample) = sample_opt else { continue };
                if ts < seg_v_origin - 106_667 {
                    continue;
                }
                seg_a_origin = ts;
                a_last_raw_ts = ts;
                let dur_hns = clamp_sample_dur(unsafe { sample.GetSampleDuration() }.unwrap_or(0), false);
                let mut out_ts = timeline_offset_hns;
                if out_ts <= last_a_ts {
                    out_ts = last_a_ts + 1;
                }
                last_a_ts = out_ts;
                if let Ok(clean_audio) = clone_clean_pcm_audio_sample(&sample, out_ts, dur_hns, gain) {
                    unsafe {
                        let _ = writer.WriteSample(out_a, &clean_audio);
                    }
                }
                break;
            }
        }

        // Interleaved pull loop for the rest of this segment
        loop {
            if video_done && audio_done {
                break;
            }
            let pull_video = !video_done && (audio_done || v_last_raw_ts <= a_last_raw_ts);
            if pull_video {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample_opt: Option<IMFSample> = None;
                unsafe {
                    reader.ReadSample(
                        v_idx,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample_opt),
                    )
                }
                .map_err(|e| format!("压缩拼接读取视频失败: {e}"))?;
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                    video_done = true;
                    continue;
                }
                let Some(sample) = sample_opt else { continue };
                v_last_raw_ts = ts;
                let rel_ts = (ts - seg_v_origin).max(0);
                let dur_hns = clamp_sample_dur(unsafe { sample.GetSampleDuration() }.unwrap_or(0), true);
                let mut out_ts = timeline_offset_hns + rel_ts;
                if out_ts <= last_v_ts {
                    out_ts = last_v_ts + 1;
                }
                last_v_ts = out_ts;
                if rel_ts + dur_hns > seg_max_rel_end {
                    seg_max_rel_end = rel_ts + dur_hns;
                }
                let packed = repack_rgb32_sample(
                    &sample,
                    dec_w,
                    dec_h,
                    dec_default_stride,
                    out_w,
                    out_h,
                    out_ts,
                    dur_hns,
                )?;
                unsafe {
                    writer
                        .WriteSample(out_v_idx, &packed)
                        .map_err(|e| format!("写入压缩拼接视频帧失败: {e}"))?;
                }
                total_wrote_video += 1;
            } else if let (Some(a_idx), Some(out_a)) = (enabled_a_idx, out_a_idx) {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample_opt: Option<IMFSample> = None;
                unsafe {
                    reader.ReadSample(
                        a_idx,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample_opt),
                    )
                }
                .map_err(|e| format!("压缩拼接读取音频失败: {e}"))?;
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 || ts > end_hns {
                    audio_done = true;
                    continue;
                }
                let Some(sample) = sample_opt else { continue };
                a_last_raw_ts = ts;
                let rel_ts = (ts - seg_a_origin).max(0);
                let dur_hns = clamp_sample_dur(unsafe { sample.GetSampleDuration() }.unwrap_or(0), false);
                let mut out_ts = timeline_offset_hns + rel_ts;
                if out_ts <= last_a_ts {
                    out_ts = last_a_ts + 1;
                }
                last_a_ts = out_ts;
                if let Ok(clean_audio) = clone_clean_pcm_audio_sample(&sample, out_ts, dur_hns, gain) {
                    unsafe {
                        let _ = writer.WriteSample(out_a, &clean_audio);
                    }
                }
            } else {
                audio_done = true;
            }
        }

        if seg_max_rel_end > 0 {
            timeline_offset_hns += seg_max_rel_end;
        }
    }

    if total_wrote_video == 0 {
        return Err("拼接区间内未提取到有效视频帧".into());
    }
    unsafe { writer.Finalize() }.map_err(|e| format!("封装压缩拼接 MP4 失败: {e}"))?;
    Ok(())
}

/// Construct a strictly packed, top-down RGB32 input media type for `IMFSinkWriter`.
fn build_rgb32_writer_input_type(
    out_w: u32,
    out_h: u32,
    eff_fps: u32,
) -> Result<IMFMediaType, String> {
    let mt: IMFMediaType =
        unsafe { MFCreateMediaType() }.map_err(|e| format!("创建编码输入视频格式失败: {e}"))?;
    unsafe {
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| e.to_string())?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| e.to_string())?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| e.to_string())?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(out_w, out_h))
            .map_err(|e| e.to_string())?;
        mt.SetUINT32(&MF_MT_DEFAULT_STRIDE, out_w * 4)
            .map_err(|e| e.to_string())?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(eff_fps, 1))
            .map_err(|e| e.to_string())?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
            .map_err(|e| e.to_string())?;
        let _ = mt.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_0_255.0 as u32);
        let _ = mt.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
        let _ = mt.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_sRGB.0 as u32);
        let _ = mt.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
    }
    Ok(mt)
}

/// Repack (and bilinear-downscale when `src != out`) a decoded RGB32 `IMFSample` into a
/// tightly-packed, top-down `out_w x out_h` RGB32 `IMFSample` (`stride = out_w * 4`).
/// Completely isolates `IMFSinkWriter` from `IMFSourceReader` decoder padding/stride quirks.
#[allow(clippy::too_many_arguments)]
fn repack_rgb32_sample(
    sample: &IMFSample,
    src_w: u32,
    src_h: u32,
    default_stride: i32,
    out_w: u32,
    out_h: u32,
    out_ts: i64,
    out_dur: i64,
) -> Result<IMFSample, String> {
    let src_buf = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|e| format!("获取源视频帧缓冲失败: {e}"))?;

    let dst_bytes = (out_w * out_h * 4) as usize;
    let dst_buf = unsafe { MFCreateMemoryBuffer(dst_bytes as u32) }
        .map_err(|e| format!("分配输出帧缓冲失败: {e}"))?;

    let mut dst_ptr = std::ptr::null_mut();
    unsafe { dst_buf.Lock(&mut dst_ptr, None, None) }
        .map_err(|e| format!("锁定输出帧缓冲失败: {e}"))?;
    let dst_slice = unsafe { std::slice::from_raw_parts_mut(dst_ptr, dst_bytes) };

    if let Ok(buf2d) = src_buf.cast::<IMF2DBuffer>() {
        let mut src_scan0 = std::ptr::null_mut();
        let mut pitch = 0i32;
        if let Err(e) = unsafe { buf2d.Lock2D(&mut src_scan0, &mut pitch) } {
            let _ = unsafe { dst_buf.Unlock() };
            return Err(format!("Lock2D 失败: {e}"));
        }
        // Per MF IMF2DBuffer::Lock2D contract, `src_scan0` ALWAYS points to logical row 0
        // (even when `pitch < 0`), so row `y` is always `src_scan0.offset(y * pitch)`.
        scale_or_copy_bgra_scan0(src_scan0, pitch as isize, src_w, src_h, dst_slice, out_w, out_h);
        let _ = unsafe { buf2d.Unlock2D() };
    } else {
        let mut src_ptr = std::ptr::null_mut();
        let mut cur_len = 0u32;
        if let Err(e) = unsafe { src_buf.Lock(&mut src_ptr, None, Some(&mut cur_len)) } {
            let _ = unsafe { dst_buf.Unlock() };
            return Err(format!("Lock 源缓冲失败: {e}"));
        }
        let stride = default_stride as isize;
        let abs_stride = stride.unsigned_abs();
        let needed = abs_stride.saturating_mul(src_h as usize);
        if (cur_len as usize) >= needed && !src_ptr.is_null() {
            let scan0 = if stride < 0 {
                unsafe { src_ptr.add((src_h as usize - 1) * abs_stride) }
            } else {
                src_ptr
            };
            scale_or_copy_bgra_scan0(scan0, stride, src_w, src_h, dst_slice, out_w, out_h);
        } else {
            dst_slice.fill(0);
        }
        let _ = unsafe { src_buf.Unlock() };
    }

    let _ = unsafe { dst_buf.Unlock() };
    unsafe { dst_buf.SetCurrentLength(dst_bytes as u32) }
        .map_err(|e| format!("设置输出缓冲长度失败: {e}"))?;

    let out_sample = unsafe { MFCreateSample() }.map_err(|e| format!("创建输出样本失败: {e}"))?;
    unsafe {
        out_sample
            .AddBuffer(&dst_buf)
            .map_err(|e| format!("附加输出缓冲失败: {e}"))?;
        let _ = out_sample.SetSampleTime(out_ts);
        let _ = out_sample.SetSampleDuration(out_dur);
    }
    Ok(out_sample)
}

/// High-speed fixed-point bilinear downscale (or exact row copy when dimensions match)
/// from `scan0` (row 0 pointer) with signed row `pitch` into a tightly-packed top-down BGRA slice.
fn scale_or_copy_bgra_scan0(
    src_scan0: *const u8,
    pitch: isize,
    src_w: u32,
    src_h: u32,
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
) {
    if src_w == dst_w && src_h == dst_h {
        let row_bytes = (dst_w * 4) as usize;
        for y in 0..dst_h as isize {
            let srow = unsafe { src_scan0.offset(y * pitch) };
            let drow = &mut dst[(y as usize) * row_bytes..(y as usize + 1) * row_bytes];
            unsafe {
                std::ptr::copy_nonoverlapping(srow, drow.as_mut_ptr(), row_bytes);
            }
        }
        return;
    }

    // Precompute horizontal bilinear LUT (8-bit fixed-point weights)
    let sw_max = (src_w - 1) as usize;
    let sh_max = (src_h - 1) as isize;
    let mut x_lut: Vec<(usize, usize, u32)> = Vec::with_capacity(dst_w as usize);
    let x_scale = ((src_w as f64) / (dst_w as f64)) * 256.0;
    for dx in 0..dst_w {
        let sx_fp = ((dx as f64 + 0.5) * x_scale - 128.0).max(0.0);
        let xi = (sx_fp as usize) >> 8;
        let x0 = xi.min(sw_max);
        let x1 = (x0 + 1).min(sw_max);
        let fx = if x0 == x1 { 0 } else { (sx_fp as u32) & 0xFF };
        x_lut.push((x0 * 4, x1 * 4, fx));
    }

    let y_scale = ((src_h as f64) / (dst_h as f64)) * 256.0;
    let dst_row_bytes = (dst_w * 4) as usize;
    for dy in 0..dst_h {
        let sy_fp = ((dy as f64 + 0.5) * y_scale - 128.0).max(0.0);
        let yi = (sy_fp as isize) >> 8;
        let y0 = yi.min(sh_max);
        let y1 = (y0 + 1).min(sh_max);
        let fy = if y0 == y1 { 0 } else { (sy_fp as u32) & 0xFF };
        let ify = 256 - fy;

        let r0 = unsafe { src_scan0.offset(y0 * pitch) };
        let r1 = unsafe { src_scan0.offset(y1 * pitch) };
        let drow = &mut dst[(dy as usize) * dst_row_bytes..(dy as usize + 1) * dst_row_bytes];

        for (dx, &(ox0, ox1, fx)) in x_lut.iter().enumerate() {
            let ifx = 256 - fx;
            let w00 = ifx * ify;
            let w10 = fx * ify;
            let w01 = ifx * fy;
            let w11 = fx * fy;
            let dp = dx * 4;
            unsafe {
                let p00 = r0.add(ox0);
                let p10 = r0.add(ox1);
                let p01 = r1.add(ox0);
                let p11 = r1.add(ox1);
                drow[dp] = ((*p00 as u32 * w00
                    + *p10 as u32 * w10
                    + *p01 as u32 * w01
                    + *p11 as u32 * w11
                    + 32768)
                    >> 16) as u8;
                drow[dp + 1] = ((*p00.add(1) as u32 * w00
                    + *p10.add(1) as u32 * w10
                    + *p01.add(1) as u32 * w01
                    + *p11.add(1) as u32 * w11
                    + 32768)
                    >> 16) as u8;
                drow[dp + 2] = ((*p00.add(2) as u32 * w00
                    + *p10.add(2) as u32 * w10
                    + *p01.add(2) as u32 * w01
                    + *p11.add(2) as u32 * w11
                    + 32768)
                    >> 16) as u8;
                drow[dp + 3] = 0xFF;
            }
        }
    }
}

/// Fast LUT-based nearest downscale from logical row-0 `scan0` with signed row `pitch`
/// into a tightly-packed top-down BGRA buffer (opaque alpha `0xFF`).
fn downscale_bgra_scan0(
    src_scan0: *const u8,
    pitch: isize,
    src_w: u32,
    src_h: u32,
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
) {
    let dst_row_bytes = (dst_w * 4) as usize;
    if src_w == dst_w && src_h == dst_h {
        for dy in 0..dst_h as isize {
            let srow = unsafe { src_scan0.offset(dy * pitch) };
            let drow = &mut dst[(dy as usize) * dst_row_bytes..(dy as usize + 1) * dst_row_bytes];
            for (dx, px) in drow.chunks_exact_mut(4).enumerate() {
                let raw = unsafe { std::ptr::read_unaligned(srow.add(dx * 4) as *const u32) };
                px.copy_from_slice(&(raw | 0xFF00_0000).to_ne_bytes());
            }
        }
        return;
    }

    let mut x_lut: Vec<usize> = Vec::with_capacity(dst_w as usize);
    for dx in 0..dst_w {
        let sx = ((dx as u64 * src_w as u64) / dst_w as u64).min(src_w as u64 - 1) as usize;
        x_lut.push(sx * 4);
    }

    for dy in 0..dst_h {
        let sy = ((dy as u64 * src_h as u64) / dst_h as u64).min(src_h as u64 - 1) as isize;
        let srow = unsafe { src_scan0.offset(sy * pitch) };
        let drow = &mut dst[(dy as usize) * dst_row_bytes..(dy as usize + 1) * dst_row_bytes];
        for (px, &sx_off) in drow.chunks_exact_mut(4).zip(x_lut.iter()) {
            let raw = unsafe { std::ptr::read_unaligned(srow.add(sx_off) as *const u32) };
            px.copy_from_slice(&(raw | 0xFF00_0000).to_ne_bytes());
        }
    }
}

/// Extract a high-precision 100ms-resolution logarithmic (dB) audio waveform (`0.0..=1.0`)
/// using audio-only Media Foundation decoding (video stream disabled for speed).
/// Runs at below-normal priority and honors `cancel` so switching/closing a large 4GB clip
/// immediately stops disk scanning instead of competing with preview seeking.
pub fn extract_audio_waveform_cancellable(input_path: &str, cancel: &AtomicBool) -> Vec<f32> {
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }
    let cache_path = format!("{input_path}.wave3.bin");
    if let Ok(bytes) = std::fs::read(&cache_path) {
        if bytes.len() >= 16 {
            return bytes.into_iter().map(|v| (v as f32) / 255.0).collect();
        }
    }

    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_err() {
        unsafe { CoUninitialize() };
        return Vec::new();
    }
    let result = extract_audio_waveform_inner(input_path, cancel);
    let _ = unsafe { MFShutdown() };
    unsafe { CoUninitialize() };

    if !result.is_empty() && !cancel.load(Ordering::Relaxed) {
        let quantized: Vec<u8> = result
            .iter()
            .map(|&v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect();
        let _ = std::fs::write(&cache_path, quantized);
    }
    result
}

#[allow(dead_code)]
pub fn extract_audio_waveform(input_path: &str, _unused_bins: usize) -> Vec<f32> {
    let never = AtomicBool::new(false);
    extract_audio_waveform_cancellable(input_path, &never)
}

fn extract_audio_waveform_inner(input_path: &str, cancel: &AtomicBool) -> Vec<f32> {
    let url = HSTRING::from(input_path);
    let Ok(reader) = (unsafe { MFCreateSourceReaderFromURL(&url, None) }) else {
        return Vec::new();
    };

    let dur_100ns = unsafe {
        reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()
            .and_then(|pv| i64::try_from(&pv).ok())
            .unwrap_or(0)
    };
    if dur_100ns <= 0 {
        return Vec::new();
    }
    let dur_sec = (dur_100ns as f64) / 10_000_000.0;
    // 10 samples/sec (100ms per point), clamped to [120, 36000] (~1 hour at 100ms precision)
    let bins = ((dur_sec * 10.0).ceil() as usize).clamp(120, 36_000);

    // Disable all streams first, then locate and enable only the first audio stream.
    let _ = unsafe { reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false) };
    let mut audio_idx: Option<u32> = None;
    for i in 0..8u32 {
        let Ok(mt) = (unsafe { reader.GetNativeMediaType(i, 0) }) else {
            break;
        };
        if let Ok(major) = unsafe { mt.GetGUID(&MF_MT_MAJOR_TYPE) } {
            if major == MFMediaType_Audio {
                audio_idx = Some(i);
                break;
            }
        }
    }
    let Some(a_idx) = audio_idx else {
        return Vec::new();
    };

    let Ok(pcm) = (unsafe { MFCreateMediaType() }) else {
        return Vec::new();
    };
    let block_align: u32 = 4;
    let setup_ok = unsafe {
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
            && pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).is_ok()
            && pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).is_ok()
            && pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).is_ok()
            && pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).is_ok()
            && pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align).is_ok()
            && pcm
                .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * block_align)
                .is_ok()
            && reader.SetStreamSelection(a_idx, true).is_ok()
            && reader.SetCurrentMediaType(a_idx, None, &pcm).is_ok()
    };
    if !setup_ok {
        return Vec::new();
    }

    let mut sum_sq = vec![0.0f64; bins];
    let mut counts = vec![0u64; bins];
    let mut peaks = vec![0.0f32; bins];
    let dur_f = dur_100ns as f64;
    let bin_per_frame = (bins as f64) / (dur_sec * 48_000.0).max(1.0);

    let mut pkt_idx: u32 = 0;
    loop {
        if (pkt_idx & 15) == 0 && cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        pkt_idx = pkt_idx.wrapping_add(1);
        let mut flags = 0u32;
        let mut ts_100ns = 0i64;
        let mut sample_opt: Option<IMFSample> = None;
        let hr = unsafe {
            reader.ReadSample(
                a_idx,
                0,
                None,
                Some(&mut flags),
                Some(&mut ts_100ns),
                Some(&mut sample_opt),
            )
        };
        if hr.is_err() || (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            break;
        }
        let Some(sample) = sample_opt else {
            continue;
        };
        let Ok(buf) = (unsafe { sample.ConvertToContiguousBuffer() }) else {
            continue;
        };
        let mut ptr = std::ptr::null_mut();
        let mut cur_len = 0u32;
        if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_err() {
            continue;
        }
        let byte_len = cur_len as usize;
        let sample_count = byte_len / 2;
        if !ptr.is_null() && sample_count > 0 {
            let pcm_slice = unsafe { std::slice::from_raw_parts(ptr as *const i16, sample_count) };
            let base_bin_f = ((ts_100ns.max(0) as f64) / dur_f) * (bins as f64);

            // Step by 4 i16 values (= 2 stereo frames) and assign each sample to its exact time bin
            let mut idx = 0usize;
            while idx < sample_count {
                let frame_idx = (idx / 2) as f64;
                let bin = ((base_bin_f + frame_idx * bin_per_frame) as usize).min(bins - 1);
                let v = (pcm_slice[idx] as f32 / 32768.0).abs();
                if v > peaks[bin] {
                    peaks[bin] = v;
                }
                sum_sq[bin] += (v as f64) * (v as f64);
                counts[bin] += 1;
                idx += 4;
            }
        }
        let _ = unsafe { buf.Unlock() };
    }

    // True logarithmic dB loudness mapping (-54 dB .. -2 dB) so quiet speech/footsteps
    // are never crushed to flat lines, while gunshots & shouts stand out sharply.
    let mut out = vec![0.0f32; bins];
    for i in 0..bins {
        let rms = if counts[i] > 0 {
            (sum_sq[i] / (counts[i] as f64)).sqrt() as f32
        } else {
            0.0
        };
        let level = (0.70 * rms + 0.30 * peaks[i]).max(1e-5);
        let db = 20.0 * level.log10(); // -100 dB .. 0 dB
        let norm = ((db + 54.0) / 52.0).clamp(0.0, 1.0);
        out[i] = norm.powf(1.25);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_export_durations_when_env_set() {
        let Ok(src) = std::env::var("VIGIL_TEST_MP4") else {
            return;
        };
        let out_dir = std::env::var("VIGIL_TEST_OUT_DIR").expect("VIGIL_TEST_OUT_DIR");
        let _ = std::fs::create_dir_all(&out_dir);

        let p_lossless = {
            let out_p = PathBuf::from(&out_dir).join("test_lossless.mp4");
            let _ = std::fs::remove_file(&out_p);
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.expect("MFStartup");
            let r = trim_inner(&src, &out_p.to_string_lossy(), 517.0, 530.1);
            let _ = unsafe { MFShutdown() };
            unsafe { CoUninitialize() };
            r.expect("trim_inner");
            out_p
        };

        let p_comp = trim_mp4_compressed(&src, Some(&out_dir), 517.0, 530.1, 10.0, 1.0)
            .expect("trim_mp4_compressed");
        let p_stitch_lossless = stitch_mp4_segments(
            &src,
            Some(&out_dir),
            &[(517.0, 521.0), (526.0, 530.1)],
            None,
            1.0,
        )
        .expect("stitch_lossless");
        let p_stitch_comp = stitch_mp4_segments(
            &src,
            Some(&out_dir),
            &[(517.0, 521.0), (526.0, 530.1)],
            Some(10.0),
            1.0,
        )
        .expect("stitch_comp");

        for p in [
            p_lossless.to_string_lossy().to_string(),
            p_comp,
            p_stitch_lossless,
            p_stitch_comp,
        ] {
            let dur = get_mp4_duration_sec(&p).expect("duration");
            println!("OUT: {p} -> mf_dur={dur:.3}s");
            assert!(dur > 5.0 && dur < 30.0, "unexpected duration {dur:.3}s for {p}");
        }
    }

    #[test]
    fn audio_timeline_alignment_pads_initial_offset_and_trims_seek_preroll() {
        // 1. Initial audio offset (+0.48s): should prepend 0.48s of silence before first packet
        let mut fifo = VecDeque::new();
        let mut queued_end = 0u64;
        let mut first = true;
        let pkt = vec![1000i16; 1024 * 2];
        push_aligned_pcm_packet(
            &mut fifo,
            &pkt,
            0.480,
            0.0,
            &mut queued_end,
            &mut first,
            48_000,
            2,
        );
        assert!(!first);
        let expected_pad = (0.480f64 * 48_000.0).round() as u64;
        assert_eq!(queued_end, expected_pad + 1024);
        assert_eq!(fifo.len(), (expected_pad as usize + 1024) * 2);
        assert_eq!(fifo[0], 0);
        assert_eq!(fifo[(expected_pad as usize) * 2], 1000);

        // 2. Seek pre-roll: packet starts at 29.990s while seek target is 30.000s -> trim 480 frames
        fifo.clear();
        queued_end = 0;
        first = true;
        push_aligned_pcm_packet(
            &mut fifo,
            &pkt,
            29.990,
            30.000,
            &mut queued_end,
            &mut first,
            48_000,
            2,
        );
        assert!(!first);
        assert_eq!(queued_end, 1024 - 480);
        assert_eq!(fifo.len(), (1024 - 480) * 2);
    }

    #[test]
    fn preview_soft_limiter_prevents_hard_clipping_above_full_scale() {
        assert_eq!(soft_limit_preview_sample(15_000.0), 15_000);
        assert_eq!(soft_limit_preview_sample(-15_000.0), -15_000);
        let loud = soft_limit_preview_sample(45_000.0);
        assert!(loud > 30_000 && loud < 32_767, "expected soft limit, got {loud}");
        let louder = soft_limit_preview_sample(90_000.0);
        assert!(louder > loud, "monotonic soft limit failed: {loud} -> {louder}");
    }

    #[test]
    fn verify_preview_player_zero_underruns_when_env_set() {
        let Ok(src) = std::env::var("VIGIL_DIAG_MP4") else {
            return;
        };
        let src_for_dur = src.clone();
        // 1. Play from 0.0s (exercises initial audio offset silence padding, e.g. +0.48s)
        let player = PreviewPlayer::open(src, 1280, 0.0);
        player.set_playing(true);
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(900) {
            let _ = player.take_latest_frame();
            thread::sleep(Duration::from_millis(8));
        }

        // 2. Pause -> Seek to 30.0s -> Play for 2.5s
        player.set_playing(false);
        thread::sleep(Duration::from_millis(40));
        player.seek(30.0, false);
        player.set_playing(true);

        let start = Instant::now();
        let mut frames_received = 0u32;
        let mut first_sec: Option<f64> = None;
        let mut last_sec: f64 = 0.0;
        let mut non_black_pixels = 0usize;
        while start.elapsed() < Duration::from_millis(2500) {
            if let Some((sec, frame)) = player.take_latest_frame() {
                if first_sec.is_none() && sec >= 29.0 {
                    first_sec = Some(sec);
                    non_black_pixels = frame
                        .bgra
                        .chunks_exact(4)
                        .step_by(97)
                        .filter(|p| p[0] > 5 || p[1] > 5 || p[2] > 5)
                        .count();
                }
                last_sec = sec;
                frames_received += 1;
            }
            thread::sleep(Duration::from_millis(4));
        }

        // 3. Deep seek toward the back (simulating clicking a late highlight or dragging slider to the end)
        let dur_sec = get_mp4_duration_sec(&src_for_dur).unwrap_or(120.0);
        let deep_target = (dur_sec * 0.90).max(60.0).min((dur_sec - 5.0).max(1.0));
        let t_seek_call = Instant::now();
        player.seek(deep_target, false);
        let seek_call_ms = t_seek_call.elapsed().as_secs_f64() * 1000.0;
        assert!(
            seek_call_ms < 5.0,
            "PreviewPlayer::seek blocked caller thread for {seek_call_ms:.2}ms"
        );

        let s3 = Instant::now();
        let mut sec_after_live_seek = 0.0f64;
        let mut first_deep_frame_ms = None;
        while s3.elapsed() < Duration::from_millis(1200) {
            if let Some((sec, _)) = player.take_latest_frame() {
                if sec >= deep_target - 5.0 && first_deep_frame_ms.is_none() {
                    first_deep_frame_ms = Some(s3.elapsed().as_secs_f64() * 1000.0);
                }
                sec_after_live_seek = sec;
            }
            thread::sleep(Duration::from_millis(4));
        }

        let underruns = player.shared.audio_underruns.load(Ordering::Relaxed);
        let min_pad = player.shared.audio_min_pad_frames.load(Ordering::Relaxed);
        let max_pad = player.shared.audio_max_pad_frames.load(Ordering::Relaxed);
        let writes = player.shared.audio_writes.load(Ordering::Relaxed);
        let clk_sec = player
            .shared
            .audio_clock
            .lock()
            .map(|c| c.sec)
            .unwrap_or(0.0);

        // Verify non-blocking Drop (must never freeze UI thread on Back / Esc / clip switch)
        let t_drop = Instant::now();
        drop(player);
        let drop_ms = t_drop.elapsed().as_secs_f64() * 1000.0;

        println!(
            "Decoupled PreviewPlayer stats: seg2 frames_rx={frames_received} ({:.1}fps), seg2={:.3}..{:.3}s, deep_target={:.1}s, first_deep_frame={:?}ms, seg3_video={:.3}s, seg3_audio_clk={:.3}s, av_delta={:.1}ms, seek_call={:.2}ms, drop={:.2}ms, non_black={non_black_pixels}",
            frames_received as f64 / 2.5,
            first_sec.unwrap_or(0.0),
            last_sec,
            deep_target,
            first_deep_frame_ms.map(|v| v.round()),
            sec_after_live_seek,
            clk_sec,
            (sec_after_live_seek - clk_sec).abs() * 1000.0,
            seek_call_ms,
            drop_ms
        );
        println!(
            "WASAPI health: writes={writes}, underruns={underruns}, min_pad={min_pad} ({:.1}ms), max_pad={max_pad} ({:.1}ms)",
            if min_pad == u32::MAX { 0.0 } else { min_pad as f64 / 48.0 },
            max_pad as f64 / 48.0
        );

        assert!(
            drop_ms < 10.0,
            "PreviewPlayer::drop blocked caller thread for {drop_ms:.2}ms"
        );
        assert_eq!(underruns, 0, "WASAPI audio underrun occurred during preview playback!");
        assert!(writes > 80, "expected continuous WASAPI writes, got {writes}");
        assert!(
            min_pad >= 2400 && min_pad < u32::MAX,
            "WASAPI min padding dropped below 50ms: {min_pad} frames"
        );
        assert!(non_black_pixels > 100, "decoded D3D11 frame appears blank/black");
        assert!(
            (sec_after_live_seek - clk_sec).abs() < 0.15,
            "A/V sync drifted too far: video={sec_after_live_seek:.3}s audio={clk_sec:.3}s"
        );
    }

    #[test]
    #[ignore]
    fn verify_trim_export_av_sync() {
        let src = std::env::var("VIGIL_TEST_MP4")
            .unwrap_or_else(|_| r"C:\Users\29337\Videos\ClipLite\20261223_213256_EscapeFromTarkov_hevc.mp4".to_string());
        let tmp = std::env::temp_dir();
        let out_lossless = tmp.join("vigil_av_sync_test_lossless.mp4");
        let out_comp = tmp.join("vigil_av_sync_test_comp.mp4");
        let _ = std::fs::remove_file(&out_lossless);
        let _ = std::fs::remove_file(&out_comp);

        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.expect("MFStartup");
        trim_inner(&src, &out_lossless.to_string_lossy(), 1010.2, 1063.6)
            .expect("trim_inner lossless");
        trim_compressed_inner(&src, &out_comp.to_string_lossy(), 1010.2, 1020.2, 10.0, 1.0)
            .expect("trim_compressed_inner");
        let _ = unsafe { MFShutdown() };
        unsafe { CoUninitialize() };
        println!("lossless={}", out_lossless.display());
        println!("comp={}", out_comp.display());
    }
}