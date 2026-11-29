//! GPU-accelerated DXGI Desktop Duplication (with automatic GDI fallback)
//! -> D3D11 VideoProcessor (BGRA->NV12)
//! -> Windows Media Foundation Hardware H.264 MFT (NVENC) -> TCP `:7879` video server.

use crate::monitor::{MonitorRect, attach_to_input_desktop, list_monitors};
use crate::protocol::{
    VIDEO_FLAG_KEYFRAME, VIDEO_MSG_CONFIG, VIDEO_MSG_FRAME, encode_video_config_payload,
    encode_video_header,
};
use std::io::Write;
use std::mem::ManuallyDrop;
use std::net::{TcpListener, TcpStream};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_READ, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIAdapter, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFActivate, IMFDXGIDeviceManager, IMFMediaEventGenerator, IMFSample, IMFTransform,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, METransformHaveOutput, METransformNeedInput,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
    MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFMediaType_Video, MFSTARTUP_NOSOCKET, MFStartup, MFSampleExtension_CleanPoint,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Main,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::core::{Interface, VARIANT};

#[derive(Debug, Clone)]
pub struct VideoServerConfig {
    pub bind_addr: String,
    pub active_monitor: Arc<AtomicUsize>,
    pub target_fps: Arc<AtomicU32>,
    pub bitrate_bps: Arc<AtomicU32>,
}

const NV12_RING_LEN: usize = 4;

pub fn run_video_server(config: VideoServerConfig) -> Result<(), String> {
    attach_to_input_desktop();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
            .map_err(|e| format!("MFStartup failed: {e}"))?;
    }

    let listener = TcpListener::bind(&config.bind_addr)
        .map_err(|e| format!("Failed to bind video port {}: {e}", config.bind_addr))?;

    println!(
        "[PenBridge] Video server listening on {} ({} fps, {} Mbps H.264)",
        config.bind_addr,
        config.target_fps.load(Ordering::Acquire),
        config.bitrate_bps.load(Ordering::Acquire) / 1_000_000
    );

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                if let Err(e) = stream_to_client(stream, &config) {
                    eprintln!("[PenBridge] Video session ended: {e}");
                } else {
                    println!("[PenBridge] Video client disconnected.");
                }
            }
            Err(e) => {
                eprintln!("[PenBridge] Video accept error: {e}");
            }
        }
    }

    Ok(())
}

