//! İstemci (alıcı) tarafı: uzak paylaşıma bağlan, cihazı yerel sanal USB cihazı
//! (vuhub PDO) olarak aç, URB'leri tünel üzerinden taşı.
//!
//! USB/IP YOK: `usbgate.sys` + `\\.\USBGATE` kanalı.

use crate::bridge::{self, VirtualHost};
use crate::proto::*;
use crate::server::{DISCOVERY_QUERY, PORT_DISCOVERY};
use crate::tunnel::*;
use anyhow::{anyhow, bail, Context, Result};
use std::sync::Arc;
use tokio::net::{TcpStream, UdpSocket};

#[derive(Clone, Debug)]
pub struct ConnectCfg {
    /// sunucu adresi: "host:port"
    pub remote: String,
    pub password: Option<String>,
    pub crypt: bool,
    /// yerel sanal port (vuhub ADD port numarası, 1..8)
    pub port: u8,
    /// sanal cihazın etiketi (vuhub ADD busid)
    pub local_busid: String,
}

/// Platformun sanal cihaz kanalı (Windows'ta `usbgate.sys`).
#[cfg(windows)]
pub fn platform_host() -> Result<Arc<dyn VirtualHost>> {
    Ok(Arc::new(crate::gate::GateVhost::open().context("\\\\.\\USBGATE açılamadı (usbgate.sys yüklü mü?)")?))
}

#[cfg(not(windows))]
pub fn platform_host() -> Result<Arc<dyn VirtualHost>> {
    bail!("sanal cihaz kanalı yalnız Windows'ta var (usbgate.sys)")
}

/// Tek bir oturum: bağlan → el sıkışma → sanal cihazı kur → URB köprüsü.
pub async fn connect_once(cfg: &ConnectCfg) -> Result<()> {
    connect_once_state(cfg, None).await
}

/// `connected` bayrağı: sanal cihaz gerçekten kurulunca true, oturum kapanınca false.
pub async fn connect_once_state(
    cfg: &ConnectCfg,
    connected: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> Result<()> {
    connect_with_state(cfg, platform_host()?, connected).await
}

/// Aynı akış, dışarıdan verilen sanal cihaz kanalıyla (sınamalar için).
pub async fn connect_with(cfg: &ConnectCfg, host: Arc<dyn VirtualHost>) -> Result<()> {
    connect_with_state(cfg, host, None).await
}

pub async fn connect_with_state(
    cfg: &ConnectCfg,
    host: Arc<dyn VirtualHost>,
    connected: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> Result<()> {
    if !(1..=8).contains(&cfg.port) {
        bail!("yerel port 1..8 olmalı (verilen: {})", cfg.port);
    }
    crate::dlog(format!("bağlanıyor: {} (yerel port {}, şifreleme={})", cfg.remote, cfg.port, cfg.crypt));
    let tcp = TcpStream::connect(&cfg.remote).await.map_err(|e| {
        let m = format!("sunucuya bağlanılamadı: {} ({e})", cfg.remote);
        crate::dlog(m.clone());
        anyhow!(m)
    })?;
    crate::dlog(format!("TCP bağlandı: {}", cfg.remote));
    let hostname = cfg
        .remote
        .rsplit_once(':')
        .map(|x| x.0.to_string())
        .unwrap_or_else(|| cfg.remote.clone());
    let mut s: BoxStream = if cfg.crypt {
        let t = tls_wrap_client(&hostname, tcp).await.map_err(|e| {
            let m = format!("TLS kurulamadı: {e:#}");
            crate::dlog(m.clone());
            e
        })?;
        crate::dlog("TLS tamam");
        t
    } else {
        Box::new(tcp)
    };
    let (_desc, flags) = client_handshake(&mut s, cfg.password.as_deref()).await.map_err(|e| {
        let m = format!("el sıkışma hatası: {e:#}");
        crate::dlog(m.clone());
        e
    })?;
    crate::dlog(format!("el sıkışma tamam (auth={}, sıkıştırma={})", flags.auth, flags.compress));

    let (dev_json, blob) = bridge::drive_tunnel(s, flags, host, cfg.port, &cfg.local_busid, connected)
        .await
        .map_err(|e| {
            crate::dlog(format!("tünel hatası: {e:#}"));
            e
        })?;
    let info: crate::server::DeviceInfo =
        serde_json::from_slice(&dev_json).unwrap_or_default();
    crate::dlog(format!(
        "oturum kapandı · {} · {:04x}:{:04x} · blob {} bayt",
        info.busid, info.vid, info.pid, blob.len()
    ));
    Ok(())
}

/// Otomatik yeniden bağlanma döngüsü (UNGET `--auto-reconnect` eşdeğeri).
pub async fn connect_loop(cfg: ConnectCfg, retries: Option<u32>) -> Result<()> {
    let mut attempt = 0u32;
    loop {
        match connect_once(&cfg).await {
            Ok(()) => {
                attempt = 0;
                println!("oturum kapandı");
            }
            Err(e) => {
                attempt += 1;
                eprintln!("bağlantı hatası ({attempt}): {e:#}");
            }
        }
        if let Some(max) = retries {
            if attempt >= max {
                bail!("yeniden bağlanma denemeleri tükendi");
            }
        }
        let wait = std::cmp::min(30, 1u64 << attempt.min(4));
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    }
}

/// Uzak sunucudaki paylaşımları listeler (TCP 15473, tek satır JSON).
pub async fn enumerate(server: &str) -> Result<serde_json::Value> {
    let mut s = TcpStream::connect(server)
        .await
        .with_context(|| format!("listeleme sunucusuna bağlanılamadı: {server}"))?;
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf).await?;
    let txt = String::from_utf8_lossy(&buf);
    let line = txt.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return Err(anyhow!("boş yanıt"));
    }
    Ok(serde_json::from_str(line)?)
}

