//! A copy of what this process is playing, from Windows: WASAPI process loopback (Windows 10
//! version 2004 and later). It captures the audio Limusic and its child processes send to the
//! audio engine, after mpv's filters (so after the EQ), and nothing from other programs.
//!
//! The capture asks for 16-bit stereo at 48 kHz and lets the engine convert to that, as
//! Microsoft's application loopback sample does: a process loopback client has no mix format of
//! its own to ask for.

use std::mem::ManuallyDrop;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use windows::core::{IUnknown, Interface, Ref, HRESULT};
use windows::Win32::Foundation::{CloseHandle, E_UNEXPECTED, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, WAVE_FORMAT_PCM,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, BLOB, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, SetEvent, WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// How long to wait for the engine before counting the time as silence, in milliseconds. Short
/// enough that the display keeps falling at its own pace when nothing is playing.
const WAIT_MS: u32 = 20;

/// Some captured audio, or `frames` frames of nothing.
pub struct Block<'a> {
    pub rate: u32,
    pub channels: usize,
    /// Interleaved, -1.0 to 1.0. `None` when the engine marked the packet silent.
    pub samples: Option<&'a [f32]>,
    pub frames: usize,
}

/// Capture until `alive` says stop, handing each packet to `on_block`. `ready` gets one answer
/// as soon as the capture is running or has failed to start.
pub fn process_loopback(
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
    let stream = match unsafe { Stream::open() } {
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
    let result = unsafe { stream.pump(alive, &mut on_block) };
    unsafe {
        let _ = stream.client.Stop();
    }
    result.map_err(|e| e.message())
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

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    /// Signalled by the engine when a packet is ready.
    packets: Event,
}

impl Stream {
    unsafe fn open() -> windows::core::Result<Stream> {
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
            let capture: IAudioCaptureClient = client.GetService()?;
            let packets = Event::new()?;
            client.SetEventHandle(packets.0)?;
            client.Start()?;
            Ok(Stream { client, capture, packets })
        }
    }

    unsafe fn pump(
        &self,
        alive: &impl Fn() -> bool,
        on_block: &mut impl FnMut(Block),
    ) -> windows::core::Result<()> {
        let channels = CHANNELS as usize;
        let mut samples: Vec<f32> = Vec::with_capacity(RATE as usize / 10 * channels);
        while alive() {
            let woke = unsafe { WaitForSingleObject(self.packets.0, WAIT_MS) };
            let mut got = false;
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
                    let raw =
                        unsafe { std::slice::from_raw_parts(data as *const i16, n * channels) };
                    samples.clear();
                    samples.extend(raw.iter().map(|&s| s as f32 / 32_768.0));
                }
                unsafe { self.capture.ReleaseBuffer(frames) }?;
                got = true;
                on_block(Block {
                    rate: RATE,
                    channels,
                    samples: (!silent).then_some(&samples[..]),
                    frames: n,
                });
            }
            // Nothing came: Limusic is not playing anything, which the display shows as falling.
            if !got && woke == WAIT_TIMEOUT {
                on_block(Block {
                    rate: RATE,
                    channels,
                    samples: None,
                    frames: (RATE * WAIT_MS / 1000) as usize,
                });
            }
        }
        Ok(())
    }
}