fn stream_to_client(mut stream: TcpStream, config: &VideoServerConfig) -> Result<(), String> {
    attach_to_input_desktop();
    stream
        .set_nodelay(true)
        .map_err(|e| format!("video set_nodelay failed: {e}"))?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    println!(
        "[PenBridge] Video client connected: {}",
        stream
            .peer_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "unknown".into())
    );

    let session_start = Instant::now();

    loop {
        let monitors = list_monitors()?;
        if monitors.is_empty() {
            return Err("no monitors found".into());
        }
        let mon_idx = config
            .active_monitor
            .load(Ordering::Acquire)
            .min(monitors.len() - 1);
        let cur_fps = config.target_fps.load(Ordering::Acquire).clamp(15, 120);
        let cur_bitrate = config
            .bitrate_bps
            .load(Ordering::Acquire)
            .clamp(4_000_000, 120_000_000);
        let frame_interval = Duration::from_secs_f64(1.0 / cur_fps as f64);
        let capture_wait_ms = (1000 / cur_fps).clamp(2, 16);
        let monitor = monitors[mon_idx].clone();

        let mut pipeline = match CaptureEncodePipeline::new(&monitor, cur_fps, cur_bitrate) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("[PenBridge] Pipeline init failed for {}: {e}", monitor.name);
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };

        let cfg_payload = encode_video_config_payload(
            pipeline.width,
            pipeline.height,
            cur_fps,
            mon_idx as u16,
            monitors.len() as u16,
        );
        let cfg_hdr = encode_video_header(VIDEO_MSG_CONFIG, 0, cfg_payload.len() as u32, 0);
        stream
            .write_all(&cfg_hdr)
            .and_then(|_| stream.write_all(&cfg_payload))
            .map_err(|e| format!("write config failed: {e}"))?;

        println!(
            "[PenBridge] Streaming monitor [{}] {} ({}x{} @ {}fps, {}Mbps, capture={}, enc={})",
            mon_idx,
            monitor.name,
            pipeline.width,
            pipeline.height,
            cur_fps,
            cur_bitrate / 1_000_000,
            pipeline.capture_backend_name(),
            if pipeline.is_hardware {
                "GPU NVENC/HW"
            } else {
                "CPU SW"
            }
        );

        let mut frame_count: u64 = 0;
        let mut last_fps_log = Instant::now();
        let mut frames_in_window: u64 = 0;
        let mut force_next_idr = true;
        let mut last_sent = Instant::now() - frame_interval;

        loop {
            let current_desired = config.active_monitor.load(Ordering::Acquire);
            let desired_fps = config.target_fps.load(Ordering::Acquire).clamp(15, 120);
            let desired_bitrate = config
                .bitrate_bps
                .load(Ordering::Acquire)
                .clamp(4_000_000, 120_000_000);
            if current_desired != mon_idx || desired_fps != cur_fps || desired_bitrate != cur_bitrate
            {
                println!(
                    "[PenBridge] Reconfiguring stream (mon {mon_idx}->{current_desired}, {cur_fps}->{desired_fps}fps)"
                );
                break;
            }

            let wait_ms = if force_next_idr { 0 } else { capture_wait_ms };
            let captured_new = match pipeline.capture_frame(wait_ms) {
                Ok(has_new) => has_new,
                Err(CaptureError::AccessLost) => {
                    println!("[PenBridge] DXGI access lost, recreating pipeline...");
                    break;
                }
                Err(CaptureError::Fatal(msg)) => {
                    eprintln!("[PenBridge] Capture error: {msg}");
                    break;
                }
            };

            let since_last = last_sent.elapsed();
            if !captured_new && !force_next_idr && since_last < Duration::from_millis(500) {
                continue;
            }
            if !pipeline.has_valid_frame {
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
            if captured_new && since_last < frame_interval && !force_next_idr {
                let remain = frame_interval - since_last;
                if remain > Duration::from_millis(2) {
                    std::thread::sleep(remain - Duration::from_millis(1));
                }
            }

            let pts_us = session_start.elapsed().as_micros() as u64;
            let packets = match pipeline.encode_latest(pts_us, force_next_idr) {
                Ok(pkts) => pkts,
                Err(e) => {
                    eprintln!("[PenBridge] Encode error: {e}, resetting pipeline...");
                    break;
                }
            };

            force_next_idr = false;
            last_sent = Instant::now();

            for encoded in packets {
                let flags = if encoded.is_keyframe {
                    VIDEO_FLAG_KEYFRAME
                } else {
                    0
                };
                let hdr = encode_video_header(
                    VIDEO_MSG_FRAME,
                    flags,
                    encoded.data.len() as u32,
                    encoded.pts_us,
                );
                if let Err(e) = stream
                    .write_all(&hdr)
                    .and_then(|_| stream.write_all(&encoded.data))
                {
                    return Err(format!("socket write failed: {e}"));
                }
                frame_count += 1;
                frames_in_window += 1;
            }

            if last_fps_log.elapsed() >= Duration::from_secs(3) {
                let secs = last_fps_log.elapsed().as_secs_f64();
                println!(
                    "[PenBridge] Video stream: {:.1} fps (total {} frames)",
                    frames_in_window as f64 / secs,
                    frame_count
                );
                frames_in_window = 0;
                last_fps_log = Instant::now();
            }
        }
    }
}

enum CaptureError {
    AccessLost,
    Fatal(String),
}

struct EncodedPacket {
    data: Vec<u8>,
    pts_us: u64,
    is_keyframe: bool,
}

struct GdiCapturer {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    screen_dc: HDC,
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    staging_tex: ID3D11Texture2D,
    pixels: Vec<u8>,
}

