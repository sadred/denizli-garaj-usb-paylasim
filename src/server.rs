//! Sunucu tarafı: cihazı paylaş (kendi sürücümüzdeki stub + UNGATE/UNF1 tüneli).
//!
//! USB/IP YOK: fiziksel cihaz `usbgate.sys` stub rolüne bağlıdır; URB'ler kontrol
//! kanalından alınır ve tünel üzerinden alıcıdaki sanal cihaza taşınır.

use crate::bridge::{self, DeviceIo};
use crate::proto::*;
use crate::tunnel::*;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::RwLock;

pub const PORT_ENUM: u16 = 15473;
pub const PORT_DISCOVERY: u16 = 15474;
pub const PORT_DISCOVERY_REPLY: u16 = 15475;
pub const DISCOVERY_QUERY: &[u8] = b"USBNET? v1";

/// Yerel USB cihazı kaydı (PnP / sürücü stub bilgisi).
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DeviceInfo {
    pub busid: String,
    #[serde(default)]
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    #[serde(default)]
    pub speed: u16,
    #[serde(default)]
    pub name: String,
    /// PnP sınıfı (Bluetooth, HIDClass, Net, USB…)
    #[serde(default)]
    pub cls: String,
    /// BusReportedDeviceDesc (iProduct) — UNG adları buradan gelir
    #[serde(default)]
    pub br: String,
    #[serde(default)]
    pub mfr: String,
    /// UNG liste grup başlığı (parent hub: "RootHub#1", "USB2.0 Hub", …)
    #[serde(default)]
    pub hub: String,
    /// UNG satır alt yazısı ("Wireless controller", "Human interface device (keyboard)")
    #[serde(default)]
    pub sub: String,
}

