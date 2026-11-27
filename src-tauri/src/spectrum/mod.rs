//! The EQ panel's spectrum: what Limusic is playing right now, after the EQ, drawn behind the
//! curve.
//!
//! The audio never passes through the webview (libmpv plays it), so the page cannot analyse it
//! the way a browser extension does with Web Audio. Instead Windows hands us a copy of what this
//! process (and its children) is sending to the speakers, WASAPI process loopback, or, if that
//! stays silent while Limusic plays, everything on the output device Limusic plays on
//! (`capture.rs`). `analyzer.rs` turns those samples into levels at the panel's frequencies; this
//! module runs both on a thread while the panel is open and sends the frames to the window that
//! asked.
//!
//! Nothing here touches playback: capture is a read-only tap the audio engine provides, and it
//! stops on its own when the panel stops asking for it.

// The analysis only runs where there is a capture to feed it (and in its tests).
#[cfg_attr(not(windows), allow(dead_code))]
mod analyzer;
#[cfg(windows)]
mod capture;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// The quietest level sent; anything below reads as this.
pub const FLOOR_DB: f32 = -120.0;
/// The capture stops when the panel has not asked for it for this long (closed, reloaded, gone).
const KEEPALIVE: Duration = Duration::from_secs(5);

/// One picture of the spectrum: the level at each of the panel's frequencies, in half-decibel
/// steps above [`FLOOR_DB`] (0 is the floor, 240 is 0 dBFS), so a frame is a short list of
/// small numbers.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub levels: Vec<u8>,
    /// Everything the output device plays, not only Limusic: Windows gave the process capture
    /// nothing while Limusic was playing, so the capture moved to the device (see `capture.rs`).
    pub whole_device: bool,
}

/// Log-spaced frequencies from `lo` to `hi`, `points + 1` of them: the same grid as the panel's
/// `freqGrid`, so a frame lines up with the curve point for point.
pub fn log_grid(points: usize, lo: f64, hi: f64) -> Vec<f64> {
    let span = (hi / lo).ln();
    (0..=points).map(|i| lo * (span * i as f64 / points as f64).exp()).collect()
}

/// The capture running for the panel, if any.
#[derive(Default)]
pub struct Spectrum {
    running: Mutex<Option<Running>>,
}

struct Running {
    points: usize,
    stop: Arc<AtomicBool>,
    asked: Arc<Mutex<Instant>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Spectrum {
    /// Start sending frames of `points + 1` levels to `webview`, or keep the running capture
    /// going: the panel calls this every couple of seconds while it is open.
    pub fn start(&self, app: &AppHandle, webview: String, points: usize) -> Result<(), String> {
        let points = points.clamp(16, 1024);
        let mut running = self.running.lock().unwrap();
        if let Some(r) = running.as_ref() {
            if r.points == points && !r.stop.load(Ordering::SeqCst) {
                *r.asked.lock().unwrap() = Instant::now();
                return Ok(());
            }
        }
        *running = None;
        let stop = Arc::new(AtomicBool::new(false));
        let asked = Arc::new(Mutex::new(Instant::now()));
        let app = app.clone();
        let (thread_stop, thread_asked) = (stop.clone(), asked.clone());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("spectrum".into())
            .spawn(move || {
                let freqs = log_grid(points, 20.0, 20_000.0);
                let send = |frame: Frame| {
                    let _ = app.emit_to(webview.as_str(), "spectrum-frame", frame);
                };
                let alive = || {
                    !thread_stop.load(Ordering::SeqCst)
                        && thread_asked.lock().unwrap().elapsed() < KEEPALIVE
                };
                if let Err(e) = run(&freqs, alive, send, ready_tx) {
                    tracing::warn!("spectrum capture stopped: {e}");
                }
                thread_stop.store(true, Ordering::SeqCst);
            })
            .map_err(|e| e.to_string())?;
        // The first answer from the capture: started, or why not (no such API on this system).
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {
                *running = Some(Running { points, stop, asked });
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err("The audio capture did not start in time.".into())
            }
        }
    }

    pub fn stop(&self) {
        *self.running.lock().unwrap() = None;
    }
}

/// Capture, analyse and send until `alive` says stop. `ready` gets one answer: started, or why
/// the capture could not start.
fn run(
    freqs: &[f64],
    alive: impl Fn() -> bool,
    send: impl Fn(Frame),
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        use analyzer::Analyzer;
        // Frames a second at most.
        const FPS: f64 = 60.0;
        let mut analyzer: Option<Analyzer> = None;
        let mut rate = 0;
        let mut last = Instant::now();
        let mut quiet = false;
        let every = Duration::from_secs_f64(1.0 / FPS);
        capture::capture(ready, &alive, |block| {
            // A new analyser for a new rate (the device capture runs at the device's own).
            if rate != block.rate {
                rate = block.rate;
                analyzer = None;
            }
            let a = analyzer.get_or_insert_with(|| Analyzer::new(block.rate as f64, freqs, 3.0));
            match block.samples {
                Some(samples) => a.push(samples, block.channels),
                None => a.push_silence(block.frames),
            }
            if last.elapsed() >= every {
                last = Instant::now();
                let frame = Frame { whole_device: block.whole_device, ..a.frame() };
                // Once everything has faded out, one last frame, then nothing until sound returns.
                let silent = a.silent();
                if !(silent && quiet) {
                    send(frame);
                }
                quiet = silent;
            }
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (freqs, alive, send);
        let message = "The spectrum needs Windows 10 version 2004 or later.".to_string();
        let _ = ready.send(Err(message.clone()));
        Err(message)
    }
}
