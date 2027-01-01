//! gate.rs — usbgate.sys kontrol kanalı (`\\.\USBGATE`) istemcisi.
//! USB/IP YOK: sürücüyle doğrudan IOCTL konuşur (UNG'nin UsbService64 ↔ vuhub kanalı karşılığı).
#![cfg(windows)]

use crate::bridge::{DeviceIo, VirtualHost};
use crate::proto::*;
use std::ffi::c_void;
use std::sync::Arc;

type Handle = *mut c_void;

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(lp: *const u16, access: u32, share: u32, sa: *mut c_void, disp: u32,
                   flags: u32, tmpl: Handle) -> Handle;
    fn DeviceIoControl(h: Handle, code: u32, inbuf: *const c_void, inlen: u32,
                       outbuf: *mut c_void, outlen: u32, ret: *mut u32, ov: *mut c_void) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn CreateEventW(sa: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn GetOverlappedResult(h: Handle, ov: *mut Overlapped, transferred: *mut u32, wait: i32) -> i32;
}

/// Senkron (FILE_FLAG_OVERLAPPED'siz) bir tanıtıcıda NT IO yöneticisi istekleri SIRAYA sokar:
/// bekleyen bir STUB_XFER (ör. toplu IN okuması) aynı tanıtıcıdan giden tüm IOCTL'leri kilitler.
/// Bu yüzden tanıtıcı OVERLAPPED açılır ve her çağrı kendi OVERLAPPED'ı ile yürütülür.
#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    h_event: Handle,
}

const INVALID_HANDLE: Handle = -1isize as Handle;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const FILE_SHARE_RW: u32 = 0x3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const ERROR_IO_PENDING: i32 = 997;

/// CTL_CODE(FILE_DEVICE_UNKNOWN=0x22, 0x800+n, METHOD_BUFFERED, FILE_ANY_ACCESS)
const fn ioctl(n: u32) -> u32 {
    (0x22 << 16) | ((0x800 + n) << 2)
}
pub const IOCTL_ADD: u32 = ioctl(0);
pub const IOCTL_REMOVE: u32 = ioctl(1);
pub const IOCTL_STATUS: u32 = ioctl(2);
pub const IOCTL_PING: u32 = ioctl(3);
pub const IOCTL_SET_DESC: u32 = ioctl(4);
pub const IOCTL_URB_WAIT: u32 = ioctl(5);
pub const IOCTL_URB_DONE: u32 = ioctl(6);
pub const IOCTL_STUB_XFER: u32 = ioctl(7);
pub const IOCTL_STUB_INFO: u32 = ioctl(8);
pub const IOCTL_RAW_XFER: u32 = ioctl(9);

/// Host tanilama: sanal PDO'ya dogrudan kontrol transferi URB'si (tunel testi).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RawXfer {
    pub port: u32,
    pub setup: [u8; 8],
    pub len: u32,
    pub status: u32,
    pub actual: u32,
    pub data: [u8; 4096],
}

impl Default for RawXfer {
    fn default() -> Self { unsafe { std::mem::zeroed() } }
}

