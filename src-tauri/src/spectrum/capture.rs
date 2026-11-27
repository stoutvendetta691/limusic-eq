//! What Limusic is playing, from Windows, after mpv's filters (so after the EQ).
//!
//! First choice: WASAPI process loopback (Windows 10 version 2004 and later), which captures only
//! what Limusic and its child processes send to the audio engine. If that stays silent while
//! Limusic's own audio session on some output device is audibly playing (Windows is not handing
//! the app its own sound), the capture moves to that device's loopback: everything the device
//! plays, Limusic included. Frames say which one they show.
//!
//! Both ask for 16-bit stereo at 48 kHz and let the engine convert to that, as Microsoft's
//! application loopback sample does: a process loopback client has no mix format of its own.
//!
//! The capture logs what it receives (`spectrum:` lines in limusic.log), so a spectrum that stays
//! flat can be told apart from one that gets no sound.

use std::mem::ManuallyDrop;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{IUnknown, Interface, Ref, HRESULT};
use windows::Win32::Foundation::{CloseHandle, E_UNEXPECTED, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    eRender, ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    DEVICE_STATE_ACTIVE, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, BLOB, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, SetEvent, WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// How long to wait for the engine before counting the time as silence, in milliseconds. Short
/// enough that the display keeps falling at its own pace when nothing is playing.
const WAIT_MS: u32 = 20;
/// How long the process capture may hear nothing before the app's own output is checked.
const QUIET_BEFORE_CHECK: Duration = Duration::from_secs(2);
/// Above this peak (about -60 dBFS) a capture counts as hearing sound, and Limusic's own session as
/// playing. Not "any sample other than 0": converting silence to 16 bits adds dither of a few
/// steps, which is how the first Windows run's process capture "heard sound" (peak 0.000) while
/// delivering nothing, so the fallback never ran.
const PLAYING_PEAK: f32 = 0.001;

/// Some captured audio, or `frames` frames of nothing.
pub struct Block<'a> {
    pub rate: u32,
    pub channels: usize,
    /// Interleaved, -1.0 to 1.0. `None` when the engine marked the packet silent.
    pub samples: Option<&'a [f32]>,
    pub frames: usize,
    /// Everything the output device plays, not only Limusic (the process capture got nothing).
    pub whole_device: bool,
}

/// Capture until `alive` says stop, handing each packet to `on_block`. `ready` gets one answer
/// as soon as the capture is running or has failed to start.
pub fn capture(
    ready: Sender<Result<(), String>>,
    alive: &impl Fn() -> bool,
    mut on_block: impl FnMut(Block),
) -> Result<(), String> {
    let _com = match Com::init() {
        Ok(com) => com,
        Err(e) => {
            let message = format!("Windows audio is not available here ({e}).");
            let _ = ready.send(Err(message.clone()));
            return Err(message);
        }
    };
    let mut stream = match unsafe { Stream::open_process() } {
        Ok(stream) => {
            let _ = ready.send(Ok(()));
            stream
        }
        Err(e) => {
            let message = format!(
                "Windows could not capture Limusic's audio ({}). The spectrum needs Windows 10 \
                 version 2004 or later.",
                e.message()
            );
            let _ = ready.send(Err(message.clone()));
            return Err(message);
        }
    };
    tracing::info!("spectrum: capturing Limusic's own output (process loopback)");

    let started = Instant::now();
    let mut stats = Stats::default();
    let mut heard = Instant::now();
    let mut next_check = Instant::now();
    let result = loop {
        if !alive() {
            break Ok(());
        }
        let sound = match unsafe {
            stream.read(&mut |block| {
                stats.count(&block);
                on_block(block);
            })
        } {
            Ok(sound) => sound,
            Err(e) => break Err(e.message()),
        };
        if sound {
            if !stats.heard {
                stats.heard = true;
                tracing::info!(
                    "spectrum: hearing sound after {:.1} s ({})",
                    started.elapsed().as_secs_f32(),
                    stream.name()
                );
            }
            heard = Instant::now();
        }
        // The process capture has heard nothing for a while: is Limusic playing anything?
        if !stream.whole_device
            && heard.elapsed() >= QUIET_BEFORE_CHECK
            && Instant::now() >= next_check
        {
            next_check = Instant::now() + Duration::from_secs(1);
            let own = unsafe { own_output() };
            if !stats.checked {
                stats.checked = true;
                match &own {
                    Some((_, peak)) => tracing::info!(
                        "spectrum: process capture quiet; Limusic's own session peak {peak:.5}"
                    ),
                    None => tracing::info!(
                        "spectrum: process capture quiet; no audio session of Limusic found"
                    ),
                }
            }
            if let Some((device, peak)) = own {
                if peak > PLAYING_PEAK {
                    tracing::warn!(
                        "spectrum: Limusic is playing (peak {peak:.3}) but the process capture \
                         hears nothing ({}); capturing the output device instead",
                        stats.summary()
                    );
                    match unsafe { Stream::open_device(&device) } {
                        Ok(s) => {
                            stream = s;
                            heard = Instant::now();
                        }
                        Err(e) => {
                            tracing::warn!("spectrum: device capture failed: {}", e.message());
                            next_check = Instant::now() + Duration::from_secs(30);
                        }
                    }
                }
            }
        }
    };
    tracing::info!(
        "spectrum: stopped after {:.0} s ({}; {})",
        started.elapsed().as_secs_f32(),
        stream.name(),
        stats.summary()
    );
    result
}

