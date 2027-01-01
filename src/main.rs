//! usbnet — açık kaynak USB-over-network ağ geçidi (komut satırı).
//!
//! USB/IP YOK: taşıma kendi `usbgate.sys` sürücümüz (vuhub + stub) ve kendi
//! UNGATE/UNF1 protokolümüz üzerinden yürür.

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use denizli_garaj_usb::client::{self, ConnectCfg};
use denizli_garaj_usb::demo;
use denizli_garaj_usb::proto::UrbMsg;
use denizli_garaj_usb::server::*;

#[derive(Parser)]
#[command(name = "DenizliGaraj-USB", version, about = "Denizli Garaj USB Paylaşım Yazılımı — komut satırı")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Sürücü kanalı testi (USBGATE ping)
    GatePing,
    /// Sürücüdeki sanal port listesi (STATUS)
    GateStatus,
    /// Paylaşıma bağlı gerçek cihaz (stub) bilgisi
    GateStub,
    /// Bekleyen URB'yi çek (yoksa boş geç) ve boş yanıtla tamamla
    GateUrb,
    /// URB kuyruğunu dinle (loglar, boş yanıtlar) — tanı amaçlı
    GateBridge,
    /// Sürücüye sanal port ekle: gate-add <port> <vid> <pid> <busid>
    GateAdd { port: u32, vid: String, pid: String, busid: String },
    /// Sanal portu kaldır: gate-remove <port>
    GateRemove { port: u32 },
    /// Tanımlayıcı blob gönder: gate-desc <port> <blob_dosya>
    GateDesc { port: u32, path: String },
    /// Host tanılama: sanal PDO'ya kontrol transferi URB'si (setup 16 hex hane, or. 8006000100001200; --len IN uzunlugu)
    GateRaw { port: u32, setup: String, #[arg(long, default_value_t = 0)] len: u32 },
    /// Cihaz tarafı tanılama: stub sürücüye doğrudan URB uygular ("bulk:83" ya da 16 hex setup)
    StubXfer { spec: String, #[arg(long, default_value_t = 0)] len: u32 },
    /// Yerel USB cihazlarını listele (PnP + stub durumu)
    Devices,
    /// Bir cihazı ağa aç: paylaşan PC'de gerçek cihaz stub sürücüye bağlı olmalı
    Share {
        /// Paylaşılacak cihazın busid'si (stub bilgisiyle eşleşmeli)
        #[arg(long)]
        busid: Option<String>,
        /// Dinlenecek TCP portu (1000..65535)
        #[arg(long, default_value_t = 3777)]
        port: u16,
        #[arg(long, default_value = "")]
        desc: String,
        /// Parola (verilirse bağlantı HMAC ile doğrulanır)
        #[arg(long)]
        password: Option<String>,
        /// TLS 1.3 ile şifrele
        #[arg(long)]
        crypt: bool,
        /// Trafiği sıkıştır
        #[arg(long)]
        compress: bool,
        /// 1 = zlib (en iyi boyut), 2 = lz4 (en iyi hız)
        #[arg(long, default_value_t = 1)]
        compress_type: u8,
        /// Paylaşım listesi dinleyicisi (TCP)
        #[arg(long, default_value = "0.0.0.0:15473")]
        enum_listen: String,
    },
    /// Uzak paylaşıma bağlan ve cihazı yerel sanal USB cihazı olarak aç
    Connect {
        #[arg(long)]
        remote: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        crypt: bool,
        /// Yerel sanal port (1..8)
        #[arg(long, default_value_t = 1)]
        port: u8,
        /// Sanal cihazın etiketi (boş: "1-<port>")
        #[arg(long, default_value = "")]
        local_busid: String,
        #[arg(long)]
        auto_reconnect: bool,
    },
    /// Sunucudaki paylaşımları listele (TCP 15473)
    Enumerate {
        #[arg(long, default_value = "127.0.0.1:15473")]
        server: String,
    },
    /// UDP 15474 yayını ile sunucu ara
    Discover {
        #[arg(long, default_value = "0.0.0.0:15475")]
        listen: String,
        #[arg(long, default_value_t = 3)]
        seconds: u64,
    },
    /// Önkoşulları denetle (sürücü kanalı, stub, portlar) + kendini sına
    Doctor {
        /// Kendi kendine sınamayı atla
        #[arg(long)]
        no_demo: bool,
    },
    /// Sahte cihazı paylaşıma aç (sürücüsüz): mock-share --port 3778 --profile ftdi
    MockShare {
        #[arg(long, default_value_t = 3778)]
        port: u16,
        /// Cihaz profili: ftdi (FT232R 0403:6001) | generic
        #[arg(long, default_value = "ftdi")]
        profile: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        crypt: bool,
    },
    /// Sürücüsüz kendi kendine sınama (sahte cihaz + sahte sanal host)
    Demo {
        /// Yalnız bir senaryo: 0 düz, 1 zlib+parola, 2 TLS+lz4+parola
        #[arg(long)]
        mode: Option<u8>,
    },
    /// Windows servisi: install | uninstall | start | stop | status | run
    Service {
        /// install|uninstall|start|stop|status|run
        action: Option<String>,
    },
    /// Servis: paylaşımları ve uzak bağlantıları yöneten arka plan süreci (GUI bunu kullanır)
    Daemon {
        #[arg(long, default_value = "127.0.0.1:15476")]
        control: String,
    },
    /// Kaldırma temizliği: sanal aygıt + sürücü paketleri + sertifika + güvenlik duvarı + veriler;
    /// test imzalamayı kapatır (yeniden başlatmada "Sınama Modu" kalkar)
    Cleanup,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::GateAdd { port, vid, pid, busid } => {
            #[cfg(windows)]
            {
                let g = denizli_garaj_usb::gate::GateCtl::open()?;
                let v = u16::from_str_radix(vid.trim_start_matches("0x"), 16).unwrap_or(0);
                let p = u16::from_str_radix(pid.trim_start_matches("0x"), 16).unwrap_or(0);
                let req = denizli_garaj_usb::gate::AddReq::new(port, v, p, 2, &busid);
                g.add(&req)?;
                let png = g.ping()?;
                println!("ADD tamam: sürüm={} port={}", png.version & 0xff, png.port_count);
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }
        Cmd::GateRemove { port } => {
            #[cfg(windows)]
            {
                let g = denizli_garaj_usb::gate::GateCtl::open()?;
                g.remove(port)?;
                let png = g.ping()?;
                println!("REMOVE tamam: port={} kalan={}", port, png.port_count);
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }
        Cmd::GateDesc { port, path } => {
            #[cfg(windows)]
            {
                let g = denizli_garaj_usb::gate::GateCtl::open()?;
                let blob = std::fs::read(&path)?;
                let mut req = denizli_garaj_usb::gate::DescReq { port, desc_len: 0, desc: [0u8; 512] };
                let n = blob.len().min(512);
                req.desc[..n].copy_from_slice(&blob[..n]);
                req.desc_len = n as u32;
                g.set_desc(&req)?;
                println!("SET_DESC tamam: {} bayt", n);
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }
        Cmd::GateUrb => {
            #[cfg(windows)]
            {
                let g = denizli_garaj_usb::gate::GateCtl::open()?;
                match g.urb_wait()? {
                    Some(mut x) => {
                        println!("URB port={} fn=0x{:X} tag={} len={} ep=0x{:02X} setup={:02X?}",
                                 x.port, x.function, x.tag, x.buffer_len, x.endpoint, x.setup);
                        x.status = 0;
                        x.buffer_len = 0;
                        g.urb_done(&x)?;
                    }
                    None => println!("bekleyen URB yok"),
                }
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }
        Cmd::GateBridge => {
            #[cfg(windows)]
            {
                use denizli_garaj_usb::gate::{xfer_to_msg, GateCtl};
                let g = GateCtl::open()?;
                println!("köprü başladı: URB kuyruğu dinleniyor (Ctrl+C ile çık)");
                g.urb_loop(|mut x| {
                    let m: UrbMsg = xfer_to_msg(&x, false);
                    println!("URB port={} fn=0x{:02X} ep=0x{:02X} len={} setup0={:02X}",
                             m.port, m.function, m.endpoint, m.buffer_len, m.setup[0]);
                    x.status = 0;
                    x.buffer_len = 0;
                    Some(x)
                });
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }
        Cmd::StubXfer { spec, len } => {
            #[cfg(windows)]
            {
                let g = denizli_garaj_usb::gate::GateCtl::open()?;
                let mut x = denizli_garaj_usb::gate::UrbXfer::default();
                let hx = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
                if let Some(ep) = spec.strip_prefix("bulk:") {
                    let e = ep.bytes().filter(|b| b.is_ascii_hexdigit()).collect::<Vec<u8>>();
                    let ev = if e.len() >= 2 { (hx(e[0]) << 4) | hx(e[1]) } else { anyhow::bail!("bulk:EP (ör. bulk:83)") };
                    x.function = 9;
                    x.endpoint = ev;
                    x.buffer_len = if len == 0 { 4096 } else { len };
                } else {
                    let hex: Vec<u8> = spec.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
                    if hex.len() != 16 { anyhow::bail!("setup 16 hex hane olmalı"); }
                    for i in 0..8 { x.setup[i] = (hx(hex[i*2]) << 4) | hx(hex[i*2+1]); }
                    x.function = 8;
                    x.buffer_len = len;
                }
                let t0 = std::time::Instant::now();
                let r = g.stub_xfer(&x)?;
                let n = (r.buffer_len as usize).min(r.data.len());
                println!("süre={}ms durum=0x{:08X} uzunluk={} veri={}", t0.elapsed().as_millis(), r.status, r.buffer_len,
                    r.data[..n].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "));
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }
        Cmd::GateRaw { port, setup, len } => {
            #[cfg(windows)]
            {
                let hex: Vec<u8> = setup.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
                if hex.len() != 16 {
                    anyhow::bail!("setup 16 hex hane olmalı (ör. 8006000100001200)");
                }
                let mut sb = [0u8; 8];
                for i in 0..8 {
                    let h = |c: u8| (c as char).to_digit(16).unwrap() as u8;
                    sb[i] = (h(hex[i * 2]) << 4) | h(hex[i * 2 + 1]);
                }
                if len == 0 {
                    anyhow::bail!("--len gerekli (IN uzunluğu, ör. --len 18)");
                }
                let g = denizli_garaj_usb::gate::GateCtl::open()?;
                let r = g.raw_xfer(port, sb, len, &[])?;
                let n = (r.actual as usize).min(r.data.len());
                println!("durum=0x{:08X} okunan={} veri={}", r.status, r.actual,
                         r.data[..n].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "));
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }

        Cmd::GateStatus => {
            #[cfg(windows)]
            {
                let g = denizli_garaj_usb::gate::GateCtl::open()?;
                let st = g.status()?;
                println!("port_sayısı={} sürüm={} dbg={:?}", st.port_count, st.version, st.dbg);
                for p in st.ports.iter().filter(|p| p.present != 0) {
                    println!("  port vid:pid={:04x}:{:04x} speed={} busid={}",
                             p.vid, p.pid, p.speed, p.busid_str());
                }
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }
        Cmd::GateStub => {
            #[cfg(windows)]
            {
                let g = denizli_garaj_usb::gate::GateCtl::open()?;
                let s = g.stub_info()?;
                if s.present == 0 {
                    println!("stub cihazı YOK (gerçek cihaz usbgate.inf ile bağlı değil)");
                } else {
                    println!("stub var: vid:pid={:04x}:{:04x} hız={} busid={}",
                             s.vid, s.pid, s.speed, s.busid_str());
                }
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }
        Cmd::GatePing => {
            #[cfg(windows)]
            {
                let g = denizli_garaj_usb::gate::GateCtl::open()?;
                let p = g.ping()?;
                println!("USBGATE sihirli=0x{:08X} sürüm={} aşama={} port={} xfer_boyu={}",
                         p.magic, p.version & 0xff, p.version >> 8, p.port_count, p.reserved);
            }
            #[cfg(not(windows))]
            println!("sürücü kanalı yalnız Windows'ta");
        }
        Cmd::Devices => {
            let devs = pnp_list();
            if devs.is_empty() {
                println!("(cihaz yok)");
            }
            for d in devs {
                println!("{}", d.short());
            }
            #[cfg(windows)]
            if let Ok(g) = denizli_garaj_usb::gate::GateCtl::open() {
                if let Ok(s) = g.stub_info() {
                    if s.present != 0 {
                        println!("stub (paylasilabilir) {:04x}:{:04x} busid={}", s.vid, s.pid, s.busid_str());
                    }
                }
            }
        }
        Cmd::Share { busid, port, desc, password, crypt, compress, compress_type, enum_listen } => {
            if !(1000..=65535).contains(&port) {
                anyhow::bail!("port 1000..65535 arasında olmalı");
            }
            #[cfg(not(windows))]
            {
                let _ = (busid, desc, password, crypt, compress, compress_type, enum_listen);
                anyhow::bail!("paylaşım yalnız Windows'ta: usbgate.sys stub surucusu gerekir");
            }
            #[cfg(windows)]
            {
                use denizli_garaj_usb::bridge::read_desc_blob;
                use denizli_garaj_usb::gate::{GateCtl, GateDevice};
                let ctl = Arc::new(GateCtl::open()?);
                let stub = ctl.stub_info()?;
                if stub.present == 0 {
                    anyhow::bail!(
                        "paylasilacak gercek cihaz stub surucuye bagli degil.\n  \
                         Cihazı USBGATE stub sürücüsüne bağla: pnputil /add-driver usbgate.inf /install + \
                         devcon update usbgate.inf <USB\\VID_xxxx&PID_yyyy>"
                    );
                }
                let stub_busid = stub.busid_str();
                if let Some(b) = &busid {
                    if !b.is_empty() && b != &stub_busid {
                        anyhow::bail!(
                            "stub cihazının busid'si {stub_busid}, istenen {b} (gate stub)"
                        );
                    }
                }
                let dev = Arc::new(GateDevice::with(ctl));
                let blob = read_desc_blob(dev.as_ref())?;
                // blob'u doğrula (string tablosu korunur, yeniden kurulmaz)
                let _ = denizli_garaj_usb::proto::parse_desc_blob(&blob)?;
                let (vid, pid) = denizli_garaj_usb::proto::blob_vid_pid(&blob)?;
                let compress = if compress { compress_type.clamp(1, 2) } else { 0 };
                let info = ShareInfo {
                    name: stub_busid.clone(),
                    busid: stub_busid.clone(),
                    port,
                    desc: desc.clone(),
                    auth: password.is_some(),
                    crypt,
                    compress,
                    vid,
                    pid,
                    speed: stub.speed,
                };
                let cfg = ShareCfg {
                    info: info.clone(),
                    password: password.clone(),
                    device: dev,
                    blob: Arc::new(blob),
                 client: Default::default() };
                let shares = Arc::new(RwLock::new(vec![info.clone()]));
                let shares2 = shares.clone();
                tokio::spawn(async move {
                    if let Err(e) = run_discovery(shares2).await {
                        eprintln!("uyarı: keşif kapalı: {e:#}");
                    }
                });
                match TcpListener::bind(&enum_listen).await {
                    Ok(l) => {
                        let shares3 = shares.clone();
                        tokio::spawn(async move {
                            let _ = run_enumerate(l, shares3).await;
                        });
                    }
                    Err(e) => eprintln!("uyarı: {enum_listen} bağlanamadı ({e}); listeleme kapalı"),
                }
                let listener = TcpListener::bind(("0.0.0.0", port)).await?;
                println!(
                    "paylaşılıyor: {} ({:04x}:{:04x}) port={} şifreleme={} sıkıştırma={} parola={} — {}",
                    stub_busid, vid, pid, port, crypt, compress, password.is_some(), listener.local_addr()?
                );
                serve_share(listener, cfg).await?;
            }
        }
        Cmd::Connect { remote, password, crypt, port, local_busid, auto_reconnect } => {
            /* PnP kimliği benzersiz: aynı local_busid iki portta -> 0xCA Duplicate PDO */
            let local_busid = if local_busid.is_empty() { format!("1-{}", port) } else { local_busid };
            let cfg = ConnectCfg { remote, password, crypt, port, local_busid };
            if auto_reconnect {
                client::connect_loop(cfg, None).await?;
            } else {
                client::connect_once(&cfg).await?;
            }
        }
        Cmd::Enumerate { server } => {
            let v = client::enumerate(&server).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Cmd::Discover { listen, seconds } => {
            let v = client::discover(&listen, seconds).await?;
            println!("{} yanıt", v.len());
            for x in v {
                println!("{}", serde_json::to_string_pretty(&x)?);
            }
        }
        Cmd::Doctor { no_demo } => {
            println!("Denizli Garaj USB Paylaşım {} — önkoşul denetimi", env!("CARGO_PKG_VERSION"));
            println!("· sürücü kanalı (\\\\.\\USBGATE):");
            #[cfg(windows)]
            match denizli_garaj_usb::gate::GateCtl::open() {
                Ok(g) => match g.ping() {
                    Ok(p) => {
                        println!("  [OK] USBGATE sürüm={} aşama={} port={}", p.version & 0xff, p.version >> 8, p.port_count);
                        match g.stub_info() {
                            Ok(s) if s.present != 0 => println!(
                                "  [OK] stub cihazı: {:04x}:{:04x} busid={}",
                                s.vid, s.pid, s.busid_str()
                            ),
                            Ok(_) => println!("  [--] stub cihazı yok (paylaşılacak gerçek cihaz bağlı değil)"),
                            Err(e) => println!("  [HATA] stub_info: {e}"),
                        }
                    }
                    Err(e) => println!("  [HATA] ping: {e}"),
                },
                Err(e) => println!("  [--] usbgate.sys yüklü değil / kanal yok: {e}"),
            }
            #[cfg(not(windows))]
            println!("  [--] sürücü kanalı yalnız Windows'ta");
            let devs = pnp_list();
            println!("· yerel USB cihazları (PnP): {} cihaz", devs.len());
            for d in devs.iter().take(8) {
                println!("     {}", d.short());
            }
            println!("· portlar: TCP 15473 liste · UDP 15474/15475 keşif · paylaşım 3777");
            if !no_demo {
                println!("· kendi kendine sınama (sürücü gerekmez):");
                for line in demo::run_all().await? {
                    println!("  [OK] {line}");
                }
            }
        }
        Cmd::MockShare { port, profile, password, crypt } => {
            use denizli_garaj_usb::bridge::DeviceIo;
            use denizli_garaj_usb::mock::MockDevice;
            let dev: Arc<dyn DeviceIo> = if profile.eq_ignore_ascii_case("ftdi") {
                Arc::new(MockDevice::ftdi())
            } else {
                Arc::new(MockDevice::new())
            };
            let blob = denizli_garaj_usb::bridge::read_desc_blob(dev.as_ref())?;
            let (vid, pid) = denizli_garaj_usb::proto::blob_vid_pid(&blob)?;
            let blob_len = blob.len();
            let info = ShareInfo {
                name: format!("mock-{profile}"),
                busid: "1-1.2".into(),
                port,
                desc: format!("mock {profile} cihaz"),
                auth: password.is_some(),
                crypt,
                compress: 0,
                vid,
                pid,
                speed: 2,
            };
            let cfg = ShareCfg { info, password, device: dev, blob: Arc::new(blob), client: Default::default() };
            let listener = TcpListener::bind(("0.0.0.0", port)).await?;
            println!(
                "mock-share hazır: TCP {port} profil={profile} {:04x}:{:04x} blob={blob_len} bayt",
                vid, pid
            );
            serve_share(listener, cfg).await?;
        }
        Cmd::Demo { mode } => match mode {
            None => {
                for line in demo::run_all().await? {
                    println!("[OK] {line}");
                }
            }
            Some(0) => println!("[OK] {}", demo::scenario(false, 0, None).await?),
            Some(1) => println!("[OK] {}", demo::scenario(false, 1, Some("gizli")).await?),
            Some(2) => println!("[OK] {}", demo::scenario(true, 2, Some("gizli")).await?),
            Some(m) => anyhow::bail!("bilinmeyen mod {m} (0, 1, 2)"),
        },
        #[cfg(windows)]
        Cmd::Service { action } => {
            denizli_garaj_usb::service::cli(action.as_deref())?;
        }
        #[cfg(not(windows))]
        Cmd::Service { .. } => {
            anyhow::bail!("servis yalnız Windows'ta");
        }
        Cmd::Daemon { control } => {
            denizli_garaj_usb::control::run_daemon(&control).await?;
        }
        Cmd::Cleanup => {
            println!("{}", denizli_garaj_usb::control::cleanup_all());
        }
    }
    Ok(())
}
