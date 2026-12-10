//! Raw Win32 COM WASAPI engine for `--audio-pump` (zero `wasapi` crate dependency).
//!
//! Uses [`crate::com::create`] for enumerator instantiation, loopback flags exclusively on render
//! endpoints, `CoTaskMemFree` RAII guards on COM strings/`WAVEFORMATEX`, explicit
//! `UnregisterEndpointNotificationCallback` before MTA teardown, SDDL DACL named pipes with
//! 44-byte IEEE-float WAV headers, and [`crate::threads::child_spawn`] for pump worker threads.

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::io::{self, BufRead as _, Write as _};
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::ptr::NonNull;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use windows::core::{implement, PCWSTR, PWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{
        CloseHandle, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA,
        ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, HANDLE, HLOCAL, WAIT_OBJECT_0,
    };
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice,
        IMMDeviceCollection, IMMDeviceEnumerator, IMMNotificationClient,
        IMMNotificationClient_Impl, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY,
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE,
        DEVICE_STATE_ACTIVE, EDataFlow, ERole, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    };
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::{
        WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_OUTBOUND,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PropVariantClear, PropVariantToStringAlloc,
    };
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
    };

    use crate::record::contract::{
        Mic, MicList, PartEndWhy, PumpArg, PumpOpen, PumpOpenWhy, PumpReport, PumpRequest,
        PumpSource,
    };
    use crate::record::pump::{EXIT_FATAL, EXIT_OK, EXIT_OPEN_FAILED};
    use crate::record::pump_place::{Fit, PartClock};
    use crate::record::pump_queue::Queue;

    const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: windows::core::GUID =
        windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
    const BUFFER_DURATION_HNS: i64 = 1_000_000;
    const TARGET_RATE: u32 = 48_000;
    const TARGET_CHANNELS: u16 = 2;
    const BYTES_PER_FRAME: usize = 8;
    const QUEUE_CAP_BYTES: usize = 768_000;

    /// RAII COM apartment scope for standalone pump worker threads.
    struct ComMtaGuard;

    impl ComMtaGuard {
        fn enter() -> Result<Self, String> {
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
                .ok()
                .map_err(|e| format!("CoInitializeEx failed: {e}"))?;
            Ok(Self)
        }
    }

    impl Drop for ComMtaGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    /// RAII guard calling `CoTaskMemFree` on Drop.
    struct CoTaskPtr<T>(Option<NonNull<T>>);

    impl<T> CoTaskPtr<T> {
        fn from_raw(ptr: *mut T) -> Self {
            Self(NonNull::new(ptr))
        }

        fn as_ptr(&self) -> *const T {
            self.0.map_or(std::ptr::null(), |p| p.as_ptr().cast_const())
        }
    }

    impl<T> Drop for CoTaskPtr<T> {
        fn drop(&mut self) {
            if let Some(p) = self.0.take() {
                unsafe { CoTaskMemFree(Some(p.as_ptr().cast())) };
            }
        }
    }

    struct LocalMemGuard(Option<*mut c_void>);

    impl Drop for LocalMemGuard {
        fn drop(&mut self) {
            if let Some(p) = self.0.take() {
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(p)));
                }
            }
        }
    }

    struct ThreadEvent(HANDLE);
    unsafe impl Send for ThreadEvent {}
    unsafe impl Sync for ThreadEvent {}

    impl ThreadEvent {
        fn new(manual_reset: bool) -> io::Result<Self> {
            let h = unsafe { CreateEventW(None, manual_reset, false, None) }.map_err(io::Error::from)?;
            Ok(Self(h))
        }

        fn set(&self) {
            let _ = unsafe { SetEvent(self.0) };
        }

        fn reset(&self) {
            let _ = unsafe { ResetEvent(self.0) };
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for ThreadEvent {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    #[implement(IMMNotificationClient)]
    struct DeviceChangeNotifier {
        wake: Arc<ThreadEvent>,
    }

    impl IMMNotificationClient_Impl for DeviceChangeNotifier_Impl {
        fn OnDeviceStateChanged(
            &self,
            _pwstrdeviceid: &PCWSTR,
            _dwnewstate: DEVICE_STATE,
        ) -> windows::core::Result<()> {
            self.wake.set();
            Ok(())
        }

        fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
            self.wake.set();
            Ok(())
        }

        fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
            self.wake.set();
            Ok(())
        }

        fn OnDefaultDeviceChanged(
            &self,
            _flow: EDataFlow,
            _role: ERole,
            _pwstrdefaultdeviceid: &PCWSTR,
        ) -> windows::core::Result<()> {
            self.wake.set();
            Ok(())
        }

        fn OnPropertyValueChanged(
            &self,
            _pwstrdeviceid: &PCWSTR,
            _key: &windows::Win32::Foundation::PROPERTYKEY,
        ) -> windows::core::Result<()> {
            Ok(())
        }
    }

    fn device_id_string(device: &IMMDevice) -> Result<String, String> {
        let pwstr: PWSTR = unsafe { device.GetId() }.map_err(|e| format!("GetId failed: {e}"))?;
        let _guard = CoTaskPtr::from_raw(pwstr.0);
        unsafe { pwstr.to_string() }.map_err(|e| format!("device id utf16 failed: {e}"))
    }

    fn device_friendly_name(device: &IMMDevice) -> String {
        let Ok(store) = (unsafe { device.OpenPropertyStore(STGM_READ) }) else {
            return String::from("Audio Device");
        };
        let Ok(mut val) = (unsafe { store.GetValue(&PKEY_Device_FriendlyName) }) else {
            return String::from("Audio Device");
        };
        let name = match unsafe { PropVariantToStringAlloc(&val) } {
            Ok(pw) => {
                let _g = CoTaskPtr::from_raw(pw.0);
                unsafe { pw.to_string() }.unwrap_or_else(|_| String::from("Audio Device"))
            }
            Err(_) => String::from("Audio Device"),
        };
        unsafe {
            let _ = PropVariantClear(&mut val);
        }
        name
    }

    pub fn enumerate_mics() -> Result<MicList, String> {
        let _com = ComMtaGuard::enter()?;
        let enumerator: IMMDeviceEnumerator = crate::com::create(&MMDeviceEnumerator, CLSCTX_ALL)
            .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;
        let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
            .ok()
            .and_then(|d| device_id_string(&d).ok());
        let collection: IMMDeviceCollection =
            unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) }
                .map_err(|e| format!("EnumAudioEndpoints failed: {e}"))?;
        let count = unsafe { collection.GetCount() }.map_err(|e| format!("GetCount failed: {e}"))?;
        let mut mics = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(dev) = (unsafe { collection.Item(i) }) else {
                continue;
            };
            let Ok(id) = device_id_string(&dev) else {
                continue;
            };
            let name = device_friendly_name(&dev);
            let is_default = default_id.as_deref() == Some(id.as_str());
            mics.push(Mic {
                id,
                name,
                is_default,
            });
        }
        Ok(MicList { mics, default_id })
    }

    fn report_out(sink: &Mutex<()>, report: &PumpReport) {
        if let Ok(line) = serde_json::to_string(report) {
            let _guard = sink.lock().unwrap_or_else(|p| p.into_inner());
            let mut out = io::stdout().lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }

    fn qpc_freq() -> i64 {
        let mut f = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f.max(1)
    }

    fn now_ns(freq: i64) -> i64 {
        let mut ticks = 0i64;
        unsafe {
            let _ = QueryPerformanceCounter(&mut ticks);
        }
        crate::record::contract::qpc_to_ns(ticks, freq).unwrap_or(0)
    }

    /// Desired 48 kHz stereo IEEE-float format requested via `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM`.
    fn target_wave_format() -> WAVEFORMATEXTENSIBLE {
        let block_align = TARGET_CHANNELS * 4;
        let avg_bytes_per_sec = TARGET_RATE * u32::from(block_align);
        let mut ext = WAVEFORMATEXTENSIBLE::default();
        ext.Format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE_TAG,
            nChannels: TARGET_CHANNELS,
            nSamplesPerSec: TARGET_RATE,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: (std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
                - std::mem::size_of::<WAVEFORMATEX>()) as u16,
        };
        ext.Samples.wValidBitsPerSample = 32;
        ext.dwChannelMask = 0x3;
        ext.SubFormat = KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        ext
    }

    fn validate_float_format(wfx: &WAVEFORMATEX) -> bool {
        if wfx.wBitsPerSample != 32 || wfx.nChannels != TARGET_CHANNELS || wfx.nSamplesPerSec != TARGET_RATE {
            return false;
        }
        if wfx.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT {
            return true;
        }
        if wfx.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG
            && (wfx.cbSize as usize)
                >= (std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
                    - std::mem::size_of::<WAVEFORMATEX>())
        {
            let ext = unsafe { &*(wfx as *const WAVEFORMATEX as *const WAVEFORMATEXTENSIBLE) };
            let sub = unsafe { std::ptr::addr_of!(ext.SubFormat).read_unaligned() };
            return sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        }
        false
    }

    struct ActiveEndpoint {
        client: IAudioClient,
        capture: IAudioCaptureClient,
        audio_event: ThreadEvent,
        name: String,
    }

    impl Drop for ActiveEndpoint {
        fn drop(&mut self) {
            let _ = unsafe { self.client.Stop() };
        }
    }

    fn open_device_by_id(enumerator: &IMMDeviceEnumerator, id: &str) -> Option<IMMDevice> {
        let wide: Vec<u16> = id.encode_utf16().chain([0]).collect();
        unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) }.ok()
    }

    fn open_endpoint(
        enumerator: &IMMDeviceEnumerator,
        open: &PumpOpen,
        why: PumpOpenWhy,
    ) -> Result<ActiveEndpoint, String> {
        let fallback = why == PumpOpenWhy::First;
        let device: IMMDevice = match open.source {
            PumpSource::Sys => unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
                .map_err(|e| format!("default render endpoint missing: {e}"))?,
            PumpSource::Mic => {
                if let Some(id) = open.device_id.as_deref().filter(|s| !s.is_empty()) {
                    if let Some(dev) = open_device_by_id(enumerator, id) {
                        dev
                    } else if fallback {
                        unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
                            .map_err(|e| format!("fallback default mic missing: {e}"))?
                    } else {
                        return Err(String::from("target microphone unplugged (no fallback)"));
                    }
                } else {
                    unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
                        .map_err(|e| format!("default capture endpoint missing: {e}"))?
                }
            }
        };

        let name = device_friendly_name(&device);
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("IAudioClient activate failed: {e}"))?;

        let mix_ptr: *mut WAVEFORMATEX =
            unsafe { client.GetMixFormat() }.map_err(|e| format!("GetMixFormat failed: {e}"))?;
        let mix_guard = CoTaskPtr::from_raw(mix_ptr);
        let target = target_wave_format();
        let chosen_ptr: *const WAVEFORMATEX = if !mix_guard.as_ptr().is_null() {
            let mix_ref = unsafe { &*mix_guard.as_ptr() };
            if validate_float_format(mix_ref) {
                mix_guard.as_ptr()
            } else {
                std::ptr::addr_of!(target.Format)
            }
        } else {
            std::ptr::addr_of!(target.Format)
        };

        let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if open.source == PumpSource::Sys {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }

        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                BUFFER_DURATION_HNS,
                0,
                chosen_ptr,
                None,
            )
        }
        .map_err(|e| format!("IAudioClient Initialize failed: {e}"))?;

        let audio_event = ThreadEvent::new(false).map_err(|e| format!("CreateEventW failed: {e}"))?;
        unsafe { client.SetEventHandle(audio_event.raw()) }
            .map_err(|e| format!("SetEventHandle failed: {e}"))?;
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(|e| format!("GetService failed: {e}"))?;
        unsafe { client.Start() }.map_err(|e| format!("IAudioClient Start failed: {e}"))?;

        Ok(ActiveEndpoint {
            client,
            capture,
            audio_event,
            name,
        })
    }

    fn wav_header(rate: u32, channels: u16) -> [u8; 44] {
        let block_align = channels * 4;
        let byte_rate = rate * u32::from(block_align);
        let unknown_sz = 0xFFFF_FFFFu32;
        let mut h = [0u8; 44];
        h[0..4].copy_from_slice(b"RIFF");
        h[4..8].copy_from_slice(&unknown_sz.to_le_bytes());
        h[8..12].copy_from_slice(b"WAVE");
        h[12..16].copy_from_slice(b"fmt ");
        h[16..20].copy_from_slice(&16u32.to_le_bytes());
        h[20..22].copy_from_slice(&(WAVE_FORMAT_IEEE_FLOAT as u16).to_le_bytes());
        h[22..24].copy_from_slice(&channels.to_le_bytes());
        h[24..28].copy_from_slice(&rate.to_le_bytes());
        h[28..32].copy_from_slice(&byte_rate.to_le_bytes());
        h[32..34].copy_from_slice(&block_align.to_le_bytes());
        h[34..36].copy_from_slice(&32u16.to_le_bytes());
        h[36..40].copy_from_slice(b"data");
        h[40..44].copy_from_slice(&unknown_sz.to_le_bytes());
        h
    }

    fn create_secure_pipe(name: &str) -> Result<OwnedHandle, String> {
        let sddl: Vec<u16> = "D:(A;;GA;;;OW)(A;;GA;;;SY)\0".encode_utf16().collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .map_err(|e| format!("SDDL parse failed: {e}"))?;
        let _sd_guard = LocalMemGuard(Some(sd.0));

        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let wide_name: Vec<u16> = std::ffi::OsStr::new(name).encode_wide().chain([0]).collect();
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide_name.as_ptr()),
                PIPE_ACCESS_OUTBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65_536,
                0,
                0,
                Some(&sa),
            )
        };
        if handle.is_invalid() {
            return Err(format!(
                "CreateNamedPipeW({name}) failed: {}",
                io::Error::last_os_error()
            ));
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
    }

    enum StreamCmd {
        StartPart { base_ns: i64 },
        EndPart { end_ns: i64 },
        Quit,
    }

    struct StreamControl {
        wake: Arc<ThreadEvent>,
        queue: Mutex<Option<StreamCmd>>,
    }

    impl StreamControl {
        fn new() -> io::Result<Self> {
            Ok(Self {
                wake: Arc::new(ThreadEvent::new(false)?),
                queue: Mutex::new(None),
            })
        }

        fn send(&self, cmd: StreamCmd) {
            *self.queue.lock().unwrap_or_else(|p| p.into_inner()) = Some(cmd);
            self.wake.set();
        }

        fn take(&self) -> Option<StreamCmd> {
            self.queue.lock().unwrap_or_else(|p| p.into_inner()).take()
        }
    }

    fn connect_pipe_overlapped(pipe: HANDLE, wake: HANDLE) -> Result<bool, u32> {
        let mut ov = OVERLAPPED::default();
        let ev = match ThreadEvent::new(true) {
            Ok(e) => e,
            Err(_) => return Err(1),
        };
        ov.hEvent = ev.raw();
        let res = unsafe { ConnectNamedPipe(pipe, Some(&mut ov)) };
        if res.is_ok() {
            return Ok(true);
        }
        let code = io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
        if code == ERROR_PIPE_CONNECTED.0 {
            return Ok(true);
        }
        if code != ERROR_IO_PENDING.0 {
            return Err(code);
        }
        let handles = [ev.raw(), wake];
        let waited = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if waited == WAIT_OBJECT_0 {
            let mut dummy = 0u32;
            match unsafe { GetOverlappedResult(pipe, &ov, &mut dummy, false) } {
                Ok(()) => Ok(true),
                Err(_) => {
                    let c = io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
                    if c == ERROR_PIPE_CONNECTED.0 {
                        Ok(true)
                    } else {
                        Err(c)
                    }
                }
            }
        } else {
            unsafe {
                let _ = CancelIoEx(pipe, Some(&ov));
                let mut dummy = 0u32;
                let _ = GetOverlappedResult(pipe, &ov, &mut dummy, true);
            }
            Ok(false)
        }
    }

    fn write_all_overlapped(pipe: HANDLE, mut data: &[u8]) -> Result<(), u32> {
        let ev = ThreadEvent::new(true).map_err(|_| 1u32)?;
        while !data.is_empty() {
            let mut ov = OVERLAPPED::default();
            ov.hEvent = ev.raw();
            ev.reset();
            let mut written = 0u32;
            let res = unsafe { WriteFile(pipe, Some(data), Some(&mut written), Some(&mut ov)) };
            let n = if res.is_ok() {
                written as usize
            } else {
                let code = io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
                if code != ERROR_IO_PENDING.0 {
                    return Err(code);
                }
                let _ = unsafe { WaitForSingleObject(ev.raw(), INFINITE) };
                let mut async_written = 0u32;
                unsafe { GetOverlappedResult(pipe, &ov, &mut async_written, false) }
                    .map_err(|_| io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32)?;
                async_written as usize
            };
            data = &data[n..];
        }
        Ok(())
    }

    fn run_stream_worker(
        open: PumpOpen,
        pipe_handle: OwnedHandle,
        ctrl: Arc<StreamControl>,
        stdout_lock: Arc<Mutex<()>>,
        ready_tx: mpsc::Sender<Result<(), String>>,
    ) {
        let _com = match ComMtaGuard::enter() {
            Ok(c) => c,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
        let enumerator: IMMDeviceEnumerator = match crate::com::create(&MMDeviceEnumerator, CLSCTX_ALL) {
            Ok(e) => e,
            Err(err) => {
                let _ = ready_tx.send(Err(format!("MMDeviceEnumerator failed: {err}")));
                return;
            }
        };

        let change_wake = Arc::new(match ThreadEvent::new(false) {
            Ok(e) => e,
            Err(err) => {
                let _ = ready_tx.send(Err(format!("device wake event failed: {err}")));
                return;
            }
        });
        let notifier: IMMNotificationClient = DeviceChangeNotifier {
            wake: change_wake.clone(),
        }
        .into();
        if let Err(err) = unsafe { enumerator.RegisterEndpointNotificationCallback(&notifier) } {
            let _ = ready_tx.send(Err(format!("RegisterEndpointNotificationCallback failed: {err}")));
            return;
        }

        let mut endpoint = match open_endpoint(&enumerator, &open, PumpOpenWhy::First) {
            Ok(ep) => {
                report_out(
                    &stdout_lock,
                    &PumpReport::SourceState {
                        source: open.source,
                        live: true,
                        device_name: Some(ep.name.clone()),
                        why: PumpOpenWhy::First,
                    },
                );
                let _ = ready_tx.send(Ok(()));
                Some(ep)
            }
            Err(err) => {
                report_out(
                    &stdout_lock,
                    &PumpReport::SourceState {
                        source: open.source,
                        live: false,
                        device_name: None,
                        why: PumpOpenWhy::First,
                    },
                );
                let _ = ready_tx.send(Err(err));
                let _ = unsafe { enumerator.UnregisterEndpointNotificationCallback(&notifier) };
                drop(notifier);
                return;
            }
        };

        let freq = qpc_freq();
        let mut fit = Fit::new(TARGET_RATE);
        let mut clock: Option<PartClock> = None;
        let mut queue = Queue::new(QUEUE_CAP_BYTES);
        let mut pipe_connected = false;
        let mut quitting = false;
        let pipe_raw = HANDLE(pipe_handle.as_raw_handle());

        while !quitting {
            if let Some(cmd) = ctrl.take() {
                match cmd {
                    StreamCmd::StartPart { base_ns } => {
                        clock = Some(PartClock::new(base_ns, TARGET_RATE));
                        queue = Queue::new(QUEUE_CAP_BYTES);
                        if !pipe_connected {
                            match connect_pipe_overlapped(pipe_raw, ctrl.wake.raw()) {
                                Ok(true) => {
                                    if write_all_overlapped(pipe_raw, &wav_header(TARGET_RATE, TARGET_CHANNELS))
                                        .is_ok()
                                    {
                                        pipe_connected = true;
                                    } else {
                                        report_out(
                                            &stdout_lock,
                                            &PumpReport::PartEnded {
                                                why: PartEndWhy::PipeBroken,
                                            },
                                        );
                                    }
                                }
                                Ok(false) => {}
                                Err(c) if c == ERROR_PIPE_LISTENING.0 => {}
                                Err(_) => {
                                    report_out(
                                        &stdout_lock,
                                        &PumpReport::PartEnded {
                                            why: PartEndWhy::PipeBroken,
                                        },
                                    );
                                }
                            }
                        }
                    }
                    StreamCmd::EndPart { end_ns } => {
                        if let Some(clk) = clock.as_mut() {
                            let zeros = clk.schedule(end_ns);
                            queue.push_zeros(zeros * BYTES_PER_FRAME as u64);
                            if pipe_connected {
                                while let Some(head) = queue.head(65_536) {
                                    let b = head.bytes().to_vec();
                                    let n = b.len() as u64;
                                    if write_all_overlapped(pipe_raw, &b).is_err() {
                                        pipe_connected = false;
                                        break;
                                    }
                                    queue.consume(n);
                                }
                            }
                        }
                        clock = None;
                        report_out(
                            &stdout_lock,
                            &PumpReport::PartEnded {
                                why: PartEndWhy::Requested,
                            },
                        );
                    }
                    StreamCmd::Quit => {
                        quitting = true;
                        continue;
                    }
                }
            }

            let mut handles = vec![ctrl.wake.raw(), change_wake.raw()];
            if let Some(ep) = endpoint.as_ref() {
                handles.push(ep.audio_event.raw());
            }
            let wait_res = unsafe { WaitForMultipleObjects(&handles, false, 20) };
            let now = now_ns(freq);

            if wait_res.0 == WAIT_OBJECT_0.0 + 1 {
                endpoint = None;
                fit.break_run();
                match open_endpoint(&enumerator, &open, PumpOpenWhy::DeviceChange) {
                    Ok(ep) => {
                        report_out(
                            &stdout_lock,
                            &PumpReport::SourceState {
                                source: open.source,
                                live: true,
                                device_name: Some(ep.name.clone()),
                                why: PumpOpenWhy::DeviceChange,
                            },
                        );
                        endpoint = Some(ep);
                    }
                    Err(_) => {
                        report_out(
                            &stdout_lock,
                            &PumpReport::SourceState {
                                source: open.source,
                                live: false,
                                device_name: None,
                                why: PumpOpenWhy::DeviceChange,
                            },
                        );
                    }
                }
            }

            if let Some(ep) = endpoint.as_ref() {
                loop {
                    let next_frames = match unsafe { ep.capture.GetNextPacketSize() } {
                        Ok(n) => n,
                        Err(_) => {
                            endpoint = None;
                            fit.break_run();
                            break;
                        }
                    };
                    if next_frames == 0 {
                        break;
                    }
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    let mut nbr_frames = 0u32;
                    let mut flags = 0u32;
                    let mut devpos = 0u64;
                    let mut qpc_pos = 0u64;
                    if unsafe {
                        ep.capture.GetBuffer(
                            &mut ptr,
                            &mut nbr_frames,
                            &mut flags,
                            Some(&mut devpos),
                            Some(&mut qpc_pos),
                        )
                    }
                    .is_err()
                    {
                        endpoint = None;
                        fit.break_run();
                        break;
                    }
                    if nbr_frames == 0 {
                        let _ = unsafe { ep.capture.ReleaseBuffer(0) };
                        continue;
                    }
                    let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || ptr.is_null();
                    let disc = (flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32) != 0;
                    let ts_err = (flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32) != 0;
                    let stamp_ns = if qpc_pos > 0 {
                        crate::record::contract::hns_to_ns(qpc_pos as i64).unwrap_or(now)
                    } else {
                        now
                    };
                    let seen = fit.observe(stamp_ns, devpos, disc, ts_err);
                    if let Some(clk) = clock.as_mut() {
                        let placed = clk.place(seen, nbr_frames, now);
                        queue.push_zeros(placed.zeros * BYTES_PER_FRAME as u64);
                        let byte_count = nbr_frames as usize * BYTES_PER_FRAME;
                        let skip_bytes = (placed.skip as usize).min(nbr_frames as usize) * BYTES_PER_FRAME;
                        if byte_count > skip_bytes {
                            let mut pcm = if silent {
                                vec![0u8; byte_count - skip_bytes]
                            } else {
                                let raw_slice = unsafe {
                                    std::slice::from_raw_parts(ptr.add(skip_bytes), byte_count - skip_bytes)
                                };
                                raw_slice.to_vec()
                            };
                            for _ in 0..placed.repeat {
                                if pcm.len() >= BYTES_PER_FRAME {
                                    let tail = pcm[pcm.len() - BYTES_PER_FRAME..].to_vec();
                                    pcm.extend_from_slice(&tail);
                                }
                            }
                            queue.push_real(pcm);
                        }
                    }
                    let _ = unsafe { ep.capture.ReleaseBuffer(nbr_frames) };
                }
            }

            if let Some(clk) = clock.as_mut() {
                let owed = clk.schedule(now);
                queue.push_zeros(owed * BYTES_PER_FRAME as u64);
                if pipe_connected {
                    while let Some(head) = queue.head(65_536) {
                        let b = head.bytes().to_vec();
                        let n = b.len() as u64;
                        queue.set_in_flight(true);
                        let wr = write_all_overlapped(pipe_raw, &b);
                        queue.set_in_flight(false);
                        match wr {
                            Ok(()) => queue.consume(n),
                            Err(c) if c == ERROR_BROKEN_PIPE.0 || c == ERROR_NO_DATA.0 => {
                                pipe_connected = false;
                                report_out(
                                    &stdout_lock,
                                    &PumpReport::PartEnded {
                                        why: PartEndWhy::PipeBroken,
                                    },
                                );
                                break;
                            }
                            Err(_) => {
                                pipe_connected = false;
                                break;
                            }
                        }
                    }
                }
            }
        }

        drop(endpoint);
        let _ = unsafe { enumerator.UnregisterEndpointNotificationCallback(&notifier) };
        drop(notifier);
    }

    pub fn run_session(arg: PumpArg) -> u32 {
        let stdout_lock = Arc::new(Mutex::new(()));
        let mut workers = Vec::with_capacity(arg.opens.len());
        let mut ctrls = Vec::with_capacity(arg.opens.len());
        let mut sources = Vec::with_capacity(arg.opens.len());

        for open in arg.opens {
            let pipe = match create_secure_pipe(&open.pipe) {
                Ok(p) => p,
                Err(why) => {
                    report_out(&stdout_lock, &PumpReport::Fatal { message: why });
                    return EXIT_OPEN_FAILED;
                }
            };
            let ctrl = match StreamControl::new() {
                Ok(c) => Arc::new(c),
                Err(why) => {
                    report_out(
                        &stdout_lock,
                        &PumpReport::Fatal {
                            message: why.to_string(),
                        },
                    );
                    return EXIT_FATAL;
                }
            };
            let (ready_tx, ready_rx) = mpsc::channel();
            let ctrl_clone = ctrl.clone();
            let lock_clone = stdout_lock.clone();
            let src = open.source;
            let thread_name = match src {
                PumpSource::Sys => "audio-pump-sys",
                PumpSource::Mic => "audio-pump-mic",
            };
            let join = match crate::threads::child_spawn(thread_name, move || {
                run_stream_worker(open, pipe, ctrl_clone, lock_clone, ready_tx);
            }) {
                Ok(j) => j,
                Err(why) => {
                    report_out(
                        &stdout_lock,
                        &PumpReport::Fatal {
                            message: why.to_string(),
                        },
                    );
                    return EXIT_FATAL;
                }
            };
            match ready_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => {
                    ctrls.push(ctrl);
                    workers.push(join);
                    sources.push(src);
                }
                Ok(Err(why)) => {
                    for c in &ctrls {
                        c.send(StreamCmd::Quit);
                    }
                    for j in workers {
                        let _ = j.join();
                    }
                    report_out(&stdout_lock, &PumpReport::Fatal { message: why });
                    return EXIT_OPEN_FAILED;
                }
                Err(_) => {
                    for c in &ctrls {
                        c.send(StreamCmd::Quit);
                    }
                    for j in workers {
                        let _ = j.join();
                    }
                    report_out(
                        &stdout_lock,
                        &PumpReport::Fatal {
                            message: String::from("audio endpoint timed out while opening"),
                        },
                    );
                    return EXIT_OPEN_FAILED;
                }
            }
        }

        report_out(&stdout_lock, &PumpReport::Ready { sources });

        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let Ok(text) = line else {
                break;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<PumpRequest>(trimmed) {
                Ok(PumpRequest::StartPart { base_ns }) => {
                    for c in &ctrls {
                        c.send(StreamCmd::StartPart { base_ns });
                    }
                }
                Ok(PumpRequest::EndPart { end_ns }) => {
                    for c in &ctrls {
                        c.send(StreamCmd::EndPart { end_ns });
                    }
                }
                Ok(PumpRequest::Quit) | Err(_) => break,
            }
        }

        for c in &ctrls {
            c.send(StreamCmd::Quit);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        for j in workers {
            if Instant::now() < deadline {
                let _ = j.join();
            }
        }
        EXIT_OK
    }

    pub fn wav_header_for_test(rate: u32, channels: u16) -> [u8; 44] {
        wav_header(rate, channels)
    }

    pub fn format_matches_f32_stereo(wfx: &WAVEFORMATEX) -> bool {
        validate_float_format(wfx)
    }
}