/// Yerel IPv4 arayüzlerin yönlendirilmiş yayın adresleri (ör. 192.168.10.255).
/// Windows'ta 255.255.255.255 tek arayüzden gider (VPN/sanal arayüz seçilebilir);
/// keşfin LAN'da her arayüze ulaşması için her ağın kendi yayın adresine de yollanır.
#[cfg(windows)]
fn local_broadcast_targets() -> Vec<String> {
    use std::net::Ipv4Addr;
    #[repr(C)]
    struct IpRow {
        addr: u32,
        index: u32,
        mask: u32,
        bcast: u32,
        reasm: u32,
        unused1: u16,
        wtype: u16,
    }
    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetIpAddrTable(ptable: *mut u8, size: *mut u32, order: i32) -> u32;
    }
    let mut sz: u32 = 0;
    unsafe {
        GetIpAddrTable(std::ptr::null_mut(), &mut sz, 0);
    }
    if sz < 4 {
        return Vec::new();
    }
    let mut buf = vec![0u8; sz as usize];
    let rc = unsafe { GetIpAddrTable(buf.as_mut_ptr(), &mut sz, 0) };
    if rc != 0 {
        return Vec::new();
    }
    let n = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let mut out: Vec<String> = Vec::new();
    for i in 0..n {
        let off = 4 + i * std::mem::size_of::<IpRow>();
        if off + std::mem::size_of::<IpRow>() > buf.len() {
            break;
        }
        let a = u32::from_ne_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
        let m = u32::from_ne_bytes([buf[off + 8], buf[off + 9], buf[off + 10], buf[off + 11]]);
        /* adres baytları ağ sırasında: önce octet dizisine çevir */
        let ip = Ipv4Addr::from(a.to_ne_bytes());
        let mk = Ipv4Addr::from(m.to_ne_bytes());
        let au = u32::from_be_bytes(ip.octets());
        let mu = u32::from_be_bytes(mk.octets());
        if au == 0 || mu == 0 {
            continue;
        }
        let bc = Ipv4Addr::from((au | !mu).to_be_bytes());
        if bc.is_loopback() || bc.is_unspecified() || bc.is_broadcast() {
            continue;
        }
        out.push(bc.to_string());
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(not(windows))]
fn local_broadcast_targets() -> Vec<String> {
    Vec::new()
}

/// UDP 15474'e yayın yapar, 15475'teki yanıtları toplar.
pub async fn discover(bind: &str, seconds: u64) -> Result<Vec<serde_json::Value>> {
    let sock = UdpSocket::bind(bind).await.context("keşif soketi")?;
    sock.set_broadcast(true).ok();
    let mut targets: Vec<String> = local_broadcast_targets()
        .into_iter()
        .map(|b| format!("{b}:{PORT_DISCOVERY}"))
        .collect();
    targets.push(format!("255.255.255.255:{PORT_DISCOVERY}"));
    targets.push(format!("127.0.0.1:{PORT_DISCOVERY}"));
    targets.sort();
    targets.dedup();
    for t in &targets {
        sock.send_to(DISCOVERY_QUERY, t.as_str()).await.ok();
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(seconds);
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        match tokio::time::timeout(deadline - now, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, src))) => {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) {
                    out.push(serde_json::json!({ "from": src.to_string(), "data": v }));
                }
            }
            _ => break,
        }
    }
    Ok(out)
}
