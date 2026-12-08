//! The Windows reader around [`super`]'s deadline rules.

use super::{Failure, Pads, ReportSource, Sample, SystemClock, try_candidates};
use crate::controller::switch_report::{NINTENDO, decode};
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HIDP_CAPS, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid,
    HidD_GetPreparsedData, HidP_GetCaps, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, GENERIC_READ, GetLastError, HANDLE,
    WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::OVERLAPPED;
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::PCWSTR;

type RawHandle = *mut c_void;

/// How long to wait for a cancelled read before letting candidate selection continue.
const CANCEL_WAIT: u32 = 500;

// The windows crate's ReadFile wrapper derives its output pointer from a shared slice. Reading
// reports needs a mutable buffer and an OVERLAPPED that Windows may still write to, so call the
// three Kernel32 functions with raw pointers instead.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReadFile(
        hfile: RawHandle,
        lpbuffer: *mut c_void,
        nnumberofbytestoread: u32,
        lpnumberofbytesread: *mut u32,
        lpoverlapped: *mut OVERLAPPED,
    ) -> i32;
    fn CancelIoEx(hfile: RawHandle, lpoverlapped: *const OVERLAPPED) -> i32;
    fn GetOverlappedResult(
        hfile: RawHandle,
        lpoverlapped: *const OVERLAPPED,
        lpnumberofbytes: *mut u32,
        bwait: i32,
    ) -> i32;
}

/// An interface opened for the launcher's own reading. Closing the type closes the reported
/// handle, so a failed candidate cannot remain open while the next one is tried.
struct Interface {
    handle: HANDLE,
    event: HANDLE,
    buffer: Vec<u8>,
    path: Vec<u16>,
    pending: Option<Pending>,
}

/// A timed-out read whose cancellation has not completed yet. Candidate selection must not wait
/// for a driver that never finishes cancellation, but the OVERLAPPED must stay alive until the
/// I/O is done. A short background thread waits for completion and then closes the handle.
struct Pending {
    handle: HANDLE,
    event: HANDLE,
    overlapped: *mut OVERLAPPED,
    _buffer: Vec<u8>,
    path: Vec<u16>,
}

// The cleanup thread owns the handle, its event, and the OVERLAPPED exclusively. Windows keeps
// writing the OVERLAPPED until the cancelled I/O completes, so it is moved rather than borrowed.
unsafe impl Send for Pending {}

impl Pending {
    fn finish(self) {
        let mut ignored = 0u32;
        let _ = unsafe { GetOverlappedResult(self.handle.0, self.overlapped, &mut ignored, 1) };
        let _ = unsafe { CloseHandle(self.event) };
        let _ = unsafe { CloseHandle(self.handle) };
        unsafe { drop(Box::from_raw(self.overlapped)) };
        release_path(&self.path);
    }
}

