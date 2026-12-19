//! VP9 (profile 0, 8-bit 4:2:0) via libvpx compiled from vendored source (`vp9-sys`). VP9 is
//! royalty-free and decoded by WebCodecs in Chrome, Edge, Firefox and Safari; libvpx's realtime
//! mode encodes a tile in well under a millisecond per frame with no output delay.

use crate::{EncoderFactory, Encoded, TileEncoder, rgb_to_i420};
use vp9_sys::*;

/// Constant-quality level (0 best .. 63): the lowest-cost setting that keeps every test region
/// at SSIM >= 0.98 against the live page (see the README's comparison).
pub const CQ_LEVEL: i32 = 24;
/// libvpx realtime speed (`cpu-used`, 5..9 for realtime; higher is faster).
pub const CPU_USED: i32 = 6;

pub struct Vp9;

impl EncoderFactory for Vp9 {
    fn create(&self, w: u32, h: u32, fps: u32) -> Option<Box<dyn TileEncoder>> {
        Track::new(w, h, fps, None).map(|t| Box::new(t) as Box<dyn TileEncoder>)
    }

    fn create_live(&self, w: u32, h: u32, fps: u32, bps: u64) -> Option<Box<dyn TileEncoder>> {
        Track::new(w, h, fps, Some(bps)).map(|t| Box::new(t) as Box<dyn TileEncoder>)
    }
}

/// libvpx realtime speed for live tracks: the fastest that keeps VP9's realtime quality tools.
const LIVE_CPU_USED: i32 = 8;
/// A live key frame may take at most this % of a frame's share of the rate (libvpx's own RTC
/// examples use 300-900): a key never stalls the track for long.
const LIVE_MAX_INTRA_PCT: i32 = 600;

struct Track {
    ctx: Box<vpx_codec_ctx_t>,
    cfg: vpx_codec_enc_cfg,
    w: u32,
    h: u32,
    pts: i64,
    /// Live: the capture time of the previous frame (ms), for frame durations.
    last_ms: Option<u64>,
    yuv: Vec<u8>,
}

// The codec context is only used through `&mut self`, one call at a time.
unsafe impl Send for Track {}

impl Track {
    /// `bps`: a live track at this constant bit rate (frames timed by their capture time);
    /// `None`: constant quality (files).
    fn new(w: u32, h: u32, fps: u32, bps: Option<u64>) -> Option<Self> {
        // SAFETY: plain libvpx C API use; `cfg` and `ctx` outlive every call that reads them,
        // and `ctx` is boxed so its address stays stable for libvpx.
        unsafe {
            let iface = vpx_codec_vp9_cx();
            let mut cfg: vpx_codec_enc_cfg = std::mem::zeroed();
            if vpx_codec_enc_config_default(iface, &mut cfg, 0) != 0 {
                return None;
            }
            cfg.g_w = w;
            cfg.g_h = h;
            cfg.g_timebase.num = 1;
            cfg.g_timebase.den = 1000;
            cfg.g_lag_in_frames = 0; // one frame in, its packet out
            cfg.g_threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4)) as u32;
            cfg.rc_end_usage = vpx_rc_mode_VPX_Q; // constant quality: bytes follow content
            cfg.rc_min_quantizer = 0;
            cfg.rc_max_quantizer = 63;
            cfg.rc_dropframe_thresh = 0; // never skip: a skipped last frame would stay stale
            cfg.kf_mode = vpx_kf_mode_VPX_KF_DISABLED; // key frames are forced by the capture
            if let Some(bps) = bps {
                // Real-time: constant bit rate within a 1 s buffer, the rate following the link.
                cfg.rc_end_usage = vpx_rc_mode_VPX_CBR;
                cfg.rc_target_bitrate = (bps / 1000).max(50) as u32;
                cfg.rc_min_quantizer = 4;
                cfg.rc_max_quantizer = 56;
                cfg.rc_undershoot_pct = 50;
                cfg.rc_overshoot_pct = 50;
                cfg.rc_buf_sz = 1000;
                cfg.rc_buf_initial_sz = 500;
                cfg.rc_buf_optimal_sz = 600;
            }
            let _ = fps;
            let mut ctx: Box<vpx_codec_ctx_t> = Box::new(std::mem::zeroed());
            if vpx_codec_enc_init_ver(&mut *ctx, iface, &cfg, 0, VPX_ENCODER_ABI_VERSION as i32) != 0 {
                return None;
            }
            if bps.is_some() {
                vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP8E_SET_CPUUSED as i32, LIVE_CPU_USED);
                vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP8E_SET_MAX_INTRA_BITRATE_PCT as i32, LIVE_MAX_INTRA_PCT);
                vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP9E_SET_AQ_MODE as i32, 3); // cyclic refresh (RTC)
            } else {
                vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP8E_SET_CPUUSED as i32, CPU_USED);
                vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP8E_SET_CQ_LEVEL as i32, CQ_LEVEL);
            }
            vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP9E_SET_ROW_MT as i32, 1);
            // BT.601 limited range, matching `rgb_to_i420`; decoders convert back with it.
            vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP9E_SET_COLOR_SPACE as i32, vpx_color_space_VPX_CS_BT_601 as i32);
            Some(Track { ctx, cfg, w, h, pts: 0, last_ms: None, yuv: vec![0; (w * h * 3 / 2) as usize] })
        }
    }
}

