//! Köprü — URB'lerin UNGATE/UNF1 tüneli üzerinden iki taraf arasında taşınması.
//!
//! İki uç:
//!   • `serve_tunnel` — cihaz (paylaşan) tarafı: `DeviceIo` ile fiziksel aygıta URB uygular.
//!   • `drive_tunnel` — host (alıcı) tarafı: `VirtualHost` (vuhub PDO kanalı) ile sanal
//!     cihazın URB'lerini tünele verir, tamamlanmaları geri yazar.
//!
//! USB/IP yok: iki uç da doğrudan `usbgate.sys` kontrol kanalıyla konuşur.

use crate::proto::*;
use crate::tunnel::*;
use anyhow::{bail, Result};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};

/// günlük için ilk 48 baytın onaltılık dökümü
fn hexpfx(d: &[u8]) -> String {
    d.iter().take(48).map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}
use tokio::sync::mpsc;
use tokio::sync::Mutex as AsyncMutex;

/// Cihaz tarafı: gerçek USB aygıtına URB uygular (paylaşan PC'deki stub sürücü kanalı).
pub trait DeviceIo: Send + Sync {
    /// İsteği uygular, tamamlanmış yanıtı döndürür (`tag` korunur, `status` USBD durumu).
    fn xfer(&self, req: &UrbMsg) -> Result<UrbMsg>;
}

/// Host tarafı: sanal USB cihazını (vuhub PDO) yöneten kanal.
pub trait VirtualHost: Send + Sync {
    /// Sanal portu oluşturur (gate ADD).
    fn add(&self, port: u8, vid: u16, pid: u16, speed: u16, busid: &str) -> Result<()>;
    /// Tanımlayıcı blob'unu yükler (gate SET_DESC).
    fn set_desc(&self, port: u8, blob: &[u8]) -> Result<()>;
    /// Sanal portu kaldırır (gate REMOVE).
    fn remove(&self, port: u8) -> Result<()>;
    /// Bekleyen URB'yi çeker; yoksa `Ok(None)`.
    fn urb_wait(&self) -> Result<Option<UrbMsg>>;
    /// URB'yi tamamlar (gate URB_DONE).
    fn urb_done(&self, x: &UrbMsg) -> Result<()>;
}

/// Kanal iletisini taşıyan tarafların ortak çerçeve okuyucu/yazıcısı.
struct Tunnel {
    wr: Arc<AsyncMutex<TunnelWriter<Box<dyn AsyncWrite + Unpin + Send>>>>,
}

fn split_stream<S>(stream: S, flags: Flags) -> (TunnelReader<Box<dyn AsyncRead + Unpin + Send>>, Tunnel)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (sr, sw) = tokio::io::split(stream);
    let r = TunnelReader::new(Box::new(sr) as Box<dyn AsyncRead + Unpin + Send>);
    let w = TunnelWriter::new(Box::new(sw) as Box<dyn AsyncWrite + Unpin + Send>, flags);
    (r, Tunnel { wr: Arc::new(AsyncMutex::new(w)) })
}

impl Tunnel {
    async fn send(&self, kind: u8, payload: &[u8]) -> Result<()> {
        self.wr.lock().await.send(kind, payload).await
    }
}

// ---------------------------------------------------------------------------
// Cihaz (paylaşan) tarafı
// ---------------------------------------------------------------------------

/// El sıkışma sonrası: DEV + DESC çerçevelerini yollar, URB isteklerini cihaza uygular.
/// URB izleme: `C:\ProgramData\Denizli Garaj\urblog.on` dosyası varsa oturumdaki URB adımları
/// daemon günlüğüne (st.log -> masaüstü günlüğü) yazılır. Tanılama için; normalde kapalı.
fn urblog_on() -> bool {
    std::path::Path::new(r"C:\ProgramData\Denizli Garaj\urblog.on").exists()
}

