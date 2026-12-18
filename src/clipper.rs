use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gpui_kit::RenderImage;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMF2DBuffer, IMFAttributes, IMFMediaType, IMFSample, IMFSinkWriter, IMFSourceReader,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MAX_KEYFRAME_SPACING, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES,
    MF_MT_YUV_MATRIX, MF_PD_DURATION, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ANY_STREAM,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION, MFAudioFormat_AAC, MFAudioFormat_PCM,
    MFCreateAttributes, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSinkWriterFromURL, MFCreateSourceReaderFromURL,
    MFMediaType_Audio, MFMediaType_Video, MFNominalRange_0_255, MFNominalRange_16_235,
    MFSampleExtension_CleanPoint,
    MFShutdown, MFStartup, MFSTARTUP_NOSOCKET, MFVideoFormat_H264,
    MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709,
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
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::DROPFILES;
use windows::core::{GUID, HSTRING, Interface};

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
    let pos_prop = PROPVARIANT::from(start_hns);
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &pos_prop) }
        .map_err(|e| format!("定位裁剪起点失败: {e}"))?;

    unsafe { writer.BeginWriting() }.map_err(|e| format!("开始写入裁剪文件失败: {e}"))?;

    // Wait for the first video keyframe (CleanPoint) so the trimmed clip never opens with broken
    // P/B frames, and align audio to that exact video keyframe origin.
    let mut base_ts: Option<i64> = None;
    let mut stream_done = vec![false; stream_map.len()];
    let mut last_out_ts = vec![-1i64; stream_map.len()];
    let mut written_samples = 0u64;

    loop {
        let mut actual_stream = 0u32;
        let mut flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample_opt: Option<IMFSample> = None;

        unsafe {
            reader.ReadSample(
                MF_SOURCE_READER_ANY_STREAM.0 as u32,
                0,
                Some(&mut actual_stream),
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample_opt),
            )
        }
        .map_err(|e| format!("读取视频帧失败: {e}"))?;

        let Some(map_pos) = stream_map.iter().position(|&(r, _, _)| r == actual_stream) else {
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                break;
            }
            continue;
        };
        let (_, writer_stream, is_video) = stream_map[map_pos];

        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            stream_done[map_pos] = true;
            if stream_done.iter().all(|&d| d) {
                break;
            }
            continue;
        }
        let Some(sample) = sample_opt else {
            continue;
        };

        if timestamp > end_hns {
            stream_done[map_pos] = true;
            if stream_done.iter().all(|&d| d) {
                break;
            }
            continue;
        }

        if stream_done[map_pos] {
            continue;
        }

        let origin = match base_ts {
            Some(o) => {
                // Drop audio packets that precede the first video keyframe origin.
                if !is_video && timestamp < o {
                    continue;
                }
                o
            }
            None => {
                if !is_video {
                    continue;
                }
                let is_keyframe =
                    unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
                if !is_keyframe {
                    continue;
                }
                base_ts = Some(timestamp);
                timestamp
            }
        };

        let mut adj_ts = (timestamp - origin).max(0);
        if adj_ts <= last_out_ts[map_pos] {
            adj_ts = last_out_ts[map_pos] + 1;
        }
        last_out_ts[map_pos] = adj_ts;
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
    pub fn to_render_image(&self) -> Option<Arc<RenderImage>> {
        let img = image::RgbaImage::from_raw(self.width, self.height, self.bgra.clone())?;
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
        downscale_bgra(ptr, pitch, src_w, src_h, &mut out, dst_w, dst_h);
        let _ = unsafe { buf2d.Unlock2D() };
    } else {
        let mut ptr = std::ptr::null_mut();
        let mut cur_len = 0u32;
        unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }
            .map_err(|e| format!("Lock 缓冲失败: {e}"))?;
        let needed = (src_w * src_h * 4) as u32;
        if cur_len >= needed {
            downscale_bgra(ptr, default_stride, src_w, src_h, &mut out, dst_w, dst_h);
        }
        let _ = unsafe { buf.Unlock() };
    }

    Ok(DecodedFrame {
        width: dst_w,
        height: dst_h,
        bgra: out,
    })
}

