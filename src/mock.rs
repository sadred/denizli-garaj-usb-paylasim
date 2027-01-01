//! Sürücü gerektirmeyen sınamalar için sahte uçlar: `MockDevice` (fiziksel cihaz),
//! `MockHost` (vuhub sanal cihaz kanalı) ve VAS5054A benzeri tanımlayıcı kümesi.

use crate::bridge::{DeviceIo, VirtualHost};
use crate::proto::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MOCK_VID: u16 = 0x0403;
pub const MOCK_PID: u16 = 0xFA21;
pub const MOCK_BUSID: &str = "1-1.2";

pub fn device_descriptor() -> Vec<u8> {
    vec![
        18, 1, 0x00, 0x02, 0x00, 0x00, 0x00, 64, 0x03, 0x04, 0x21, 0xFA, 0x00, 0x06, 1, 2, 3, 1,
    ]
}

pub fn config_descriptor() -> Vec<u8> {
    vec![
        // config (9): 1 arayüz, 32 bayt toplam
        9, 2, 32, 0, 1, 1, 0, 0x80, 50,
        // interface (9): vendor specific, 2 endpoint
        9, 4, 0, 0, 2, 0xFF, 0x00, 0x00, 0,
        // endpoint IN 0x81 (7): bulk, 64 bayt
        7, 5, 0x81, 0x02, 64, 0, 1,
        // endpoint OUT 0x02 (7): bulk, 64 bayt
        7, 5, 0x02, 0x02, 64, 0, 1,
    ]
}

// --- FTDI FT232R profili (gercek FTDIBUS sinif surucusuyle sinama) ---------
pub const FTDI_VID: u16 = 0x0403;
pub const FTDI_PID: u16 = 0x6001;

/// FT232R cihaz tanimlayicisi: bcdUSB 2.00, sinif arayuzde, EP0 64 bayt.
pub fn ftdi_device_descriptor() -> Vec<u8> {
    // bcdUSB 2.00, sinif arayuzde, EP0 8 bayt (tam hiz), VID 0403, PID 6001, bcdDevice 6.00
    vec![18, 1, 0x00, 0x02, 0x00, 0x00, 0x00, 8, 0x03, 0x04, 0x01, 0x60, 0x00, 0x06, 1, 2, 3, 1]
}

/// FT232R config: 1 arayuz (vendor specific FF/FF/FF), bulk IN 0x81 + bulk OUT 0x02 (64 bayt).
pub fn ftdi_config_descriptor() -> Vec<u8> {
    vec![
        9, 2, 32, 0, 1, 1, 0, 0x80, 0x2D,
        9, 4, 0, 0, 2, 0xFF, 0xFF, 0xFF, 0,
        7, 5, 0x81, 0x02, 64, 0, 0,
        7, 5, 0x02, 0x02, 64, 0, 0,
    ]
}

