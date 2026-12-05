//! Real-time ETW session that counts frame presents per process.
//!
//! DXGI and D3D9 emit one Present_Start per frame. Vulkan and OpenGL apps skip those
//! runtimes, so DxgKrnl events cover them. Each (pid, event) pair is its own stream,
//! and a process's FPS comes from its fastest stream. That avoids double counting when
//! one present emits several kernel events.

use std::collections::{HashMap, VecDeque};
use std::mem::{offset_of, size_of, zeroed};
use std::ptr::null;
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, WIN32_ERROR};
use windows_sys::Win32::System::Diagnostics::Etw::*;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::core::GUID;

const SESSION_NAME: &str = "showfps";

const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
const D3D9: GUID = GUID::from_u128(0x783ACA0A_790E_4D7F_8451_AA850511C6B9);
const DXGKRNL: GUID = GUID::from_u128(0x802EC45A_1E99_4B83_9920_87C98277BA9D);

// Present_Start, PresentMultiplaneOverlay_Start
const DXGI_EVENTS: &[u16] = &[0x2a, 0x37];

// Present_Start
const D3D9_EVENTS: &[u16] = &[0x01];

// Blit_Info, Flip_Info, PresentHistory_Start, Present_Info,
// PresentHistoryDetailed_Start, FlipMultiPlaneOverlay_Info
const DXGKRNL_EVENTS: &[u16] = &[0xa6, 0xa8, 0xab, 0xb8, 0xd7, 0xfc];

const DXGI_KEYWORDS: u64 = 0x8000_0000_0000_0002;
const D3D9_KEYWORDS: u64 = 0x8000_0000_0000_0002;
const DXGKRNL_KEYWORDS: u64 = 0x0800_0001;

// Missing from windows-sys. Makes FlushTimer count milliseconds (Win10+).
const EVENT_TRACE_USE_MS_FLUSH_TIMER: u32 = 0x10;

// Streams below this tag come from a graphics runtime; kernel streams are tagged above it.
const KERNEL_TAG: u16 = 0x100;

#[repr(C)]
struct Properties {
    props: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

struct Stats {
    freq: i64,
    streams: HashMap<(u32, u16), VecDeque<i64>>,
}

static STATS: Mutex<Option<Stats>> = Mutex::new(None);

pub struct Session {
    control: CONTROLTRACE_HANDLE,
}

impl Session {
    pub fn start() -> Result<Session, WIN32_ERROR> {
        let mut freq = 0;
        unsafe { QueryPerformanceFrequency(&mut freq) };
        *STATS.lock().unwrap() = Some(Stats {
            freq,
            streams: HashMap::new(),
        });

        let name = wide(SESSION_NAME);
        let mut control = CONTROLTRACE_HANDLE { Value: 0 };
        let mut props = properties();
        let mut status = unsafe { StartTraceW(&mut control, name.as_ptr(), &mut props.props) };

        // A crashed previous run can leave the session alive.
        if status == ERROR_ALREADY_EXISTS {
            stop_by_name();
            props = properties();
            status = unsafe { StartTraceW(&mut control, name.as_ptr(), &mut props.props) };
        }
        if status != ERROR_SUCCESS {
            return Err(status);
        }

        let session = Session { control };
        enable(control, &DXGI, DXGI_KEYWORDS, DXGI_EVENTS);
        enable(control, &D3D9, D3D9_KEYWORDS, D3D9_EVENTS);
        enable(control, &DXGKRNL, DXGKRNL_KEYWORDS, DXGKRNL_EVENTS);

        let mut logger_name = wide(SESSION_NAME);
        let mut log: EVENT_TRACE_LOGFILEW = unsafe { zeroed() };
        log.LoggerName = logger_name.as_mut_ptr();
        log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME
            | PROCESS_TRACE_MODE_EVENT_RECORD
            | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
        log.Anonymous2.EventRecordCallback = Some(on_event);

        let trace = unsafe { OpenTraceW(&mut log) };
        if trace.Value == u64::MAX {
            return Err(unsafe { windows_sys::Win32::Foundation::GetLastError() });
        }

        // ProcessTrace blocks until the session stops.
        let handle = trace.Value;
        std::thread::spawn(move || unsafe {
            let trace = PROCESSTRACE_HANDLE { Value: handle };
            ProcessTrace(&trace, 1, null(), null());
            CloseTrace(trace);
        });

        Ok(session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut props = properties();
        unsafe {
            ControlTraceW(
                self.control,
                null(),
                &mut props.props,
                EVENT_TRACE_CONTROL_STOP,
            )
        };
    }
}

fn stop_by_name() {
    let name = wide(SESSION_NAME);
    let mut props = properties();
    unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE { Value: 0 },
            name.as_ptr(),
            &mut props.props,
            EVENT_TRACE_CONTROL_STOP,
        )
    };
}

