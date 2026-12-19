//! The browser's sound for `domcast live`: a headless browser has no speakers, so it plays into
//! a PulseAudio null sink of its own (`PULSE_SINK`), whose monitor is read (`parec`), coded as
//! Opus and handed to the recorder as `aud` runs on the recording's timeline.
//!
//! Host needs: a PulseAudio server (or PipeWire's pulse server) for the user running domcast,
//! and `pactl` + `parec` (Debian/Ubuntu: `pulseaudio pulseaudio-utils`; start it with
//! `pulseaudio --start --exit-idle-time=-1`). Without them `live` runs silent and says so.

use domcast_cdp::WsTransport;
use domcast_cdp::engine::RecordingSession;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// 48 kHz stereo, 20 ms Opus packets, three per run: a run every 60 ms.
const SR: u32 = 48_000;
const CH: u32 = 2;
const PACKET_MS: u32 = 20;
const PACKETS_PER_RUN: u32 = 3;
/// Opus rate for music-grade stereo, and on a link that carries little: still clear, and the
/// sound goes on where 96 kbit/s would not fit.
const OPUS_BPS: i32 = 96_000;
const OPUS_MIN_BPS: i32 = 32_000;
/// What `parec` is asked to buffer (ms): the capture's own delay.
const PAREC_LATENCY_MS: u64 = 10;

/// A null sink for the browser; [`AudioSink::capture`] starts reading it.
pub struct AudioSink {
    pub name: String,
    module: String,
}

impl AudioSink {
    /// Creates the sink, or says why there is no sound.
    pub fn create() -> Result<Self, String> {
        let name = format!("domcast_{}", std::process::id());
        let out = Command::new("pactl")
            .args(["load-module", "module-null-sink", &format!("sink_name={name}"), "sink_properties=device.description=domcast"])
            .output()
            .map_err(|e| format!("pactl: {e}"))?;
        if !out.status.success() {
            return Err(format!("pactl load-module: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(Self { name, module: String::from_utf8_lossy(&out.stdout).trim().to_string() })
    }

    /// Reads the sink's monitor and feeds `session` until the returned capture is dropped.
    ///
    /// `budget`: the pictures' rate (bits/s, 0 while the link takes none); the sound's follows
    /// it down to a quarter of it, within its bounds.
    pub fn capture(&self, session: Arc<RecordingSession<WsTransport>>, budget: Arc<AtomicU64>) -> Result<AudioCapture, String> {
        let mut child = Command::new("parec")
            .args([
                "-d",
                &format!("{}.monitor", self.name),
                "--format=s16le",
                &format!("--rate={SR}"),
                &format!("--channels={CH}"),
                &format!("--latency-msec={PAREC_LATENCY_MS}"),
                "--raw",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("parec: {e}"))?;
        let mut pipe = child.stdout.take().ok_or("parec: no output")?;
        let mut enc = opus::Encoder::new(SR, opus::Channels::Stereo, opus::Application::Audio).map_err(|e| format!("opus: {e}"))?;
        let _ = enc.set_bitrate(opus::Bitrate::Bits(OPUS_BPS));
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            let samples = (SR * PACKET_MS / 1000 * CH) as usize;
            let mut pcm = vec![0u8; samples * 2];
            let mut s16 = vec![0i16; samples];
            let mut out = vec![0u8; 4000];
            let mut run = Vec::new();
            let mut n = 0;
            while !stopped.load(Ordering::Relaxed) {
                if pipe.read_exact(&mut pcm).is_err() {
                    break;
                }
                for (d, c) in s16.iter_mut().zip(pcm.as_chunks::<2>().0) {
                    *d = i16::from_le_bytes(*c);
                }
                let Ok(len) = enc.encode(&s16, &mut out) else { continue };
                run.extend_from_slice(&(len as u16).to_le_bytes());
                run.extend_from_slice(&out[..len]);
                n += 1;
                if n == PACKETS_PER_RUN {
                    let bps = (budget.load(Ordering::Relaxed) / 4).min(OPUS_BPS as u64) as i32;
                    let _ = enc.set_bitrate(opus::Bitrate::Bits(bps.max(OPUS_MIN_BPS)));
                    // The run's first sample left the browser this long ago: the run, plus
                    // what parec buffers.
                    let d = u64::from(PACKET_MS * PACKETS_PER_RUN);
                    let start = session.now_ms().saturating_sub(d + PAREC_LATENCY_MS);
                    session.audio(start, std::mem::take(&mut run), SR, CH, PACKET_MS * PACKETS_PER_RUN, PACKET_MS);
                    n = 0;
                }
            }
        });
        Ok(AudioCapture { child, stop })
    }
}

impl Drop for AudioSink {
    fn drop(&mut self) {
        let _ = Command::new("pactl").args(["unload-module", &self.module]).output();
    }
}

/// A running capture; stops when dropped.
pub struct AudioCapture {
    child: Child,
    stop: Arc<AtomicBool>,
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