/// FT232R EEPROM (93C46) sozcukleri: VID/PID/bcdDevice + yapilandirma + bcdUSB.
pub fn ftdi_eeprom_word(addr: u16) -> u16 {
    match addr {
        0 => FTDI_VID,
        1 => FTDI_PID,
        2 => 0x0600,
        3 => 0x0080, // bus powered
        4 => 0x0200, // bcdUSB
        _ => 0,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Profile {
    Generic,
    Ftdi,
}

fn string_descriptor(s: &str) -> Vec<u8> {
    let mut out = vec![0u8, 3];
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out[0] = out.len() as u8;
    out
}

/// Sahte fiziksel cihaz: GET_DESCRIPTOR, SET_CONFIGURATION, satıcı istekleri ve
/// bulk döngü (OUT 0x02 → IN 0x81) destekler.
pub struct MockDevice {
    pub xfers: AtomicU32,
    echo: Mutex<Vec<u8>>,
    profile: Profile,
    trace: bool,
}

impl Default for MockDevice {
    fn default() -> Self {
        Self {
            xfers: AtomicU32::new(0),
            echo: Mutex::new(Vec::new()),
            profile: Profile::Generic,
            trace: false,
        }
    }
}

impl MockDevice {
    pub fn new() -> Self {
        Self::default()
    }

    /// FTDI FT232R taklidi (VID 0403:6001) — Windows FTDIBUS sinif surucusuyle sinama.
    /// USBNET_TRACE tanimliysa her URB stderr'e loglanir.
    pub fn ftdi() -> Self {
        Self {
            profile: Profile::Ftdi,
            trace: std::env::var("USBNET_TRACE").is_ok(),
            ..Self::default()
        }
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }
}

impl DeviceIo for MockDevice {
    fn xfer(&self, req: &UrbMsg) -> anyhow::Result<UrbMsg> {
        self.xfers.fetch_add(1, Ordering::SeqCst);
        let mut r = req.clone();
        r.status = USBD_STATUS_SUCCESS;
        r.data.clear();
        r.buffer_len = 0;

        match req.function {
            URB_FN_CONTROL_TRANSFER => {
                let s = req.setup;
                let bm = s[0];
                let br = s[1];
                let wv = u16::from_le_bytes([s[2], s[3]]);
                let wl = u16::from_le_bytes([s[6], s[7]]) as usize;
                let ftdi = self.profile == Profile::Ftdi;
                let reply: Option<Vec<u8>> = if bm == 0x80 && br == 6 {
                    match (wv >> 8) as u8 {
                        1 => Some(if ftdi { ftdi_device_descriptor() } else { device_descriptor() }),
                        2 => Some(if ftdi { ftdi_config_descriptor() } else { config_descriptor() }),
                        3 => {
                            let idx = (wv & 0xFF) as u8;
                            if idx == 0 {
                                Some(vec![4, 3, 0x09, 0x04])   // dil listesi (en-US)
                            } else {
                                let txt = match (ftdi, idx) {
                                    (false, 1) => "Denizli Garaj",
                                    (false, 2) => "VAS5054A",
                                    (false, 3) => "DG-0001",
                                    (true, 1) => "FTDI",
                                    (true, 2) => "FT232R USB UART",
                                    (true, 3) => "A50285BI",
                                    _ => "",
                                };
                                Some(string_descriptor(txt))
                            }
                        }
                        _ => None,
                    }
                } else if ftdi && bm == 0xC0 && br == 0x90 {
                    // FTDI Read EEPROM: wValue = sozcuk adresi
                    Some(ftdi_eeprom_word(wv).to_le_bytes().to_vec())
                } else if ftdi && bm == 0xC0 && br == 0x91 {
                    Some(vec![0, 0])          // Read EEPROM user area
                } else if ftdi && bm == 0xC0 && br == 0x92 {
                    Some(vec![0x10])          // Get Latency Timer
                } else if ftdi && bm == 0xC0 && (br == 0x05 || br == 0x08) {
                    Some(vec![0, 0])          // Get Modem Status / Get Bitmode
                } else if ftdi && bm == 0x40
                    && (br == 0x00 || br == 0x01 || br == 0x02 || br == 0x03 || br == 0x04
                        || br == 0x09 || br == 0x0B)
                {
                    Some(Vec::new())          // Reset / SetModemCtrl / SetFlowCtrl / SetBaud / SetData / SetLatency / SetBitmode
                } else if bm == 0x00 && br == 9 {
                    // SET_CONFIGURATION
                    Some(Vec::new())
                } else if bm == 0xC0 && br == 0x5A {
                    // satıcı: sabit 4 bayt
                    Some(vec![0xDE, 0xAD, 0xBE, 0xEF])
                } else if bm == 0x40 && br == 0x5B {
                    // satıcı: geri yankı (veri girişte gelir)
                    let mut e = self.echo.lock().unwrap();
                    *e = req.data.clone();
                    Some(Vec::new())
                } else if bm == 0x80 && br == 0 {
                    // GET_STATUS
                    Some(vec![0, 0])
                } else {
                    None
                };
                match reply {
                    Some(d) => {
                        let n = if wl == 0 { d.len() } else { wl.min(d.len()) };
                        r.data = d[..n].to_vec();
                        r.buffer_len = n as u32;
                    }
                    None => {
                        r.status = 0xC000_0004; // USBD_STATUS_STALL_PID
                    }
                }
            }
            URB_FN_BULK_OR_INTERRUPT => {
                if req.endpoint == 0x02 || req.endpoint == 0x00 {
                    // OUT: cihazın tamponuna yaz
                    let mut e = self.echo.lock().unwrap();
                    e.clear();
                    e.extend_from_slice(&req.data[..req.data.len().min(4096)]);
                    r.buffer_len = req.data.len() as u32;
                } else if req.endpoint & 0x80 != 0 {
                    // IN: cihazın tamponundan oku
                    let e = self.echo.lock().unwrap();
                    let want = req.buffer_len as usize;
                    let n = want.min(e.len());
                    r.data = e[..n].to_vec();
                    r.buffer_len = n as u32;
                } else {
                    r.status = 0xC000_0004;
                }
            }
            URB_FN_SELECT_CONFIGURATION | URB_FN_SELECT_INTERFACE | URB_FN_ABORT_PIPE
            | URB_FN_SYNC_CLEAR_STALL | URB_FN_SYNC_RESET_PIPE
            | URB_FN_SYNC_RESET_PIPE_AND_CLEAR_STALL => {}
            _ => r.status = 0xC000_0004,
        }
        if self.trace {
            eprintln!(
                "xfer fn={:#04x} ep={:#04x} in={} setup={:02X?} req={} -> status={:#010X} len={} data={:02X?}",
                req.function,
                req.endpoint,
                req.is_in(),
                req.setup,
                req.buffer_len,
                r.status,
                r.buffer_len,
                &r.data[..r.data.len().min(24)]
            );
        }
        Ok(r)
    }
}

/// Sahte vuhub kanalı: eklenen portları, blob'u ve tamamlanan URB'leri toplar.
pub struct MockHost {
    pub added: Mutex<Vec<(u8, u16, u16, u16, String)>>,
    pub blob: Mutex<Vec<u8>>,
    pub removed: Mutex<Vec<u8>>,
    wait_q: Mutex<VecDeque<UrbMsg>>,
    pub done: Mutex<Vec<UrbMsg>>,
}

impl Default for MockHost {
    fn default() -> Self {
        Self {
            added: Mutex::new(Vec::new()),
            blob: Mutex::new(Vec::new()),
            removed: Mutex::new(Vec::new()),
            wait_q: Mutex::new(VecDeque::new()),
            done: Mutex::new(Vec::new()),
        }
    }
}

impl MockHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sanal cihaza URB isteği verir (sürücünün PDO kuyruğuna ekleme karşılığı).
    pub fn push(&self, m: UrbMsg) {
        self.wait_q.lock().unwrap().push_back(m);
    }

    /// Belirtilen tag'li tamamlanmayı bekler (yoksa `None`).
    pub fn wait_done(&self, tag: u32, timeout: Duration) -> Option<UrbMsg> {
        let t0 = Instant::now();
        loop {
            {
                let mut d = self.done.lock().unwrap();
                if let Some(i) = d.iter().position(|m| m.tag == tag) {
                    return Some(d.remove(i));
                }
            }
            if t0.elapsed() > timeout {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub fn wait_added(&self, timeout: Duration) -> Option<(u8, u16, u16, u16, String)> {
        let t0 = Instant::now();
        loop {
            if let Some(a) = self.added.lock().unwrap().first().cloned() {
                return Some(a);
            }
            if t0.elapsed() > timeout {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// async sürüm: tokio çalışma zamanını bloklamaz (tek iş parçacıklı testler için).
    pub async fn wait_added_async(&self, timeout: Duration) -> Option<(u8, u16, u16, u16, String)> {
        let t0 = Instant::now();
        loop {
            if let Some(a) = self.added.lock().unwrap().first().cloned() {
                return Some(a);
            }
            if t0.elapsed() > timeout {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// async sürüm: belirtilen tag'li tamamlanmayı bekler.
    pub async fn wait_done_async(&self, tag: u32, timeout: Duration) -> Option<UrbMsg> {
        let t0 = Instant::now();
        loop {
            {
                let mut d = self.done.lock().unwrap();
                if let Some(i) = d.iter().position(|m| m.tag == tag) {
                    return Some(d.remove(i));
                }
            }
            if t0.elapsed() > timeout {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

impl VirtualHost for MockHost {
    fn add(&self, port: u8, vid: u16, pid: u16, speed: u16, busid: &str) -> anyhow::Result<()> {
        self.added.lock().unwrap().push((port, vid, pid, speed, busid.to_string()));
        Ok(())
    }
    fn set_desc(&self, _port: u8, blob: &[u8]) -> anyhow::Result<()> {
        *self.blob.lock().unwrap() = blob.to_vec();
        Ok(())
    }
    fn remove(&self, port: u8) -> anyhow::Result<()> {
        self.removed.lock().unwrap().push(port);
        Ok(())
    }
    fn urb_wait(&self) -> anyhow::Result<Option<UrbMsg>> {
        Ok(self.wait_q.lock().unwrap().pop_front())
    }
    fn urb_done(&self, x: &UrbMsg) -> anyhow::Result<()> {
        self.done.lock().unwrap().push(x.clone());
        Ok(())
    }
}

/// Tek bir senaryo için hazır sahte cihaz + blob.
pub fn demo_device() -> (MockDevice, Vec<u8>) {
    let dev = MockDevice::new();
    let blob = crate::bridge::read_desc_blob(&dev).expect("demo blob");
    (dev, blob)
}
