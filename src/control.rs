//! Denetim kanalı — GUI ↔ servis (TCP 15476 yönetim kanalı).
//!
//! Tek satır JSON istek → tek satır JSON yanıt:
//!   {"cmd":"hello"}
//!   {"cmd":"refresh"}
//!   {"cmd":"share","busid":"1-1.2","port":3777,"desc":"…","password":"…","crypt":true,"compress":2}
//!   {"cmd":"unshare","busid":"1-1.2"} | {"cmd":"unshare_all"}
//!   {"cmd":"add_remote","host":"1.2.3.4:3777","password":"…","crypt":true,"port":1}
//!   {"cmd":"disconnect","key":"1.2.3.4:3777"} | {"cmd":"disconnect_all"}
//!   {"cmd":"logs"}

use crate::bridge::{read_desc_blob, DeviceIo};
use crate::client::{self, ConnectCfg};
use crate::server::{self, ShareCfg, ShareInfo};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;

pub struct ShareEntry {
    pub info: ShareInfo,
    pub password: Option<String>,
    pub handle: JoinHandle<()>,
    /// Şu an bağlı istemcinin bilgisayar adı (UNG "Connected to <ad>")
    pub client: Arc<std::sync::Mutex<Option<String>>>,
}

pub struct RemoteEntry {
    pub host: String,
    pub port: u8,
    pub local_busid: String,
    pub crypt: bool,
    pub password: Option<String>,
    pub handle: JoinHandle<()>,
    /// Gerçekten bağlı mı? (sanal cihaz kuruldu ve oturum açık) — dış döngü kapanana kadar değil.
    pub connected: Arc<AtomicBool>,
    /// Son bağlantı hatası (GUI'de gösterilir; başarılı bağlantıda temizlenir).
    pub last_error: Arc<std::sync::Mutex<String>>,
}

/// Kullanıcının eklediği uzak sunucu (UNG'deki "Add server" satırı) + son listelenen paylaşımları.
#[derive(Clone)]
pub struct ServerEntry {
    pub host: String,
    pub online: bool,
    pub shares: Vec<Value>,
}

pub struct DaemonState {
    pub shares: RwLock<BTreeMap<String, ShareEntry>>,
    pub servers: RwLock<BTreeMap<String, ServerEntry>>,
    /// PnP cihaz listesi (arka plan taraması; istek anında PowerShell çalıştırılmaz)
    pub local_pnp: RwLock<Vec<server::DeviceInfo>>,
    /// UDP keşifle bulunan diğer sunucular (ip → paylaşım listesi)
    pub discovered: RwLock<BTreeMap<String, Vec<Value>>>,
    pub remotes: RwLock<BTreeMap<String, RemoteEntry>>,
    pub local: RwLock<Vec<server::DeviceInfo>>,
    pub share_list: Arc<RwLock<Vec<ShareInfo>>>,
    pub logs: Mutex<Vec<String>>,
    started: Instant,
    port_seq: AtomicU64,
}

impl DaemonState {
    pub fn new() -> Self {
        Self {
            shares: RwLock::new(BTreeMap::new()),
            remotes: RwLock::new(BTreeMap::new()),
            local: RwLock::new(Vec::new()),
            local_pnp: RwLock::new(Vec::new()),
            discovered: RwLock::new(BTreeMap::new()),
            servers: RwLock::new(BTreeMap::new()),
            share_list: Arc::new(RwLock::new(Vec::new())),
            logs: Mutex::new(Vec::new()),
            started: Instant::now(),
            port_seq: AtomicU64::new(0),
        }
    }

    pub async fn log(&self, m: impl Into<String>) {
        let t = self.started.elapsed().as_secs();
        let line = format!("[{:02}:{:02}:{:02}] {}", t / 3600, (t / 60) % 60, t % 60, m.into());
        let mut g = self.logs.lock().await;
        g.push(line);
        if g.len() > 500 {
            let cut = g.len() - 500;
            g.drain(..cut);
        }
    }

    async fn sync_share_list(&self) {
        let g = self.shares.read().await;
        let v: Vec<ShareInfo> = g.values().map(|s| s.info.clone()).collect();
        drop(g);
        *self.share_list.write().await = v;
    }

    async fn refresh_local(&self) -> Result<usize> {
        /* PnP listesi (arka plan taramasından önbellek) + sürücü portları */
        let mut devs: Vec<server::DeviceInfo> = self.local_pnp.read().await.clone();
        #[cfg(windows)]
        {
            if let Ok(g) = crate::gate::GateCtl::open() {
                if let Ok(st) = g.status() {
                    for (i, p) in st.ports.iter().enumerate() {
                        if p.present == 0 {
                            continue;
                        }
                        devs.push(server::DeviceInfo {
                            path: format!("gate-port-{}", i + 1),
                            busid: p.busid_str(),
                            vid: p.vid,
                            pid: p.pid,
                            speed: p.speed,
                            name: format!("sanal port {}", i + 1),
                            ..Default::default()
                        });
                    }
                    if let Ok(s) = g.stub_info() {
                        if s.present != 0 {
                            let sb = s.busid_str();
                            /* PnP stub satırının busid'ini stub anahtarına (VID:PID) bağla — GUI paylaşım durumunu
                               bu anahtarla eşleştirir; Share tıklaması da aynı kimlikle gelir */
                            for d in devs.iter_mut() {
                                if d.vid == s.vid && d.pid == s.pid {
                                    d.busid = sb.clone();
                                    d.path = "usbgate-stub".into();
                                    /* ad: gerçek ürün adı (BusReportedDeviceDesc, or. "VAS5054"); yoksa stub adı */
                                    let real = d.br.trim().to_string();
                                    d.name = if real.is_empty() { "Denizli Garaj USB Stub".into() } else { real };
                                    d.sub = String::new();
                                }
                            }
                            if !devs.iter().any(|d| d.vid == s.vid && d.pid == s.pid) {
                                devs.push(server::DeviceInfo {
                                    path: "usbgate-stub".into(),
                                    busid: sb,
                                    vid: s.vid,
                                    pid: s.pid,
                                    speed: s.speed,
                                    name: "Denizli Garaj USB Stub".into(),
                                    ..Default::default()
                                });
                            }
                        }
                    }
                }
            }
        }
        let n = devs.len();
        *self.local.write().await = devs;
        Ok(n)
    }

    fn next_local_port(&self) -> u8 {
        // 1..8 sanal port havuzu
        (self.port_seq.fetch_add(1, Ordering::SeqCst) % 8) as u8 + 1
    }

    async fn snapshot(&self) -> Value {
        let local: Vec<Value> = self
            .local
            .read()
            .await
            .iter()
            .map(|d| {
                json!({
                    "busid": d.busid, "path": d.path, "vid": d.vid, "pid": d.pid,
                    "speed": d.speed, "name": d.name, "short": d.short(),
                    "cls": d.cls, "br": d.br, "mfr": d.mfr, "hub": d.hub, "sub": d.sub
                })
            })
            .collect();
        let shares: Vec<Value> = self
            .shares
            .read()
            .await
            .values()
            .map(|s| {
                json!({
                    "busid": s.info.busid, "port": s.info.port, "desc": s.info.desc,
                    "auth": s.info.auth, "crypt": s.info.crypt, "compress": s.info.compress,
                    "name": s.info.name, "vid": s.info.vid, "pid": s.info.pid,
                    "client": s.client.lock().ok().and_then(|g| g.clone())
                })
            })
            .collect();
        let remotes: Vec<Value> = self
            .remotes
            .read()
            .await
            .iter()
            .map(|(k, r)| {
                json!({
                    "key": k, "host": r.host, "port": r.port, "local_busid": r.local_busid,
                    "crypt": r.crypt, "auth": r.password.is_some(),
                    "alive": r.connected.load(Ordering::Relaxed),
                    "error": r.last_error.lock().ok().map(|g| g.clone()).unwrap_or_default()
                })
            })
            .collect();
        let mut servers: Vec<Value> = self
            .servers
            .read()
            .await
            .values()
            .map(|sv| {
                json!({
                    "host": sv.host, "online": sv.online, "shares": sv.shares
                })
            })
            .collect();
        let own_ports: Vec<u64> = shares
            .iter()
            .filter_map(|s| s.get("port").and_then(|p| p.as_u64()))
            .collect();
        /* UNG gibi: kendi paylaştığımız cihazlar kendi Remote listemizde de görünür */
        let comp = std::env::var("COMPUTERNAME").unwrap_or_default();
        if !shares.is_empty()
            && !comp.is_empty()
            && !servers
                .iter()
                .any(|s| s.get("host").and_then(|h| h.as_str()) == Some(comp.as_str()))
        {
            servers.push(json!({"host": comp, "online": true, "shares": shares, "self": true}));
        }
        /* UDP keşifle bulunan diğer sunucular (kendi yankımız atlanır) */
        {
            let disc = self.discovered.read().await;
            for (ip, shs) in disc.iter() {
                let mine = shs.iter().any(|s| {
                    s.get("port")
                        .and_then(|p| p.as_u64())
                        .map(|p| own_ports.contains(&p))
                        .unwrap_or(false)
                });
                if mine {
                    continue;
                }
                if servers
                    .iter()
                    .any(|s| s.get("host").and_then(|h| h.as_str()) == Some(ip.as_str()))
                {
                    continue;
                }
                servers.push(json!({"host": ip, "online": true, "shares": shs, "auto": true}));
            }
        }
        json!({
            "ok": true, "version": env!("CARGO_PKG_VERSION"),
            "local": local, "shares": shares, "remotes": remotes, "servers": servers
        })
    }
}

