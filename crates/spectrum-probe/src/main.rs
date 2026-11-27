//! spectrum-probe: what Windows lets an app capture of what is playing, step by step, for the EQ
//! panel's spectrum (`src-tauri/src/spectrum/capture.rs`).
//!
//! Run it while a song plays in Limusic. For every output device it lists the audio sessions (which
//! process, how loud), the device's mix format, and whether each way of opening a loopback capture
//! works, with the error Windows gives when one does not; the first one that works listens for two
//! seconds. Then, as a separate process, it captures Limusic's own audio (process loopback of
//! Limusic's process tree), and everything except itself. The report is printed and saved to
//! `spectrum-probe-report.txt` in the current folder.
//!
//! Read-only: it plays nothing and changes no setting. Process names are reported without their
//! folders. `spectrum-probe <pid>` probes that process instead of the ones it finds playing.

#[cfg(windows)]
fn main() {
    win::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("spectrum-probe only runs on Windows.");
}

#[cfg(windows)]
mod win {
    use std::mem::ManuallyDrop;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use windows::core::{IUnknown, Interface, Ref, HRESULT, PWSTR};
    use windows::Wdk::System::SystemServices::RtlGetVersion;
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{CloseHandle, E_UNEXPECTED, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, ActivateAudioInterfaceAsync, AudioSessionStateActive,
        AudioSessionStateInactive, IActivateAudioInterfaceAsyncOperation,
        IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
        IAudioCaptureClient, IAudioClient, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
        IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
        AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, DEVICE_STATE_ACTIVE, PROCESS_LOOPBACK_MODE,
        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, BLOB, CLSCTX_ALL, COINIT_MULTITHREADED,
        STGM_READ,
    };
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, SetEvent,
        WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::System::Variant::VT_BLOB;

    type Result<T> = windows::core::Result<T>;

    const LISTEN: Duration = Duration::from_secs(2);
    /// About -60 dBFS: below this a capture "hears nothing" (16-bit dither is far smaller).
    const SOUND: f32 = 0.001;
    const REPORT: &str = "spectrum-probe-report.txt";

    /// Printed as it goes and saved at the end.
    struct Report(String);

    impl Report {
        fn line(&mut self, text: impl AsRef<str>) {
            println!("{}", text.as_ref());
            self.0.push_str(text.as_ref());
            self.0.push_str("\r\n");
        }
    }

    fn error(e: &windows::core::Error) -> String {
        format!("failed, {:#010x} {}", e.code().0 as u32, e.message())
    }