impl GdiCapturer {
    fn new(device: &ID3D11Device, monitor: &MonitorRect, width: u32, height: u32) -> Result<Self, String> {
        let screen_dc = unsafe { GetDC(HWND::default()) };
        if screen_dc.is_invalid() {
            return Err("GetDC(NULL) failed".into());
        }
        let mem_dc = unsafe { CreateCompatibleDC(screen_dc) };
        if mem_dc.is_invalid() {
            unsafe {
                ReleaseDC(HWND::default(), screen_dc);
            }
            return Err("CreateCompatibleDC failed".into());
        }
        let bitmap = unsafe { CreateCompatibleBitmap(screen_dc, width as i32, height as i32) };
        if bitmap.is_invalid() {
            unsafe {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(HWND::default(), screen_dc);
            }
            return Err("CreateCompatibleBitmap failed".into());
        }
        let old_obj = unsafe { SelectObject(mem_dc, bitmap) };

        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
        };
        let mut staging_tex = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging_tex)) }
            .map_err(|e| format!("GDI staging CreateTexture2D failed: {e}"))?;
        let staging_tex = staging_tex.ok_or("null GDI staging texture")?;

        let pixels = vec![0u8; (width * height * 4) as usize];

        Ok(Self {
            left: monitor.left,
            top: monitor.top,
            width,
            height,
            screen_dc,
            mem_dc,
            bitmap,
            old_obj,
            staging_tex,
            pixels,
        })
    }

    fn capture_into(
        &mut self,
        context: &ID3D11DeviceContext,
        dst_bgra: &ID3D11Texture2D,
    ) -> Result<(), CaptureError> {
        unsafe {
            BitBlt(
                self.mem_dc,
                0,
                0,
                self.width as i32,
                self.height as i32,
                self.screen_dc,
                self.left,
                self.top,
                SRCCOPY,
            )
            .map_err(|e| CaptureError::Fatal(format!("GDI BitBlt failed: {e}")))?;

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width as i32,
                biHeight: -(self.height as i32), // Top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };

            let lines = GetDIBits(
                self.mem_dc,
                self.bitmap,
                0,
                self.height,
                Some(self.pixels.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if lines == 0 {
                return Err(CaptureError::Fatal("GetDIBits returned 0".into()));
            }

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context
                .Map(&self.staging_tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .map_err(|e| CaptureError::Fatal(format!("D3D11 Map failed: {e}")))?;

            let row_bytes = (self.width * 4) as usize;
            let dst_pitch = mapped.RowPitch as usize;
            let dst_base = mapped.pData as *mut u8;
            for y in 0..self.height as usize {
                let src_row = self.pixels.as_ptr().add(y * row_bytes);
                let dst_row = dst_base.add(y * dst_pitch);
                ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
            }
            context.Unmap(&self.staging_tex, 0);
            context.CopyResource(dst_bgra, &self.staging_tex);
        }
        Ok(())
    }
}

impl Drop for GdiCapturer {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.mem_dc);
            ReleaseDC(HWND::default(), self.screen_dc);
        }
    }
}

enum FrameCapturer {
    Dxgi(IDXGIOutputDuplication),
    Gdi(GdiCapturer),
}

struct CaptureEncodePipeline {
    width: u32,
    height: u32,
    fps: u32,
    is_hardware: bool,
    is_async: bool,
    provides_output_samples: bool,
    output_buf_size: u32,
    has_valid_frame: bool,
    ring_idx: usize,
    frame_index: u32,

    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    capturer: FrameCapturer,
    last_bgra_tex: ID3D11Texture2D,
    bgra_in_view: ID3D11VideoProcessorInputView,
    nv12_textures: Vec<ID3D11Texture2D>,
    nv12_out_views: Vec<ID3D11VideoProcessorOutputView>,
    nv12_staging: Option<ID3D11Texture2D>,
    video_context: ID3D11VideoContext,
    video_processor: ID3D11VideoProcessor,
    _video_enumerator: ID3D11VideoProcessorEnumerator,
    _video_device: ID3D11VideoDevice,
    _dxgi_manager: IMFDXGIDeviceManager,
    mft: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    codec_api: Option<ICodecAPI>,
}