/// Görev koruması: sahibi bırakılınca (future iptal edilince dahil) görevi iptal eder.
struct TaskGuard(tokio::task::JoinHandle<()>);
impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn serve_tunnel<S>(
    stream: S,
    flags: Flags,
    dev: Arc<dyn DeviceIo>,
    dev_json: Vec<u8>,
    blob: Vec<u8>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, tun) = split_stream(stream, flags);
    let urblog = urblog_on();
    tun.send(KIND_DEV, &dev_json).await?;
    tun.send(KIND_DESC, &blob).await?;

    let mut tasks: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
    loop {
        let f = match tokio::time::timeout(Duration::from_secs(40), rd.recv()).await {
            Ok(Ok(f)) => f,
            Ok(Err(_)) => {
                crate::dlog("köprü[cihaz]: istemci bağlantısı kapandı (EOF)");
                break;
            }
            Err(_) => {
                crate::dlog("köprü[cihaz]: istemciden 40 sn yanıt yok — oturum kapatılıyor");
                break;
            }
        };
        match f.kind {
            KIND_URB_REQ => {
                let req = match UrbMsg::decode(&f.payload) {
                    Ok(m) => {
                        if urblog {
                            crate::dlog(format!(
                                "URB→cihaz fn=0x{:02X} ep=0x{:02X} blen={} setup={:02X?} data={} [{}]",
                                m.function, m.endpoint, m.buffer_len, m.setup, m.data.len(), hexpfx(&m.data)
                            ));
                        }
                        m
                    }
                    Err(e) => {
                        eprintln!("köprü: bozuk URB isteği: {e:#}");
                        continue;
                    }
                };
                let dev = dev.clone();
                let tun = Tunnel { wr: tun.wr.clone() };
                tasks.spawn(async move {
                    let req2 = req.clone();
                    let resp = match tokio::task::spawn_blocking(move || dev.xfer(&req2)).await {
                        Ok(Ok(r)) => r,
                        Ok(Err(e)) => {
                            eprintln!("köprü: URB uygulanamadı (fn=0x{:02X}): {e:#}", req.function);
                            let mut r = req.clone();
                            r.status = USBD_STATUS_FAIL;
                            r.data.clear();
                            r
                        }
                        Err(e) => {
                            eprintln!("köprü: URB görevi düştü: {e}");
                            let mut r = req.clone();
                            r.status = USBD_STATUS_FAIL;
                            r.data.clear();
                            r
                        }
                    };
                    let _ = tun.send(KIND_URB_RESP, &resp.encode()).await;
                    eprintln!("köprü[cihaz]: yanıt fn=0x{:02X} st=0x{:08X} blen={} data={} [{}]",
                              resp.function, resp.status, resp.buffer_len, resp.data.len(), hexpfx(&resp.data));
                    if urblog {
                        crate::dlog(format!(
                            "URB←cihaz fn=0x{:02X} st=0x{:08X} blen={} data={} [{}]",
                            resp.function, resp.status, resp.buffer_len, resp.data.len(), hexpfx(&resp.data)
                        ));
                    }
                });
            }
            KIND_URB_ABORT => {
                // iptal: cihaz tarafında beklemede olan URB'ler kendi zaman aşımıyla döner
            }
            KIND_PING => {
                tun.send(KIND_PONG, &f.payload).await?;
            }
            KIND_BYE => break,
            _ => {}
        }
        if tasks.len() > 64 {
            let _ = tasks.join_next().await;
        }
    }
    drop(rd);
    /* bloklayan cihaz xfer'lerini beklemek oturumu kilitleyip hayalet "bağlı" bırakıyordu: görevleri bırak */
    tasks.abort_all();
    drop(tasks);
    Ok(())
}

// ---------------------------------------------------------------------------
// Host (alıcı) tarafı
// ---------------------------------------------------------------------------