    pub fn main() {
        let mut r = Report(String::new());
        r.line(format!("spectrum-probe {}", env!("CARGO_PKG_VERSION")));
        r.line(windows_version());
        let pid = std::env::args().skip(1).find_map(|a| a.parse::<u32>().ok());
        match unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
            Ok(()) => {
                if let Err(e) = unsafe { probe(&mut r, pid) } {
                    r.line(format!("stopped: {}", error(&e)));
                }
            }
            Err(e) => r.line(format!("COM: {}", error(&e))),
        }
        match std::fs::write(REPORT, &r.0) {
            Ok(()) => println!("\nSaved as {REPORT} in this folder."),
            Err(e) => println!("\nCould not save {REPORT}: {e}"),
        }
        println!("Press Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }

    fn windows_version() -> String {
        let mut v = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        let _ = unsafe { RtlGetVersion(&mut v) };
        format!("Windows {}.{} build {}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber)
    }

    /// A process playing on some device, from its audio sessions.
    struct Player {
        pid: u32,
        name: String,
        peak: f32,
    }

    unsafe fn probe(r: &mut Report, pid: Option<u32>) -> Result<()> {
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let default_device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok();
            let default = default_device.as_ref().and_then(|d| id_of(d));
            let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            let count = devices.GetCount()?;
            r.line(format!("\nOutput devices: {count}"));
            let mut players: Vec<Player> = Vec::new();
            for i in 0..count {
                let device = match devices.Item(i) {
                    Ok(d) => d,
                    Err(e) => {
                        r.line(format!("\n[{i}] {}", error(&e)));
                        continue;
                    }
                };
                let is_default = default.is_some() && id_of(&device) == default;
                r.line(format!(
                    "\n[{i}] {}{}",
                    friendly_name(&device),
                    if is_default { " (default)" } else { "" }
                ));
                sessions(r, &device, &mut players);
                device_loopback(r, &device);
            }

            r.line("\nProcess loopback, from this separate process:");
            let mut targets: Vec<(u32, String)> = Vec::new();
            match pid {
                Some(pid) => targets.push((pid, process_name(pid))),
                None => {
                    players.sort_by(|a, b| b.peak.total_cmp(&a.peak));
                    for p in &players {
                        let limusic = p.name.to_lowercase().starts_with("limusic");
                        if (limusic || p.peak > SOUND)
                            && targets.len() < 4
                            && !targets.iter().any(|(t, _)| *t == p.pid)
                        {
                            targets.push((p.pid, p.name.clone()));
                        }
                    }
                }
            }
            if targets.is_empty() {
                r.line("  no process is playing anything: start a song in Limusic, then run this again");
            }
            for (pid, name) in targets {
                let label = format!("pid {pid} {name} and its children");
                process_loopback(r, &label, pid, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE);
            }
            process_loopback(
                r,
                "everything except this probe",
                GetCurrentProcessId(),
                PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            );

            // Limusic opens the device's loopback while its own process capture is still running.
            r.line(
                "\nDefault device's loopback while this probe runs a process capture of itself:",
            );
            match default_device {
                Some(device) => match held_process_capture() {
                    Ok((client, _event)) => {
                        r.line(format!("  {}", device_loopback_once(&device)));
                        let _ = client.Stop();
                    }
                    Err(e) => r.line(format!("  process capture of this probe: {}", error(&e))),
                },
                None => r.line("  no default output device"),
            }
            Ok(())
        }
    }

    /// A started process capture of this probe's own tree, as Limusic holds one of its own.
    unsafe fn held_process_capture() -> Result<(IAudioClient, Event)> {
        unsafe {
            let client = open_process_loopback(
                GetCurrentProcessId(),
                PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            )?;
            let event = Event::new()?;
            client.SetEventHandle(event.0)?;
            client.Start()?;
            Ok((client, event))
        }
    }

    /// What Limusic does: the device's loopback in its mix format with a 100 ms buffer.
    unsafe fn device_loopback_once(device: &IMMDevice) -> String {
        unsafe {
            let client = match device.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                Ok(c) => c,
                Err(e) => return format!("activate {}", error(&e)),
            };
            let mix = match client.GetMixFormat() {
                Ok(m) => m,
                Err(e) => return format!("mix format {}", error(&e)),
            };
            let result = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                1_000_000,
                0,
                mix,
                None,
            );
            let format = Format::of(mix);
            CoTaskMemFree(Some(mix as *const _));
            match (result, format) {
                (Err(e), _) => format!("initialize {}", error(&e)),
                (Ok(()), Some(f)) => format!(
                    "initialize ok; {}",
                    listen(&client, f, false).unwrap_or_else(|e| error(&e))
                ),
                (Ok(()), None) => "initialize ok".into(),
            }
        }
    }

    unsafe fn id_of(device: &IMMDevice) -> Option<String> {
        unsafe {
            let id = device.GetId().ok()?;
            let text = id.to_string().ok();
            CoTaskMemFree(Some(id.0 as *const _));
            text
        }
    }

    unsafe fn friendly_name(device: &IMMDevice) -> String {
        unsafe {
            device
                .OpenPropertyStore(STGM_READ)
                .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
                .map(|v| v.to_string())
                .unwrap_or_else(|e| format!("(no name: {})", error(&e)))
        }
    }

    /// The executable's file name, without its folder.
    fn process_name(pid: u32) -> String {
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return "(name not readable)".into();
            };
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let name = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .map(|()| {
                let path = String::from_utf16_lossy(&buf[..len as usize]);
                path.rsplit(['\\', '/']).next().unwrap_or_default().to_string()
            })
            .unwrap_or_else(|_| "(name not readable)".into());
            let _ = CloseHandle(process);
            name
        }
    }

    /// The device's audio sessions: whose, active or not, and the loudest of a few readings.
    unsafe fn sessions(r: &mut Report, device: &IMMDevice, players: &mut Vec<Player>) {
        unsafe {
            let list = device
                .Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)
                .and_then(|m| m.GetSessionEnumerator());
            let list = match list {
                Ok(l) => l,
                Err(e) => return r.line(format!("  sessions: {}", error(&e))),
            };
            for j in 0..list.GetCount().unwrap_or(0) {
                let Ok(session) = list.GetSession(j) else { continue };
                let pid = session
                    .cast::<IAudioSessionControl2>()
                    .and_then(|s| s.GetProcessId())
                    .unwrap_or(0);
                let state = match session.GetState() {
                    Ok(s) if s == AudioSessionStateActive => "active",
                    Ok(s) if s == AudioSessionStateInactive => "inactive",
                    Ok(_) => "expired",
                    Err(_) => "state unknown",
                };
                let meter = session.cast::<IAudioMeterInformation>();
                let mut peak = -1.0f32;
                for _ in 0..10 {
                    if let Some(p) = meter.as_ref().ok().and_then(|m| m.GetPeakValue().ok()) {
                        peak = peak.max(p);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let name = if pid == 0 { "system sounds".into() } else { process_name(pid) };
                r.line(format!("  session: pid {pid} {name}, {state}, peak {peak:.4}"));
                if pid != 0 && pid != GetCurrentProcessId() {
                    players.push(Player { pid, name, peak });
                }
            }
        }
    }

    /// Each way of opening the device's loopback, on a fresh client; the first that works listens.
    unsafe fn device_loopback(r: &mut Report, device: &IMMDevice) {
        unsafe {
            let first = match device.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                Ok(c) => c,
                Err(e) => return r.line(format!("  activate the audio client: {}", error(&e))),
            };
            let mix = match first.GetMixFormat() {
                Ok(m) => m,
                Err(e) => return r.line(format!("  mix format: {}", error(&e))),
            };
            r.line(format!("  mix format: {}", describe(mix)));
            let mut closest: *mut WAVEFORMATEX = std::ptr::null_mut();
            let supported =
                first.IsFormatSupported(AUDCLNT_SHAREMODE_SHARED, mix, Some(&mut closest));
            if !closest.is_null() {
                CoTaskMemFree(Some(closest as *const _));
            }
            r.line(format!("  mix format supported in shared mode: {}", hr(supported)));
            let (mut default_period, mut min_period) = (0i64, 0i64);
            match first.GetDevicePeriod(Some(&mut default_period), Some(&mut min_period)) {
                Ok(()) => r.line(format!(
                    "  device period: {:.1} ms (minimum {:.1} ms)",
                    default_period as f64 / 10_000.0,
                    min_period as f64 / 10_000.0
                )),
                Err(e) => r.line(format!("  device period: {}", error(&e))),
            }
            drop(first);

            let pcm16 = pcm16();
            let mix_format = Format::of(mix);
            let tries: [(&str, u32, i64, *const WAVEFORMATEX, Option<Format>); 5] = [
                (
                    "loopback, mix format, 100 ms buffer (what Limusic does)",
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    1_000_000,
                    mix,
                    mix_format,
                ),
                (
                    "loopback, mix format, default buffer",
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    0,
                    mix,
                    mix_format,
                ),
                (
                    "loopback, mix format, 1 s buffer",
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    10_000_000,
                    mix,
                    mix_format,
                ),
                (
                    "loopback with event callback, mix format",
                    AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    0,
                    mix,
                    mix_format,
                ),
                (
                    "loopback converted to 48 kHz 16-bit stereo",
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    1_000_000,
                    &pcm16,
                    Some(Format { rate: 48_000, channels: 2, sample: Sample::I16 }),
                ),
            ];
            let mut listened = false;
            for (label, flags, buffer, format_ptr, format) in tries {
                let client = match device.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                    Ok(c) => c,
                    Err(e) => {
                        r.line(format!("  {label}: activate {}", error(&e)));
                        continue;
                    }
                };
                match client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    buffer,
                    0,
                    format_ptr,
                    None,
                ) {
                    Err(e) => r.line(format!("  {label}: initialize {}", error(&e))),
                    Ok(()) if listened => r.line(format!("  {label}: initialize ok")),
                    Ok(()) => {
                        let evented = flags & AUDCLNT_STREAMFLAGS_EVENTCALLBACK != 0;
                        let heard = match format {
                            Some(f) => listen(&client, f, evented).unwrap_or_else(|e| error(&e)),
                            None => "not listened: a sample format this probe does not read".into(),
                        };
                        r.line(format!("  {label}: initialize ok; {heard}"));
                        listened = true;
                    }
                }
            }
            CoTaskMemFree(Some(mix as *const _));
        }
    }

    fn hr(h: HRESULT) -> String {
        if h.is_ok() {
            if h.0 == 0 {
                "yes".into()
            } else {
                format!("yes with a note, {:#010x}", h.0 as u32)
            }
        } else {
            format!("no, {:#010x} {}", h.0 as u32, h.message())
        }
    }

    fn pcm16() -> WAVEFORMATEX {
        WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        }
    }

    unsafe fn describe(format: *const WAVEFORMATEX) -> String {
        let f = unsafe { std::ptr::read_unaligned(format) };
        let (tag, channels, rate, bits, align, extra) = (
            f.wFormatTag,
            f.nChannels,
            f.nSamplesPerSec,
            f.wBitsPerSample,
            f.nBlockAlign,
            f.cbSize,
        );
        let mut text = format!(
            "tag {tag:#06x}, {channels} channels, {rate} Hz, {bits} bits, block {align}, extra {extra} bytes"
        );
        if tag == 0xFFFE && extra >= 22 {
            let x = unsafe { std::ptr::read_unaligned(format as *const WAVEFORMATEXTENSIBLE) };
            let valid = unsafe { x.Samples.wValidBitsPerSample };
            let (mask, sub) = (x.dwChannelMask, x.SubFormat);
            text += &format!(", valid bits {valid}, channel mask {mask:#x}, subformat {sub:?}");
        }
        text += match unsafe { Format::of(format) } {
            Some(_) => " (readable)",
            None => " (NOT a format Limusic's spectrum reads)",
        };
        text
    }

    /// Start `client`, read for [`LISTEN`], and say what came.
    unsafe fn listen(client: &IAudioClient, format: Format, evented: bool) -> Result<String> {
        unsafe {
            let capture: IAudioCaptureClient = client.GetService()?;
            let event = if evented {
                let e = Event::new()?;
                client.SetEventHandle(e.0)?;
                Some(e)
            } else {
                None
            };
            client.Start()?;
            let start = Instant::now();
            let (mut packets, mut frames, mut silent, mut peak) = (0u32, 0u64, 0u32, 0f32);
            let mut samples = Vec::new();
            while start.elapsed() < LISTEN {
                match &event {
                    Some(e) => {
                        WaitForSingleObject(e.0, 50);
                    }
                    None => std::thread::sleep(Duration::from_millis(10)),
                }
                while capture.GetNextPacketSize()? > 0 {
                    let mut data = std::ptr::null_mut();
                    let mut n = 0u32;
                    let mut flags = 0u32;
                    capture.GetBuffer(&mut data, &mut n, &mut flags, None, None)?;
                    packets += 1;
                    frames += n as u64;
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        silent += 1;
                    } else {
                        let bytes = std::slice::from_raw_parts(
                            data,
                            n as usize * format.channels * format.sample.bytes(),
                        );
                        samples.clear();
                        format.sample.convert(bytes, &mut samples);
                        peak = samples.iter().fold(peak, |p, s| p.max(s.abs()));
                    }
                    capture.ReleaseBuffer(n)?;
                }
            }
            let _ = client.Stop();
            Ok(format!(
                "{packets} packets, {:.2} s of audio, {silent} flagged silent, peak {peak:.5}: {}",
                frames as f64 / format.rate as f64,
                if peak > SOUND { "HEARS SOUND" } else { "hears nothing" }
            ))
        }
    }

    /// Process loopback of `pid`'s tree (or of everything but it), as capture.rs opens it.
    unsafe fn process_loopback(r: &mut Report, label: &str, pid: u32, mode: PROCESS_LOOPBACK_MODE) {
        let result = unsafe { open_process_loopback(pid, mode) }.and_then(|client| unsafe {
            listen(&client, Format { rate: 48_000, channels: 2, sample: Sample::I16 }, true)
        });
        match result {
            Ok(heard) => r.line(format!("  {label}: {heard}")),
            Err(e) => r.line(format!("  {label}: {}", error(&e))),
        }
    }

    unsafe fn open_process_loopback(pid: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<IAudioClient> {
        unsafe {
            let params = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
                ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                    ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                        TargetProcessId: pid,
                        ProcessLoopbackMode: mode,
                    },
                },
            });
            // Never dropped: PROPVARIANT's Drop would hand our blob to CoTaskMemFree.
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
                std::mem::forget(params);
                return Err(windows::core::Error::new(
                    E_UNEXPECTED,
                    "activation did not finish in 5 s",
                ));
            }
            let mut activated = HRESULT(0);
            let mut unknown: Option<IUnknown> = None;
            operation.GetActivateResult(&mut activated, &mut unknown)?;
            activated.ok()?;
            let client: IAudioClient =
                unknown.ok_or_else(|| windows::core::Error::from(E_UNEXPECTED))?.cast()?;
            let format = pcm16();
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                1_000_000,
                0,
                &format,
                None,
            )?;
            Ok(client)
        }
    }

    struct Event(HANDLE);

    // A kernel event handle may be signalled from any thread.
    unsafe impl Send for Event {}
    unsafe impl Sync for Event {}

    impl Event {
        fn new() -> Result<Event> {
            Ok(Event(unsafe { CreateEventW(None, false, false, None) }?))
        }
    }

    impl Drop for Event {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    #[windows_core::implement(IActivateAudioInterfaceCompletionHandler)]
    struct Activated {
        done: Arc<Event>,
    }

    impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
        fn ActivateCompleted(
            &self,
            _operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
        ) -> Result<()> {
            unsafe { SetEvent(self.done.0) }
        }
    }

    #[derive(Clone, Copy)]
    struct Format {
        rate: u32,
        channels: usize,
        sample: Sample,
    }

    impl Format {
        /// As capture.rs reads a mix format.
        unsafe fn of(format: *const WAVEFORMATEX) -> Option<Format> {
            let f = unsafe { std::ptr::read_unaligned(format) };
            let float = match f.wFormatTag as u32 {
                WAVE_FORMAT_PCM => false,
                3 => true,
                0xFFFE if f.cbSize >= 22 => {
                    let x =
                        unsafe { std::ptr::read_unaligned(format as *const WAVEFORMATEXTENSIBLE) };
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
            (channels > 0 && f.nBlockAlign as usize == channels * sample.bytes())
                .then_some(Format { rate: f.nSamplesPerSec, channels, sample })
        }
    }

    #[derive(Clone, Copy)]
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

        fn convert(self, bytes: &[u8], out: &mut Vec<f32>) {
            match self {
                Sample::I16 => out.extend(
                    bytes
                        .chunks_exact(2)
                        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0),
                ),
                Sample::I24 => {
                    out.extend(bytes.chunks_exact(3).map(|b| {
                        i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0
                    }))
                }
                Sample::I32 => out.extend(bytes.chunks_exact(4).map(|b| {
                    i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0
                })),
                Sample::F32 => out.extend(
                    bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                ),
            }
        }
    }
}