impl CaptureEncodePipeline {
    fn capture_backend_name(&self) -> &'static str {
        match self.capturer {
            FrameCapturer::Dxgi(_) => "DXGI-0copy",
            FrameCapturer::Gdi(_) => "GDI-fallback",
        }
    }

    fn new(monitor: &MonitorRect, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
        let (device, context, capturer, src_w, src_h) = create_device_and_capturer(monitor)?;
        let width = src_w & !1;
        let height = src_h & !1;
        if width == 0 || height == 0 {
            return Err(format!("invalid capture dimensions {src_w}x{src_h}"));
        }

        let last_bgra_tex = create_texture(
            &device,
            src_w,
            src_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        )?;

        let video_device: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| format!("ID3D11VideoDevice cast failed: {e}"))?;
        let video_context: ID3D11VideoContext = context
            .cast()
            .map_err(|e| format!("ID3D11VideoContext cast failed: {e}"))?;

        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: fps,
                Denominator: 1,
            },
            InputWidth: src_w,
            InputHeight: src_h,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: fps,
                Denominator: 1,
            },
            OutputWidth: width,
            OutputHeight: height,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };

        let video_enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc) }
            .map_err(|e| format!("CreateVideoProcessorEnumerator failed: {e}"))?;
        let video_processor = unsafe { video_device.CreateVideoProcessor(&video_enumerator, 0) }
            .map_err(|e| format!("CreateVideoProcessor failed: {e}"))?;

        let in_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let mut bgra_in_view = None;
        unsafe {
            video_device.CreateVideoProcessorInputView(
                &last_bgra_tex,
                &video_enumerator,
                &in_view_desc,
                Some(&mut bgra_in_view),
            )
        }
        .map_err(|e| format!("CreateVideoProcessorInputView failed: {e}"))?;
        let bgra_in_view = bgra_in_view.ok_or("null BGRA input view")?;

        let mut nv12_textures = Vec::with_capacity(NV12_RING_LEN);
        let mut nv12_out_views = Vec::with_capacity(NV12_RING_LEN);
        let out_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };

        for _ in 0..NV12_RING_LEN {
            let tex = create_texture(
                &device,
                width,
                height,
                DXGI_FORMAT_NV12,
                D3D11_BIND_RENDER_TARGET.0 as u32,
            )?;
            let mut out_view = None;
            unsafe {
                video_device.CreateVideoProcessorOutputView(
                    &tex,
                    &video_enumerator,
                    &out_view_desc,
                    Some(&mut out_view),
                )
            }
            .map_err(|e| format!("CreateVideoProcessorOutputView failed: {e}"))?;
            nv12_textures.push(tex);
            nv12_out_views.push(out_view.ok_or("null NV12 output view")?);
        }

        let mut reset_token = 0u32;
        let mut dxgi_manager = None;
        unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_manager) }
            .map_err(|e| format!("MFCreateDXGIDeviceManager failed: {e}"))?;
        let dxgi_manager = dxgi_manager.ok_or("null DXGI device manager")?;
        unsafe { dxgi_manager.ResetDevice(&device, reset_token) }
            .map_err(|e| format!("ResetDevice failed: {e}"))?;

        let (mft, is_hardware, is_async) =
            create_h264_encoder_mft(&dxgi_manager, width, height, fps, bitrate_bps)?;

        // When falling back to a CPU/SW H.264 MFT (e.g., laptops without a D3D-bound HW MFT),
        // prepare a staging texture to read NV12 planes into a system memory IMFMediaBuffer.
        let nv12_staging = if is_hardware {
            None
        } else {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut stg = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut stg)) }
                .map_err(|e| format!("CreateTexture2D(NV12 staging) failed: {e}"))?;
            stg
        };

        let event_gen = if is_async {
            Some(
                mft.cast::<IMFMediaEventGenerator>()
                    .map_err(|e| format!("IMFMediaEventGenerator cast failed: {e}"))?,
            )
        } else {
            None
        };
        let codec_api = mft.cast::<ICodecAPI>().ok();

        let out_info = unsafe { mft.GetOutputStreamInfo(0) }
            .map_err(|e| format!("GetOutputStreamInfo failed: {e}"))?;
        let provides_output_samples = (out_info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                as u32)
            != 0;
        let output_buf_size = out_info.cbSize.max(1024 * 1024);

        Ok(Self {
            width,
            height,
            fps,
            is_hardware,
            is_async,
            provides_output_samples,
            output_buf_size,
            has_valid_frame: false,
            ring_idx: 0,
            frame_index: 0,
            _device: device,
            context,
            capturer,
            last_bgra_tex,
            bgra_in_view,
            nv12_textures,
            nv12_out_views,
            nv12_staging,
            video_context,
            video_processor,
            _video_enumerator: video_enumerator,
            _video_device: video_device,
            _dxgi_manager: dxgi_manager,
            mft,
            event_gen,
            codec_api,
        })
    }

    fn capture_frame(&mut self, timeout_ms: u32) -> Result<bool, CaptureError> {
        match &mut self.capturer {
            FrameCapturer::Dxgi(duplication) => {
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut desktop_res: Option<IDXGIResource> = None;

                let res = unsafe {
                    duplication.AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_res)
                };

                match res {
                    Ok(()) => {
                        let copy_res = (|| -> Result<(), CaptureError> {
                            let resource = desktop_res.ok_or_else(|| {
                                CaptureError::Fatal("null desktop resource".into())
                            })?;
                            let src_tex: ID3D11Texture2D = resource
                                .cast()
                                .map_err(|e| CaptureError::Fatal(format!("tex cast failed: {e}")))?;
                            unsafe {
                                self.context.CopyResource(&self.last_bgra_tex, &src_tex);
                            }
                            self.has_valid_frame = true;
                            Ok(())
                        })();
                        unsafe {
                            let _ = duplication.ReleaseFrame();
                        }
                        copy_res?;
                        Ok(true)
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(false),
                    Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => Err(CaptureError::AccessLost),
                    Err(e) => Err(CaptureError::Fatal(format!("AcquireNextFrame failed: {e}"))),
                }
            }
            FrameCapturer::Gdi(gdi) => {
                gdi.capture_into(&self.context, &self.last_bgra_tex)?;
                self.has_valid_frame = true;
                Ok(true)
            }
        }
    }

    fn encode_latest(
        &mut self,
        pts_us: u64,
        force_keyframe: bool,
    ) -> Result<Vec<EncodedPacket>, String> {
        let slot = self.ring_idx;
        self.ring_idx = (self.ring_idx + 1) % NV12_RING_LEN;

        let src_rect = RECT {
            left: 0,
            top: 0,
            right: self.width as i32,
            bottom: self.height as i32,
        };
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: ptr::null_mut(),
            pInputSurface: ManuallyDrop::new(Some(self.bgra_in_view.clone())),
            ppFutureSurfaces: ptr::null_mut(),
            ppPastSurfacesRight: ptr::null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: ptr::null_mut(),
        };

        unsafe {
            self.video_context.VideoProcessorSetStreamSourceRect(
                &self.video_processor,
                0,
                true,
                Some(&src_rect),
            );
            self.video_context.VideoProcessorSetStreamDestRect(
                &self.video_processor,
                0,
                true,
                Some(&src_rect),
            );
            self.video_context
                .VideoProcessorBlt(
                    &self.video_processor,
                    &self.nv12_out_views[slot],
                    self.frame_index,
                    &[stream],
                )
                .map_err(|e| format!("VideoProcessorBlt failed: {e}"))?;
        }
        self.frame_index = self.frame_index.wrapping_add(1);

        if force_keyframe {
            if let Some(api) = &self.codec_api {
                let v = VARIANT::from(1u32);
                unsafe {
                    let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v);
                }
            }
        }

        let sample: IMFSample =
            unsafe { MFCreateSample() }.map_err(|e| format!("MFCreateSample failed: {e}"))?;
        let surface_buf = if self.is_hardware {
            unsafe {
                MFCreateDXGISurfaceBuffer(
                    &ID3D11Texture2D::IID,
                    &self.nv12_textures[slot],
                    0,
                    false,
                )
            }
            .map_err(|e| format!("MFCreateDXGISurfaceBuffer failed: {e}"))?
        } else {
            let staging = self
                .nv12_staging
                .as_ref()
                .ok_or("missing NV12 staging texture for SW MFT")?;
            let y_bytes = (self.width * self.height) as usize;
            let uv_bytes = y_bytes / 2;
            let total_bytes = (y_bytes + uv_bytes) as u32;
            let mem_buf = unsafe { MFCreateMemoryBuffer(total_bytes) }
                .map_err(|e| format!("MFCreateMemoryBuffer(NV12) failed: {e}"))?;
            unsafe {
                self.context
                    .CopyResource(staging, &self.nv12_textures[slot]);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| format!("NV12 staging Map failed: {e}"))?;
                let mut dst_ptr: *mut u8 = ptr::null_mut();
                let lock_res = mem_buf.Lock(&mut dst_ptr, None, None);
                if let Err(e) = lock_res {
                    self.context.Unmap(staging, 0);
                    return Err(format!("NV12 mem_buf.Lock failed: {e}"));
                }
                let src_base = mapped.pData as *const u8;
                let pitch = mapped.RowPitch as usize;
                let w = self.width as usize;
                let h = self.height as usize;
                // Copy Y plane
                for row in 0..h {
                    ptr::copy_nonoverlapping(
                        src_base.add(row * pitch),
                        dst_ptr.add(row * w),
                        w,
                    );
                }
                // Copy interleaved UV plane
                let uv_src = src_base.add(h * pitch);
                let uv_dst = dst_ptr.add(h * w);
                for row in 0..(h / 2) {
                    ptr::copy_nonoverlapping(
                        uv_src.add(row * pitch),
                        uv_dst.add(row * w),
                        w,
                    );
                }
                let _ = mem_buf.Unlock();
                let _ = mem_buf.SetCurrentLength(total_bytes);
                self.context.Unmap(staging, 0);
            }
            mem_buf
        };

        let duration_100ns = (10_000_000u64 / self.fps.max(1) as u64) as i64;
        unsafe {
            sample
                .AddBuffer(&surface_buf)
                .map_err(|e| format!("AddBuffer failed: {e}"))?;
            sample
                .SetSampleTime((pts_us * 10) as i64)
                .map_err(|e| format!("SetSampleTime failed: {e}"))?;
            sample
                .SetSampleDuration(duration_100ns)
                .map_err(|e| format!("SetSampleDuration failed: {e}"))?;
        }

        let mut packets = Vec::new();

        if self.is_async {
            let gen = self
                .event_gen
                .clone()
                .ok_or("missing event generator on async MFT")?;
            let mut input_fed = false;

            for _ in 0..16 {
                let event = unsafe { gen.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) }
                    .map_err(|e| format!("GetEvent failed: {e}"))?;
                let etype = unsafe { event.GetType() }
                    .map_err(|e| format!("event.GetType failed: {e}"))?;

                if etype == METransformNeedInput.0 as u32 {
                    if !input_fed {
                        unsafe { self.mft.ProcessInput(0, &sample, 0) }
                            .map_err(|e| format!("ProcessInput failed: {e}"))?;
                        input_fed = true;
                    } else {
                        break;
                    }
                } else if etype == METransformHaveOutput.0 as u32 {
                    if let Some(pkt) = self.pull_output(pts_us)? {
                        packets.push(pkt);
                    }
                    if input_fed {
                        break;
                    }
                }
            }
        } else {
            unsafe { self.mft.ProcessInput(0, &sample, 0) }
                .map_err(|e| format!("Sync ProcessInput failed: {e}"))?;
            while let Some(pkt) = self.pull_output(pts_us)? {
                packets.push(pkt);
            }
        }

        Ok(packets)
    }

    fn pull_output(&mut self, fallback_pts_us: u64) -> Result<Option<EncodedPacket>, String> {
        let provided_sample = if self.provides_output_samples {
            None
        } else {
            let s = unsafe { MFCreateSample() }
                .map_err(|e| format!("output MFCreateSample failed: {e}"))?;
            let buf = unsafe { MFCreateMemoryBuffer(self.output_buf_size) }
                .map_err(|e| format!("MFCreateMemoryBuffer failed: {e}"))?;
            unsafe {
                s.AddBuffer(&buf)
                    .map_err(|e| format!("output AddBuffer failed: {e}"))?;
            }
            Some(s)
        };

        let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(provided_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;

        let res = unsafe { self.mft.ProcessOutput(0, &mut out_buf, &mut status) };

        let sample_opt = unsafe { ManuallyDrop::take(&mut out_buf[0].pSample) };
        let _events_opt = unsafe { ManuallyDrop::take(&mut out_buf[0].pEvents) };

        match res {
            Ok(()) => {
                let Some(sample) = sample_opt else {
                    return Ok(None);
                };
                let is_keyframe =
                    unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
                let pts_us = unsafe { sample.GetSampleTime() }
                    .map(|t| (t.max(0) / 10) as u64)
                    .unwrap_or(fallback_pts_us);

                let buffer = unsafe { sample.ConvertToContiguousBuffer() }
                    .map_err(|e| format!("ConvertToContiguousBuffer failed: {e}"))?;

                let mut ptr_data: *mut u8 = ptr::null_mut();
                let mut cur_len = 0u32;
                unsafe { buffer.Lock(&mut ptr_data, None, Some(&mut cur_len)) }
                    .map_err(|e| format!("buffer.Lock failed: {e}"))?;

                let data = if !ptr_data.is_null() && cur_len > 0 {
                    unsafe { std::slice::from_raw_parts(ptr_data, cur_len as usize) }.to_vec()
                } else {
                    Vec::new()
                };
                unsafe {
                    let _ = buffer.Unlock();
                }

                if data.is_empty() {
                    return Ok(None);
                }
                Ok(Some(EncodedPacket {
                    data,
                    pts_us,
                    is_keyframe,
                }))
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                if let Ok(mt) = unsafe { self.mft.GetOutputAvailableType(0, 0) } {
                    unsafe {
                        let _ = self.mft.SetOutputType(0, &mt, 0);
                    }
                }
                Ok(None)
            }
            Err(e) => Err(format!("ProcessOutput failed: {e}")),
        }
    }
}

