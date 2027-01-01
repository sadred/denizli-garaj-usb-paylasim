//! Uçtan uca sınama — sürücüsüz: sahte cihaz (`MockDevice`) → paylaşım sunucusu →
//! UNGATE/UNF1 tüneli → istemci → sahte sanal host (`MockHost`).
//!
//! USB/IP yok: URB'ler `KIND_URB_REQ` / `KIND_URB_RESP` çerçeveleriyle taşınır.

use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use denizli_garaj_usb::bridge::read_desc_blob;
use denizli_garaj_usb::client::{connect_with, ConnectCfg};
use denizli_garaj_usb::mock::*;
use denizli_garaj_usb::proto::*;
use denizli_garaj_usb::server::{serve_share, ShareCfg, ShareInfo};

fn ctrl(tag: u32, setup: [u8; 8], len: u32) -> UrbMsg {
    UrbMsg {
        port: 1,
        endpoint: 0,
        flags: if setup[0] & 0x80 != 0 { URB_FLAG_IN } else { 0 },
        function: URB_FN_CONTROL_TRANSFER,
        tag,
        status: 0,
        buffer_len: len,
        setup,
        data: Vec::new(),
    }
}

async fn start_share(
    crypt: bool,
    compress: u8,
    password: Option<&str>,
) -> (u16, Arc<MockDevice>, Vec<u8>) {
    let dev = Arc::new(MockDevice::new());
    let blob = read_desc_blob(dev.as_ref()).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let cfg = ShareCfg {
        info: ShareInfo {
            name: "test".into(),
            busid: MOCK_BUSID.into(),
            port,
            desc: "sınama".into(),
            auth: password.is_some(),
            crypt,
            compress,
            vid: MOCK_VID,
            pid: MOCK_PID,
            speed: 2,
        },
        password: password.map(|s| s.to_string()),
        device: dev.clone(),
        blob: Arc::new(blob.clone()),
     client: Default::default() };
    tokio::spawn(async move {
        let _ = serve_share(l, cfg).await;
    });
    (port, dev, blob)
}