/* ---- kalıcı durum: paylaşımlar + uzak bağlantılar (UNG'nin "otomatik bağlan" karşılığı) ---- */

fn state_path() -> std::path::PathBuf {
    let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
    std::path::PathBuf::from(base).join("Denizli Garaj").join("state.json")
}

async fn save_state(st: &DaemonState) {
    let shares: Vec<Value> = st
        .shares
        .read()
        .await
        .values()
        .map(|s| {
            json!({
                "busid": s.info.busid, "port": s.info.port, "desc": s.info.desc,
                "password": s.password, "crypt": s.info.crypt, "compress": s.info.compress,
            })
        })
        .collect();
    let remotes: Vec<Value> = st
        .remotes
        .read()
        .await
        .values()
        .map(|r| {
            json!({
                "host": r.host, "port": r.port, "local_busid": r.local_busid,
                "password": r.password, "crypt": r.crypt,
            })
        })
        .collect();
    let servers: Vec<String> = st.servers.read().await.keys().cloned().collect();
    let v = json!({ "shares": shares, "remotes": remotes, "servers": servers });
    let p = state_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    /* atomik yazım: önce .tmp'ye, sonra rename — ani kapanışta state.json yarım kalmasın
       (güç kesilince/reboot'ta "durum dosyası bozuk" oluyordu) */
    let tmp = p.with_extension("json.tmp");
    let body = v.to_string();
    let ok = match std::fs::File::create(&tmp) {
        Ok(mut f) => {
            use std::io::Write;
            let w = f.write_all(body.as_bytes()).and_then(|_| f.sync_all()).is_ok();
            w && std::fs::rename(&tmp, &p).is_ok()
        }
        Err(_) => false,
    };
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = std::fs::write(&p, &body) {
            eprintln!("durum dosyası yazılamadı ({}): {e}", p.display());
        }
    }
}

async fn restore_state(st: &Arc<DaemonState>) {
    let p = state_path();
    let txt = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(_) => return,
    };
    let v: Value = match serde_json::from_str(&txt) {
        Ok(v) => v,
        Err(e) => {
            st.log(format!("durum dosyası bozuk: {e}")).await;
            return;
        }
    };
    /* sunucular önce yüklenir: sonraki cmd_add_remote → save_state, servers'ı ezmesin */
    if let Some(arr) = v.get("servers").and_then(|x| x.as_array()) {
        let mut g = st.servers.write().await;
        for h in arr {
            if let Some(hs) = h.as_str() {
                g.entry(hs.to_string()).or_insert(ServerEntry {
                    host: hs.to_string(),
                    online: false,
                    shares: Vec::new(),
                });
            }
        }
    }
    let mut n_ok = 0usize;
    if let Some(arr) = v.get("shares").and_then(|x| x.as_array()) {
        for s in arr {
            let mut req = s.clone();
            if let Some(o) = req.as_object_mut() {
                o.insert("cmd".into(), json!("share"));
            }
            let r = cmd_share(st, req).await;
            if r.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                n_ok += 1;
            } else {
                st.log(format!(
                    "paylaşım geri yüklenemedi: {}",
                    r.get("error").and_then(|x| x.as_str()).unwrap_or("?")
                ))
                .await;
            }
        }
    }
    if let Some(arr) = v.get("remotes").and_then(|x| x.as_array()) {
        for r2 in arr {
            let mut req = r2.clone();
            if let Some(o) = req.as_object_mut() {
                o.insert("cmd".into(), json!("add_remote"));
            }
            let r = cmd_add_remote(st, req).await;
            if r.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                n_ok += 1;
            } else {
                st.log(format!(
                    "uzak bağlantı geri yüklenemedi: {}",
                    r.get("error").and_then(|x| x.as_str()).unwrap_or("?")
                ))
                .await;
            }
        }
    }
    if n_ok > 0 {
        st.log(format!("kayıtlı durum geri yüklendi ({n_ok} girdi)")).await;
    }
}

impl Default for DaemonState {
    fn default() -> Self {
        Self::new()
    }
}

/// Eklenen uzak sunucuların paylaşım listesini tazeler (TCP 15473, 1.5 s zaman aşımı).
async fn refresh_servers(st: &Arc<DaemonState>) {
    let hosts: Vec<String> = st.servers.read().await.keys().cloned().collect();
    for h in hosts {
        let r = tokio::time::timeout(
            std::time::Duration::from_millis(1500),
            client::enumerate(&format!("{h}:{}", crate::server::PORT_ENUM)),
        )
        .await;
        let mut note: Option<String> = None;
        {
            let mut g = st.servers.write().await;
            if let Some(e) = g.get_mut(&h) {
                match r {
                    Ok(Ok(v)) => {
                        if !e.online {
                            note = Some(format!("sunucu çevrimiçi: {h}"));
                        }
                        e.online = true;
                        e.shares = v
                            .get("shares")
                            .and_then(|x| x.as_array())
                            .cloned()
                            .unwrap_or_default();
                    }
                    _ => {
                        if e.online {
                            note = Some(format!("sunucu çevrimdışı: {h}"));
                        }
                        e.online = false;
                    }
                }
            }
        }
        if let Some(m) = note {
            st.log(m).await;
        }
    }
}