impl Drop for CaptureEncodePipeline {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }
}

fn create_device_and_capturer(
    target: &MonitorRect,
) -> Result<(ID3D11Device, ID3D11DeviceContext, FrameCapturer, u32, u32), String> {
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;

    let mut adapter_idx = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_idx) } {
        adapter_idx += 1;
        let mut out_idx = 0u32;
        while let Ok(output) = unsafe { adapter.EnumOutputs(out_idx) } {
            out_idx += 1;
            let Ok(desc) = (unsafe { output.GetDesc() }) else {
                continue;
            };
            let nul_pos = desc
                .DeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.DeviceName.len());
            let name = String::from_utf16_lossy(&desc.DeviceName[..nul_pos]);

            if name == target.name {
                let width =
                    (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(1) as u32;
                let height =
                    (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(1) as u32;

                let dxgi_adapter: IDXGIAdapter = adapter
                    .cast()
                    .map_err(|e| format!("IDXGIAdapter cast failed: {e}"))?;
                let feature_levels = [D3D_FEATURE_LEVEL_11_0];
                let mut device = None;
                let mut context = None;
                unsafe {
                    D3D11CreateDevice(
                        &dxgi_adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        None,
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                        Some(&feature_levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                }
                .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;

                let device = device.ok_or("null D3D11 device")?;
                let context = context.ok_or("null D3D11 context")?;

                if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                    unsafe {
                        let _ = mt.SetMultithreadProtected(true);
                    }
                }

                let output1: IDXGIOutput1 = output
                    .cast()
                    .map_err(|e| format!("IDXGIOutput1 cast failed: {e}"))?;

                let capturer = match unsafe { output1.DuplicateOutput(&device) } {
                    Ok(dupl) => FrameCapturer::Dxgi(dupl),
                    Err(e) => {
                        eprintln!(
                            "[PenBridge] DXGI DuplicateOutput({}) unavailable ({e}), using GDI fallback -> GPU NVENC",
                            target.name
                        );
                        FrameCapturer::Gdi(GdiCapturer::new(&device, target, width, height)?)
                    }
                };

                return Ok((device, context, capturer, width, height));
            }
        }
    }

    Err(format!(
        "DXGI output matching monitor {} not found",
        target.name
    ))
}

fn create_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    bind_flags: u32,
) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind_flags,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| format!("CreateTexture2D({width}x{height}) failed: {e}"))?;
    tex.ok_or_else(|| "null D3D11 texture".to_string())
}