fn properties() -> Properties {
    let mut p: Properties = unsafe { zeroed() };
    p.props.Wnode.BufferSize = size_of::<Properties>() as u32;

    // QPC timestamps, so events compare directly with QueryPerformanceCounter.
    p.props.Wnode.ClientContext = 1;
    p.props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p.props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_USE_MS_FLUSH_TIMER;
    p.props.FlushTimer = 100;
    p.props.BufferSize = 16;
    p.props.MinimumBuffers = 4;
    p.props.MaximumBuffers = 64;
    p.props.LoggerNameOffset = offset_of!(Properties, name) as u32;
    p
}

fn enable(control: CONTROLTRACE_HANDLE, provider: &GUID, keywords: u64, ids: &[u16]) {
    // EVENT_FILTER_EVENT_ID laid out as u16s: [FilterIn | Reserved << 8, Count, Events...]
    let mut filter: Vec<u16> = vec![1, ids.len() as u16];
    filter.extend_from_slice(ids);

    let mut desc = EVENT_FILTER_DESCRIPTOR {
        Ptr: filter.as_ptr() as u64,
        Size: (filter.len() * 2) as u32,
        Type: EVENT_FILTER_TYPE_EVENT_ID,
    };
    let params = ENABLE_TRACE_PARAMETERS {
        Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
        EnableFilterDesc: &mut desc,
        FilterDescCount: 1,
        ..Default::default()
    };

    let level = TRACE_LEVEL_INFORMATION as u8;
    let code = EVENT_CONTROL_CODE_ENABLE_PROVIDER;
    let status = unsafe { EnableTraceEx2(control, provider, code, level, keywords, 0, 0, &params) };

    // The callback filters by ID too, so running unfiltered still gives correct counts.
    if status != ERROR_SUCCESS {
        unsafe { EnableTraceEx2(control, provider, code, level, keywords, 0, 0, null()) };
    }
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    let header = unsafe { &(*record).EventHeader };
    let id = header.EventDescriptor.Id;
    let provider = &header.ProviderId;

    let tag = if same_guid(provider, &DXGI) && DXGI_EVENTS.contains(&id) {
        0
    } else if same_guid(provider, &D3D9) && D3D9_EVENTS.contains(&id) {
        1
    } else if same_guid(provider, &DXGKRNL) && DXGKRNL_EVENTS.contains(&id) {
        KERNEL_TAG | id
    } else {
        return;
    };

    let mut guard = STATS.lock().unwrap();
    let Some(stats) = guard.as_mut() else { return };
    let time = header.TimeStamp;
    let stream = stats.streams.entry((header.ProcessId, tag)).or_default();
    stream.push_back(time);
    while stream.front().is_some_and(|&t| time - t > stats.freq) {
        stream.pop_front();
    }
}

/// Frames per second for `pid`, or None if it presented nothing recently.
pub fn fps(pid: u32) -> Option<f64> {
    let now = now();
    let mut guard = STATS.lock().unwrap();
    let stats = guard.as_mut()?;
    let freq = stats.freq;

    // Delivery lags up to a flush interval, so a short gap is still "live".
    let stale = |s: &VecDeque<i64>| s.back().is_none_or(|&t| now - t > freq * 2);
    stats.streams.retain(|_, s| !stale(s));

    let rate = |s: &VecDeque<i64>| {
        let span = s.back()? - s.front()?;
        (s.len() >= 2 && span > 0).then(|| (s.len() - 1) as f64 * freq as f64 / span as f64)
    };
    let best = |kernel: bool| {
        stats
            .streams
            .iter()
            .filter(|((p, tag), _)| *p == pid && (*tag >= KERNEL_TAG) == kernel)
            .filter_map(|(_, s)| rate(s))
            .reduce(f64::max)
    };
    best(false).or_else(|| best(true))
}

/// Per-stream rates for `pid`, for --debug output.
pub fn debug_streams(pid: u32) -> Vec<(u16, usize)> {
    let guard = STATS.lock().unwrap();
    let Some(stats) = guard.as_ref() else {
        return Vec::new();
    };
    let mut out: Vec<_> = stats
        .streams
        .iter()
        .filter(|((p, _), _)| *p == pid)
        .map(|((_, tag), s)| (*tag, s.len()))
        .collect();
    out.sort();
    out
}

fn now() -> i64 {
    let mut t = 0;
    unsafe { QueryPerformanceCounter(&mut t) };
    t
}

fn same_guid(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