/// Sürücüde bir önceki oturumdan artakalan sanal portları (uzak bağlantısı olmayan) temizler.
async fn cleanup_orphan_ports(st: &Arc<DaemonState>) {
    #[cfg(windows)]
    {
        let used: Vec<u8> = st.remotes.read().await.values().map(|r| r.port).collect();
        let mut removed = 0usize;
        match crate::gate::GateCtl::open() {
            Ok(g) => match g.status() {
                Ok(s) => {
                    for (i, p) in s.ports.iter().enumerate() {
                        let pt = (i + 1) as u8;
                        if p.present != 0 && !used.contains(&pt) {
                            let rr = g.remove(pt as u32);
                            st.log(format!("artakalan port {pt}: {:?}", rr.is_ok())).await;
                            if rr.is_ok() { removed += 1; }
                        }
                    }
                }
                Err(e) => st.log(format!("orphan: status hata {e}")).await,
            },
            Err(e) => st.log(format!("orphan: açılamadı {e}")).await,
        }
        if removed > 0 {
            st.log(format!("artakalan sanal port temizlendi ({removed})")).await;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = st;
    }
}

/// UDP 15474 yayınıyla ağdaki diğer sunucuları bulur (UNG'nin sunucu keşfi).
async fn discovery_poller(st: Arc<DaemonState>) {
    loop {
        if let Ok(list) = crate::client::discover("0.0.0.0:0", 1).await {
            let mut m: BTreeMap<String, Vec<Value>> = BTreeMap::new();
            for it in list {
                let from = it.get("from").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let host = from.split(':').next().unwrap_or("").to_string();
                let shs = it
                    .get("data")
                    .and_then(|d| d.get("shares"))
                    .and_then(|x| x.as_array())
                    .cloned()
                    .unwrap_or_default();
                if !host.is_empty() && !shs.is_empty() {
                    m.insert(host, shs);
                }
            }
            *st.discovered.write().await = m;
        }
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    }
}

/// PnP cihaz listesini arka planda ~2 s'de bir tazeler (pnp_list ~1 sn sürer; istek yolunu bloklamaz).
async fn pnp_refresher(st: Arc<DaemonState>) {
    loop {
        let r = tokio::task::spawn_blocking(|| crate::server::pnp_list()).await;
        if let Ok(devs) = r {
            /* boş sonuç (PowerShell hatası vb.) listeyi silmesin — eski önbellek kalsın */
            if !devs.is_empty() {
                *st.local_pnp.write().await = devs;
                let _ = st.refresh_local().await;
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

/// Komutu sessizce çalıştırır, stdout+stderr metnini döndürür (tanılama amaçlı).
fn run_out(cmd: &str, args: &[&str]) -> String {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        let mut c = Command::new(cmd);
        c.args(args).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        match c.output() {
            Ok(o) => {
                let mut t = String::from_utf8_lossy(&o.stdout).into_owned();
                t.push_str(&String::from_utf8_lossy(&o.stderr));
                t
            }
            Err(e) => format!("(çalıştırılamadı: {e})"),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (cmd, args);
        String::new()
    }
}

/// Sürücü neden yüklenmiyor? — dosya, servis, test imzalama, Secure Boot.
pub fn driver_diag() -> String {
    let mut p: Vec<String> = Vec::new();
    let sys = std::path::Path::new(r"C:\Windows\System32\drivers\usbgate.sys");
    p.push(format!("dosya={}", if sys.exists() { "var" } else { "YOK" }));
    let sc = run_out("sc.exe", &["query", "USBGate"]);
    let state = sc
        .lines()
        .find(|l| l.contains("STATE"))
        .map(|l| l.trim().to_string())
        .unwrap_or_else(|| "servis yok".into());
    p.push(format!("servis=({state})"));
    let sso = run_out(
        "reg.exe",
        &["query", r"HKLM\SYSTEM\CurrentControlSet\Control", "/v", "SystemStartOptions"],
    );
    p.push(format!(
        "testsigning={}",
        if sso.to_ascii_uppercase().contains("TESTSIGNING") { "açık" } else { "kapalı/yok" }
    ));
    let sb = run_out(
        "reg.exe",
        &["query", r"HKLM\SYSTEM\CurrentControlSet\Control\SecureBoot\State", "/v", "UEFISecureBootEnabled"],
    );
    let sbt = if sb.contains("0x1") {
        "açık"
    } else if sb.contains("0x0") {
        "kapalı"
    } else {
        "bilinmiyor"
    };
    p.push(format!("secureboot={sbt}"));
    p.join(" · ")
}

pub async fn run_daemon(control: &str) -> Result<()> {
    let st = Arc::new(DaemonState::new());
    {
        /* eprintln! servis bağlamında kaybolur → crate::dlog satırları daemon günlüğüne */
        let s = st.clone();
        let h = tokio::runtime::Handle::current();
        crate::set_dlog(Box::new(move |m: String| {
            let ss = s.clone();
            h.spawn(async move { ss.log(m).await; });
        }));
    }
    {
        /* sürücü açılamıyorsa (\\.\USBGATE yok) nedenini günlüğe yaz + sürücü servisini başlatmayı dene */
        let stx = st.clone();
        tokio::spawn(async move {
            if crate::gate::GateVhost::open().is_err() {
                stx.log(format!(
                    "sürücü: \\\\.\\USBGATE açılamıyor — tanılama: {}",
                    driver_diag()
                ))
                .await;
                let out = run_out("sc.exe", &["start", "USBGate"]);
                let mut ok = crate::gate::GateVhost::open().is_ok();
                stx.log(format!(
                    "sürücü başlatma denemesi: sc start USBGate → {} · tekrar açma={}",
                    out.trim().replace(['\r', '\n'], " | "),
                    if ok { "başarılı" } else { "başarısız" }
                ))
                .await;
                if !ok {
                    /* sürücü paketi hiç eklenmemiş olabilir: kurulum klasöründeki drv\usbgate.inf ile yeniden dene */
                    if let Some(inf) = std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|d| d.join("drv").join("usbgate.inf")))
                        .filter(|p| p.exists())
                    {
                        let out2 = run_out(
                            "pnputil.exe",
                            &["/add-driver", &inf.to_string_lossy(), "/install"],
                        );
                        let _ = run_out("sc.exe", &["start", "USBGate"]);
                        ok = crate::gate::GateVhost::open().is_ok();
                        stx.log(format!(
                            "sürücü paketi onarımı: pnputil /add-driver {} → {} · tekrar açma={}",
                            inf.display(),
                            out2.trim().replace(['\r', '\n'], " | "),
                            if ok { "başarılı" } else { "başarısız" }
                        ))
                        .await;
                    } else {
                        stx.log("sürücü paketi onarımı: drv\\usbgate.inf bulunamadı").await;
                    }
                }
                if !ok {
                    /* kök aygıt (ROOT\USB\*) hiç oluşturulmamış olabilir: devcon install <inf> root\USBGATE */
                    if let Some(drv) = std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|d| d.join("drv")))
                    {
                        let inf = drv.join("usbgate.inf");
                        let devcon = drv.join("devcon.exe");
                        if inf.exists() && devcon.exists() {
                            let out3 = run_out(
                                &devcon.to_string_lossy(),
                                &["install", &inf.to_string_lossy(), "root\\USBGATE"],
                            );
                            let _ = run_out("sc.exe", &["start", "USBGate"]);
                            ok = crate::gate::GateVhost::open().is_ok();
                            stx.log(format!(
                                "sürücü kök aygıt onarımı: devcon install root\\USBGATE → {} · tekrar açma={}",
                                out3.trim().replace(['\r', '\n'], " | "),
                                if ok { "başarılı" } else { "başarısız" }
                            ))
                            .await;
                        }
                    }
                }
                if !ok {
                    stx.log("sürücü hâlâ açılamadı — test imzalama yeni açıldıysa YENİDEN BAŞLATMA gerekir")
                        .await;
                }
            }
        });
    }
    tokio::spawn(pnp_refresher(st.clone()));
    tokio::spawn(discovery_poller(st.clone()));

    // keşif + listeleme dinleyicileri (portlar meşgulse uyarı)
    {
        let sl = st.share_list.clone();
        tokio::spawn(async move {
            if let Err(e) = server::run_discovery(sl).await {
                eprintln!("uyarı: keşif kapalı: {e:#}");
            }
        });
    }
    match TcpListener::bind(("0.0.0.0", server::PORT_ENUM)).await {
        Ok(l) => {
            let sl = st.share_list.clone();
            tokio::spawn(async move {
                let _ = server::run_enumerate(l, sl).await;
            });
        }
        Err(e) => eprintln!("uyarı: TCP {} bağlanamadı ({e})", server::PORT_ENUM),
    }

    st.log("servis hazır · cihaz listesi taranıyor".to_string()).await;

    restore_state(&st).await;
    cleanup_orphan_ports(&st).await;

    let l = TcpListener::bind(control).await?;
    println!(
        "usbnet daemon {} · denetim {control} · liste TCP {} · keşif UDP {}/{}",
        env!("CARGO_PKG_VERSION"),
        server::PORT_ENUM,
        server::PORT_DISCOVERY,
        server::PORT_DISCOVERY_REPLY
    );
    loop {
        let (s, _) = l.accept().await?;
        let st2 = st.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_conn(s, st2).await {
                eprintln!("kontrol: {e:#}");
            }
        });
    }
}