fn create_h264_encoder_mft(
    dxgi_manager: &IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
) -> Result<(IMFTransform, bool, bool), String> {
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };

    // Enumerate all hardware H.264 MFTs and pick the one matching our D3D11 adapter
    // (important on Ryzen 7800X3D iGPU + RTX 4070 Ti SUPER dual-GPU systems).
    let mut last_hw_err = String::new();
    match enumerate_mfts(MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, &out_info) {
        Ok(candidates) => {
            for (name, mft) in candidates {
                match configure_h264_mft(&mft, Some(dxgi_manager), width, height, fps, bitrate_bps) {
                    Ok(is_async) => {
                        println!("[PenBridge] Selected HW H.264 encoder: {name}");
                        return Ok((mft, true, is_async));
                    }
                    Err(e) => {
                        eprintln!("[PenBridge] Skipping HW MFT '{name}': {e}");
                        last_hw_err = e;
                    }
                }
            }
        }
        Err(e) => last_hw_err = e,
    }

    eprintln!("[PenBridge] No matching HW H.264 MFT ({last_hw_err}), trying SW MFT fallback...");
    let sw_candidates = enumerate_mfts(
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        &out_info,
    )?;
    for (name, mft) in sw_candidates {
        match configure_h264_mft(&mft, None, width, height, fps, bitrate_bps) {
            Ok(is_async) => {
                println!("[PenBridge] Selected SW H.264 encoder: {name}");
                return Ok((mft, false, is_async));
            }
            Err(e) => {
                eprintln!("[PenBridge] Skipping SW MFT '{name}': {e}");
            }
        }
    }

    Err("failed to configure any H.264 MFT".into())
}