/// Bir senaryoyu baştan sona koşar: el sıkışma, blob, kontrol, bulk OUT/IN, paralel URB'ler.
async fn run_scenario(crypt: bool, compress: u8, password: Option<&str>) {
    let (port, _dev, blob) = start_share(crypt, compress, password).await;
    let host = Arc::new(MockHost::new());
    let cfg = ConnectCfg {
        remote: format!("127.0.0.1:{port}"),
        password: password.map(|s| s.to_string()),
        crypt,
        port: 1,
        local_busid: "1-1".into(),
    };
    let h = host.clone();
    let client = tokio::spawn(async move { connect_with(&cfg, h).await });

    // 1) sanal cihaz + tanımlayıcı blob'u
    let added = host.wait_added_async(Duration::from_secs(5)).await.expect("sanal cihaz eklenmedi");
    assert_eq!(added, (1u8, MOCK_VID, MOCK_PID, 2u16, "1-1".to_string()));
    assert_eq!(*host.blob.lock().unwrap(), blob, "blob uyuşmuyor");
    let (dd, cd) = parse_desc_blob(&blob).unwrap();
    assert_eq!(dd, device_descriptor());
    assert_eq!(cd, config_descriptor());
    assert_eq!(blob_vid_pid(&blob).unwrap(), (MOCK_VID, MOCK_PID));

    // 2) kontrol IN: satıcı isteği 0xC0/0x5A → DE AD BE EF
    host.push(ctrl(11, [0xC0, 0x5A, 0, 0, 0, 0, 4, 0], 4));
    let r = host.wait_done_async(11, Duration::from_secs(5)).await.expect("kontrol IN yanıtı yok");
    assert_eq!(r.status, USBD_STATUS_SUCCESS);
    assert_eq!(r.data, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    assert_eq!(r.buffer_len, 4);

    // 3) kontrol OUT (satıcı yankı) + geri okuma: veri gidişi
    let payload: Vec<u8> = (0..48u8).collect();
    host.push(UrbMsg {
        port: 1,
        endpoint: 0,
        flags: 0,
        function: URB_FN_CONTROL_TRANSFER,
        tag: 12,
        status: 0,
        buffer_len: payload.len() as u32,
        setup: [0x40, 0x5B, 0, 0, 0, 0, payload.len() as u8, 0],
        data: payload.clone(),
    });
    let r = host.wait_done_async(12, Duration::from_secs(5)).await.expect("kontrol OUT yanıtı yok");
    assert_eq!(r.status, USBD_STATUS_SUCCESS);

    // 4) bilinmeyen satıcı isteği → STALL
    host.push(ctrl(13, [0xC0, 0x77, 0, 0, 0, 0, 4, 0], 4));
    let r = host.wait_done_async(13, Duration::from_secs(5)).await.expect("stall yanıtı yok");
    assert_ne!(r.status, USBD_STATUS_SUCCESS);

    // 5) bulk döngü: OUT 0x02 (1000 bayt) → IN 0x81
    let big: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
    host.push(UrbMsg {
        port: 1,
        endpoint: 0x02,
        flags: 0,
        function: URB_FN_BULK_OR_INTERRUPT,
        tag: 14,
        status: 0,
        buffer_len: big.len() as u32,
        setup: [0; 8],
        data: big.clone(),
    });
    let r = host.wait_done_async(14, Duration::from_secs(5)).await.expect("bulk OUT yanıtı yok");
    assert_eq!(r.status, USBD_STATUS_SUCCESS);
    assert_eq!(r.buffer_len, big.len() as u32);
    host.push(UrbMsg {
        port: 1,
        endpoint: 0x81,
        flags: URB_FLAG_IN,
        function: URB_FN_BULK_OR_INTERRUPT,
        tag: 15,
        status: 0,
        buffer_len: 4096,
        setup: [0; 8],
        data: Vec::new(),
    });
    let r = host.wait_done_async(15, Duration::from_secs(5)).await.expect("bulk IN yanıtı yok");
    assert_eq!(r.status, USBD_STATUS_SUCCESS);
    assert_eq!(r.data, big, "bulk geri yankı uyuşmuyor");
    assert_eq!(r.buffer_len, big.len() as u32);

    // 6) paralel URB'ler: aynı anda 8 istek, hepsi kendi tag'iyle dönmeli
    for i in 0..8u32 {
        host.push(ctrl(100 + i, [0xC0, 0x5A, 0, 0, 0, 0, 4, 0], 4));
    }
    for i in 0..8u32 {
        let r = host.wait_done_async(100 + i, Duration::from_secs(10)).await.expect("paralel yanıt yok");
        assert_eq!(r.data, vec![0xDE, 0xAD, 0xBE, 0xEF], "tag {} yanlış eşleşti", 100 + i);
        assert_eq!(r.tag, 100 + i);
    }

    client.abort();
    let _ = client.await;
}

#[tokio::test]
async fn uc_plain() {
    run_scenario(false, 0, None).await;
}

#[tokio::test]
async fn uc_zlib_password() {
    run_scenario(false, 1, Some("gizli")).await;
}

#[tokio::test]
async fn uc_tls_lz4_password() {
    run_scenario(true, 2, Some("gizli")).await;
}

#[tokio::test]
async fn wrong_password_rejected() {
    let (port, _dev, _blob) = start_share(false, 0, Some("gizli")).await;
    let host = Arc::new(MockHost::new());
    let cfg = ConnectCfg {
        remote: format!("127.0.0.1:{port}"),
        password: Some("yanlis".into()),
        crypt: false,
        port: 1,
        local_busid: "1-1".into(),
    };
    let h = host.clone();
    let r = connect_with(&cfg, h).await;
    assert!(r.is_err(), "yanlış parola kabul edildi");
    assert!(host.added.lock().unwrap().is_empty(), "sanal cihaz kurulmamalıydı");
}

#[tokio::test]
async fn desc_blob_read_from_device() {
    let dev = MockDevice::new();
    let blob = read_desc_blob(&dev).unwrap();
    let (dd, cd) = parse_desc_blob(&blob).unwrap();
    assert_eq!(dd, device_descriptor());
    assert_eq!(cd, config_descriptor());
    assert_eq!(cd.len(), 32);
    assert_eq!(blob_vid_pid(&blob).unwrap(), (MOCK_VID, MOCK_PID));
    // string tanımlayıcıları (iManufacturer / iProduct / iSerial) blob sonunda
    let strs = parse_desc_strings(&blob);
    assert_eq!(strs.len(), 3, "string tablosu: {:?}", strs);
    assert_eq!(strs[0].0, 1);
    assert_eq!(strs[1].1[0] as usize, strs[1].1.len());
    assert_eq!(strs[2].0, 3);
    // 3 tanımlayıcı + dil listesi + 3 string = 7 GET_DESCRIPTOR
    assert_eq!(dev.xfers.load(std::sync::atomic::Ordering::SeqCst), 7);
}

#[tokio::test]
async fn device_without_config_rejected() {
    struct NoCfg;
    impl denizli_garaj_usb::bridge::DeviceIo for NoCfg {
        fn xfer(&self, req: &UrbMsg) -> anyhow::Result<UrbMsg> {
            let mut r = req.clone();
            r.status = USBD_STATUS_FAIL;
            r.data.clear();
            r.buffer_len = 0;
            Ok(r)
        }
    }
    assert!(read_desc_blob(&NoCfg).is_err());
}

#[tokio::test]
async fn tunnel_survives_bad_urb_payload() {
    // bozuk URB çerçevesi köprüyü düşürmemeli: sunucu tarafı atlar
    use denizli_garaj_usb::proto::*;
    use denizli_garaj_usb::tunnel::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (dev, blob) = demo_device();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let cfg = ShareCfg {
        info: ShareInfo {
            name: "t".into(),
            busid: MOCK_BUSID.into(),
            port,
            desc: String::new(),
            auth: false,
            crypt: false,
            compress: 0,
            vid: MOCK_VID,
            pid: MOCK_PID,
            speed: 2,
        },
        password: None,
        device: Arc::new(dev),
        blob: Arc::new(blob),
     client: Default::default() };
    tokio::spawn(async move {
        let _ = serve_share(l, cfg).await;
    });

    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (mut sr, mut sw) = tokio::io::split(tcp);
    let mut acc = FrameDecoder::default();
    let mut got_dev = false;
    let mut buf = vec![0u8; 8192];
    let mut frames: Vec<Frame> = Vec::new();
    let mut f = |kind: u8, payload: &[u8]| encode_frame(&Frame { kind, flags: 0, seq: 1, payload: payload.to_vec() });
    sw.write_all(b"UNGATE 1\n").await.unwrap();
    sw.flush().await.unwrap();
    // OK satırı
    let mut line = Vec::new();
    loop {
        let mut b = [0u8; 1];
        sr.read_exact(&mut b).await.unwrap();
        if b[0] == b'\n' {
            break;
        }
        line.push(b[0]);
    }
    assert!(String::from_utf8_lossy(&line).starts_with("OK "));
    // DEV + DESC çerçeveleri
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !got_dev && tokio::time::Instant::now() < deadline {
        let n = tokio::time::timeout(Duration::from_secs(2), sr.read(&mut buf)).await.unwrap().unwrap();
        acc.push(&buf[..n]);
        for fr in acc.take_frames().unwrap() {
            if fr.kind == KIND_DEV {
                got_dev = true;
            }
            frames.push(fr);
        }
    }
    assert!(got_dev, "DEV çerçevesi gelmedi");
    // bozuk URB isteği (10 bayt) + ardından geçerli PING
    sw.write_all(&f(KIND_URB_REQ, &[0u8; 10])).await.unwrap();
    sw.write_all(&f(KIND_PING, b"naber")).await.unwrap();
    sw.flush().await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut got_pong = false;
    while !got_pong && tokio::time::Instant::now() < deadline {
        let n = tokio::time::timeout(Duration::from_secs(2), sr.read(&mut buf)).await.unwrap().unwrap();
        acc.push(&buf[..n]);
        for fr in acc.take_frames().unwrap() {
            if fr.kind == KIND_PONG {
                got_pong = fr.payload == b"naber";
            }
        }
    }
    assert!(got_pong, "bozuk URB sonrası PONG gelmedi (köprü düştü)");
    sw.write_all(&f(KIND_BYE, &[])).await.unwrap();
    sw.flush().await.unwrap();
}

#[tokio::test]
async fn ftdi_profile_descriptors_and_eeprom() {
    use denizli_garaj_usb::bridge::DeviceIo;
    use denizli_garaj_usb::mock::{ftdi_config_descriptor, ftdi_device_descriptor, MockDevice};

    let dev = MockDevice::ftdi();
    let blob = read_desc_blob(&dev).unwrap();
    let (dd, cd) = parse_desc_blob(&blob).unwrap();
    assert_eq!(dd, ftdi_device_descriptor());
    assert_eq!(cd, ftdi_config_descriptor());
    assert_eq!(blob_vid_pid(&blob).unwrap(), (0x0403, 0x6001));
    let strs = parse_desc_strings(&blob);
    assert_eq!(strs.len(), 3);
    assert_eq!(strs[1].0, 2);

    // FTDI Read EEPROM (0xC0/0x90): sözcük 0 = VID, sözcük 1 = PID
    let mut req = ctrl(60, [0xC0, 0x90, 0, 0, 0, 0, 2, 0], 2);
    req.port = 0;
    let r = dev.xfer(&req).unwrap();
    assert_eq!(r.status, USBD_STATUS_SUCCESS);
    assert_eq!(r.data, vec![0x03, 0x04]);
    let mut req = ctrl(61, [0xC0, 0x90, 1, 0, 0, 0, 2, 0], 2);
    req.port = 0;
    assert_eq!(dev.xfer(&req).unwrap().data, vec![0x01, 0x60]);
}