/// What the capture received, for the log.
#[derive(Default)]
struct Stats {
    blocks: u64,
    flagged_silent: u64,
    with_sound: u64,
    peak: f32,
    heard: bool,
    checked: bool,
}

impl Stats {
    fn count(&mut self, block: &Block) {
        self.blocks += 1;
        match block.samples {
            None => self.flagged_silent += 1,
            Some(samples) => {
                let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                if peak > PLAYING_PEAK {
                    self.with_sound += 1;
                }
                self.peak = self.peak.max(peak);
            }
        }
    }

    fn summary(&self) -> String {
        format!(
            "{} blocks, {} silent or empty, {} with sound, peak {:.5}",
            self.blocks, self.flagged_silent, self.with_sound, self.peak
        )
    }
}

/// COM for this thread, for as long as the capture runs.
struct Com;

impl Com {
    fn init() -> windows::core::Result<Com> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        Ok(Com)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

/// A Win32 event, closed when dropped.
struct Event(HANDLE);

// SAFETY: an event handle may be waited on, signalled and closed from any thread; the activation
// callback signals it from a Windows thread pool thread.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    fn new() -> windows::core::Result<Event> {
        Ok(Event(unsafe { CreateEventW(None, false, false, None) }?))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Told by Windows when the activation has finished; wakes the thread waiting on it. Objects made
/// with `implement` are agile, as this callback must be. It holds its own reference to the event,
/// so a late call (after the wait gave up) never signals a closed handle.
#[windows_core::implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated {
    done: Arc<Event>,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        unsafe { SetEvent(self.done.0) }
    }
}

/// Where Limusic's own audio session is playing loudest right now: the output device and the
/// session's peak (0 to 1). `None` when no session of this process is found.
unsafe fn own_output() -> Option<(IMMDevice, f32)> {
    unsafe {
        let pid = GetCurrentProcessId();
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
        let mut best: Option<(IMMDevice, f32)> = None;
        for i in 0..devices.GetCount().unwrap_or(0) {
            let Ok(device) = devices.Item(i) else { continue };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(session) = sessions.GetSession(j) else { continue };
                let ours = session
                    .cast::<IAudioSessionControl2>()
                    .and_then(|s| s.GetProcessId())
                    .is_ok_and(|p| p == pid);
                if !ours {
                    continue;
                }
                let Ok(peak) =
                    session.cast::<IAudioMeterInformation>().and_then(|m| m.GetPeakValue())
                else {
                    continue;
                };
                if best.as_ref().is_none_or(|(_, p)| peak > *p) {
                    best = Some((device.clone(), peak));
                }
            }
        }
        best
    }
}

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    /// Signalled by the engine when a packet is ready.
    packets: Event,
    whole_device: bool,
    samples: Vec<f32>,
    format: Format,
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

