//! `usbnet demo` — sürücü gerektirmeyen kendi kendine sınama.
//!
//! Sahte cihaz (`MockDevice`) + paylaşım sunucusu + UNGATE/UNF1 tüneli + sahte sanal
//! host (`MockHost`) tek süreçte kurulur; tanımlayıcı blob'u ve URB turu doğrulanır.

use crate::client::{connect_with, ConnectCfg};
use crate::mock::*;
use crate::proto::*;
use crate::server::{serve_share, ShareCfg, ShareInfo};
use anyhow::{bail, Result};
use std::sync::Arc;
use std::time::Duration;

async fn free_port() -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().port()
}

/// Tek bir senaryoyu koşar; başarıda özet satırı döndürür.
pub async fn scenario(crypt: bool, compress: u8, password: Option<&str>) -> Result<String> {
    let (dev, blob) = demo_device();
    let share_port = free_port().await;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", share_port)).await?;
    let cfg = ShareCfg {
        info: ShareInfo {
            name: MOCK_BUSID.into(),
            busid: MOCK_BUSID.into(),
            port: share_port,
            desc: "demo cihazı".into(),
            auth: password.is_some(),
            crypt,
            compress,
            vid: MOCK_VID,
            pid: MOCK_PID,
            speed: 2,
        },
        password: password.map(|s| s.to_string()),
        device: Arc::new(dev),
        blob: Arc::new(blob.clone()),
     client: Default::default() };
    tokio::spawn(async move {
        let _ = serve_share(listener, cfg).await;
    });

    let host = Arc::new(MockHost::new());
    let ccfg = ConnectCfg {
        remote: format!("127.0.0.1:{share_port}"),
        password: password.map(|s| s.to_string()),
        crypt,
        port: 1,
        local_busid: "1-1".into(),
    };
    let h2 = host.clone();
    let client = tokio::spawn(async move { connect_with(&ccfg, h2).await });

    // 1) sanal cihaz + tanımlayıcı blob'u
    let added = host
        .wait_added_async(Duration::from_secs(5)).await
        .ok_or_else(|| anyhow::anyhow!("demo: sanal cihaz eklenmedi"))?;
    if added.1 != MOCK_VID || added.2 != MOCK_PID {
        bail!("demo: VID/PID uyuşmuyor: {:04x}:{:04x}", added.1, added.2);
    }
    {
        let b = host.blob.lock().unwrap();
        if *b != blob {
            bail!("demo: tanımlayıcı blob'u uyuşmuyor ({} / {} bayt)", b.len(), blob.len());
        }
    }

    // 2) satıcı kontrol isteği: setup 0xC0 0x5A → DE AD BE EF
    host.push(UrbMsg {
        port: 1,
        endpoint: 0,
        flags: URB_FLAG_IN,
        function: URB_FN_CONTROL_TRANSFER,
        tag: 11,
        status: 0,
        buffer_len: 4,
        setup: [0xC0, 0x5A, 0, 0, 0, 0, 4, 0],
        data: vec![],
    });
    let r = host
        .wait_done_async(11, Duration::from_secs(5)).await
        .ok_or_else(|| anyhow::anyhow!("demo: kontrol URB yanıtı gelmedi"))?;
    if r.status != USBD_STATUS_SUCCESS || r.data != vec![0xDE, 0xAD, 0xBE, 0xEF] {
        bail!("demo: satıcı isteği yanıtı uyuşmuyor: status=0x{:08X} data={:02X?}", r.status, r.data);
    }

    // 3) bulk OUT 0x02 → IN 0x81 geri yankı
    host.push(UrbMsg {
        port: 1,
        endpoint: 0x02,
        flags: 0,
        function: URB_FN_BULK_OR_INTERRUPT,
        tag: 12,
        status: 0,
        buffer_len: 5,
        setup: [0; 8],
        data: b"selam".to_vec(),
    });
    let r = host
        .wait_done_async(12, Duration::from_secs(5)).await
        .ok_or_else(|| anyhow::anyhow!("demo: bulk OUT yanıtı gelmedi"))?;
    if r.status != USBD_STATUS_SUCCESS || r.buffer_len != 5 {
        bail!("demo: bulk OUT uyuşmuyor: status=0x{:08X} len={}", r.status, r.buffer_len);
    }
    host.push(UrbMsg {
        port: 1,
        endpoint: 0x81,
        flags: URB_FLAG_IN,
        function: URB_FN_BULK_OR_INTERRUPT,
        tag: 13,
        status: 0,
        buffer_len: 64,
        setup: [0; 8],
        data: vec![],
    });
    let r = host
        .wait_done_async(13, Duration::from_secs(5)).await
        .ok_or_else(|| anyhow::anyhow!("demo: bulk IN yanıtı gelmedi"))?;
    if r.status != USBD_STATUS_SUCCESS || r.data != b"selam".to_vec() {
        bail!("demo: bulk IN uyuşmuyor: status=0x{:08X} data={:02X?}", r.status, r.data);
    }

    client.abort();
    let _ = client.await;
    Ok(format!(
        "sanal cihaz {:04x}:{:04x} · blob {} bayt · kontrol URB DE AD BE EF · bulk yankı 'selam'",
        added.1,
        added.2,
        blob.len()
    ))
}

/// Üç senaryoyu koşar (düz, zlib+parola, TLS+lz4+parola).
pub async fn run_all() -> Result<Vec<String>> {
    let mut out = Vec::new();
    out.push(format!("düz:                {}", scenario(false, 0, None).await?));
    out.push(format!("zlib + parola:      {}", scenario(false, 1, Some("gizli")).await?));
    out.push(format!("TLS + lz4 + parola: {}", scenario(true, 2, Some("gizli")).await?));
    Ok(out)
}

/// `usbnet doctor` yardımcıları.
pub fn find_on_path(name: &str) -> Option<String> {
    let out = std::process::Command::new("where").arg(name).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    s.lines().next().map(|l| l.trim().to_string())
}