/// Persistent single-reader hardware-accelerated preview decoder.
/// Keeps one `IMFSourceReader` open per selected clip so playback runs sequentially at ~30fps
/// without re-opening the MP4 file on every frame, and rapid slider scrubbing coalesces seeks.
pub struct PreviewPlayer {
    shared: Arc<PreviewShared>,
    handle: Option<JoinHandle<()>>,
}

struct PreviewShared {
    playing: AtomicBool,
    stop: AtomicBool,
    eof: AtomicBool,
    /// Playback volume stored as `f32::to_bits()` in `0.0..=1.5`.
    volume_bits: AtomicU32,
    /// Pending seek `(target_sec, fast_keyframe)`. Newer requests overwrite older ones.
    seek_req: Mutex<Option<(f64, bool)>>,
    wake: Condvar,
    /// Single-slot mailbox holding only the newest decoded `(timestamp_sec, frame)`.
    latest_frame: Mutex<Option<(f64, DecodedFrame)>>,
}

impl PreviewPlayer {
    pub fn open(path: String, max_w: u32, initial_volume: f32) -> Self {
        let shared = Arc::new(PreviewShared {
            playing: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            eof: AtomicBool::new(false),
            volume_bits: AtomicU32::new(initial_volume.clamp(0.0, 1.5).to_bits()),
            seek_req: Mutex::new(Some((0.0, true))),
            wake: Condvar::new(),
            latest_frame: Mutex::new(None),
        });
        let s = shared.clone();
        let handle = thread::Builder::new()
            .name("vigil-preview".into())
            .spawn(move || preview_worker(path, max_w, s))
            .ok();
        Self { shared, handle }
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared
            .volume_bits
            .store(volume.clamp(0.0, 1.5).to_bits(), Ordering::Relaxed);
    }

    pub fn seek(&self, sec: f64, fast_keyframe: bool) {
        self.shared.eof.store(false, Ordering::Release);
        if let Ok(mut g) = self.shared.seek_req.lock() {
            *g = Some((sec.max(0.0), fast_keyframe));
            self.shared.wake.notify_all();
        }
    }

    pub fn set_playing(&self, playing: bool) {
        if playing {
            self.shared.eof.store(false, Ordering::Release);
        }
        self.shared.playing.store(playing, Ordering::Release);
        self.shared.wake.notify_all();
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
        self.shared.playing.store(false, Ordering::Release);
        self.shared.wake.notify_all();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Lightweight WASAPI 48kHz stereo 16-bit PCM speaker output for synchronized clip preview audio.
struct WasapiPreviewAudio {
    client: IAudioClient,
    render: IAudioRenderClient,
    buffer_frames: u32,
    running: bool,
}

impl WasapiPreviewAudio {
    fn open() -> Option<Self> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.ok()?;

        let channels: u16 = 2;
        let sample_rate: u32 = 48_000;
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
        // 220ms render buffer for stutter-free playback
        unsafe {
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_200_000, 0, &format, None)
                .ok()?;
        }
        let buffer_frames = unsafe { client.GetBufferSize() }.ok()?;
        let render: IAudioRenderClient = unsafe { client.GetService() }.ok()?;
        Some(Self {
            client,
            render,
            buffer_frames,
            running: false,
        })
    }

    fn ensure_started(&mut self) {
        if !self.running {
            if unsafe { self.client.Start() }.is_ok() {
                self.running = true;
            }
        }
    }

    fn flush_stop(&mut self) {
        if self.running {
            let _ = unsafe { self.client.Stop() };
            let _ = unsafe { self.client.Reset() };
            self.running = false;
        }
    }