impl TileEncoder for Track {
    fn encode(&mut self, rgb: &[u8], force_key: bool) -> Option<Encoded> {
        self.encode_frame(rgb, force_key, 1)
    }

    fn encode_at(&mut self, rgb: &[u8], force_key: bool, now_ms: u64) -> Option<Encoded> {
        // The rate controller spends bits per unit of time: each frame lasts until the next.
        let dur = self.last_ms.map_or(33, |l| now_ms.saturating_sub(l).clamp(1, 1000));
        self.last_ms = Some(now_ms);
        self.encode_frame(rgb, force_key, dur)
    }

    fn set_bitrate(&mut self, bps: u64) {
        let kbps = (bps / 1000).max(50) as u32;
        if self.cfg.rc_end_usage != vpx_rc_mode_VPX_CBR || self.cfg.rc_target_bitrate == kbps {
            return;
        }
        self.cfg.rc_target_bitrate = kbps;
        // SAFETY: `cfg` is this context's configuration with only the target rate changed.
        unsafe {
            vpx_codec_enc_config_set(&mut *self.ctx, &self.cfg);
        }
    }

    fn codec(&self, key_unit: &[u8]) -> String {
        self.codec_string(key_unit)
    }
}

impl Track {
    /// Encodes one frame lasting `dur` timebase units (ms).
    fn encode_frame(&mut self, rgb: &[u8], force_key: bool, dur: u64) -> Option<Encoded> {
        rgb_to_i420(rgb, self.w as usize, self.h as usize, &mut self.yuv);
        let mut out = Encoded { bytes: Vec::new(), key: false };
        // SAFETY: `img` wraps `self.yuv` (I420, w*h*3/2 bytes) only for the duration of the
        // encode call; packets are copied out before the next libvpx call.
        unsafe {
            let mut img: vpx_image_t = std::mem::zeroed();
            vpx_img_wrap(&mut img, vpx_img_fmt_VPX_IMG_FMT_I420, self.w, self.h, 1, self.yuv.as_mut_ptr());
            let flags = if force_key { VPX_EFLAG_FORCE_KF as vpx_enc_frame_flags_t } else { 0 };
            if vpx_codec_encode(&mut *self.ctx, &img, self.pts, dur as _, flags, VPX_DL_REALTIME as _) != 0 {
                return None;
            }
            self.pts += dur as i64;
            let mut iter: vpx_codec_iter_t = std::ptr::null();
            loop {
                let pkt = vpx_codec_get_cx_data(&mut *self.ctx, &mut iter);
                if pkt.is_null() {
                    break;
                }
                if (*pkt).kind == vpx_codec_cx_pkt_kind_VPX_CODEC_CX_FRAME_PKT {
                    let f = (*pkt).data.frame;
                    out.bytes.extend_from_slice(std::slice::from_raw_parts(f.buf as *const u8, f.sz));
                    out.key |= f.flags & VPX_FRAME_IS_KEY != 0;
                }
            }
        }
        Some(out)
    }