async fn handle_conn(s: TcpStream, st: Arc<DaemonState>) -> Result<()> {
    let (r, mut w) = s.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await? {
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let v: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let _ = w
                    .write_all(format!("{}\n", json!({"ok": false, "error": format!("JSON: {e}")})).as_bytes())
                    .await;
                continue;
            }
        };
        let resp = dispatch(&st, v).await;
        w.write_all(format!("{resp}\n").as_bytes()).await?;
        w.flush().await?;
    }
    Ok(())
}

async fn dispatch(st: &Arc<DaemonState>, v: Value) -> Value {
    let cmd = v.get("cmd").and_then(|c| c.as_str()).unwrap_or("");
    match cmd {
        "hello" => {
            let _ = st.refresh_local().await;
            st.snapshot().await
        }
        "refresh" => match st.refresh_local().await {
            Ok(_) => {
                refresh_servers(st).await;
                st.snapshot().await
            }
            Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
        },
        "add_server" => {
            let raw = v.get("host").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let host = raw.split(':').next().unwrap_or("").trim().to_string();
            if host.is_empty() {
                json!({"ok": false, "error": "sunucu adı boş"})
            } else {
                st.servers.write().await.entry(host.clone()).or_insert(ServerEntry {
                    host: host.clone(),
                    online: false,
                    shares: Vec::new(),
                });
                st.log(format!("sunucu eklendi: {host}")).await;
                save_state(st).await;
                refresh_servers(st).await;
                st.snapshot().await
            }
        },
        "remove_server" => {
            let host = v
                .get("host")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .split(':')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            st.servers.write().await.remove(&host);
            st.log(format!("sunucu kaldırıldı: {host}")).await;
            save_state(st).await;
            st.snapshot().await
        },
        "share" => cmd_share(st, v).await,
        "unshare" => {
            let busid = v.get("busid").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let mut g = st.shares.write().await;
            match g.remove(&busid) {
                Some(e) => {
                    e.handle.abort();
                    let port = e.info.port;
                    drop(g);
                    #[cfg(windows)]
                    {
                        let rule = format!("Denizli Garaj USB {}", port);
                        let _ = std::process::Command::new("netsh.exe")
                            .args(["advfirewall", "firewall", "delete", "rule", &format!("name={rule}")])
                            .output();
                    }
                    #[cfg(windows)]
                    tokio::task::spawn_blocking(release_stub).await.ok();
                    st.sync_share_list().await;
                    st.log(format!("paylaşım kapatıldı: {busid}")).await;
                    save_state(st).await;
                    st.snapshot().await
                }
                None => json!({"ok": false, "error": format!("paylaşım yok: {busid}")}),
            }
        }
        "unshare_all" => {
            let mut g = st.shares.write().await;
            let n = g.len();
            for (_, e) in g.iter() {
                e.handle.abort();
            }
            g.clear();
            drop(g);
            if n > 0 {
                #[cfg(windows)]
                tokio::task::spawn_blocking(release_stub).await.ok();
            }
            st.sync_share_list().await;
            st.log(format!("tüm paylaşımlar kapatıldı ({n})")).await;
            save_state(st).await;
            st.snapshot().await
        }
        "add_remote" => cmd_add_remote(st, v).await,
        "disconnect" => {
            let key = v.get("key").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let mut g = st.remotes.write().await;
            match g.remove(&key) {
                Some(e) => {
                    e.handle.abort();
                    let _ = virtual_port_cleanup(e.port);
                    drop(g);
                    st.log(format!("bağlantı kesildi: {key}")).await;
                    save_state(st).await;
                    st.snapshot().await
                }
                None => json!({"ok": false, "error": format!("uzak cihaz yok: {key}")}),
            }
        }
        "disconnect_all" => {
            let mut g = st.remotes.write().await;
            let n = g.len();
            let ports: Vec<u8> = g.values().map(|e| e.port).collect();
            for (_, e) in g.iter() {
                e.handle.abort();
            }
            g.clear();
            drop(g);
            for pt in ports {
                let _ = virtual_port_cleanup(pt);
            }
            st.log(format!("tüm uzak bağlantılar kesildi ({n})")).await;
            save_state(st).await;
            st.snapshot().await
        }
        "logs" => {
            let g = st.logs.lock().await;
            json!({"ok": true, "logs": *g})
        }
        "discover" => {
            let secs = v.get("seconds").and_then(|x| x.as_u64()).unwrap_or(2);
            match client::discover("0.0.0.0:0", secs).await {
                Ok(list) => json!({"ok": true, "found": list}),
                Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
            }
        }
        "ping" => json!({"ok": true, "pong": true}),
        other => json!({"ok": false, "error": format!("bilinmeyen komut: {other}")}),
    }
}

/// Paylaşım için stub cihaz kanalı + tanımlayıcı blob'u hazırlar.
#[cfg(windows)]
fn open_stub() -> Result<(Arc<dyn DeviceIo>, crate::gate::StubInfo, Vec<u8>)> {
    use crate::gate::{GateCtl, GateDevice};
    let ctl = Arc::new(GateCtl::open()?);
    let info = ctl.stub_info()?;
    if info.present == 0 {
        bail!("paylaşılacak gerçek cihaz stub sürücüye bağlı değil");
    }
    let dev: Arc<dyn DeviceIo> = Arc::new(GateDevice::with(ctl));
    let blob = read_desc_blob(dev.as_ref())?;
    Ok((dev, info, blob))
}

#[cfg(not(windows))]
fn open_stub() -> Result<(Arc<dyn DeviceIo>, (), Vec<u8>)> {
    Err(anyhow!("paylaşım yalnız Windows'ta: usbgate.sys stub sürücüsü gerekir"))
}


/* ---- UNG davranışı: Share tıklanınca cihaz stub sürücüsüne otomatik bağlanır ---- */

/// Kurulum dizinindeki sürücü klasörü: {app}\drv (devcon.exe + usbgate_stub.inf).
#[cfg(windows)]
fn drv_dir() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let d = exe.parent()?.join("drv");
    if d.join("devcon.exe").is_file() && d.join("usbgate_stub.inf").is_file() {
        Some(d)
    } else {
        None
    }
}

/// "USB\\VID_077E&PID_0220\\..." ya da "077E:0220" → (vid, pid).
fn parse_vidpid(s: &str) -> Option<(u16, u16)> {
    let up = s.to_ascii_uppercase();
    if let (Some(i), Some(j)) = (up.find("VID_"), up.find("PID_")) {
        let v = u16::from_str_radix(up.get(i + 4..i + 8)?, 16).ok()?;
        let p = u16::from_str_radix(up.get(j + 4..j + 8)?, 16).ok()?;
        return Some((v, p));
    }
    let mut it = up.split(':');
    let v = u16::from_str_radix(it.next()?, 16).ok()?;
    let p = u16::from_str_radix(it.next()?, 16).ok()?;
    Some((v, p))
}

/// Bağlantı kesilince sanal portu sürücüden kaldırır (cihaz ağaçtan düşer).
#[cfg(windows)]
fn virtual_port_cleanup(port: u8) -> Option<()> {
    if let Ok(g) = crate::gate::GateCtl::open() {
        let _ = g.remove(port as u32);
    }
    Some(())
}
#[cfg(not(windows))]
fn virtual_port_cleanup(_port: u8) -> Option<()> {
    None
}