impl Stream {
    fn name(&self) -> &'static str {
        if self.whole_device {
            "output device loopback"
        } else {
            "process loopback"
        }
    }

    /// The process loopback of this process and its children.
    unsafe fn open_process() -> windows::core::Result<Stream> {
        unsafe {
            let params = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
                ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                    ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                        TargetProcessId: GetCurrentProcessId(),
                        ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                    },
                },
            });
            // Never dropped: the `windows` crate gives PROPVARIANT a Drop that calls
            // PropVariantClear, which would hand this blob (ours, not allocated by COM) to
            // CoTaskMemFree and corrupt the heap. That crashed the app a few seconds after the
            // panel opened.
            let blob = ManuallyDrop::new(PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_BLOB,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: PROPVARIANT_0_0_0 {
                            blob: BLOB {
                                cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                                pBlobData: &*params as *const AUDIOCLIENT_ACTIVATION_PARAMS
                                    as *mut u8,
                            },
                        },
                    }),
                },
            });
            let done = Arc::new(Event::new()?);
            let handler: IActivateAudioInterfaceCompletionHandler =
                Activated { done: done.clone() }.into();
            let operation = ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*blob as *const PROPVARIANT),
                &handler,
            )?;
            if WaitForSingleObject(done.0, 5_000) != WAIT_OBJECT_0 {
                // Windows may still be working on it, with the parameters: leave them be.
                std::mem::forget(params);
                return Err(windows::core::Error::new(
                    E_UNEXPECTED,
                    "the audio engine did not answer",
                ));
            }
            let mut activated = HRESULT(0);
            let mut unknown: Option<IUnknown> = None;
            operation.GetActivateResult(&mut activated, &mut unknown)?;
            activated.ok()?;
            let client: IAudioClient =
                unknown.ok_or_else(|| windows::core::Error::from(E_UNEXPECTED))?.cast()?;
            Self::start(client, false)
        }
    }

    /// The loopback of an output device: everything it plays, in the device's own mix format
    /// (a device loopback refuses the converted 16-bit format the process capture uses).
    unsafe fn open_device(device: &IMMDevice) -> windows::core::Result<Stream> {
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let mix = client.GetMixFormat()?;
            let format = Format::of(mix);
            let result = match format {
                Some(_) => client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    1_000_000,
                    0,
                    mix,
                    None,
                ),
                None => Err(windows::core::Error::new(
                    E_UNEXPECTED,
                    "the device's mix format is not one the spectrum reads",
                )),
            };
            CoTaskMemFree(Some(mix as *const _));
            result?;
            // Polled, not event-driven: the event only paces the wait.
            Self::finish(client, format.unwrap(), true, false)
        }
    }

    /// Initialize `client` for 16-bit stereo at 48 kHz, converted by the engine (process capture).
    unsafe fn start(client: IAudioClient, whole_device: bool) -> windows::core::Result<Stream> {
        unsafe {
            let block_align = CHANNELS * 2;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: CHANNELS,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * block_align as u32,
                nBlockAlign: block_align,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                // A 100 ms buffer; the engine signals every period (about 10 ms).
                1_000_000,
                0,
                &format,
                None,
            )?;
            let format = Format { rate: RATE, channels: CHANNELS as usize, sample: Sample::I16 };
            Self::finish(client, format, whole_device, true)
        }
    }

    unsafe fn finish(
        client: IAudioClient,
        format: Format,
        whole_device: bool,
        events: bool,
    ) -> windows::core::Result<Stream> {
        unsafe {
            let capture: IAudioCaptureClient = client.GetService()?;
            let packets = Event::new()?;
            if events {
                client.SetEventHandle(packets.0)?;
            }
            client.Start()?;
            Ok(Stream {
                client,
                capture,
                packets,
                whole_device,
                samples: Vec::with_capacity(format.rate as usize / 10 * format.channels),
                format,
            })
        }
    }

    /// Wait for the engine (at most `WAIT_MS`), then hand over every packet it has, or a stretch
    /// of silence if it had none. Returns whether any of it was sound (above [`PLAYING_PEAK`]).
    unsafe fn read(&mut self, on_block: &mut impl FnMut(Block)) -> windows::core::Result<bool> {
        let Format { rate, channels, sample } = self.format;
        let woke = unsafe { WaitForSingleObject(self.packets.0, WAIT_MS) };
        let mut got = false;
        let mut sound = false;
        loop {
            if unsafe { self.capture.GetNextPacketSize() }? == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe { self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }?;
            let n = frames as usize;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
            if !silent {
                let count = n * channels;
                let bytes = unsafe { std::slice::from_raw_parts(data, count * sample.bytes()) };
                self.samples.clear();
                sample.convert(bytes, &mut self.samples);
                sound |= self.samples.iter().any(|s| s.abs() > PLAYING_PEAK);
            }
            unsafe { self.capture.ReleaseBuffer(frames) }?;
            got = true;
            on_block(Block {
                rate,
                channels,
                samples: (!silent).then_some(&self.samples[..]),
                frames: n,
                whole_device: self.whole_device,
            });
        }
        // Nothing came: nothing is playing, which the display shows as falling.
        if !got && woke == WAIT_TIMEOUT {
            on_block(Block {
                rate,
                channels,
                samples: None,
                frames: (rate * WAIT_MS / 1000) as usize,
                whole_device: self.whole_device,
            });
        }
        Ok(sound)
    }
}