impl DeviceInfo {
    pub fn short(&self) -> String {
        format!(
            "{} {:04x}:{:04x}{}",
            self.busid,
            self.vid,
            self.pid,
            if self.name.is_empty() {
                String::new()
            } else {
                format!(" ({})", self.name)
            }
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShareInfo {
    pub name: String,
    pub busid: String,
    pub port: u16,
    pub desc: String,
    pub auth: bool,
    pub crypt: bool,
    /// 0 = yok, 1 = zlib (en iyi boyut), 2 = lz4 (en iyi hız)
    pub compress: u8,
    #[serde(default)]
    pub vid: u16,
    #[serde(default)]
    pub pid: u16,
    #[serde(default)]
    pub speed: u16,
}

#[derive(Clone)]
pub struct ShareCfg {
    pub info: ShareInfo,
    pub password: Option<String>,
    /// Fiziksel cihaz kanalı (stub sürücü).
    pub device: Arc<dyn DeviceIo>,
    /// Tanımlayıcı blob'u (SET_DESC biçimi) — paylaşım açılırken bir kez okunur.
    pub blob: Arc<Vec<u8>>,
    /// Şu an bağlı istemcinin bilgisayar adı (UNG "Connected to <ad>").
    pub client: Arc<std::sync::Mutex<Option<String>>>,
}

impl ShareCfg {
    pub fn flags(&self) -> Flags {
        Flags {
            auth: self.password.is_some(),
            compress: self.info.compress > 0,
            compress_type: self.info.compress,
        }
    }
}

/// Windows PnP'den yerel USB cihazları (sınıf bağımsız: or. VAS5054 "SoftingVehicleInterface").
/// Tek WMI sorgusu (Win32_PnPEntity) + toplu BusReportedDeviceDesc (~0.5-1 sn; eski
/// Get-PnpDeviceProperty döngüsü ~12 sn sürüyordu → cihaz listesi çok geç güncelleniyordu).
pub fn pnp_list() -> Vec<DeviceInfo> {
    let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
    let dir = std::path::PathBuf::from(base).join("Denizli Garaj");
    let _ = std::fs::create_dir_all(&dir);
    let ps1 = dir.join("enum.ps1");
    let script = r#"$ProgressPreference='SilentlyContinue'
$all = Get-CimInstance Win32_PnPEntity | Where-Object { $_.DeviceID -like 'USB\*' -or $_.DeviceID -like 'USBESTUB\*' }
$br = @{}
Get-PnpDeviceProperty -InstanceId $all.DeviceID -KeyName 'DEVPKEY_Device_BusReportedDeviceDesc' -ErrorAction SilentlyContinue | ForEach-Object { $br[$_.InstanceId] = [string]$_.Data }
# toplu cagri bazi cihazlari bos birakabiliyor (rastgele) -> eksikleri tek tek dene (ad oynakligini onler)
foreach ($d in $all) {
  if (-not $br[$d.DeviceID]) {
    $p = Get-PnpDeviceProperty -InstanceId $d.DeviceID -KeyName 'DEVPKEY_Device_BusReportedDeviceDesc' -ErrorAction SilentlyContinue
    if ($p -and $p.Data) { $br[$d.DeviceID] = [string]$p.Data }
  }
}
foreach ($d in $all) {
  "{0}`t{1}`t{2}`t{3}`t{4}`t{5}" -f $d.DeviceID, $d.Name, $d.PNPClass, $d.Service, $d.Manufacturer, $br[$d.DeviceID]
}
"#;
    let _ = std::fs::write(&ps1, script);
    let out = match std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", &ps1.to_string_lossy()])
        .output()
    {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let rows: Vec<Vec<String>> = text
        .lines()
        .map(|l| l.split('\t').map(|x| x.trim().to_string()).collect())
        .collect();
    /* çocuk arayüz sınıfları (&MI_ satırları): "VID_x&PID_y" → sınıflar (alt yazı için) */
    let mut kidmap: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for f in &rows {
        if f.len() < 3 {
            continue;
        }
        let mut it = f[0].split('\\');
        let _e = it.next();
        let ids = it.next().unwrap_or("");
        if let Some(pos) = ids.find("&MI_") {
            kidmap.entry(ids[..pos].to_string()).or_default().push(f[2].clone());
        }
    }
    let mut devs: Vec<DeviceInfo> = Vec::new();
    for f in &rows {
        if f.len() < 6 {
            continue;
        }
        let t = &f[0];
        let fname = f[1].clone();
        let cls = f[2].clone();
        let svc = f[3].clone();
        let mfr = f[4].clone();
        let br = f[5].clone();
        let mut it = t.split('\\');
        let _enum = it.next().unwrap_or("");
        let ids = it.next().unwrap_or("");
        let inst = it.next().unwrap_or("");
        if !ids.starts_with("VID_") {
            continue;
        }
        /* UNG: arayüzleri (&MI_) göstermez, yalnız tam cihaz düğümleri (MI_ kimlik kısmında olur) */
        if ids.contains("&MI_") || inst.contains("&MI_") {
            continue;
        }
        /* hub / root hub / host controller satır olmaz */
        if svc.eq_ignore_ascii_case("USBHUB3") {
            continue;
        }
        let fl = fname.to_ascii_lowercase();
        if fl.contains("hub") || fl.contains("host controller") {
            continue;
        }
        let mut vp = ids.split('&');
        let vid =
            u16::from_str_radix(vp.next().unwrap_or("").trim_start_matches("VID_"), 16).unwrap_or(0);
        let pid =
            u16::from_str_radix(vp.next().unwrap_or("").trim_start_matches("PID_"), 16).unwrap_or(0);
        if vid == 0 && pid == 0 {
            continue;
        }
        /* UNG adı: iProduct (br) → yoksa üretici (mfr) → yoksa PnP dost adı */
        let mut name = if !br.is_empty() {
            br.clone()
        } else if !mfr.is_empty() && !mfr.starts_with('(') {
            mfr.clone()
        } else {
            fname.clone()
        };
        /* UNG yazımı: "Cambridge Silicon Radio, Ltd" (virgüllü) */
        if name.ends_with("Ltd.") {
            name = format!("{}, Ltd", name.trim_end_matches("Ltd.").trim_end());
        }
        let kc = kidmap
            .get(ids.to_string().as_str())
            .map(|v| v.join(","))
            .unwrap_or_default();
        /* UNG alt yazısı: sınıf → tip metni */
        let sub = if cls == "Bluetooth" {
            "Kablosuz denetleyici".to_string()
        } else if cls == "HIDClass" {
            "İnsan arayüzü cihazı (klavye)".to_string()
        } else if cls == "USB" && kc.contains("HIDClass") {
            "İnsan arayüzü cihazı (klavye)".to_string()
        } else {
            String::new()
        };
        devs.push(DeviceInfo {
            busid: inst.to_string(),
            path: t.to_string(),
            vid,
            pid,
            speed: 2,
            name,
            cls,
            br,
            mfr,
            hub: "USB".to_string(),
            sub,
        });
    }
    devs
}

/// Yerel cihaz listesi (PnP).
pub async fn local_list() -> Result<Vec<DeviceInfo>> {
    Ok(pnp_list())
}

/// Paylaşım dinleyicisi — her bağlantı için el sıkışma + URB köprüsü.
pub async fn serve_share(listener: TcpListener, cfg: ShareCfg) -> Result<()> {
    loop {
        let (stream, peer) = listener.accept().await?;
        crate::dlog(format!("[paylaşım] bağlantı isteği: {peer}"));
        let cfg = cfg.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_conn(stream, cfg).await {
                crate::dlog(format!("[paylaşım] {peer}: {e:#}"));
            }
        });
    }
}

async fn handle_conn(stream: TcpStream, cfg: ShareCfg) -> Result<()> {
    let flags = cfg.flags();
    let mut s: BoxStream = if cfg.info.crypt {
        tls_wrap_server(stream).await?
    } else {
        Box::new(stream)
    };
    let desc = serde_json::to_string(&cfg.info)?;
    /* tek istemci: cihaz zaten bağlıysa yeni bağlantıyı açıkça reddet */
    if let Some(old) = cfg.client.lock().ok().and_then(|g| g.clone()) {
        let msg = format!("ERR cihaz zaten bağlı: {old}");
        use tokio::io::AsyncWriteExt as _;
        let _ = s.write_all(msg.as_bytes()).await;
        let _ = s.write_all(b"\n").await;
        let _ = s.flush().await;
        crate::dlog(format!("[paylaşım] bağlantı reddedildi (zaten bağlı: {old})"));
        anyhow::bail!("paylaşım zaten bağlı: {old}");
    }
    let cname = server_handshake(&mut s, &desc, &flags, cfg.password.as_deref()).await?;
    crate::dlog(format!(
        "[paylaşım] el sıkışma tamam: istemci={}",
        cname.as_deref().unwrap_or("(adsız)")
    ));
    if let Some(cn) = cname {
        if let Ok(mut g) = cfg.client.lock() {
            *g = Some(cn);
        }
    }

    let dev_json = serde_json::to_vec(&DeviceInfo {
        busid: cfg.info.busid.clone(),
        path: cfg.info.busid.clone(),
        vid: cfg.info.vid,
        pid: cfg.info.pid,
        speed: cfg.info.speed,
        name: cfg.info.name.clone(),
        ..Default::default()
    })?;
    let res = bridge::serve_tunnel(
        s,
        flags,
        cfg.device.clone(),
        dev_json,
        (*cfg.blob).clone(),
    )
    .await;
    if let Ok(mut g) = cfg.client.lock() {
        *g = None;
    }
    crate::dlog("[paylaşım] istemci oturumu kapatıldı");
    res
}

/// UDP 15474 keşif sorgularına 15475'ten yanıt verir.
pub async fn run_discovery(shares: Arc<RwLock<Vec<ShareInfo>>>) -> Result<()> {
    let sock = UdpSocket::bind(("0.0.0.0", PORT_DISCOVERY))
        .await
        .with_context(|| format!("UDP {PORT_DISCOVERY} bağlanamadı"))?;
    let reply = UdpSocket::bind(("0.0.0.0", PORT_DISCOVERY_REPLY))
        .await
        .with_context(|| format!("UDP {PORT_DISCOVERY_REPLY} bağlanamadı"))?;
    let mut buf = [0u8; 2048];
    loop {
        let (n, src) = sock.recv_from(&mut buf).await?;
        if buf[..n].starts_with(b"USBNET?") {
            let list = shares.read().await.clone();
            let msg = serde_json::json!({ "proto": "denizli-garaj-usb/1", "shares": list }).to_string();
            for _ in 0..2 {
                reply.send_to(msg.as_bytes(), src).await.ok();
            }
        }
    }
}

/// TCP 15473 — paylaşılan cihaz listesi (tek satır JSON).
pub async fn run_enumerate(listener: TcpListener, shares: Arc<RwLock<Vec<ShareInfo>>>) -> Result<()> {
    loop {
        let (mut s, _) = listener.accept().await?;
        let list = shares.read().await.clone();
        let msg = serde_json::json!({ "proto": "denizli-garaj-usb/1", "shares": list }).to_string();
        let _ = s.write_all(msg.as_bytes()).await;
        let _ = s.write_all(b"\n").await;
        let _ = s.flush().await;
    }
}