/// El sıkışma sonrası: DEV + DESC okur, sanal cihazı kurar, URB'leri çift yönlü taşır.
/// Döner: (cihaz bilgisi JSON'u, tanımlayıcı blob'u). Tünel kapanınca sanal port kaldırılır.
pub async fn drive_tunnel<S>(
    stream: S,
    flags: Flags,
    host: Arc<dyn VirtualHost>,
    port: u8,
    local_busid: &str,
    connected: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<(Vec<u8>, Vec<u8>)>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, tun) = split_stream(stream, flags);
    let urblog = urblog_on();

    // 1) cihaz tanımı + tanımlayıcı blob'u
    let f = rd.recv().await?;
    if f.kind != KIND_DEV {
        bail!("DEV çerçevesi beklendi, gelen tür {}", f.kind);
    }
    let dev_json = f.payload;
    let f = rd.recv().await?;
    if f.kind != KIND_DESC {
        bail!("DESC çerçevesi beklendi, gelen tür {}", f.kind);
    }
    let blob = f.payload;
    let (devd, cfgd) = parse_desc_blob(&blob)?;
    if devd.len() < 18 || cfgd.len() < 9 {
        bail!("tanımlayıcı blob'u eksik: dev={} cfg={}", devd.len(), cfgd.len());
    }
    let vid = u16::from_le_bytes([devd[8], devd[9]]);
    let pid = u16::from_le_bytes([devd[10], devd[11]]);

    // 2) sanal cihazı oluştur — tanımlayıcılar önce yüklenir ki PnP sırasında hazır olsun
    host.set_desc(port, &blob)?;
    host.add(port, vid, pid, 2, local_busid)?;
    if let Some(c) = &connected {
        c.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    // 3) URB pompası: bekleme döngüsü + tamamlama döngüsü (bloklayıcı sürücü IOCTL'leri)
    let (req_tx, mut req_rx) = mpsc::channel::<UrbMsg>(128);
    let (resp_tx, mut resp_rx) = mpsc::channel::<UrbMsg>(128);
    let (frame_tx, mut frame_rx) = mpsc::channel::<Frame>(128);

    let reader = TaskGuard(tokio::spawn(async move {
        loop {
            match rd.recv().await {
                Ok(f) => {
                    if frame_tx.send(f).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }));

    /* istemci her 10 sn'de PING yollar; sunucu 40 sn sessizlikte oturumu düşürür */
    let pinger = {
        let t = Tunnel { wr: tun.wr.clone() };
        TaskGuard(tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                if t.send(KIND_PING, b"ping").await.is_err() {
                    break;
                }
            }
        }))
    };

    crate::dlog(format!("URB pompası başladı (port {port}, izleme={urblog})"));
    let h_wait = host.clone();
    let wait_task = tokio::task::spawn_blocking(move || loop {
        match h_wait.urb_wait() {
            Ok(Some(mut x)) => {
                x.port = port;
                if req_tx.blocking_send(x).is_err() {
                    break;
                }
            }
            Ok(None) => {
                // kanal kapandıysa (oturum bitti) döngüden çık
                if req_tx.is_closed() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(_) => {
                if req_tx.is_closed() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    });

    let h_done = host.clone();
    let done_task = tokio::task::spawn_blocking(move || {
        while let Some(x) = resp_rx.blocking_recv() {
            let _ = h_done.urb_done(&x);
        }
    });

    let res: Result<()> = async {
        loop {
            tokio::select! {
                fr = frame_rx.recv() => match fr {
                    Some(f) => match f.kind {
                        KIND_URB_RESP => {
                            if let Ok(m) = UrbMsg::decode(&f.payload) {
                                eprintln!("köprü[host]: yanıt fn=0x{:02X} st=0x{:08X} blen={} data={} [{}]",
                                          m.function, m.status, m.buffer_len, m.data.len(), hexpfx(&m.data));
                                if urblog {
                                    crate::dlog(format!(
                                        "URB←yanıt fn=0x{:02X} st=0x{:08X} blen={} data={} [{}]",
                                        m.function, m.status, m.buffer_len, m.data.len(), hexpfx(&m.data)
                                    ));
                                }
                                if resp_tx.send(m).await.is_err() { break; }
                            }
                        }
                        KIND_PING => { tun.send(KIND_PONG, &f.payload).await?; }
                        KIND_BYE => break,
                        _ => {}
                    },
                    None => break,
                },
                m = req_rx.recv() => match m {
                    Some(m) => {
                        eprintln!("köprü[host]: istek fn=0x{:02X} ep=0x{:02X} blen={} setup={:02X?} [{}]",
                                  m.function, m.endpoint, m.buffer_len, m.setup, hexpfx(&m.data));
                        if urblog {
                            crate::dlog(format!(
                                "URB istek fn=0x{:02X} ep=0x{:02X} blen={} setup={:02X?} data={} [{}]",
                                m.function, m.endpoint, m.buffer_len, m.setup, m.data.len(), hexpfx(&m.data)
                            ));
                        }
                        tun.send(KIND_URB_REQ, &m.encode()).await?
                    }
                    None => break,
                },
            }
        }
        Ok(())
    }
    .await;

    drop(reader);
    drop(pinger);
    drop(resp_tx);
    drop(frame_rx);
    /* KRITIK: req_rx'i acikca kapat/at. Aksi halde spawn_blocking'deki bekleme
       dongusu req_tx.is_closed()'i hep false gorur, wait_task hic bitmez,
       drive_tunnel takilir ve oturum koptuktan sonra yeniden baglanma yapilmaz
       (sessizce 'bagli' gorunen olu baglanti). */
    drop(req_rx);
    let _ = wait_task.await;
    let _ = done_task.await;
    let _ = host.remove(port);
    if let Some(c) = &connected {
        c.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    res?;
    Ok((dev_json, blob))
}

// ---------------------------------------------------------------------------
// Tanımlayıcı okuma (cihaz tarafında, URB kanalı üzerinden)
// ---------------------------------------------------------------------------

/// GET_DESCRIPTOR kontrol isteği.
pub fn get_descriptor_req(tag: u32, desc_type: u8, desc_index: u8, len: u16) -> UrbMsg {
    UrbMsg {
        port: 0,
        endpoint: 0,
        flags: URB_FLAG_IN,
        function: URB_FN_CONTROL_TRANSFER,
        tag,
        status: 0,
        buffer_len: len as u32,
        setup: [0x80, 0x06, desc_index, desc_type, 0, 0, (len & 0xff) as u8, (len >> 8) as u8],
        data: Vec::new(),
    }
}

/// Fiziksel cihazdan cihaz tanımlayıcısı + config set okuyup blob'u döndürür.
pub fn read_desc_blob(dev: &dyn DeviceIo) -> Result<Vec<u8>> {
    // 1) cihaz tanımlayıcısı (18 bayt)
    let r = dev.xfer(&get_descriptor_req(1, 1, 0, 18))?;
    if r.status != USBD_STATUS_SUCCESS || r.data.len() < 18 {
        bail!(
            "cihaz tanımlayıcısı okunamadı: status=0x{:08X} len={}",
            r.status,
            r.data.len()
        );
    }
    let dev_desc = r.data[..18].to_vec();

    // 2) config tanımlayıcısının başlığı (9 bayt) → wTotalLength
    let r = dev.xfer(&get_descriptor_req(2, 2, 0, 9))?;
    if r.status != USBD_STATUS_SUCCESS || r.data.len() < 9 {
        bail!(
            "config başlığı okunamadı: status=0x{:08X} len={}",
            r.status,
            r.data.len()
        );
    }
    let total = u16::from_le_bytes([r.data[2], r.data[3]]) as usize;
    if !(9..=DESC_BLOB_MAX - 4 - dev_desc.len()).contains(&total) {
        bail!("config wTotalLength geçersiz: {total}");
    }

    // 3) config set'in tamamı
    let r = dev.xfer(&get_descriptor_req(3, 2, 0, total as u16))?;
    if r.status != USBD_STATUS_SUCCESS {
        bail!("config set okunamadı: status=0x{:08X}", r.status);
    }
    let cfg_desc = if r.data.len() >= total {
        r.data[..total].to_vec()
    } else if r.data.len() >= 9 {
        r.data
    } else {
        bail!("config set kısa: {} bayt (beklenen {total})", r.data.len());
    };

    // 4) string tanımlayıcıları (dil listesi + iManufacturer / iProduct / iSerial)
    let mut strings: Vec<(u8, Vec<u8>)> = Vec::new();
    let lang = dev.xfer(&get_descriptor_req(4, 3, 0, 4))?;
    if lang.status == USBD_STATUS_SUCCESS && lang.data.len() >= 4 {
        let l0 = lang.data[2];
        let l1 = lang.data[3];
        for (k, idx) in [dev_desc[14], dev_desc[15], dev_desc[16]].iter().enumerate() {
            if *idx == 0 {
                continue;
            }
            let mut req = get_descriptor_req(10 + k as u32, 3, *idx, 64);
            req.setup[4] = l0;
            req.setup[5] = l1;
            match dev.xfer(&req) {
                Ok(r) if r.status == USBD_STATUS_SUCCESS && r.data.len() >= 2 => {
                    strings.push((*idx, r.data));
                }
                _ => {}
            }
        }
    }
    build_desc_blob_ex(&dev_desc, &cfg_desc, &strings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_descriptor_setup_bytes() {
        let r = get_descriptor_req(9, 2, 0, 0x0020);
        assert_eq!(r.setup, [0x80, 0x06, 0x00, 0x02, 0x00, 0x00, 0x20, 0x00]);
        assert!(r.is_in());
        assert_eq!(r.function, URB_FN_CONTROL_TRANSFER);
    }
}