/// The layout of the captured samples.
#[derive(Clone, Copy)]
struct Format {
    rate: u32,
    channels: usize,
    sample: Sample,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sample {
    I16,
    I24,
    I32,
    F32,
}

impl Sample {
    fn bytes(self) -> usize {
        match self {
            Sample::I16 => 2,
            Sample::I24 => 3,
            Sample::I32 | Sample::F32 => 4,
        }
    }

    /// Little-endian samples to -1.0..1.0.
    fn convert(self, bytes: &[u8], out: &mut Vec<f32>) {
        match self {
            Sample::I16 => out.extend(
                bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0),
            ),
            Sample::I24 => out.extend(
                bytes
                    .chunks_exact(3)
                    .map(|b| i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0),
            ),
            Sample::I32 => out.extend(
                bytes
                    .chunks_exact(4)
                    .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0),
            ),
            Sample::F32 => out.extend(
                bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            ),
        }
    }
}

impl Format {
    /// What a mix format holds, if it is plain PCM or float the spectrum can read.
    unsafe fn of(format: *const WAVEFORMATEX) -> Option<Format> {
        // WAVEFORMATEX is packed: read it as it lies.
        let f = unsafe { std::ptr::read_unaligned(format) };
        let float = match f.wFormatTag as u32 {
            WAVE_FORMAT_PCM => false,
            WAVE_FORMAT_IEEE_FLOAT_TAG => true,
            WAVE_FORMAT_EXTENSIBLE_TAG if f.cbSize >= 22 => {
                let x = unsafe { std::ptr::read_unaligned(format as *const WAVEFORMATEXTENSIBLE) };
                // KSDATAFORMAT_SUBTYPE_PCM and _IEEE_FLOAT differ only in their first field.
                match x.SubFormat.data1 {
                    1 => false,
                    3 => true,
                    _ => return None,
                }
            }
            _ => return None,
        };
        let sample = match (float, f.wBitsPerSample) {
            (true, 32) => Sample::F32,
            (false, 16) => Sample::I16,
            (false, 24) => Sample::I24,
            (false, 32) => Sample::I32,
            _ => return None,
        };
        let channels = f.nChannels as usize;
        (channels > 0 && f.nBlockAlign as usize == channels * sample.bytes()).then_some(Format {
            rate: f.nSamplesPerSec,
            channels,
            sample,
        })
    }
}

const WAVE_FORMAT_IEEE_FLOAT_TAG: u32 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u32 = 0xFFFE;
