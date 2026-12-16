use crate::capture::audio::{AUDIO_BITS_PER_SAMPLE, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::config::VideoCodec;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMF2DBuffer, IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType,
    IMFSample, IMFSinkWriter, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MAX_KEYFRAME_SPACING, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE,
    MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SINK_WRITER_DISABLE_THROTTLING,
    MF_SINK_WRITER_D3D_MANAGER, MF_TRANSCODE_CONTAINERTYPE,
    MF_VERSION, MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes,
    MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Audio, MFMediaType_Video,
    MFNominalRange_0_255, MFNominalRange_16_235, MFShutdown, MFStartup, MFSTARTUP_NOSOCKET,
    MFTranscodeContainerType_FMPEG4, MFTranscodeContainerType_MPEG4, MFVideoFormat_ARGB32,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709,
    MFVideoTransFunc_709, MFVideoTransFunc_sRGB, MFVideoTransferMatrix_BT709,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, HSTRING, Interface};

// Standard Media Foundation CodecAPI property GUIDs (codecapi.h)
const CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE: GUID =
    GUID::from_u128(0x1c0608e9_370c_4710_8a58_cb6181c42423);
const CODECAPI_AVENC_COMMON_MEAN_BITRATE: GUID =
    GUID::from_u128(0xf7222374_2144_4815_b550_a37f8e12ee52);
const CODECAPI_AVENC_COMMON_MAX_BITRATE: GUID =
    GUID::from_u128(0x9651eae4_39b9_4ebf_85ef_d7f444ec7465);
const CODECAPI_AVENC_COMMON_BUFFER_SIZE: GUID =
    GUID::from_u128(0x0db96574_b6a4_4c8b_8106_3773de0310cd);
const CODECAPI_AVENC_COMMON_QUALITY_VS_SPEED: GUID =
    GUID::from_u128(0x98332df8_03cd_476b_89fa_3f9e442dec9f);
const CODECAPI_AVENC_MPV_GOP_SIZE: GUID =
    GUID::from_u128(0x95f31b26_95a4_41aa_9303_246a7fc6eef1);
const CODECAPI_AVENC_VIDEO_FORCE_KEY_FRAME: GUID =
    GUID::from_u128(0x398c1b98_8353_475a_9ef2_8f265d260345);
// eAVEncCommonRateControlMode_PeakConstrainedVBR = 2
const RATE_CONTROL_PEAK_CONSTRAINED_VBR: u32 = 2;

#[inline]
fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

pub struct MfMp4Encoder {
    writer: IMFSinkWriter,
    _dxgi_manager: IMFDXGIDeviceManager,
    codec_api: Option<ICodecAPI>,
    video_stream: u32,
    audio_stream: Option<u32>,
    gop_frames: u64,
    video_frame_count: u64,
    finalized: bool,
    pub active_encoder_label: String,
}

impl MfMp4Encoder {
    pub fn new(
        output_path: &str,
        d3d_device: &ID3D11Device,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        codec: &VideoCodec,
        enable_audio: bool,
    ) -> Result<Self, String> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
            .map_err(|e| format!("初始化 Media Foundation 失败: {e}"))?;

        let result = Self::init_writer(
            output_path,
            d3d_device,
            width,
            height,
            fps,
            bitrate_kbps,
            codec,
            enable_audio,
        );
        if result.is_err() {
            let _ = unsafe { MFShutdown() };
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn init_writer(
        output_path: &str,
        d3d_device: &ID3D11Device,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        codec: &VideoCodec,
        enable_audio: bool,
    ) -> Result<Self, String> {
        // Bind our WGC D3D11 device to Media Foundation for 100% GPU zero-copy encoding.
        let mut reset_token = 0u32;
        let mut dxgi_manager: Option<IMFDXGIDeviceManager> = None;
        unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_manager) }
            .map_err(|e| format!("创建 DXGI Device Manager 失败: {e}"))?;
        let dxgi_manager =
            dxgi_manager.ok_or_else(|| "DXGI Device Manager 为空".to_string())?;
        unsafe { dxgi_manager.ResetDevice(d3d_device, reset_token) }
            .map_err(|e| format!("绑定 D3D11 设备到 MF 失败: {e}"))?;