    fn write_pcm(
        &mut self,
        pcm_bytes: &[u8],
        shared: &PreviewShared,
    ) {
        let total_frames = pcm_bytes.len() / 4; // stereo 16-bit = 4 bytes/frame
        if total_frames == 0 {
            return;
        }
        self.ensure_started();

        let mut frame_off = 0usize;
        while frame_off < total_frames {
            if shared.stop.load(Ordering::Acquire)
                || !shared.playing.load(Ordering::Acquire)
                || shared.seek_req.lock().map(|g| g.is_some()).unwrap_or(false)
            {
                break;
            }
            let padding = unsafe { self.client.GetCurrentPadding() }.unwrap_or(self.buffer_frames);
            let avail = self.buffer_frames.saturating_sub(padding) as usize;
            if avail == 0 {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            let chunk = avail.min(total_frames - frame_off);
            let Ok(dst_ptr) = (unsafe { self.render.GetBuffer(chunk as u32) }) else {
                break;
            };
            let vol = f32::from_bits(shared.volume_bits.load(Ordering::Relaxed));
            let dst_samples =
                unsafe { std::slice::from_raw_parts_mut(dst_ptr as *mut i16, chunk * 2) };
            let src_slice = &pcm_bytes[frame_off * 4..(frame_off + chunk) * 4];
            if vol <= 0.001 {
                dst_samples.fill(0);
            } else if (vol - 1.0).abs() <= 0.005 {
                for (i, ch) in src_slice.chunks_exact(2).enumerate() {
                    dst_samples[i] = i16::from_le_bytes([ch[0], ch[1]]);
                }
            } else {
                for (i, ch) in src_slice.chunks_exact(2).enumerate() {
                    let s = i16::from_le_bytes([ch[0], ch[1]]) as f32 * vol;
                    dst_samples[i] = s.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                }
            }
            let _ = unsafe { self.render.ReleaseBuffer(chunk as u32, 0) };
            frame_off += chunk;
        }
    }
}

impl Drop for WasapiPreviewAudio {
    fn drop(&mut self) {
        self.flush_stop();
    }
}

fn open_av_preview_reader(
    path: &str,
) -> Result<(IMFSourceReader, u32, u32, i32, u32, Option<u32>), String> {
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

    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
    }

    // Resolve actual stream indices for video & optional audio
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

    // Configure optional audio stream to 48kHz stereo 16-bit PCM for WASAPI playback
    let mut enabled_audio = None;
    if let Some(a_idx) = audio_idx {
        if let Ok(pcm_type) = unsafe { MFCreateMediaType() } {
            let block_align: u32 = 4; // 2ch * 16bit
            let ok = unsafe {
                pcm_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                    && pcm_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).is_ok()
                    && pcm_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).is_ok()
                    && pcm_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).is_ok()
                    && pcm_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).is_ok()
                    && pcm_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align).is_ok()
                    && pcm_type
                        .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * block_align)
                        .is_ok()
                    && reader.SetStreamSelection(a_idx, true).is_ok()
                    && reader.SetCurrentMediaType(a_idx, None, &pcm_type).is_ok()
            };
            if ok {
                enabled_audio = Some(a_idx);
            } else {
                unsafe {
                    let _ = reader.SetStreamSelection(a_idx, false);
                }
            }
        }
    }

    let cur_type: IMFMediaType = unsafe { reader.GetCurrentMediaType(v_idx) }
        .map_err(|e| format!("读取当前视频尺寸失败: {e}"))?;
    let packed = unsafe { cur_type.GetUINT64(&MF_MT_FRAME_SIZE) }
        .map_err(|e| format!("读取分辨率失败: {e}"))?;
    let w = (packed >> 32) as u32;
    let h = (packed & 0xFFFF_FFFF) as u32;
    let stride = unsafe { cur_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .map(|v| v as i32)
        .unwrap_or((w * 4) as i32);

    Ok((reader, w.max(2), h.max(2), stride, v_idx, enabled_audio))
}