/// Anlık (HWID'ye özel) stub paketi: INF + catalog + imza.
/// UNG'de stub'ın kendi HWID'si (UsbEStub) + hub filtresi var; bizde model satırı HWID'ye bağlı.
/// Paylaşım anında INF'i üretip kendi sertifikamızla (test cert, PFX) imzalıyoruz → her cihaz tek tık.
#[cfg(windows)]
fn dyn_package(vid: u16, pid: u16) -> Result<std::path::PathBuf> {
    let dir0 = drv_dir().ok_or_else(|| anyhow!("drv dizini bulunamadı"))?;
    let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
    let d = std::path::PathBuf::from(base)
        .join("Denizli Garaj")
        .join("dyn")
        .join(format!("{:04X}_{:04X}", vid, pid));
    std::fs::create_dir_all(&d)?;
    let inf = d.join("usbgatedyn.inf");
    let cat = d.join("usbgatedyn.cat");
    let cdf = d.join("usbgatedyn.cdf");
    std::fs::copy(dir0.join("usbgate.sys"), d.join("usbgate.sys"))?;
    let text = format!(concat!(
        "[Version]\r\n",
        "Signature   = \"$Windows NT$\"\r\n",
        "Class       = USB\r\n",
        "ClassGuid   = {{36FC9E60-C465-11CF-8056-444553540000}}\r\n",
        "Provider    = %ProviderName%\r\n",
        "CatalogFile = usbgatedyn.cat\r\n",
        "DriverVer   = 12/30/2026,2.0.3.82\r\n",
        "PnpLockdown = 1\r\n",
        "\r\n",
        "[DestinationDirs]\r\n",
        "DefaultDestDir = 13\r\n",
        "\r\n",
        "[SourceDisksNames]\r\n",
        "1 = %DiskName%,,,\"\"\r\n",
        "\r\n",
        "[SourceDisksFiles]\r\n",
        "usbgate.sys = 1,,\r\n",
        "\r\n",
        "[Manufacturer]\r\n",
        "%ProviderName% = USBGateDyn, NTamd64\r\n",
        "\r\n",
        "[USBGateDyn.NTamd64]\r\n",
        "%Gate.StubDesc% = Gate_Install, USB\\VID_{vid:04X}&PID_{pid:04X}\r\n",
        "\r\n",
        "[Gate_Install.NTamd64]\r\n",
        "CopyFiles = @usbgate.sys\r\n",
        "\r\n",
        "[Gate_Install.NTamd64.Services]\r\n",
        "AddService = USBGate, 0x00000002, Gate_ServiceInst\r\n",
        "\r\n",
        "[Gate_ServiceInst]\r\n",
        "DisplayName   = %Gate.DeviceDesc%\r\n",
        "ServiceType   = 1\r\n",
        "StartType     = 3\r\n",
        "ErrorControl  = 1\r\n",
        "ServiceBinary = %13%\\usbgate.sys\r\n",
        "\r\n",
        "[Strings]\r\n",
        "ProviderName     = \"Denizli Garaj\"\r\n",
        "Gate.DeviceDesc  = \"Virtual Usb Hub\"\r\n",
        "Gate.StubDesc    = \"Denizli Garaj USB Stub\"\r\n",
        "DiskName         = \"USBGate Dyn surucu diski\"\r\n"),
        vid = vid, pid = pid);
    std::fs::write(&inf, text)?;
    let cdf_txt = "[CatalogHeader]\r\nName=usbgatedyn.cat\r\nResultDir=.\r\nPublicVersion=0x00000001\r\nEncodingType=0x00010001\r\nCATATTR1=0x10010001:OSAttr:2:6.3\r\n\r\n[CatalogFiles]\r\n<hash>usbgate.sys=usbgate.sys\r\n<hash>usbgatedyn.inf=usbgatedyn.inf\r\n";
    std::fs::write(&cdf, cdf_txt)?;
    let _ = std::fs::remove_file(&cat);
    let mc = std::process::Command::new(dir0.join("Inf2Cat.exe"))
        .args(["/driver:.", "/os:10_X64"])
        .current_dir(&d)
        .output()
        .map_err(|e| anyhow!("Inf2Cat çalıştırılamadı: {e}"))?;
    if !mc.status.success() {
        bail!("Inf2Cat başarısız: {}", String::from_utf8_lossy(&mc.stdout));
    }
    let pfx = dir0.join("usbgate.pfx");
    let st = std::process::Command::new(dir0.join("signtool.exe"))
        .args(["sign", "/fd", "SHA256", "/f"])
        .arg(&pfx)
        .args(["/p", "usbnetgate"])
        .arg(&cat)
        .output()
        .map_err(|e| anyhow!("signtool çalıştırılamadı: {e}"))?;
    if !st.status.success() {
        bail!("cat imzalanamadı: {}", String::from_utf8_lossy(&st.stderr));
    }
    Ok(inf)
}

/// Cihazı stub sürücüsüne bağlar (UNG'deki Share tıklamasının karşılığı).
/// Önce mevcut (statik) paketi dener; HWID kapsanmıyorsa anlık üretilen imzalı paketi kullanır.
#[cfg(windows)]
fn ensure_log(msg: &str) {
    let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
    let p = std::path::PathBuf::from(base).join("Denizli Garaj").join("ensure.log");
    if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{}", msg);
    }
}

fn ensure_stub(vid: u16, pid: u16) -> Result<()> {
    use crate::gate::GateCtl;
    let mut other_stub = false;
    if let Ok(g) = GateCtl::open() {
        if let Ok(s) = g.stub_info() {
            if s.present != 0 && s.vid == vid && s.pid == pid {
                /* Guncel surucu mu? PING.Reserved = GATE_URB_XFER boyu (surum imzasi).
                   Eski surucu 0 doner → asagidaki guncelleme zinciri calissin. */
                let fresh = g
                    .ping()
                    .map(|p| p.reserved == std::mem::size_of::<crate::gate::UrbXfer>() as u32)
                    .unwrap_or(false);
                if fresh {
                    return Ok(());
                }
                ensure_log("stub eski surucude — guncelleniyor");
            } else if s.present != 0 {
                /* stub BAŞKA cihazda: sürücüde tek stub (g_Stub) var — önce onu bırak,
                   yoksa eski cihaz da stub'da kalır ve wait_stub yeni cihazı göremez. */
                other_stub = true;
            }
        }
    }
    if other_stub {
        ensure_log("stub başka cihazda — bırakılıyor (tek stub kuralı)");
        release_stub();
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
    let dir = drv_dir().ok_or_else(|| anyhow!("drv dizini bulunamadı (devcon.exe)"))?;
    let hwid = format!("USB\\VID_{:04X}&PID_{:04X}", vid, pid);

    /* 1) statik paket (model satırları hazır olan cihazlar).
     * NOT: pnputil'e "/install" VERİLMEZ — o, pakete uyan TÜM cihazlara (ör. VAS5054)
     * kurar; tek stub kuralında yanlış cihazı stub'a bağlar. Yalnız paketi ekle,
     * bağlamayı devcon update yalnız bu HWID için yapar. */
    let st_inf = dir.join("usbgate_stub.inf");
    let st_s = st_inf.to_str().unwrap_or("").to_string();
    let po = std::process::Command::new("pnputil.exe")
        .args(["/add-driver", &st_s])
        .output();
    ensure_log(&format!("st static pnputil: {:?} | {}", po.as_ref().map(|o| o.status.code()), po.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).chars().take(300).collect::<String>()).unwrap_or_default()));
    if let Ok(o) = std::process::Command::new(dir.join("devcon.exe"))
        .args(["update", &st_s, &hwid])
        .output()
    {
        ensure_log(&format!("st static devcon: {:?} | {}", o.status.code(), String::from_utf8_lossy(&o.stdout).chars().take(300).collect::<String>()));
        /* devcon 0/1 = basarili (1: yeniden baslatma isteyebilir), 2+ = hata.
           HATA varken wait_stub'ı 60 sn bekleme — hemen anlik pakete geç. */
        if matches!(o.status.code(), Some(0) | Some(1)) && wait_stub(vid, pid) {
            return Ok(());
        }
    }

    /* 2) anlık paket: HWID'ye özel INF + catalog + imza */
    let dyn_inf = dyn_package(vid, pid)?;
    let dyn_s = dyn_inf.to_str().unwrap_or("").to_string();
    let po = std::process::Command::new("pnputil.exe")
        .args(["/add-driver", &dyn_s, "/install"])
        .output();
    ensure_log(&format!("dyn pnputil: {:?} | {}", po.as_ref().map(|o| o.status.code()), po.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).chars().take(300).collect::<String>()).unwrap_or_default()));
    let out = std::process::Command::new(dir.join("devcon.exe"))
        .args(["update", &dyn_s, &hwid])
        .output()
        .map_err(|e| anyhow!("devcon çalıştırılamadı: {e}"))?;
    ensure_log(&format!("dyn devcon: {:?} | {}", out.status.code(), String::from_utf8_lossy(&out.stdout).chars().take(300).collect::<String>()));
    let last = String::from_utf8_lossy(&out.stdout).lines().rev().take(3).collect::<Vec<_>>().join(" ").trim().to_string();
    if wait_stub(vid, pid) {
        return Ok(());
    }
    bail!("cihaz stub sürücüsüne bağlanamadı ({hwid}): {last}")
}