        // Use Fragmented MP4 (fMP4) for H.264 so fragment indices (moof+mdat) flush continuously
        // every GOP (crash/power-loss resilient). Note: Windows MF's FMPEG4 sink rejects HEVC on
        // many GPU MFTs at BeginWriting() with MF_E_INVALIDMEDIATYPE, so we try standard MPEG4
        // automatically whenever FMPEG4 fails, and also default HEVC straight to standard MPEG4.
        let use_fmp4 = *codec == VideoCodec::H264;
        if let Ok(enc) = Self::build_writer_inner(
            d3d_device,
            &dxgi_manager,
            output_path,
            width,
            height,
            fps,
            bitrate_kbps,
            codec,
            enable_audio,
            use_fmp4,
        ) {
            return Ok(enc);
        }

        // Remove any 0-byte stub left by a failed BeginWriting before retrying with standard MPEG4.
        let _ = std::fs::remove_file(output_path);
        if use_fmp4 {
            if let Ok(enc) = Self::build_writer_inner(
                d3d_device,
                &dxgi_manager,
                output_path,
                width,
                height,
                fps,
                bitrate_kbps,
                codec,
                enable_audio,
                false,
            ) {
                return Ok(enc);
            }
            let _ = std::fs::remove_file(output_path);
        }

        // Final fallback: if HEVC failed completely, transparently fall back to H.264
        if *codec == VideoCodec::Hevc {
            let res = Self::build_writer_inner(
                d3d_device,
                &dxgi_manager,
                output_path,
                width,
                height,
                fps,
                bitrate_kbps,
                &VideoCodec::H264,
                enable_audio,
                false,
            );
            if res.is_err() {
                let _ = std::fs::remove_file(output_path);
            }
            return res;
        }

        Self::build_writer_inner(
            d3d_device,
            &dxgi_manager,
            output_path,
            width,
            height,
            fps,
            bitrate_kbps,
            codec,
            enable_audio,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_writer_inner(
        _device: &ID3D11Device,
        dxgi_manager: &IMFDXGIDeviceManager,
        output_path: &str,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        codec: &VideoCodec,
        enable_audio: bool,
        use_fmp4: bool,
    ) -> Result<Self, String> {
        let mut attrs: Option<IMFAttributes> = None;
        unsafe { MFCreateAttributes(&mut attrs, 6) }
            .map_err(|e| format!("创建 SinkWriter 属性失败: {e}"))?;
        let attrs = attrs.ok_or_else(|| "SinkWriter 属性为空".to_string())?;
        unsafe {
            attrs
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
                .map_err(|e| format!("启用硬件编码属性失败: {e}"))?;
            // Disable MF's internal multi-stream throttling: with Per-App WASAPI audio
            // (which pauses during loading/silence), default SinkWriter throttling stalls
            // WriteSample for tens of seconds, exhausting MAX_VIDEO_IN_FLIGHT=6 and dropping
            // capture to 0 FPS. Our own MAX_VIDEO_IN_FLIGHT=6 bound prevents unbounded GPU queueing.
            let _ = attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
            attrs
                .SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, dxgi_manager)
                .map_err(|e| format!("绑定 D3D Manager 到 SinkWriter 失败: {e}"))?;
            let container = if use_fmp4 {
                &MFTranscodeContainerType_FMPEG4
            } else {
                &MFTranscodeContainerType_MPEG4
            };
            let _ = attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, container);
        }

        let url = HSTRING::from(output_path);
        let writer = unsafe { MFCreateSinkWriterFromURL(&url, None, &attrs) }
            .map_err(|e| format!("创建 MP4 SinkWriter 失败 ({output_path}): {e}"))?;

        // 1. Video Output Stream (try requested codec, fallback to H.264 if HEVC MFT missing)
        let (video_stream, active_encoder_label) = match Self::add_video_stream(
            &writer,
            width,
            height,
            fps,
            bitrate_kbps,
            codec,
        ) {
            Ok(idx) => (idx, format!("MF {} GPU 零拷贝", codec.short_name())),
            Err(err) if *codec == VideoCodec::Hevc => {
                let idx = Self::add_video_stream(
                    &writer,
                    width,
                    height,
                    fps,
                    bitrate_kbps,
                    &VideoCodec::H264,
                )
                .map_err(|e2| format!("HEVC 失败({err})，回退 H.264 也失败: {e2}"))?;
                (idx, "MF H.264 GPU 零拷贝 (回退)".to_string())
            }
            Err(err) => return Err(err),
        };