fn configure_h264_mft(
    mft: &IMFTransform,
    dxgi_manager: Option<&IMFDXGIDeviceManager>,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
) -> Result<bool, String> {
    let mut is_async = false;
    if let Ok(attrs) = unsafe { mft.GetAttributes() } {
        if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
            unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
                .map_err(|e| format!("MF_TRANSFORM_ASYNC_UNLOCK failed: {e}"))?;
            is_async = true;
        }
    }

    if let Some(mgr) = dxgi_manager {
        unsafe {
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)
                .map_err(|e| format!("MFT_MESSAGE_SET_D3D_MANAGER failed: {e}"))?;
        }
    }

    apply_codec_api_low_latency(mft, fps, bitrate_bps);

    let frame_size = ((width as u64) << 32) | (height as u64);
    let frame_rate = ((fps as u64) << 32) | 1u64;

    let out_type = unsafe { MFCreateMediaType() }
        .map_err(|e| format!("MFCreateMediaType(out) failed: {e}"))?;
    unsafe {
        out_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("out major type: {e}"))?;
        out_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
            .map_err(|e| format!("out subtype: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)
            .map_err(|e| format!("out bitrate: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| format!("out interlace: {e}"))?;
        out_type
            .SetUINT64(&MF_MT_FRAME_SIZE, frame_size)
            .map_err(|e| format!("out frame size: {e}"))?;
        out_type
            .SetUINT64(&MF_MT_FRAME_RATE, frame_rate)
            .map_err(|e| format!("out frame rate: {e}"))?;
        let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);
        mft.SetOutputType(0, &out_type, 0)
            .map_err(|e| format!("MFT SetOutputType(H264) failed: {e}"))?;
    }

    let in_type = unsafe { MFCreateMediaType() }
        .map_err(|e| format!("MFCreateMediaType(in) failed: {e}"))?;
    unsafe {
        in_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("in major type: {e}"))?;
        in_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
            .map_err(|e| format!("in subtype: {e}"))?;
        in_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| format!("in interlace: {e}"))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_SIZE, frame_size)
            .map_err(|e| format!("in frame size: {e}"))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_RATE, frame_rate)
            .map_err(|e| format!("in frame rate: {e}"))?;
        mft.SetInputType(0, &in_type, 0)
            .map_err(|e| format!("MFT SetInputType(NV12) failed: {e}"))?;
    }

    apply_codec_api_low_latency(mft, fps, bitrate_bps);

    unsafe {
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
            .map_err(|e| format!("BEGIN_STREAMING failed: {e}"))?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
            .map_err(|e| format!("START_OF_STREAM failed: {e}"))?;
    }

    Ok(is_async)
}