/// 15 sn'ye kadar stub'ın cihaz için hazır olmasını bekler.
#[cfg(windows)]
fn wait_stub(vid: u16, pid: u16) -> bool {
    use crate::gate::GateCtl;
    /* 60 sn: soğuk açılışta PnP sürücü değişimini geç bitirebiliyor (eskiden 15 sn
       yetmiyordu → paylaşım geri yüklenemiyordu) */
    for _ in 0..240 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Ok(g) = GateCtl::open() {
            if let Ok(s) = g.stub_info() {
                if s.present != 0 && s.vid == vid && s.pid == pid {
                    return true;
                }
            }
        }
    }
    false
}

/// Paylaşım kapanınca stub bağını çözer: paketi kaldır + cihazı yeniden tara
/// → Windows cihazı orijinal sürücüsüne geri bağlar (UNG "Unshare" gibi).
#[cfg(windows)]
fn release_stub() {
    if let Ok(o) = std::process::Command::new("pnputil.exe").arg("/enum-drivers").output() {
        let text = String::from_utf8_lossy(&o.stdout).replace('\r', "");
        let mut pubs: Vec<String> = Vec::new();
        let mut cur = String::new();
        for line in text.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("Published Name:") {
                cur = rest.trim().to_string();
            } else if let Some(rest) = t.strip_prefix("Original Name:") {
                let nm = rest.trim().to_ascii_lowercase();
                if !cur.is_empty() && (nm == "usbgate_stub.inf" || nm == "usbgatedyn.inf") && !pubs.contains(&cur) {
                    pubs.push(cur.clone());
                }
            }
        }
        for pn in pubs {
            let _ = std::process::Command::new("pnputil.exe")
                .args(["/delete-driver", &pn, "/uninstall", "/force"])
                .output();
        }
    }
    if let Some(d) = drv_dir() {
        let _ = std::process::Command::new(d.join("devcon.exe")).arg("rescan").output();
    } else {
        let _ = std::process::Command::new("pnputil.exe").arg("/scan-devices").output();
    }
}

/// Kaldırma (uninstall) temizliği — "yazılım silindiğinde Sınama Modu kapansın, bize dair her şey silinsin":
/// sanal kök aygıt (root\USBGATE) + tüm usbgate* sürücü paketleri + sertifikalar (Root/TrustedPublisher,
/// CN=Denizli Garaj) + güvenlik duvarı kuralları (Denizli Garaj USB*) + veri/ayar/log dosyaları
/// + test imzalama kapatılır (bcdedit testsigning off → yeniden başlatmada filigran kalkar).
#[cfg(windows)]
fn dc_log(msg: &str) {
    use std::io::Write;
    let p = std::env::temp_dir().join("dgcleanup.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{}", msg);
    }
}

/// Yeniden başlatmada silme kuyruğu (MoveFileExW + MOVEFILE_DELAY_UNTIL_REBOOT).
/// Inno kendi uninstaller'ını (uninsNNN.exe) "kullanımda" diye silemiyor → {app} içinde kalıyor;
/// bu yüzden kurulum dizinini ve içindeki dosyaları yeniden başlatmada silinmek üzere kuyruğa alıyoruz.
#[cfg(windows)]
mod win_del {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(lp_existing_file_name: *const u16, lp_new_file_name: *const u16, dw_flags: u32) -> i32;
    }

    pub fn schedule_delete(path: &std::path::Path) -> bool {
        let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe { MoveFileExW(w.as_ptr(), std::ptr::null(), 0x0000_0004) != 0 }
    }
}


#[cfg(windows)]
pub fn cleanup_all() -> String {
    use std::process::Command;
    let mut done: Vec<String> = Vec::new();
    dc_log("cleanup: başladı");
    let run = |exe: &str, args: &[&str]| -> bool {
        Command::new(exe).args(args).output().map(|o| o.status.success()).unwrap_or(false)
    };

    /* 0) servis/daemon/arayüz kapalı olsun (uninstaller zaten durdurur — garanti) */
    let _ = run("sc.exe", &["stop", "DenizliGarajUSB"]);
    /* DİKKAT: bu exe'nin adı da "DenizliGaraj-USB.exe" — `taskkill /IM` kendi sürecimizi de öldürür
       (exit 1, temizlik yarıda kalır). PID filtresiyle kendimizi hariç tut. */
    let self_pid = std::process::id();
    let _ = Command::new("taskkill.exe")
        .args(["/F", "/FI", "IMAGENAME eq DenizliGaraj-USB.exe", "/FI", &format!("PID ne {self_pid}")])
        .output();
    let _ = run("taskkill.exe", &["/F", "/IM", "DenizliGaraj-USB-GUI.exe"]);
    std::thread::sleep(std::time::Duration::from_millis(500));
    dc_log("cleanup: servis/süreçler durduruldu");

    /* 1) sanal kök aygıt: ROOT\USB\* (Service=USBGate) */
    if let Some(d) = drv_dir() {
        let _ = Command::new(d.join("devcon.exe")).args(["remove", "root\\USBGATE"]).output();
        done.push("sanal aygıt kaldırıldı (root\\USBGATE)".to_string());
    } else {
        /* devcon bulunamadı (exe kurulum dizini dışında): pnputil ile aynı işi yap */
        let ps = r#"Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Enum\ROOT\USB' -ErrorAction SilentlyContinue | Where-Object { $_.GetValue('Service') -eq 'USBGate' } | ForEach-Object { pnputil /remove-device ('ROOT\USB\' + $_.PSChildName) }"#;
        let _ = run("powershell.exe", &["-NoProfile", "-Command", ps]);
        done.push("sanal aygıt kaldırıldı (pnputil)".to_string());
    }
    dc_log("cleanup: aygıt kaldırma adımı bitti");

    /* 1b) kalmış sanal port aygıt düğümleri: USBGATE\Devices\N (artık olmayan/ghost) + Enum anahtarı */
    let ps_children = r#"Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Enum\USBGATE\Devices' -ErrorAction SilentlyContinue | ForEach-Object { pnputil /remove-device ('USBGATE\Devices\' + $_.PSChildName) | Out-Null }; Remove-Item 'HKLM:\SYSTEM\CurrentControlSet\Enum\USBGATE' -Recurse -Force -ErrorAction SilentlyContinue"#;
    let _ = run("powershell.exe", &["-NoProfile", "-Command", ps_children]);
    dc_log("cleanup: USBGATE\\Devices artıkları temizlendi");

    /* 2) tüm usbgate* sürücü paketleri: usbgate.inf, usbgate_stub.inf, usbgatedyn.inf */
    if let Ok(o) = Command::new("pnputil.exe").arg("/enum-drivers").output() {
        let text = String::from_utf8_lossy(&o.stdout).replace('\r', "");
        let mut pubs: Vec<String> = Vec::new();
        let mut cur = String::new();
        for line in text.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("Published Name:") {
                cur = rest.trim().to_string();
            } else if let Some(rest) = t.strip_prefix("Original Name:") {
                let nm = rest.trim().to_ascii_lowercase();
                if !cur.is_empty()
                    && (nm == "usbgate.inf" || nm == "usbgate_stub.inf" || nm == "usbgatedyn.inf")
                    && !pubs.contains(&cur)
                {
                    pubs.push(cur.clone());
                }
            }
        }
        for pn in &pubs {
            let _ = Command::new("pnputil.exe")
                .args(["/delete-driver", pn, "/uninstall", "/force"])
                .output();
        }
        done.push(format!("sürücü paketi silindi: {} adet", pubs.len()));
        dc_log(&format!("cleanup: sürücü paketleri silindi: {}", pubs.len()));
    }

    /* 3) sertifikalar: Root + TrustedPublisher (CN=Denizli Garaj) */
    let ps_cert = "Get-ChildItem Cert:\\LocalMachine\\Root,Cert:\\LocalMachine\\TrustedPublisher \
                   | Where-Object { $_.Subject -like '*Denizli Garaj*' } \
                   | Remove-Item -Force -ErrorAction SilentlyContinue";
    let _ = run("powershell.exe", &["-NoProfile", "-Command", ps_cert]);

    /* 4) güvenlik duvarı kuralları: "Denizli Garaj USB" ve "Denizli Garaj USB <port>" */
    let ps_fw = "Get-NetFirewallRule -DisplayName 'Denizli Garaj USB*' -ErrorAction SilentlyContinue \
                 | Remove-NetFirewallRule -ErrorAction SilentlyContinue";
    let _ = run("powershell.exe", &["-NoProfile", "-Command", ps_fw]);
    dc_log("cleanup: sertifika + güvenlik duvarı adımı bitti");

    /* 5) veri/ayar/log dosyaları */
    let pd = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
    let _ = std::fs::remove_dir_all(std::path::PathBuf::from(&pd).join("Denizli Garaj"));
    if let Ok(ad) = std::env::var("APPDATA") {
        let _ = std::fs::remove_dir_all(std::path::PathBuf::from(&ad).join("Denizli Garaj"));
    }
    if let Ok(up) = std::env::var("USERPROFILE") {
        for sub in ["Desktop", r"OneDrive\Desktop"] {
            let _ = std::fs::remove_file(std::path::PathBuf::from(&up).join(sub).join("DenizliGaraj-log.txt"));
        }
    }
    let td = std::env::temp_dir();
    for f in ["DenizliGaraj-update.log", "DenizliGaraj-update.ps1"] {
        let _ = std::fs::remove_file(td.join(f));
    }
    if let Ok(rd) = std::fs::read_dir(&td) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("DenizliGaraj-USB-") && n.to_ascii_lowercase().ends_with(".exe") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    done.push("veri/ayar/log dosyaları silindi".to_string());

    /* 5b) {app} artıkları: Inno kendi uninsNNN.exe'sini "kullanımda" diye silemiyor →
       kurulum dizinini ve içindeki dosyaları yeniden başlatmada silinmek üzere kuyruğa al */
    if let Ok(exe) = std::env::current_exe() {
        if let Some(app) = exe.parent() {
            let is_ours = app
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase().contains("denizli garaj usb"))
                .unwrap_or(false);
            if is_ours {
                let mut n = 0;
                if let Ok(rd) = std::fs::read_dir(app) {
                    for e in rd.flatten() {
                        if e.path().is_file() && win_del::schedule_delete(&e.path()) {
                            n += 1;
                        }
                    }
                }
                let dir_ok = win_del::schedule_delete(app);
                done.push(format!(
                    "kurulum dizini yeniden başlatmada silinecek ({n} dosya, dizin={dir_ok})"
                ));
            }
        }
    }

    /* 6) test imzalama kapatılır → yeniden başlatmada "Sınama Modu" filigranı kalkar */
    let _ = run("bcdedit.exe", &["/set", "testsigning", "off"]);
    let _ = run("bcdedit.exe", &["/set", "nointegritychecks", "off"]);
    done.push("test imzalama kapatıldı (yeniden başlatınca Sınama Modu kalkar)".to_string());
    dc_log("cleanup: bitti");

    done.join("; ")
}

