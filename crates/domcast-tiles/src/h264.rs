//! H.264 (constrained baseline, Annex B) via the bundled OpenH264 encoder. Baseline H.264 is
//! the one codec every WebCodecs `VideoDecoder` (Chrome, Edge, Safari, Firefox) can decode, and
//! OpenH264 builds from source with only a C++ compiler.

use crate::{EncoderFactory, Encoded, TileEncoder, avc_codec_string};
use openh264::OpenH264API;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode, UsageType, VuiConfig,
};
use openh264::formats::{RgbSliceU8, YUVBuffer};

pub struct OpenH264;

impl EncoderFactory for OpenH264 {
    fn create(&self, w: u32, h: u32, fps: u32) -> Option<Box<dyn TileEncoder>> {
        // Constant quality (rate control off: OpenH264's fixed QP 26) rather than a bitrate
        // target: bytes follow content (a static or simple tile costs little), quality does not
        // dip when content gets busy, and no frame is ever skipped (a skipped last frame would
        // leave a stale tile).
        let cfg = EncoderConfig::new()
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Off)
            .bitrate(BitRate::from_bps(((w * h) as f64 * 8.0).clamp(150_000.0, 40_000_000.0) as u32))
            .max_frame_rate(FrameRate::from_hz(fps.max(1) as f32))
            .skip_frames(false)
            .complexity(Complexity::High)
            // Key frames are forced by the capture (engine keyframes + interval).
            .intra_frame_period(IntraFramePeriod::from_num_frames(0))
            .vui(VuiConfig::bt601());
        let enc = Encoder::with_api_config(OpenH264API::from_source(), cfg).ok()?;
        Some(Box::new(Track { enc, w: w as usize, h: h as usize }))
    }
}

struct Track {
    enc: Encoder,
    w: usize,
    h: usize,
}

impl TileEncoder for Track {
    fn encode(&mut self, rgb: &[u8], force_key: bool) -> Option<Encoded> {
        if force_key {
            self.enc.force_intra_frame();
        }
        let yuv = YUVBuffer::from_rgb8_source(RgbSliceU8::new(rgb, (self.w, self.h)));
        let bs = self.enc.encode(&yuv).ok()?;
        let key = matches!(bs.frame_type(), openh264::encoder::FrameType::IDR | openh264::encoder::FrameType::I);
        Some(Encoded { bytes: bs.to_vec(), key })
    }

    fn codec(&self, key_unit: &[u8]) -> String {
        avc_codec_string(key_unit).unwrap_or_else(|| "avc1.42c01f".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_idr_then_p_with_codec_string() {
        let mut t = OpenH264.create(64, 48, 30).unwrap();
        let frame = |k: u8| (0..64 * 48).flat_map(|i| [(i % 64) as u8 * 4, k, 128]).collect::<Vec<u8>>();
        let a = t.encode(&frame(0), true).unwrap();
        assert!(a.key);
        assert!(t.codec(&a.bytes).starts_with("avc1.42"), "{}", t.codec(&a.bytes));
        let b = t.encode(&frame(40), false).unwrap();
        assert!(!b.key && !b.bytes.is_empty());
        let c = t.encode(&frame(40), true).unwrap();
        assert!(c.key);
    }
}