pub const GATE_MAGIC: u32 = 0x5648_5542;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Ping {
    pub magic: u32,
    pub version: u32,
    pub port_count: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct AddReq {
    pub port: u32,
    pub vid: u16,
    pub pid: u16,
    pub speed: u16,
    pub reserved: u16,
    pub busid: [u16; 32],
}

impl AddReq {
    pub fn new(port: u32, vid: u16, pid: u16, speed: u16, busid: &str) -> Self {
        let mut r = AddReq { port, vid, pid, speed, ..Default::default() };
        for (i, ch) in busid.encode_utf16().take(31).enumerate() {
            r.busid[i] = ch;
        }
        r
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DescReq {
    pub port: u32,
    pub desc_len: u32,
    pub desc: [u8; 512],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UrbXfer {
    pub port: u32,
    pub function: u32,
    pub tag: u32,
    pub buffer_len: u32,
    pub status: u32,
    pub setup: [u8; 8],
    /// Endpoint adresi (0x00 kontrol, 0x81 IN, 0x02 OUT …). Sürücüde `Pad[4]` yerine geçti.
    pub endpoint: u8,
    pub pad: [u8; 3],
    pub data: [u8; 65536],
}

impl Default for UrbXfer {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct StubInfo {
    pub present: u32,
    pub vid: u16,
    pub pid: u16,
    pub speed: u16,
    pub reserved: u16,
    pub busid: [u16; 32],
}

impl StubInfo {
    pub fn busid_str(&self) -> String {
        let end = self.busid.iter().position(|&c| c == 0).unwrap_or(self.busid.len());
        String::from_utf16_lossy(&self.busid[..end])
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct PortInfo {
    pub present: u8,
    pub reserved0: u8,
    pub vid: u16,
    pub pid: u16,
    pub speed: u16,
    pub resets: u32,
    pub busid: [u16; 32],
}

impl PortInfo {
    pub fn busid_str(&self) -> String {
        let end = self.busid.iter().position(|&c| c == 0).unwrap_or(self.busid.len());
        String::from_utf16_lossy(&self.busid[..end])
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GateStatus {
    pub version: u32,
    pub port_count: u32,
    pub ports: [PortInfo; 8],
    pub dbg: [u32; 24],
}

impl Default for GateStatus {
    fn default() -> Self { unsafe { std::mem::zeroed() } }
}

// ---------------------------------------------------------------------------
// UrbXfer ↔ UrbMsg dönüşümleri
// ---------------------------------------------------------------------------

/// Sürücü xfer'ından kanal iletisi kurar.
/// `response = false`: istek (IN'de veri yok, `buffer_len` istenen uzunluk).
/// `response = true`: tamamlanma (IN'de `data` gerçek veri, `buffer_len` aktarılan).
pub fn xfer_to_msg(x: &UrbXfer, response: bool) -> UrbMsg {
    let is_in = if x.function as u16 == URB_FN_CONTROL_TRANSFER {
        x.setup[0] & 0x80 != 0
    } else {
        x.endpoint & 0x80 != 0
    };
    let n = (x.buffer_len as usize).min(x.data.len());
    let data = if is_in {
        if response { x.data[..n].to_vec() } else { Vec::new() }
    } else if response {
        Vec::new()
    } else {
        x.data[..n].to_vec()
    };
    UrbMsg {
        port: x.port as u8,
        endpoint: x.endpoint,
        flags: if is_in { URB_FLAG_IN } else { 0 },
        function: x.function as u16,
        tag: x.tag,
        status: x.status,
        buffer_len: x.buffer_len,
        setup: x.setup,
        data,
    }
}

/// Kanal iletisinden sürücü xfer'ı kurar (`tag` iletiden gelir).
pub fn msg_to_xfer(m: &UrbMsg) -> UrbXfer {
    let mut x = UrbXfer::default();
    x.port = m.port as u32;
    x.function = m.function as u32;
    x.tag = m.tag;
    x.status = m.status;
    x.setup = m.setup;
    x.endpoint = m.endpoint;
    x.buffer_len = m.buffer_len;
    if !m.is_in() || !m.data.is_empty() {
        let n = m.data.len().min(x.data.len());
        x.data[..n].copy_from_slice(&m.data[..n]);
    }
    x
}

pub struct GateCtl {
    h: Handle,
}
unsafe impl Send for GateCtl {}
unsafe impl Sync for GateCtl {}

impl GateCtl {
    /// `\\.\USBGATE` kontrol cihazını açar.
    pub fn open() -> std::io::Result<Self> {
        let path: Vec<u16> = "\\\\.\\USBGATE\0".encode_utf16().collect();
        let h = unsafe {
            CreateFileW(path.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_RW,
                        std::ptr::null_mut(), OPEN_EXISTING, FILE_FLAG_OVERLAPPED,
                        std::ptr::null_mut())
        };
        if h == INVALID_HANDLE {
            return Err(std::io::Error::last_os_error());
        }
        Ok(GateCtl { h })
    }

    pub fn ioctl(&self, code: u32, input: &[u8], output: &mut [u8]) -> std::io::Result<usize> {
        let ev = unsafe { CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()) };
        if ev.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, h_event: ev };
        let mut ret: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(self.h, code,
                            input.as_ptr() as *const c_void, input.len() as u32,
                            output.as_mut_ptr() as *mut c_void, output.len() as u32,
                            &mut ret, &mut ov as *mut Overlapped as *mut c_void)
        };
        let res = if ok != 0 {
            Ok(ret as usize)
        } else {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_IO_PENDING) {
                let mut got: u32 = 0;
                let r = unsafe { GetOverlappedResult(self.h, &mut ov, &mut got, 1) };
                if r != 0 { Ok(got as usize) } else { Err(std::io::Error::last_os_error()) }
            } else {
                Err(e)
            }
        };
        unsafe { CloseHandle(ev) };
        res
    }

    pub fn ioctl_struct<T: Copy>(&self, code: u32, input: Option<&T>, out_len: usize) -> std::io::Result<Vec<u8>> {
        let mut out = vec![0u8; out_len];
        let in_bytes: &[u8] = match input {
            Some(v) => unsafe { std::slice::from_raw_parts(v as *const T as *const u8, std::mem::size_of::<T>()) },
            None => &[],
        };
        self.ioctl(code, in_bytes, &mut out)?;
        Ok(out)
    }

    pub fn ping(&self) -> std::io::Result<Ping> {
        let v = self.ioctl_struct::<u8>(IOCTL_PING, None, std::mem::size_of::<Ping>())?;
        Ok(unsafe { std::ptr::read_unaligned(v.as_ptr() as *const Ping) })
    }

    pub fn status(&self) -> std::io::Result<GateStatus> {
        let v = self.ioctl_struct::<u8>(IOCTL_STATUS, None, std::mem::size_of::<GateStatus>())?;
        Ok(unsafe { std::ptr::read_unaligned(v.as_ptr() as *const GateStatus) })
    }

    pub fn stub_info(&self) -> std::io::Result<StubInfo> {
        let v = self.ioctl_struct::<u8>(IOCTL_STUB_INFO, None, std::mem::size_of::<StubInfo>())?;
        Ok(unsafe { std::ptr::read_unaligned(v.as_ptr() as *const StubInfo) })
    }

    pub fn add(&self, req: &AddReq) -> std::io::Result<()> {
        self.ioctl_struct(IOCTL_ADD, Some(req), 0).map(|_| ())
    }

    pub fn remove(&self, port: u32) -> std::io::Result<()> {
        self.ioctl_struct(IOCTL_REMOVE, Some(&port), 0).map(|_| ())
    }

    pub fn set_desc(&self, req: &DescReq) -> std::io::Result<()> {
        self.ioctl_struct(IOCTL_SET_DESC, Some(req), 0).map(|_| ())
    }

    /// Bekleyen URB yoksa `Ok(None)`.
    pub fn urb_wait(&self) -> std::io::Result<Option<UrbXfer>> {
        let x = UrbXfer::default();
        let bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(&x as *const UrbXfer as *const u8, std::mem::size_of::<UrbXfer>())
        };
        let mut out = vec![0u8; std::mem::size_of::<UrbXfer>()];
        match self.ioctl(IOCTL_URB_WAIT, bytes, &mut out) {
            Ok(n) if n >= std::mem::size_of::<UrbXfer>() => {
                Ok(Some(unsafe { std::ptr::read_unaligned(out.as_ptr() as *const UrbXfer) }))
            }
            Ok(_) => Ok(None),
            Err(e) if e.raw_os_error() == Some(259) || e.raw_os_error() == Some(232) => Ok(None), // NO_MORE_ENTRIES / NO_DATA
            Err(e) => Err(e),
        }
    }

    pub fn urb_done(&self, x: &UrbXfer) -> std::io::Result<()> {
        self.ioctl_struct(IOCTL_URB_DONE, Some(x), 0).map(|_| ())
    }

    /// Cihaz tarafı: URB'yi gerçek aygıta uygular (bloklayıcı; tamamlanma yanıtla döner).
    /// Host tanilama: sanal PDO'ya kontrol transferi URB'si gonderir (bloklayici).
    pub fn raw_xfer(&self, port: u32, setup: [u8; 8], in_len: u32, data: &[u8]) -> std::io::Result<RawXfer> {
        let mut x = RawXfer::default();
        x.port = port;
        x.setup = setup;
        let n = data.len().min(4096);
        x.len = if n > 0 { n as u32 } else { in_len };
        x.data[..n].copy_from_slice(&data[..n]);
        let bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(&x as *const RawXfer as *const u8, std::mem::size_of::<RawXfer>())
        };
        let mut out = vec![0u8; std::mem::size_of::<RawXfer>()];
        self.ioctl(IOCTL_RAW_XFER, bytes, &mut out)?;
        Ok(unsafe { std::ptr::read_unaligned(out.as_ptr() as *const RawXfer) })
    }

    pub fn stub_xfer(&self, x: &UrbXfer) -> std::io::Result<UrbXfer> {
        let bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(x as *const UrbXfer as *const u8, std::mem::size_of::<UrbXfer>())
        };
        let mut out = vec![0u8; std::mem::size_of::<UrbXfer>()];
        let n = self.ioctl(IOCTL_STUB_XFER, bytes, &mut out)?;
        if n < std::mem::size_of::<UrbXfer>() {
            return Err(std::io::Error::new(std::io::ErrorKind::Other, "STUB_XFER kısa yanıt"));
        }
        Ok(unsafe { std::ptr::read_unaligned(out.as_ptr() as *const UrbXfer) })
    }

    /// Bekleyen URB'leri işleyen bloklayıcı döngü (köprüde kullanılır).
    pub fn urb_loop<F: FnMut(UrbXfer) -> Option<UrbXfer>>(&self, mut handler: F) -> ! {
        loop {
            match self.urb_wait() {
                Ok(Some(x)) => {
                    let tag = x.tag;
                    if let Some(mut r) = handler(x) {
                        r.tag = tag;
                        let _ = self.urb_done(&r);
                    }
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(5)),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(200)),
            }
        }
    }
}

impl Drop for GateCtl {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}

// ---------------------------------------------------------------------------
// Köprü uçları: sürücü ↔ kanal
// ---------------------------------------------------------------------------

/// Host (alıcı) tarafı: sanal cihaz kanalı olarak `GateCtl` kullanır.
pub struct GateVhost {
    ctl: Arc<GateCtl>,
}

impl GateVhost {
    pub fn open() -> std::io::Result<Self> {
        Ok(Self { ctl: Arc::new(GateCtl::open()?) })
    }
    pub fn with(ctl: Arc<GateCtl>) -> Self {
        Self { ctl }
    }
}

impl VirtualHost for GateVhost {
    fn add(&self, port: u8, vid: u16, pid: u16, speed: u16, busid: &str) -> anyhow::Result<()> {
        self.ctl
            .add(&AddReq::new(port as u32, vid, pid, speed, busid))
            .map_err(|e| anyhow::anyhow!("gate ADD (port {port}): {e}"))
    }

    fn set_desc(&self, port: u8, blob: &[u8]) -> anyhow::Result<()> {
        let mut req = DescReq { port: port as u32, desc_len: 0, desc: [0u8; 512] };
        let n = blob.len().min(512);
        req.desc[..n].copy_from_slice(&blob[..n]);
        req.desc_len = n as u32;
        self.ctl.set_desc(&req).map_err(|e| anyhow::anyhow!("gate SET_DESC: {e}"))
    }

    fn remove(&self, port: u8) -> anyhow::Result<()> {
        self.ctl.remove(port as u32).map_err(|e| anyhow::anyhow!("gate REMOVE: {e}"))
    }

    fn urb_wait(&self) -> anyhow::Result<Option<UrbMsg>> {
        Ok(self.ctl.urb_wait()?.map(|x| xfer_to_msg(&x, false)))
    }

    fn urb_done(&self, x: &UrbMsg) -> anyhow::Result<()> {
        // tamamlanan URB'nin tag'i istekteki tag ile aynı olmalı
        let xf = msg_to_xfer(x);
        self.ctl.urb_done(&xf).map_err(|e| anyhow::anyhow!("gate URB_DONE: {e}"))
    }
}

/// Cihaz (paylaşan) tarafı: stub sürücüye URB uygular.
pub struct GateDevice {
    ctl: Arc<GateCtl>,
}

impl GateDevice {
    pub fn open() -> std::io::Result<Self> {
        Ok(Self { ctl: Arc::new(GateCtl::open()?) })
    }
    pub fn with(ctl: Arc<GateCtl>) -> Self {
        Self { ctl }
    }
}

impl DeviceIo for GateDevice {
    fn xfer(&self, req: &UrbMsg) -> anyhow::Result<UrbMsg> {
        let x = msg_to_xfer(req);
        let r = self
            .ctl
            .stub_xfer(&x)
            .map_err(|e| anyhow::anyhow!("STUB_XFER (fn=0x{:02X}): {e}", req.function))?;
        Ok(xfer_to_msg(&r, true))
    }
}