#[cfg(not(windows))]
pub fn cleanup_all() -> String {
    "temizlik yalnız Windows'ta".to_string()
}

async fn cmd_share(st: &Arc<DaemonState>, v: Value) -> Value {
    let busid = v.get("busid").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(0) as u16;
    if port == 0 {
        /* UNG gibi: her paylaşımda rastgele yüksek TCP portu (or. 17556) */
        let used: Vec<u16> = st.shares.read().await.values().map(|s| s.info.port).collect();
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let mut x = seed ^ 0x9E37_79B9_7F4A_7C15;
        for _ in 0..64 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let cand = (10000 + (x >> 33) % 50000) as u16;
            if !used.contains(&cand) {
                port = cand;
                break;
            }
        }
        if port == 0 {
            port = 3777;
        }
    }
    let desc = v.get("desc").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let password = v
        .get("password")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    /* UNG varsayılanı: şifreleme açık */
    let crypt = v.get("crypt").and_then(|x| x.as_bool()).unwrap_or(true);
    let compress = v.get("compress").and_then(|x| x.as_u64()).unwrap_or(0) as u8;
    if !(1000..=65535).contains(&port) {
        return json!({"ok": false, "error": "port 1000..65535 olmalı"});
    }
    /* UNG gibi: Share tıklanınca cihaz stub sürücüsüne otomatik bağlanır */
    #[cfg(windows)]
    {
        let mut vp = parse_vidpid(&busid);
        if vp.is_none() {
            /* busid, pnp_list'in örnek kimliği olabilir (or. "122572333") → tam yoldan VID/PID */
            let pnp_c: Vec<server::DeviceInfo> = st.local_pnp.read().await.clone();
            for d in pnp_c {
                if d.busid == busid {
                    vp = parse_vidpid(&d.path);
                    if vp.is_some() {
                        break;
                    }
                }
            }
        }
        if let Some((qv, qp)) = vp {
            let need = match open_stub() {
                Ok((_, si, _)) => si.present == 0 || si.vid != qv || si.pid != qp,
                Err(_) => true,
            };
            if need {
                /* Tek stub (g_Stub) var: stub başka cihaza geçerken eski cihazın
                   paylaşım kaydı geçersiz kalır (cihaz stub'dan çıkar) → kapat. */
                let stale: Vec<String> = st
                    .shares
                    .read()
                    .await
                    .iter()
                    .filter(|(_, s)| !(s.info.vid == qv && s.info.pid == qp))
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in stale {
                    let removed = st.shares.write().await.remove(&k);
                    if let Some(e) = removed {
                        e.handle.abort();
                        st.log(format!("paylaşım kapatıldı: {k} (stub yeni cihaza geçiyor)")).await;
                    }
                }
                st.sync_share_list().await;
                match tokio::task::spawn_blocking(move || ensure_stub(qv, qp)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => return json!({"ok": false, "error": format!("{e:#}")}),
                    Err(e) => return json!({"ok": false, "error": format!("görev hatası: {e}")}),
                }
            }
        }
    }
    let (dev, info_stub, blob) = match open_stub() {
        Ok(x) => x,
        Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
    };
    #[cfg(windows)]
    let (stub_busid, vid, pid, speed) = {
        (info_stub.busid_str(), info_stub.vid, info_stub.pid, info_stub.speed)
    };
    #[cfg(not(windows))]
    let (stub_busid, vid, pid, speed) = (busid.clone(), 0u16, 0u16, 2u16);
    let requested = busid.clone();
    let busid = if busid.is_empty() || busid == stub_busid {
        stub_busid.clone()
    } else if parse_vidpid(&busid).map(|(v, p)| v == vid && p == pid).unwrap_or(false) {
        /* PnP örnek kimliği verilmiş (or. USB\VID_077E&PID_0220\122572333) → stub anahtarı */
        stub_busid.clone()
    } else if st.local_pnp.read().await.iter().any(|d| d.busid == busid && d.vid == vid && d.pid == pid) {
        /* pnp_list busid'si örnek kimliğin son parçası (or. "122572333") */
        stub_busid.clone()
    } else {
        return json!({"ok": false, "error": format!("stub cihazı {stub_busid}, istenen {requested}")});
    };
    if st.shares.read().await.contains_key(&busid) {
        return json!({"ok": false, "error": format!("zaten paylaşılıyor: {busid}")});
    }
    let listener = match TcpListener::bind(("0.0.0.0", port)).await {
        Ok(l) => l,
        Err(e) => return json!({"ok": false, "error": format!("TCP {port} bağlanamadı: {e}")}),
    };
    /* güvenlik duvarı: paylaşılan portu içeri aç (UNG de paylaşımda açar) */
    #[cfg(windows)]
    {
        let rule = format!("Denizli Garaj USB {}", port);
        let lp = format!("localport={}", port);
        let _ = std::process::Command::new("netsh.exe")
            .args(["advfirewall", "firewall", "add", "rule", &format!("name={rule}"), "dir=in", "action=allow", "protocol=TCP", &lp])
            .output();
    }
    /* paylaşım adı: açıklama varsa o, yoksa cihazın gerçek adı (or. "VAS5054"), yoksa busid */
    let disp_name: String = if !desc.is_empty() {
        desc.clone()
    } else {
        let mut nm: Option<String> = {
            let locals = st.local.read().await;
            locals
                .iter()
                .find(|d| {
                    d.busid == requested || d.busid == busid || d.busid == stub_busid
                        || (d.vid == vid && d.pid == pid)
                })
                .map(|d| d.name.clone())
                .filter(|n| !n.is_empty())
        };
        if nm.is_none() {
            let pnp_c = st.local_pnp.read().await.clone();
            nm = pnp_c
                .iter()
                .find(|d| {
                    d.busid == requested || d.busid == stub_busid || (d.vid == vid && d.pid == pid)
                })
                .map(|d| {
                    let br = d.br.trim().to_string();
                    if d.name.is_empty() || d.name.contains("Stub") {
                        if br.is_empty() { d.name.clone() } else { br }
                    } else {
                        d.name.clone()
                    }
                })
                .filter(|n| !n.is_empty());
        }
        if nm.is_none() {
            /* önbellekler henüz boş olabilir (açılışta durum geri yüklenirken): PnP'den taze oku */
            let fresh = tokio::task::spawn_blocking(crate::server::pnp_list)
                .await
                .unwrap_or_default();
            nm = fresh
                .iter()
                .find(|d| {
                    d.busid == requested || d.busid == stub_busid || (d.vid == vid && d.pid == pid)
                })
                .map(|d| {
                    let br = d.br.trim().to_string();
                    if d.name.is_empty() || d.name.contains("Stub") {
                        if br.is_empty() { d.name.clone() } else { br }
                    } else {
                        d.name.clone()
                    }
                })
                .filter(|n| !n.is_empty());
        }
        nm.unwrap_or_else(|| busid.clone())
    };
    let info = ShareInfo {
        name: disp_name,
        busid: busid.clone(),
        port,
        desc,
        auth: password.is_some(),
        crypt,
        compress: compress.min(2),
        vid,
        pid,
        speed,
    };
    let client_slot: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
    let cfg = ShareCfg {
        info: info.clone(),
        password: password.clone(),
        device: dev,
        blob: Arc::new(blob),
        client: client_slot.clone(),
    };
    let handle = tokio::spawn(async move {
        let _ = server::serve_share(listener, cfg).await;
    });
    /* istemci bağlanınca/ayrılınca günlüğe yaz (client_slot handshake'te dolar) */
    {
        let cslot = client_slot.clone();
        let stm = st.clone();
        let bus = busid.clone();
        tokio::spawn(async move {
            let mut prev: Option<String> = None;
            loop {
                if !stm.shares.read().await.contains_key(&bus) {
                    break;
                }
                let cur = cslot.lock().ok().and_then(|g| g.clone());
                if cur != prev {
                    match (&cur, &prev) {
                        (Some(c), _) => stm.log(format!("istemci bağlandı: {c} → paylaşım {bus}")).await,
                        (None, Some(p)) => stm.log(format!("istemci ayrıldı: {p} ← paylaşım {bus}")).await,
                        _ => {}
                    }
                    prev = cur;
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        });
    }
    st.shares.write().await.insert(
        busid.clone(),
        ShareEntry { info, password: password.clone(), handle, client: client_slot },
    );
    st.sync_share_list().await;
    st.log(format!(
        "paylaşılıyor: {busid} ({vid:04x}:{pid:04x}) · TCP {port} · şifreleme={crypt} · sıkıştırma={compress} · parola={}",
        password.is_some()
    ))
    .await;
    save_state(st).await;
    st.snapshot().await
}

async fn cmd_add_remote(st: &Arc<DaemonState>, v: Value) -> Value {
    let host = v.get("host").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if host.is_empty() || !host.contains(':') {
        return json!({"ok": false, "error": "host biçimi: ip:port"});
    }
    /* kendi paylaşımımıza bağlanmayı engelle (aynı seri numaralı sanal PDO çakışması — 0xCA) */
    if let Some(pt) = host.rsplit(':').next().and_then(|x| x.parse::<u16>().ok()) {
        if st.shares.read().await.values().any(|s| s.info.port == pt) {
            return json!({"ok": false, "error": "bu cihaz bu bilgisayarda paylaşılıyor — kendine bağlanamaz"});
        }
    }
    let password = v
        .get("password")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let crypt = v.get("crypt").and_then(|x| x.as_bool()).unwrap_or(false);
    let port = v.get("port").and_then(|x| x.as_u64()).unwrap_or_else(|| st.next_local_port() as u64) as u8;
    /* PnP kimliği benzersiz olmalı: aynı local_busid iki portta -> 0xCA Duplicate PDO */
    let local_busid = v
        .get("local_busid")
        .and_then(|x| x.as_str())
        .filter(|x| !x.is_empty())
        .map(|x| x.to_string())
        .unwrap_or_else(|| format!("1-{}", port));
    if st.remotes.read().await.contains_key(&host) {
        return json!({"ok": false, "error": format!("zaten ekli: {host}")});
    }
    let cfg = ConnectCfg {
        remote: host.clone(),
        password: password.clone(),
        crypt,
        port,
        local_busid: local_busid.clone(),
    };
    let connected = Arc::new(AtomicBool::new(false));
    let last_error: Arc<std::sync::Mutex<String>> = Arc::new(std::sync::Mutex::new(String::new()));
    let st2 = st.clone();
    let conn2 = connected.clone();
    let err2 = last_error.clone();
    let host2 = host.clone();
    let handle = tokio::spawn(async move {
        /* her denemede durum bayrağı + son hata; aynı hata tekrarında günlük spam'i engellenir,
           tekrarlayan hatalarda bekleme uzar (2→10 sn) */
        let mut last_msg = String::new();
        let mut fails: u32 = 0;
        loop {
            if fails == 0 || fails % 10 == 0 {
                st2.log(format!("bağlanıyor: {host2} (sanal port {port})")).await;
            }
            match client::connect_once_state(&cfg, Some(conn2.clone())).await {
                Ok(()) => {
                    if let Ok(mut g) = err2.lock() {
                        *g = "oturum kapandı — yeniden bağlanılıyor".into();
                    }
                    st2.log(format!("oturum kapandı: {host2}")).await;
                    fails = 0;
                    last_msg.clear();
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    if let Ok(mut g) = err2.lock() {
                        *g = msg.clone();
                    }
                    if msg != last_msg || fails % 10 == 0 {
                        st2.log(format!("bağlantı hatası: {host2}: {msg}")).await;
                    }
                    last_msg = msg;
                    fails += 1;
                }
            }
            let wait = if fails == 0 { 2 } else { (fails * 2).min(10) as u64 };
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        }
    });
    /* bağlantı durumu değişince günlüğe yaz; bağlanınca son hatayı temizle */
    {
        let c = connected.clone();
        let e2 = last_error.clone();
        let s3 = st.clone();
        let h3 = host.clone();
        tokio::spawn(async move {
            let mut prev = false;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let now = c.load(Ordering::Relaxed);
                if now != prev {
                    if now {
                        if let Ok(mut g) = e2.lock() {
                            g.clear();
                        }
                        s3.log(format!("bağlantı kuruldu: {h3} → sanal port {port}")).await;
                    } else {
                        s3.log(format!("bağlantı koptu: {h3}")).await;
                    }
                    prev = now;
                }
            }
        });
    }
    st.remotes.write().await.insert(
        host.clone(),
        RemoteEntry {
            host: host.clone(),
            port,
            local_busid: local_busid.clone(),
            crypt,
            password,
            handle,
            connected,
            last_error,
        },
    );
    st.log(format!(
        "uzak cihaz eklendi: {host} → sanal port {port} · şifreleme={crypt}"
    ))
    .await;
    save_state(st).await;
    st.snapshot().await
}