    fn codec_string(&self, _key_unit: &[u8]) -> String {
        // vp09.<profile 0>.<level>.<8-bit>.<4:2:0>.<BT.601 primaries, transfer, matrix>.<limited
        // range>. Chrome's VideoDecoder takes the colour space from this string, not from the
        // bitstream (without it, it converts with BT.709 and the colours shift). The level is the
        // smallest one whose picture size fits the tile.
        let samples = u64::from(self.w) * u64::from(self.h);
        let level = [(36_864, 10), (73_728, 11), (122_880, 20), (245_760, 21), (552_960, 30), (983_040, 31), (2_228_224, 40), (8_912_896, 50)]
            .iter()
            .find(|(max, _)| samples <= *max)
            .map_or(60, |(_, l)| *l);
        format!("vp09.00.{level}.08.01.06.06.06.00")
    }
}

/// Decodes a VP9 track run (a key frame followed by its deltas) and returns the last frame as
/// RGB8 (`w`, `h`, pixels), converted with BT.601 limited range like the encoder's input. A
/// reference decoder for checks (e.g. `verify`): the recorded pixels, independent of any player.
pub fn decode_rgb(frames: &[&[u8]]) -> Option<(u32, u32, Vec<u8>)> {
    // SAFETY: plain libvpx decoder API; the returned image is read before the next decode
    // and before the context is destroyed.
    unsafe {
        let mut ctx: Box<vpx_codec_ctx_t> = Box::new(std::mem::zeroed());
        if vpx_codec_dec_init_ver(&mut *ctx, vpx_codec_vp9_dx(), std::ptr::null(), 0, VPX_DECODER_ABI_VERSION as i32) != 0 {
            return None;
        }
        let mut out = None;
        for f in frames {
            if vpx_codec_decode(&mut *ctx, f.as_ptr(), f.len() as u32, std::ptr::null_mut(), 0) != 0 {
                out = None;
                break;
            }
            let mut iter: vpx_codec_iter_t = std::ptr::null();
            let img = vpx_codec_get_frame(&mut *ctx, &mut iter);
            if img.is_null() || (*img).fmt != vpx_img_fmt_VPX_IMG_FMT_I420 {
                continue;
            }
            let (w, h) = ((*img).d_w as usize, (*img).d_h as usize);
            let plane = |i: usize, x: usize, y: usize| -> i32 {
                i32::from(*(*img).planes[i].add(y * (*img).stride[i] as usize + x))
            };
            let mut rgb = vec![0u8; w * h * 3];
            for y in 0..h {
                for x in 0..w {
                    let c = 298 * (plane(0, x, y) - 16);
                    let (d, e) = (plane(1, x / 2, y / 2) - 128, plane(2, x / 2, y / 2) - 128);
                    let px = &mut rgb[(y * w + x) * 3..(y * w + x) * 3 + 3];
                    px[0] = ((c + 409 * e + 128) >> 8).clamp(0, 255) as u8;
                    px[1] = ((c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
                    px[2] = ((c + 516 * d + 128) >> 8).clamp(0, 255) as u8;
                }
            }
            out = Some((w as u32, h as u32, rgb));
        }
        vpx_codec_destroy(&mut *ctx);
        out
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        // SAFETY: the context was initialised in `new` and is destroyed once.
        unsafe {
            vpx_codec_destroy(&mut *self.ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_key_then_delta_with_codec_string() {
        let mut t = Vp9.create(64, 48, 30).unwrap();
        let frame = |k: u8| (0..64 * 48).flat_map(|i| [(i % 64) as u8 * 4, k, 128]).collect::<Vec<u8>>();
        let a = t.encode(&frame(0), true).unwrap();
        assert!(a.key && !a.bytes.is_empty());
        assert_eq!(t.codec(&a.bytes), "vp09.00.10.08.01.06.06.06.00");
        let b = t.encode(&frame(40), false).unwrap();
        assert!(!b.key && !b.bytes.is_empty());
        assert!(t.encode(&frame(40), true).unwrap().key);
    }

    #[test]
    fn reference_decoder_round_trips() {
        let mut t = Vp9.create(64, 48, 30).unwrap();
        let rgb: Vec<u8> = (0..64 * 48).flat_map(|i| [((i % 64) * 4) as u8, 120, 60]).collect();
        let a = t.encode(&rgb, true).unwrap();
        let b = t.encode(&rgb, false).unwrap();
        let (w, h, out) = decode_rgb(&[&a.bytes, &b.bytes]).unwrap();
        assert_eq!((w, h), (64, 48));
        let mad = rgb.iter().zip(&out).map(|(x, y)| (i32::from(*x) - i32::from(*y)).abs()).sum::<i32>() as f64 / rgb.len() as f64;
        assert!(mad < 4.0, "mean abs diff {mad}");
    }
}