fn preview_worker(path: String, max_w: u32, shared: Arc<PreviewShared>) {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_err() {
        unsafe { CoUninitialize() };
        return;
    }

    let Ok((reader, src_w, src_h, stride, v_stream, a_stream)) = open_av_preview_reader(&path)
    else {
        let _ = unsafe { MFShutdown() };
        unsafe { CoUninitialize() };
        return;
    };

    let mut audio_out = if a_stream.is_some() {
        WasapiPreviewAudio::open()
    } else {
        None
    };

    let mut play_anchor: Option<(Instant, f64)> = None;
    let mut last_emitted_ts: f64 = -1.0;
    let mut audio_min_ts_hns: i64 = 0;

    while !shared.stop.load(Ordering::Acquire) {
        // 1. Prioritize any pending seek (coalescing rapid slider drags)
        let pending = shared.seek_req.lock().ok().and_then(|mut g| g.take());
        if let Some((target_sec, fast)) = pending {
            if let Some(ref mut ao) = audio_out {
                ao.flush_stop();
            }
            play_anchor = None;
            last_emitted_ts = -1.0;
            let target_hns = (target_sec.max(0.0) * 10_000_000.0) as i64;
            audio_min_ts_hns = target_hns.saturating_sub(800_000);
            let prop = PROPVARIANT::from(target_hns);
            let _ = unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &prop) };

            let max_reads = if fast { 4 } else { 24 };
            let mut chosen: Option<(i64, IMFSample)> = None;
            for _ in 0..max_reads {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                if shared.seek_req.lock().map(|g| g.is_some()).unwrap_or(false) {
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
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    break;
                }
                if let Some(s) = sample_opt {
                    chosen = Some((ts, s));
                    if fast || ts >= target_hns - 350_000 {
                        break;
                    }
                }
            }
            if let Some((ts, sample)) = chosen {
                audio_min_ts_hns = ts.saturating_sub(500_000);
                if let Ok(frame) = sample_to_decoded_frame(&sample, src_w, src_h, stride, max_w) {
                    let sec = (ts as f64 / 10_000_000.0).max(0.0);
                    last_emitted_ts = sec;
                    if let Ok(mut slot) = shared.latest_frame.lock() {
                        *slot = Some((sec, frame));
                    }
                }
            }
            continue;
        }

        // 2. Sequential synchronized A/V hardware playback (~30fps video + 48kHz WASAPI audio!)
        if shared.playing.load(Ordering::Acquire) {
            let read_stream = if a_stream.is_some() && audio_out.is_some() {
                MF_SOURCE_READER_ANY_STREAM.0 as u32
            } else {
                v_stream
            };
            let mut actual_stream = 0u32;
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            let read_ok = unsafe {
                reader.ReadSample(
                    read_stream,
                    0,
                    Some(&mut actual_stream),
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                )
            }
            .is_ok();

            if !read_ok {
                shared.playing.store(false, Ordering::Release);
                shared.eof.store(true, Ordering::Release);
                if let Some(ref mut ao) = audio_out {
                    ao.flush_stop();
                }
                play_anchor = None;
                continue;
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                if actual_stream == v_stream || read_stream == v_stream {
                    shared.playing.store(false, Ordering::Release);
                    shared.eof.store(true, Ordering::Release);
                    if let Some(ref mut ao) = audio_out {
                        ao.flush_stop();
                    }
                    play_anchor = None;
                }
                continue;
            }

            if Some(actual_stream) == a_stream {
                if ts >= audio_min_ts_hns {
                    if let (Some(sample), Some(ao)) = (sample_opt, audio_out.as_mut()) {
                        if let Ok(buf) = unsafe { sample.ConvertToContiguousBuffer() } {
                            let mut ptr = std::ptr::null_mut();
                            let mut cur_len = 0u32;
                            if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_ok() {
                                if !ptr.is_null() && cur_len > 0 {
                                    let bytes = unsafe {
                                        std::slice::from_raw_parts(ptr, cur_len as usize)
                                    };
                                    ao.write_pcm(bytes, &shared);
                                }
                                let _ = unsafe { buf.Unlock() };
                            }
                        }
                    }
                }
                continue;
            }

            if actual_stream == v_stream {
                if let Some(sample) = sample_opt {
                    let sec = (ts as f64 / 10_000_000.0).max(0.0);
                    // Allow full 60fps smooth playback (only decimate >75fps sources)
                    if last_emitted_ts >= 0.0
                        && (sec - last_emitted_ts) < 0.013
                        && sec > last_emitted_ts
                    {
                        continue;
                    }

                    let (anchor_wall, anchor_sec) =
                        *play_anchor.get_or_insert((Instant::now(), sec));
                    let target_elapsed = (sec - anchor_sec).max(0.0);
                    let actual_elapsed = anchor_wall.elapsed().as_secs_f64();
                    if target_elapsed > actual_elapsed + 0.002 {
                        let remain_s = (target_elapsed - actual_elapsed).min(0.060);
                        // Coarse wait leaves 2ms margin so Windows 15.6ms timer won't overshoot 60fps
                        let coarse_ms = ((remain_s - 0.002) * 1000.0).max(0.0) as u64;
                        if coarse_ms >= 2 {
                            if let Ok(g) = shared.seek_req.lock() {
                                if g.is_none() {
                                    let _ = shared
                                        .wake
                                        .wait_timeout(g, Duration::from_millis(coarse_ms));
                                }
                            }
                        }
                        // Fine align remaining sub-2ms without busy-looping on long waits
                        while anchor_wall.elapsed().as_secs_f64() + 0.0005 < target_elapsed
                            && shared.playing.load(Ordering::Acquire)
                            && !shared.stop.load(Ordering::Acquire)
                        {
                            std::thread::yield_now();
                        }
                    } else if actual_elapsed > target_elapsed + 0.30 {
                        play_anchor = Some((Instant::now(), sec));
                    }

                    if !shared.playing.load(Ordering::Acquire)
                        || shared.stop.load(Ordering::Acquire)
                        || shared.seek_req.lock().map(|g| g.is_some()).unwrap_or(false)
                    {
                        continue;
                    }

                    if let Ok(frame) =
                        sample_to_decoded_frame(&sample, src_w, src_h, stride, max_w)
                    {
                        last_emitted_ts = sec;
                        if let Ok(mut slot) = shared.latest_frame.lock() {
                            *slot = Some((sec, frame));
                        }
                    }
                }
            }
            continue;
        }

        // 3. Idle: flush audio immediately and sleep with 0% CPU until seek, play, or stop
        if let Some(ref mut ao) = audio_out {
            ao.flush_stop();
        }
        play_anchor = None;
        if let Ok(g) = shared.seek_req.lock() {
            if g.is_none()
                && !shared.playing.load(Ordering::Acquire)
                && !shared.stop.load(Ordering::Acquire)
            {
                let _ = shared.wake.wait_timeout(g, Duration::from_millis(200));
            }
        }
    }

    drop(audio_out);
    drop(reader);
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

    let mut base_ts: Option<i64> = None;
    let mut last_v_ts: i64 = -1;
    let mut last_a_ts: i64 = -1;
    let mut video_done = false;
    let mut audio_done = out_a_idx.is_none();
    let mut wrote_any_video = false;
    let gain = audio_gain.clamp(0.0, 2.0);

    loop {
        if video_done && audio_done {
            break;
        }
        let mut actual_stream = 0u32;
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample_opt: Option<IMFSample> = None;
        unsafe {
            reader.ReadSample(
                MF_SOURCE_READER_ANY_STREAM.0 as u32,
                0,
                Some(&mut actual_stream),
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample_opt),
            )
        }
        .map_err(|e| format!("压缩读取样本失败: {e}"))?;

        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            if actual_stream == v_idx {
                video_done = true;
            } else if Some(actual_stream) == enabled_a_idx {
                audio_done = true;
            } else {
                break;
            }
            continue;
        }

        let Some(sample) = sample_opt else {
            continue;
        };

        if actual_stream == v_idx {
            if video_done || ts < start_hns {
                continue;
            }
            if ts > end_hns {
                video_done = true;
                continue;
            }
            let base = *base_ts.get_or_insert(ts);
            let mut shifted = (ts - base).max(0);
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
            wrote_any_video = true;
        } else if Some(actual_stream) == enabled_a_idx {
            let Some(out_a) = out_a_idx else { continue };
            if audio_done || ts < start_hns {
                continue;
            }
            if ts > end_hns {
                audio_done = true;
                continue;
            }
            let Some(base) = base_ts else {
                continue;
            };
            let mut shifted = (ts - base).max(0);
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
        }
    }

    if !wrote_any_video {
        return Err("所选时间段内未能提取到有效视频帧，请调整起止时间".into());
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
        None => stitch_lossless_inner(input_path, &out_str, &valid),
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

    for &(start_sec, end_sec) in segments {
        let start_hns = (start_sec.max(0.0) * 10_000_000.0) as i64;
        let end_hns = (end_sec * 10_000_000.0) as i64;
        let _ = unsafe { reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32) };
        let pos_prop = PROPVARIANT::from(start_hns);
        let _ = unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &pos_prop) };

        let mut seg_base_ts: Option<i64> = None;
        let mut seg_max_rel_end: i64 = 0;
        let mut stream_done: Vec<bool> = vec![false; stream_map.len()];
        let has_video = stream_map.iter().any(|(_, _, is_v)| *is_v);
        for (slot, &(_, _, is_v)) in stream_map.iter().enumerate() {
            if !is_v {
                next_audio_ts[slot] = timeline_offset_hns.max(last_out_ts[slot] + 1);
            }
        }

        loop {
            if stream_done.iter().all(|&d| d) {
                break;
            }
            let mut actual_stream = 0u32;
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            unsafe {
                reader.ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut actual_stream),
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("读取拼接片段失败: {e}"))?;

            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                if let Some(slot) = stream_map.iter().position(|(i, _, _)| *i == actual_stream) {
                    stream_done[slot] = true;
                } else {
                    break;
                }
                continue;
            }

            let Some(sample) = sample_opt else {
                continue;
            };
            let Some(slot) = stream_map.iter().position(|(i, _, _)| *i == actual_stream) else {
                continue;
            };
            let (_, out_idx, is_video) = stream_map[slot];
            if stream_done[slot] {
                continue;
            }
            if ts > end_hns {
                stream_done[slot] = true;
                continue;
            }

            let base = if let Some(b) = seg_base_ts {
                b
            } else if has_video {
                if !is_video {
                    continue;
                }
                let is_key = unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }
                    .map(|v| v != 0)
                    .unwrap_or(false);
                if !is_key {
                    continue;
                }
                seg_base_ts = Some(ts);
                ts
            } else {
                seg_base_ts = Some(ts);
                ts
            };

            if ts < base {
                continue;
            }
            let rel_ts = ts - base;
            // Clamp per-sample duration strictly so MP4 muxer never inherits multi-minute
            // inter-segment gaps into the audio/video stts table!
            let raw_dur = unsafe { sample.GetSampleDuration() }.unwrap_or(0);
            let dur_hns = if is_video {
                if raw_dur > 0 && raw_dur <= 1_000_000 {
                    raw_dur
                } else {
                    166_667
                }
            } else if raw_dur > 0 && raw_dur <= 1_000_000 {
                raw_dur
            } else {
                213_333 // 1024 / 48000s standard AAC frame
            };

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
                // Keep audio timestamps tightly contiguous across stitched segments so
                // stts/mdhd duration matches the video timeline exactly (no 400s phantom gaps).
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

        let mut seg_base_ts: Option<i64> = None;
        let mut seg_max_rel_end: i64 = 0;
        let mut video_done = false;
        let mut audio_done = out_a_idx.is_none();

        loop {
            if video_done && audio_done {
                break;
            }
            let mut actual_stream = 0u32;
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            unsafe {
                reader.ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut actual_stream),
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                )
            }
            .map_err(|e| format!("压缩拼接读取样本失败: {e}"))?;

            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                if actual_stream == v_idx {
                    video_done = true;
                } else if Some(actual_stream) == enabled_a_idx {
                    audio_done = true;
                } else {
                    break;
                }
                continue;
            }
            let Some(sample) = sample_opt else {
                continue;
            };

            if actual_stream == v_idx {
                if video_done || ts < start_hns {
                    continue;
                }
                if ts > end_hns {
                    video_done = true;
                    continue;
                }
                let base = *seg_base_ts.get_or_insert(ts);
                let rel_ts = (ts - base).max(0);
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
            } else if Some(actual_stream) == enabled_a_idx {
                let Some(out_a) = out_a_idx else { continue };
                if audio_done || ts < start_hns {
                    continue;
                }
                if ts > end_hns {
                    audio_done = true;
                    continue;
                }
                let Some(base) = seg_base_ts else {
                    continue;
                };
                let rel_ts = (ts - base).max(0);
                let raw_dur = unsafe { sample.GetSampleDuration() }.unwrap_or(0);
                let dur_hns = clamp_sample_dur(raw_dur, false);
                let mut out_ts = timeline_offset_hns + rel_ts;
                if out_ts <= last_a_ts {
                    out_ts = last_a_ts + 1;
                }
                last_a_ts = out_ts;
                if rel_ts + dur_hns > seg_max_rel_end {
                    seg_max_rel_end = rel_ts + dur_hns;
                }
                if let Ok(clean_audio) = clone_clean_pcm_audio_sample(&sample, out_ts, dur_hns, gain) {
                    unsafe {
                        let _ = writer.WriteSample(out_a, &clean_audio);
                    }
                }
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

fn downscale_bgra(
    src_ptr: *const u8,
    pitch: i32,
    src_w: u32,
    src_h: u32,
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
) {
    let abs_pitch = pitch.unsigned_abs() as isize;
    let bottom_up = pitch < 0;

    for dy in 0..dst_h {
        let sy = ((dy as u64 * src_h as u64) / dst_h as u64).min(src_h as u64 - 1) as isize;
        let row_ptr = unsafe {
            if bottom_up {
                src_ptr.offset((src_h as isize - 1 - sy) * abs_pitch)
            } else {
                src_ptr.offset(sy * abs_pitch)
            }
        };
        let dst_row_off = (dy * dst_w * 4) as usize;
        for dx in 0..dst_w {
            let sx = ((dx as u64 * src_w as u64) / dst_w as u64).min(src_w as u64 - 1) as isize;
            let sp = unsafe { row_ptr.offset(sx * 4) };
            let dp = dst_row_off + (dx * 4) as usize;
            unsafe {
                dst[dp] = *sp;
                dst[dp + 1] = *sp.add(1);
                dst[dp + 2] = *sp.add(2);
                dst[dp + 3] = 0xFF;
            }
        }
    }
}

/// Extract a high-precision 100ms-resolution logarithmic (dB) audio waveform (`0.0..=1.0`)
/// using audio-only Media Foundation decoding (video stream disabled for speed).
/// Uses true dB scaling (-54 dB .. -1 dB) so quiet speech/footsteps remain visible while
/// gunshots/explosions spike sharply. Caches raw `u8` samples in `<mp4>.wave3.bin` (~17 KB/30m).
pub fn extract_audio_waveform(input_path: &str, _unused_bins: usize) -> Vec<f32> {
    let cache_path = format!("{input_path}.wave3.bin");
    if let Ok(bytes) = std::fs::read(&cache_path) {
        if bytes.len() >= 16 {
            return bytes.into_iter().map(|v| (v as f32) / 255.0).collect();
        }
    }

    let Ok(()) = (unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }) else {
        return Vec::new();
    };
    let result = extract_audio_waveform_inner(input_path);
    let _ = unsafe { MFShutdown() };

    if !result.is_empty() {
        let quantized: Vec<u8> = result
            .iter()
            .map(|&v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect();
        let _ = std::fs::write(&cache_path, quantized);
    }
    result
}

fn extract_audio_waveform_inner(input_path: &str) -> Vec<f32> {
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

    loop {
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
}