        // 2. Video Input Type (Top-down BGRA32 GPU surface from WGC)
        let video_in: IMFMediaType =
            unsafe { MFCreateMediaType() }.map_err(|e| format!("创建视频输入类型失败: {e}"))?;
        unsafe {
            video_in
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("设置视频输入 MajorType 失败: {e}"))?;
            video_in
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_ARGB32)
                .map_err(|e| format!("设置视频输入 ARGB32 失败: {e}"))?;
            video_in
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| format!("设置逐行扫描失败: {e}"))?;
            video_in
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| format!("设置输入分辨率失败: {e}"))?;
            video_in
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| format!("设置输入帧率失败: {e}"))?;
            video_in
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| format!("设置像素宽高比失败: {e}"))?;
            video_in
                .SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)
                .map_err(|e| format!("设置默认步长失败: {e}"))?;
            let _ = video_in.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_0_255.0 as u32);
            let _ = video_in.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
            let _ = video_in.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_sRGB.0 as u32);

            let gop_frames = fps.saturating_mul(2).max(1);
            let bitrate_bps = bitrate_kbps.saturating_mul(1000);
            let max_bitrate_bps = bitrate_bps.saturating_mul(115) / 100;
            let buf_bytes = (bitrate_bps / 8).max(256_000);
            let mut enc_params: Option<IMFAttributes> = None;
            if MFCreateAttributes(&mut enc_params, 6).is_ok() {
                if let Some(ref ep) = enc_params {
                    let _ = ep.SetUINT32(
                        &CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE,
                        RATE_CONTROL_PEAK_CONSTRAINED_VBR,
                    );
                    let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_MEAN_BITRATE, bitrate_bps);
                    let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_MAX_BITRATE, max_bitrate_bps);
                    let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_BUFFER_SIZE, buf_bytes);
                    let _ = ep.SetUINT32(&CODECAPI_AVENC_COMMON_QUALITY_VS_SPEED, 50);
                    let _ = ep.SetUINT32(&CODECAPI_AVENC_MPV_GOP_SIZE, gop_frames);
                }
            }
            writer
                .SetInputMediaType(video_stream, &video_in, enc_params.as_ref())
                .map_err(|e| format!("绑定视频输入格式失败: {e}"))?;
        }

        let gop_frames = fps.saturating_mul(2).max(1);
        let codec_api = Self::configure_codec_api(&writer, video_stream, bitrate_kbps, gop_frames);

        let audio_stream = if enable_audio {
            Self::add_audio_stream(&writer).ok()
        } else {
            None
        };

        if let Err(e) = unsafe { writer.BeginWriting() } {
            drop(writer);
            let _ = std::fs::remove_file(output_path);
            return Err(format!("BeginWriting 失败: {e}"));
        }

        Ok(Self {
            writer,
            _dxgi_manager: dxgi_manager.clone(),
            codec_api,
            video_stream,
            audio_stream,
            gop_frames: gop_frames as u64,
            video_frame_count: 0,
            finalized: false,
            active_encoder_label,
        })
    }

    fn configure_codec_api(
        writer: &IMFSinkWriter,
        video_stream: u32,
        bitrate_kbps: u32,
        gop_frames: u32,
    ) -> Option<ICodecAPI> {
        let mut raw_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
        let hr = unsafe {
            writer.GetServiceForStream(
                video_stream,
                &GUID::zeroed(),
                &ICodecAPI::IID,
                &mut raw_ptr,
            )
        };
        if hr.is_err() || raw_ptr.is_null() {
            return None;
        }
        let codec_api = unsafe { ICodecAPI::from_raw(raw_ptr) };
        let bitrate_bps = bitrate_kbps.saturating_mul(1000);
        let max_bitrate_bps = bitrate_bps.saturating_mul(115) / 100; // tight 1.15x peak cap
        let buf_bytes = (bitrate_bps / 8).max(256_000);

        let rc = VARIANT::from(RATE_CONTROL_PEAK_CONSTRAINED_VBR);
        let mean = VARIANT::from(bitrate_bps);
        let max = VARIANT::from(max_bitrate_bps);
        let vbv = VARIANT::from(buf_bytes);
        let qvs = VARIANT::from(50u32);
        let gop = VARIANT::from(gop_frames);
        unsafe {
            let _ = codec_api.SetValue(&CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE, &rc);
            let _ = codec_api.SetValue(&CODECAPI_AVENC_COMMON_MEAN_BITRATE, &mean);
            let _ = codec_api.SetValue(&CODECAPI_AVENC_COMMON_MAX_BITRATE, &max);
            let _ = codec_api.SetValue(&CODECAPI_AVENC_COMMON_BUFFER_SIZE, &vbv);
            let _ = codec_api.SetValue(&CODECAPI_AVENC_COMMON_QUALITY_VS_SPEED, &qvs);
            let _ = codec_api.SetValue(&CODECAPI_AVENC_MPV_GOP_SIZE, &gop);
        }
        Some(codec_api)
    }

    fn add_video_stream(
        writer: &IMFSinkWriter,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        codec: &VideoCodec,
    ) -> Result<u32, String> {
        let out_type: IMFMediaType =
            unsafe { MFCreateMediaType() }.map_err(|e| format!("创建视频输出类型失败: {e}"))?;
        let subtype = match codec {
            VideoCodec::H264 => MFVideoFormat_H264,
            VideoCodec::Hevc => MFVideoFormat_HEVC,
        };
        let bitrate_bps = bitrate_kbps.saturating_mul(1000);
        unsafe {
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("设置视频输出 MajorType 失败: {e}"))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &subtype)
                .map_err(|e| format!("设置视频编码格式失败: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)
                .map_err(|e| format!("设置码率失败: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| format!("设置逐行模式失败: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| format!("设置输出分辨率失败: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| format!("设置输出帧率失败: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| format!("设置像素比失败: {e}"))?;
            // Explicit HD BT.709 colorimetry + studio range VUI metadata (prevents gray/washed-out playback)
            let _ = out_type.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
            let _ = out_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
            let _ = out_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
            let _ = out_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
            // 2-second keyframe interval for accurate lossless trimming & fast seeking
            let _ = out_type.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, fps.saturating_mul(2));
            if *codec == VideoCodec::H264 {
                // eAVEncH264VProfile_High == 100 (enables CABAC, ~20-30% better quality/bitrate)
                let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, 100);
            }
            writer
                .AddStream(&out_type)
                .map_err(|e| format!("添加视频流失败: {e}"))
        }
    }

    fn add_audio_stream(writer: &IMFSinkWriter) -> Result<u32, String> {
        let out_type: IMFMediaType =
            unsafe { MFCreateMediaType() }.map_err(|e| format!("创建音频输出类型失败: {e}"))?;
        unsafe {
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .map_err(|e| format!("设置音频输出 MajorType 失败: {e}"))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
                .map_err(|e| format!("设置 AAC 格式失败: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AUDIO_BITS_PER_SAMPLE as u32)
                .map_err(|e| format!("设置音频位深失败: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
                .map_err(|e| format!("设置采样率失败: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS as u32)
                .map_err(|e| format!("设置声道数失败: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)
                .map_err(|e| format!("设置 AAC 码率失败: {e}"))?;
        }

        let stream_idx =
            unsafe { writer.AddStream(&out_type) }.map_err(|e| format!("添加音频流失败: {e}"))?;

        let block_align = (AUDIO_CHANNELS * (AUDIO_BITS_PER_SAMPLE / 8)) as u32;
        let in_type: IMFMediaType =
            unsafe { MFCreateMediaType() }.map_err(|e| format!("创建音频输入类型失败: {e}"))?;
        unsafe {
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .map_err(|e| format!("设置音频输入 MajorType 失败: {e}"))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                .map_err(|e| format!("设置 PCM 格式失败: {e}"))?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AUDIO_BITS_PER_SAMPLE as u32)
                .map_err(|e| format!("设置 PCM 位深失败: {e}"))?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
                .map_err(|e| format!("设置 PCM 采样率失败: {e}"))?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS as u32)
                .map_err(|e| format!("设置 PCM 声道失败: {e}"))?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)
                .map_err(|e| format!("设置 PCM 块对齐失败: {e}"))?;
            in_type
                .SetUINT32(
                    &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                    AUDIO_SAMPLE_RATE * block_align,
                )
                .map_err(|e| format!("设置 PCM 字节率失败: {e}"))?;
            writer
                .SetInputMediaType(stream_idx, &in_type, None)
                .map_err(|e| format!("绑定音频输入格式失败: {e}"))?;
        }

        Ok(stream_idx)
    }

    /// Zero-copy GPU video frame submission via MFCreateDXGISurfaceBuffer.
    pub fn write_video_texture(
        &mut self,
        texture: &ID3D11Texture2D,
        timestamp_hns: i64,
        duration_hns: i64,
    ) -> Result<(), String> {
        if self.video_frame_count > 0 && self.video_frame_count % self.gop_frames == 0 {
            if let Some(ref api) = self.codec_api {
                let force = VARIANT::from(1u32);
                unsafe {
                    let _ = api.SetValue(&CODECAPI_AVENC_VIDEO_FORCE_KEY_FRAME, &force);
                }
            }
        }
        self.video_frame_count = self.video_frame_count.saturating_add(1);

        let buf: IMFMediaBuffer =
            unsafe { MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false) }
                .map_err(|e| format!("创建 DXGI Surface Buffer 失败: {e}"))?;
        let buf2d: IMF2DBuffer = buf
            .cast()
            .map_err(|e| format!("转换 IMF2DBuffer 失败: {e}"))?;
        let len = unsafe { buf2d.GetContiguousLength() }
            .map_err(|e| format!("获取 2D Buffer 长度失败: {e}"))?;
        unsafe { buf.SetCurrentLength(len) }
            .map_err(|e| format!("设置 DXGI Buffer 长度失败: {e}"))?;

        let sample: IMFSample =
            unsafe { MFCreateSample() }.map_err(|e| format!("创建 MF Sample 失败: {e}"))?;
        unsafe {
            sample
                .AddBuffer(&buf)
                .map_err(|e| format!("添加 GPU Buffer 失败: {e}"))?;
            sample
                .SetSampleTime(timestamp_hns)
                .map_err(|e| format!("设置时间戳失败: {e}"))?;
            sample
                .SetSampleDuration(duration_hns)
                .map_err(|e| format!("设置帧时长失败: {e}"))?;
            self.writer
                .WriteSample(self.video_stream, &sample)
                .map_err(|e| format!("写入 GPU 视频帧失败: {e}"))
        }
    }

    pub fn write_audio_pcm(
        &self,
        pcm_bytes: &[u8],
        timestamp_hns: i64,
        duration_hns: i64,
    ) -> Result<(), String> {
        let Some(stream_idx) = self.audio_stream else {
            return Ok(());
        };
        if pcm_bytes.is_empty() {
            return Ok(());
        }
        let sample = create_sample_from_bytes(pcm_bytes, timestamp_hns, duration_hns)?;
        unsafe { self.writer.WriteSample(stream_idx, &sample) }
            .map_err(|e| format!("写入音频帧失败: {e}"))
    }

    pub fn finalize(&mut self) -> Result<(), String> {
        if self.finalized {
            return Ok(());
        }
        self.finalized = true;
        unsafe { self.writer.Finalize() }.map_err(|e| format!("封装 MP4 Finalize 失败: {e}"))
    }
}

impl Drop for MfMp4Encoder {
    fn drop(&mut self) {
        if !self.finalized {
            let _ = unsafe { self.writer.Finalize() };
            self.finalized = true;
        }
        let _ = unsafe { MFShutdown() };
    }
}

fn create_sample_from_bytes(
    data: &[u8],
    timestamp_hns: i64,
    duration_hns: i64,
) -> Result<IMFSample, String> {
    let buf: IMFMediaBuffer = unsafe { MFCreateMemoryBuffer(data.len() as u32) }
        .map_err(|e| format!("创建 MF Buffer 失败: {e}"))?;

    unsafe {
        let mut dst_ptr = std::ptr::null_mut();
        buf.Lock(&mut dst_ptr, None, None)
            .map_err(|e| format!("锁定 MF Buffer 失败: {e}"))?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), dst_ptr, data.len());
        buf.Unlock()
            .map_err(|e| format!("解锁 MF Buffer 失败: {e}"))?;
        buf.SetCurrentLength(data.len() as u32)
            .map_err(|e| format!("设置 Buffer 长度失败: {e}"))?;
    }

    let sample: IMFSample =
        unsafe { MFCreateSample() }.map_err(|e| format!("创建 MF Sample 失败: {e}"))?;
    unsafe {
        sample
            .AddBuffer(&buf)
            .map_err(|e| format!("添加 Buffer 到 Sample 失败: {e}"))?;
        sample
            .SetSampleTime(timestamp_hns)
            .map_err(|e| format!("设置 Sample 时间戳失败: {e}"))?;
        sample
            .SetSampleDuration(duration_hns)
            .map_err(|e| format!("设置 Sample 时长失败: {e}"))?;
    }
    Ok(sample)
}