impl Interface {
    fn open(name: &[u16]) -> Option<Self> {
        let handle = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                // Reads are overlapped so a present but silent device cannot hold the reader.
                FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .ok()?;
        let mut attributes = HIDD_ATTRIBUTES {
            Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        let nintendo = unsafe { HidD_GetAttributes(handle, &mut attributes) }
            && (attributes.VendorID, attributes.ProductID) == NINTENDO;
        if !nintendo {
            let _ = unsafe { CloseHandle(handle) };
            return None;
        }
        let Some(size) = input_report_size(handle) else {
            let _ = unsafe { CloseHandle(handle) };
            return None;
        };
        let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok();
        let Some(event) = event else {
            let _ = unsafe { CloseHandle(handle) };
            return None;
        };
        Some(Self {
            handle,
            event,
            buffer: vec![0u8; size],
            path: name.to_vec(),
            pending: None,
        })
    }
}

impl Drop for Interface {
    fn drop(&mut self) {
        if let Some(pending) = self.pending.take() {
            // Keep the pending owner from being dropped if thread creation fails; the I/O may
            // still write both the OVERLAPPED and the buffer. Leaking is safer than freeing them.
            let pending = std::mem::ManuallyDrop::new(pending);
            let _ = std::thread::Builder::new()
                .name("longshot-switch-pad-cleanup".to_owned())
                .spawn(move || {
                    let pending = std::mem::ManuallyDrop::into_inner(pending);
                    pending.finish();
                });
        } else {
            let _ = unsafe { CloseHandle(self.event) };
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }
}

impl ReportSource for Interface {
    fn read(&mut self, wait: Duration) -> Result<Option<Sample>, Failure> {
        if self.pending.is_some() {
            return Err(Failure::Read);
        }
        let overlapped = Box::into_raw(Box::new(OVERLAPPED {
            hEvent: self.event,
            ..Default::default()
        }));
        let _ = unsafe { ResetEvent(self.event) };
        let mut read = 0u32;
        let read_result = unsafe {
            ReadFile(
                self.handle.0,
                self.buffer.as_mut_ptr().cast(),
                self.buffer.len() as u32,
                &mut read,
                overlapped,
            )
        };
        if read_result == 0 {
            if unsafe { GetLastError() } != ERROR_IO_PENDING {
                unsafe { drop(Box::from_raw(overlapped)) };
                return Err(Failure::Read);
            }
            let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
            if unsafe { WaitForSingleObject(self.event, millis) } != WAIT_OBJECT_0 {
                let _ = unsafe { CancelIoEx(self.handle.0, overlapped) };
                // Give cancellation a short window to finish. If it does not, keep the
                // OVERLAPPED and buffer alive on a background thread so the next candidate can
                // open now. The raw pointer is stable across the state change.
                if unsafe { WaitForSingleObject(self.event, CANCEL_WAIT) } != WAIT_OBJECT_0 {
                    quarantine_path(&self.path);
                    self.pending = Some(Pending {
                        handle: self.handle,
                        event: self.event,
                        overlapped,
                        _buffer: std::mem::take(&mut self.buffer),
                        path: self.path.clone(),
                    });
                    return Err(Failure::Timeout);
                }
                let mut ignored = 0u32;
                let _ = unsafe { GetOverlappedResult(self.handle.0, overlapped, &mut ignored, 0) };
                unsafe { drop(Box::from_raw(overlapped)) };
                return Err(Failure::Timeout);
            }
            let mut transferred = 0u32;
            if unsafe { GetOverlappedResult(self.handle.0, overlapped, &mut transferred, 0) } == 0 {
                unsafe { drop(Box::from_raw(overlapped)) };
                return Err(Failure::Read);
            }
            read = transferred;
        }
        unsafe { drop(Box::from_raw(overlapped)) };
        if read == 0 {
            return Err(Failure::Read);
        }
        let report = self.buffer.get(..read as usize).unwrap_or(&[]);
        Ok(decode(report))
    }
}

fn quarantine() -> &'static Mutex<HashSet<Vec<u16>>> {
    static QUARANTINE: OnceLock<Mutex<HashSet<Vec<u16>>>> = OnceLock::new();
    QUARANTINE.get_or_init(|| Mutex::new(HashSet::new()))
}

fn quarantined(path: &[u16]) -> bool {
    quarantine()
        .lock()
        .map(|paths| paths.contains(path))
        .unwrap_or(true)
}

fn quarantine_path(path: &[u16]) {
    if let Ok(mut paths) = quarantine().lock() {
        paths.insert(path.to_vec());
    }
}

fn release_path(path: &[u16]) {
    if let Ok(mut paths) = quarantine().lock() {
        paths.remove(path);
    }
}

/// The input report length this collection advertises. The Switch Pro Controller's full state
/// report is 64 bytes, but a different collection is not assumed to be the same.
fn input_report_size(handle: HANDLE) -> Option<usize> {
    let mut preparsed = PHIDP_PREPARSED_DATA::default();
    if !unsafe { HidD_GetPreparsedData(handle, &mut preparsed) } {
        return None;
    }
    let mut capabilities = HIDP_CAPS::default();
    let status = unsafe { HidP_GetCaps(preparsed, &mut capabilities) };
    let _ = unsafe { HidD_FreePreparsedData(preparsed) };
    status
        .is_ok()
        .then_some(usize::from(capabilities.InputReportByteLength))
        .filter(|size| (1..=4096).contains(size))
}

/// Every HID interface path that names the Pro Controller. The path is checked before opening so
/// the reader does not disturb other HID devices, and `Interface::open` checks the attributes again.
fn controller_paths() -> Vec<Vec<u16>> {
    let guid = unsafe { HidD_GetHidGuid() };
    let set = unsafe {
        SetupDiGetClassDevsW(
            Some(&guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }
    .ok();
    let Some(set) = set else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for index in 0..256u32 {
        let mut interface = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInterfaces(set, None, &guid, index, &mut interface) }.is_err()
        {
            break;
        }
        let Some(path) = interface_path(set, &interface) else {
            continue;
        };
        let name = String::from_utf16_lossy(&path).to_ascii_lowercase();
        if name.contains("vid_057e") && name.contains("pid_2009") && !quarantined(&path) {
            paths.push(path);
        }
    }
    let _ = unsafe { SetupDiDestroyDeviceInfoList(set) };
    paths
}

fn interface_path(set: HDEVINFO, interface: &SP_DEVICE_INTERFACE_DATA) -> Option<Vec<u16>> {
    use std::mem::{offset_of, size_of};

    type Detail = SP_DEVICE_INTERFACE_DETAIL_DATA_W;
    let mut needed = 0;
    let probe = unsafe {
        SetupDiGetDeviceInterfaceDetailW(set, interface, None, 0, Some(&mut needed), None)
    };
    if !probe.is_err_and(|err| err.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult()) {
        return None;
    }
    let offset = offset_of!(Detail, DevicePath);
    let length = needed as usize;
    if length < size_of::<Detail>().max(offset + size_of::<u16>()) {
        return None;
    }
    // cbSize describes the fixed header. The separate buffer size also includes the UTF-16 path
    // Windows writes after it. u32 storage provides alignment for both the header and the path.
    let mut storage = vec![0u32; length.div_ceil(size_of::<u32>())];
    let detail = storage.as_mut_ptr().cast::<Detail>();
    unsafe {
        (*detail).cbSize = size_of::<Detail>() as u32;
        SetupDiGetDeviceInterfaceDetailW(set, interface, Some(detail), needed, None, None)
    }
    .ok()?;
    let units = unsafe {
        std::slice::from_raw_parts(
            storage.as_ptr().cast::<u8>().add(offset).cast::<u16>(),
            (length - offset) / size_of::<u16>(),
        )
    };
    let end = units.iter().position(|&unit| unit == 0)?;
    Some(units[..=end].to_vec())
}

/// Find a matching interface and keep reading it until it fails. A failed candidate is released
/// before the next one is opened, and a pass that finds nothing waits before looking again.
pub(super) fn reader(pads: Pads) {
    loop {
        let candidates = controller_paths();
        let clock = SystemClock::start();
        let opened = try_candidates(&pads, candidates, |path| Interface::open(&path), &clock);
        pads.quiet();
        std::thread::sleep(if opened {
            Duration::from_millis(300)
        } else {
            Duration::from_secs(1)
        });
    }
}