#[cfg(not(windows))]
mod win {
    use crate::record::contract::{MicList, PumpArg};
    use crate::record::pump::EXIT_OPEN_FAILED;

    pub fn enumerate_mics() -> Result<MicList, String> {
        Ok(MicList::default())
    }

    pub fn run_session(_arg: PumpArg) -> u32 {
        EXIT_OPEN_FAILED
    }
}

pub use win::{enumerate_mics, run_session};

#[cfg(all(test, windows))]
mod tests {
    use super::win::{format_matches_f32_stereo, wav_header_for_test};
    use windows::Win32::Media::Audio::{WAVEFORMATEX, WAVEFORMATEXTENSIBLE};
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;

    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: windows::core::GUID =
        windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    #[test]
    fn wav_header_matches_pcm_float32_stereo_layout() {
        let hdr = wav_header_for_test(48_000, 2);
        assert_eq!(&hdr[0..4], b"RIFF");
        assert_eq!(&hdr[8..12], b"WAVE");
        assert_eq!(u16::from_le_bytes([hdr[20], hdr[21]]), WAVE_FORMAT_IEEE_FLOAT as u16);
        assert_eq!(u16::from_le_bytes([hdr[22], hdr[23]]), 2);
        assert_eq!(u32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]), 48_000);
        assert_eq!(u16::from_le_bytes([hdr[34], hdr[35]]), 32);
    }

    #[test]
    fn float_extensible_waveformat_accepts_float32_and_rejects_pcm_int() {
        let mut ext = WAVEFORMATEXTENSIBLE::default();
        ext.Format = WAVEFORMATEX {
            wFormatTag: 0xFFFE,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 384_000,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 22,
        };
        ext.SubFormat = KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        assert!(format_matches_f32_stereo(&ext.Format));

        ext.Format.wFormatTag = 1;
        assert!(!format_matches_f32_stereo(&ext.Format));
    }
}
