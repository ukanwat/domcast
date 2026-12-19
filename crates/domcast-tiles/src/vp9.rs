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
        Track::new(w, h, fps).map(|t| Box::new(t) as Box<dyn TileEncoder>)
    }
}

struct Track {
    ctx: Box<vpx_codec_ctx_t>,
    w: u32,
    h: u32,
    pts: i64,
    yuv: Vec<u8>,
}

// The codec context is only used through `&mut self`, one call at a time.
unsafe impl Send for Track {}

impl Track {
    fn new(w: u32, h: u32, fps: u32) -> Option<Self> {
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
            let _ = fps;
            let mut ctx: Box<vpx_codec_ctx_t> = Box::new(std::mem::zeroed());
            if vpx_codec_enc_init_ver(&mut *ctx, iface, &cfg, 0, VPX_ENCODER_ABI_VERSION as i32) != 0 {
                return None;
            }
            vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP8E_SET_CPUUSED as i32, CPU_USED);
            vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP8E_SET_CQ_LEVEL as i32, CQ_LEVEL);
            vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP9E_SET_ROW_MT as i32, 1);
            // BT.601 limited range, matching `rgb_to_i420`; decoders convert back with it.
            vpx_codec_control_(&mut *ctx, vp8e_enc_control_id_VP9E_SET_COLOR_SPACE as i32, vpx_color_space_VPX_CS_BT_601 as i32);
            Some(Track { ctx, w, h, pts: 0, yuv: vec![0; (w * h * 3 / 2) as usize] })
        }
    }
}

impl TileEncoder for Track {
    fn encode(&mut self, rgb: &[u8], force_key: bool) -> Option<Encoded> {
        rgb_to_i420(rgb, self.w as usize, self.h as usize, &mut self.yuv);
        let mut out = Encoded { bytes: Vec::new(), key: false };
        // SAFETY: `img` wraps `self.yuv` (I420, w*h*3/2 bytes) only for the duration of the
        // encode call; packets are copied out before the next libvpx call.
        unsafe {
            let mut img: vpx_image_t = std::mem::zeroed();
            vpx_img_wrap(&mut img, vpx_img_fmt_VPX_IMG_FMT_I420, self.w, self.h, 1, self.yuv.as_mut_ptr());
            let flags = if force_key { VPX_EFLAG_FORCE_KF as vpx_enc_frame_flags_t } else { 0 };
            if vpx_codec_encode(&mut *self.ctx, &img, self.pts, 1, flags, VPX_DL_REALTIME as _) != 0 {
                return None;
            }
            self.pts += 1;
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

    fn codec(&self, _key_unit: &[u8]) -> String {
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
}