fn apply_codec_api_low_latency(mft: &IMFTransform, fps: u32, bitrate_bps: u32) {
    if let Ok(api) = mft.cast::<ICodecAPI>() {
        unsafe {
            let low_lat = VARIANT::from(true);
            let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &low_lat);

            let rc = VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32);
            let _ = api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rc);

            let br = VARIANT::from(bitrate_bps);
            let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &br);

            let gop = VARIANT::from(fps.max(60));
            let _ = api.SetValue(&CODECAPI_AVEncMPVGOPSize, &gop);

            // Disable B-frames so DTS == PTS for zero-reorder browser/tablet decoding.
            let bframes = VARIANT::from(0u32);
            let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &bframes);

            // Favor ultra-low-latency encoding speed for 120fps streaming.
            let qvs = VARIANT::from(15u32);
            let _ = api.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &qvs);
        }
    }
}

fn enumerate_mfts(
    flags: windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG,
    out_info: &MFT_REGISTER_TYPE_INFO,
) -> Result<Vec<(String, IMFTransform)>, String> {
    let mut activates_ptr: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0u32;

    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            None,
            Some(out_info),
            &mut activates_ptr,
            &mut count,
        )
    }
    .map_err(|e| format!("MFTEnumEx failed: {e}"))?;

    if count == 0 || activates_ptr.is_null() {
        return Err("no matching H.264 MFT found".into());
    }

    let slice = unsafe { std::slice::from_raw_parts_mut(activates_ptr, count as usize) };
    let mut results = Vec::new();
    for (idx, slot) in slice.iter_mut().enumerate() {
        if let Some(act) = slot.as_ref() {
            let mut name_buf = [0u16; 128];
            let name = unsafe {
                act.GetString(
                    &windows::Win32::Media::MediaFoundation::MFT_FRIENDLY_NAME_Attribute,
                    &mut name_buf,
                    None,
                )
            }
            .ok()
            .map(|_| {
                let end = name_buf.iter().position(|&c| c == 0).unwrap_or(name_buf.len());
                String::from_utf16_lossy(&name_buf[..end])
            })
            .unwrap_or_else(|| format!("MFT#{idx}"));

            if let Ok(mft) = unsafe { act.ActivateObject::<IMFTransform>() } {
                results.push((name, mft));
            }
        }
        *slot = None;
    }
    unsafe {
        CoTaskMemFree(Some(activates_ptr as *const _));
    }

    if results.is_empty() {
        return Err("failed to activate any H.264 MFT".into());
    }
    Ok(results)
}
