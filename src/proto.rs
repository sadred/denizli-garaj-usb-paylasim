//! Denizli Garaj USB Paylaşım — tel protokolü.
//!
//! İki katman:
//!  1. El sıkışma (metin, satır tabanlı, opsiyonel TLS üzerinde):
//!       C: `UNGATE 1`
//!       S: `OK <device-b64> <flags> <challenge-hex>`   flags: A=auth, Z=compress, T=compress-type(1|2)
//!       C: `AUTH <hmac-hex>`        (yalnız A bayrağı varsa; HMAC-SHA256(parola, challenge))
//!       S: `OK` | `ERR <sebep>`
//!     (auth yoksa AUTH satırı atlanır.)
//!  2. Veri katmanı — çerçeve:
//!       magic "UNF1" | kind u8 | flags u8 | rsv u16 | seq u32 | len u32 | crc32(payload) u32 | payload
//!     flags: bit0 = sıkıştırılmış, bit1..2 = 0 zlib / 1 lz4.
//!     payload: USB/IP PDU baytları (CMD_SUBMIT / RET_SUBMIT / CMD_UNLINK / RET_UNLINK).

use anyhow::{anyhow, bail, Result};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::io::Write;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const FRAME_MAGIC: &[u8; 4] = b"UNF1";
pub const FRAME_HEADER_LEN: usize = 20;
pub const MAX_FRAME_PAYLOAD: usize = 8 * 1024 * 1024;

pub const KIND_SUBMIT: u8 = 1; // eski akış türü (kullanılmıyor)
pub const KIND_UNLINK: u8 = 2; // eski akış türü (kullanılmıyor)
pub const KIND_PING: u8 = 3;
pub const KIND_PONG: u8 = 4;
pub const KIND_BYE: u8 = 5;
pub const KIND_DEV: u8 = 6; // cihaz tanımı (JSON)
pub const KIND_URB_REQ: u8 = 7; // host → cihaz: URB isteği (UrbMsg)
pub const KIND_URB_RESP: u8 = 8; // cihaz → host: URB tamamlanması (UrbMsg)
pub const KIND_DESC: u8 = 9; // cihaz → host: tanımlayıcı blob'u (SET_DESC biçimi)
pub const KIND_URB_ABORT: u8 = 10; // host → cihaz: etiketi verilen URB'yi iptal et (4 bayt LE tag)

pub const FLAG_COMPRESSED: u8 = 0x01;
pub const FLAG_COMP_LZ4: u8 = 0x02;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Flags {
    pub auth: bool,
    pub compress: bool,
    pub compress_type: u8, // 0 yok, 1 zlib, 2 lz4
}

impl Flags {
    pub fn to_wire(&self) -> String {
        let mut s = String::new();
        if self.auth {
            s.push('A');
        }
        if self.compress {
            s.push('Z');
        }
        let t = if self.compress { self.compress_type } else { 0 };
        format!("{},{},{}", if s.is_empty() { "-".into() } else { s }, if self.compress { 1 } else { 0 }, t)
    }
    pub fn from_wire(w: &str) -> Result<Flags> {
        let p: Vec<&str> = w.split(',').collect();
        if p.len() != 3 {
            bail!("bozuk flags: {w}");
        }
        Ok(Flags {
            auth: p[0].contains('A'),
            compress: p[1] == "1",
            compress_type: p[2].parse().unwrap_or(0),
        })
    }
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub kind: u8,
    pub flags: u8,
    pub seq: u32,
    pub payload: Vec<u8>,
}

pub fn hmac_hex(password: &str, challenge: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(password.as_bytes()).expect("hmac");
    mac.update(challenge);
    hex::encode(mac.finalize().into_bytes())
}

/// Ham (sıkıştırılmamış) çerçeve gövdesi: başlık + payload.
pub fn encode_frame(f: &Frame) -> Vec<u8> {
    let crc = crc32fast::hash(&f.payload);
    let mut out = Vec::with_capacity(FRAME_HEADER_LEN + f.payload.len());
    out.extend_from_slice(FRAME_MAGIC);
    out.push(f.kind);
    out.push(f.flags);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&f.seq.to_le_bytes());
    out.extend_from_slice(&(f.payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&f.payload);
    out
}

pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self { buf: Vec::new() }
    }
}

impl FrameDecoder {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Tampondaki tamamlanmış çerçeveleri döndürür; yarım çerçeve tamponda kalır.
    pub fn take_frames(&mut self) -> Result<Vec<Frame>> {
        let mut out = Vec::new();
        loop {
            if self.buf.len() < FRAME_HEADER_LEN {
                break;
            }
            if &self.buf[..4] != FRAME_MAGIC {
                bail!("çerçeve sihri bozuk");
            }
            let kind = self.buf[4];
            let flags = self.buf[5];
            let seq = u32::from_le_bytes(self.buf[8..12].try_into().unwrap());
            let len = u32::from_le_bytes(self.buf[12..16].try_into().unwrap()) as usize;
            let crc = u32::from_le_bytes(self.buf[16..20].try_into().unwrap());
            if len > MAX_FRAME_PAYLOAD {
                bail!("çerçeve çok büyük: {len}");
            }
            if self.buf.len() < FRAME_HEADER_LEN + len {
                break;
            }
            let payload = self.buf[FRAME_HEADER_LEN..FRAME_HEADER_LEN + len].to_vec();
            if crc32fast::hash(&payload) != crc {
                bail!("çerçeve CRC hatası");
            }
            self.buf.drain(..FRAME_HEADER_LEN + len);
            out.push(Frame { kind, flags, seq, payload });
        }
        Ok(out)
    }
}

/// Sıkıştırma/sıkıştırma açma — bayrak değerine göre.
pub fn compress_payload(flags: &Flags, data: &[u8]) -> (u8, Vec<u8>) {
    if !flags.compress || data.len() < 64 {
        return (0, data.to_vec());
    }
    match flags.compress_type {
        2 => {
            let mut enc = lz4_flex::frame::FrameEncoder::new(Vec::new());
            if enc.write_all(data).is_err() {
                return (0, data.to_vec());
            }
            let v = enc.finish().unwrap_or_default();
            if v.is_empty() || v.len() >= data.len() {
                (0, data.to_vec())
            } else {
                (FLAG_COMPRESSED | FLAG_COMP_LZ4, v)
            }
        }
        _ => {
            let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
            if enc.write_all(data).is_err() {
                return (0, data.to_vec());
            }
            let v = enc.finish().unwrap_or_default();
            if v.is_empty() || v.len() >= data.len() {
                (0, data.to_vec())
            } else {
                (FLAG_COMPRESSED, v)
            }
        }
    }
}

pub fn decompress_payload(flags: u8, data: &[u8]) -> Result<Vec<u8>> {
    if flags & FLAG_COMPRESSED == 0 {
        return Ok(data.to_vec());
    }
    if flags & FLAG_COMP_LZ4 != 0 {
        let mut out = Vec::new();
        let mut dec = lz4_flex::frame::FrameDecoder::new(data);
        std::io::Read::read_to_end(&mut dec, &mut out).map_err(|e| anyhow!("lz4 açma: {e}"))?;
        Ok(out)
    } else {
        let mut out = Vec::new();
        let mut dec = flate2::read::ZlibDecoder::new(data);
        std::io::Read::read_to_end(&mut dec, &mut out).map_err(|e| anyhow!("zlib açma: {e}"))?;
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Satır tabanlı el sıkışma yardımcıları
// ---------------------------------------------------------------------------

pub async fn read_line<R: AsyncRead + Unpin>(r: &mut R) -> Result<String> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    loop {
        let n = r.read(&mut b).await?;
        if n == 0 {
            if buf.is_empty() {
                bail!("bağlantı kapandı");
            }
            break;
        }
        if b[0] == b'\n' {
            break;
        }
        buf.push(b[0]);
        if buf.len() > 8192 {
            bail!("el sıkışma satırı çok uzun");
        }
    }
    Ok(String::from_utf8_lossy(&buf).trim_end_matches('\r').to_string())
}

pub async fn write_line<W: AsyncWrite + Unpin>(w: &mut W, line: &str) -> Result<()> {
    w.write_all(line.as_bytes()).await?;
    w.write_all(b"\n").await?;
    w.flush().await?;
    Ok(())
}

/// Sunucu el sıkışması: istemcinin `UNGATE 1` satırını okur, parametreleri yollar.
pub async fn server_handshake<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    device_desc: &str,
    flags: &Flags,
    password: Option<&str>,
) -> Result<Option<String>> {
    let hello = read_line(s).await?;
    let ht = hello.trim();
    if !ht.starts_with("UNGATE 1") {
        bail!("bilinmeyen protokol: {hello:?}");
    }
    /* "UNGATE 1 <istemci-bilgisayar-adı>" — UNG'deki "Connected to <ad>" alt yazısı için */
    let client_name: Option<String> = ht.split_whitespace().nth(2).map(|x| x.to_string());
    let desc_b64 = base64_encode(device_desc.as_bytes());
    let mut challenge = [0u8; 16];
    if flags.auth {
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut challenge);
    }
    write_line(
        s,
        &format!(
            "OK {} {} {}",
            desc_b64,
            flags.to_wire(),
            if flags.auth { hex::encode(challenge) } else { "-".into() }
        ),
    )
    .await?;
    if flags.auth {
        let line = read_line(s).await?;
        let got = line.strip_prefix("AUTH ").ok_or_else(|| anyhow!("AUTH beklendi: {line:?}"))?;
        let pw = password.ok_or_else(|| anyhow!("auth açık ama parola yok"))?;
        let want = hmac_hex(pw, &challenge);
        if !constant_eq(got.as_bytes(), want.as_bytes()) {
            write_line(s, "ERR parola").await?;
            bail!("kimlik doğrulama başarısız");
        }
        write_line(s, "OK").await?;
    }
    Ok(client_name)
}

/// İstemci el sıkışması: `UNGATE 1 <bilgisayar-adı>` yollar, sunucu yanıtını okur, gerekirse parolayla yanıtlar.
pub async fn client_handshake<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    password: Option<&str>,
) -> Result<(String, Flags)> {
    let myname = std::env::var("COMPUTERNAME").unwrap_or_default();
    write_line(s, &format!("UNGATE 1 {}", myname)).await?;
    let line = read_line(s).await?;
    let rest = line.strip_prefix("OK ").ok_or_else(|| anyhow!("sunucu reddetti: {line}"))?;
    let parts: Vec<&str> = rest.split(' ').collect();
    if parts.len() < 3 {
        bail!("bozuk OK satırı: {line}");
    }
    let desc = String::from_utf8(base64_decode(parts[0])?)?;
    let flags = Flags::from_wire(parts[1])?;
    if flags.auth {
        let pw = password.ok_or_else(|| anyhow!("cihaz parola istiyor"))?;
        let challenge = hex::decode(parts[2]).map_err(|_| anyhow!("challenge hex"))?;
        write_line(s, &format!("AUTH {}", hmac_hex(pw, &challenge))).await?;
        let ans = read_line(s).await?;
        if ans.trim() != "OK" {
            bail!("kimlik doğrulama reddedildi: {ans}");
        }
    }
    Ok((desc, flags))
}

/// Sabit zamanlı karşılaştırma.
pub fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        d |= x ^ y;
    }
    d == 0
}

pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18 & 63) as usize] as char);
        out.push(T[(n >> 12 & 63) as usize] as char);
        out.push(if c.len() > 1 { T[(n >> 6 & 63) as usize] as char } else { '=' });
        out.push(if c.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

pub fn base64_decode(s: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    for ch in s.bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => continue,
            _ => bail!("base64 karakteri: {ch}"),
        };
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// URB mesajı (UNGATE/UNF1 üzerinden taşınan USB isteği ve tamamlanması)
// ---------------------------------------------------------------------------

/// URB_FUNCTION kodları (usbdi.h) — kanalda taşınan alt küme.
pub const URB_FN_SELECT_CONFIGURATION: u16 = 0x0000;
pub const URB_FN_SELECT_INTERFACE: u16 = 0x0001;
pub const URB_FN_ABORT_PIPE: u16 = 0x0002;
pub const URB_FN_CONTROL_TRANSFER: u16 = 0x0008;
pub const URB_FN_BULK_OR_INTERRUPT: u16 = 0x0009;
pub const URB_FN_GET_DESCRIPTOR: u16 = 0x000B;
pub const URB_FN_SYNC_CLEAR_STALL: u16 = 0x001C;
pub const URB_FN_SYNC_RESET_PIPE: u16 = 0x001D;
pub const URB_FN_SYNC_RESET_PIPE_AND_CLEAR_STALL: u16 = 0x001E;

pub const USBD_STATUS_SUCCESS: u32 = 0;
/// Cihaz tarafı isteği işleyemedi (bağlantı düştü vb.).
pub const USBD_STATUS_FAIL: u32 = 0xC000_0001;

/// URB taşıma iletisi. Tel biçimi: 28 bayt başlık + veri.
///   0: port (1 tabanlı sanal port; cihaz tarafında 0)
///   1: endpoint adresi (0x00 kontrol, 0x81 IN, 0x02 OUT …)
///   2: flags — bit0 = IN (cihazdan host'a veri)
///   3: rsv
///   4: function (u16 LE)
///   6: rsv (u16)
///   8: tag (u32 LE) — host tarafı eşleştirme anahtarı
///  12: status (u32 LE) — USBD durumu (yanıtta)
///  16: buffer_len (u32 LE) — istekte: istenen/verilen uzunluk, yanıtta: gerçek uzunluk
///  20: setup[8] — kontrol transferi setup paketi
///  28: veri
pub const URB_MSG_HEADER_LEN: usize = 28;
pub const URB_FLAG_IN: u8 = 0x01;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UrbMsg {
    pub port: u8,
    pub endpoint: u8,
    pub flags: u8,
    pub function: u16,
    pub tag: u32,
    pub status: u32,
    pub buffer_len: u32,
    pub setup: [u8; 8],
    pub data: Vec<u8>,
}

impl UrbMsg {
    pub fn is_in(&self) -> bool {
        self.flags & URB_FLAG_IN != 0
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(URB_MSG_HEADER_LEN + self.data.len());
        out.push(self.port);
        out.push(self.endpoint);
        out.push(self.flags);
        out.push(0);
        out.extend_from_slice(&self.function.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&self.tag.to_le_bytes());
        out.extend_from_slice(&self.status.to_le_bytes());
        out.extend_from_slice(&self.buffer_len.to_le_bytes());
        out.extend_from_slice(&self.setup);
        out.extend_from_slice(&self.data);
        out
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        if buf.len() < URB_MSG_HEADER_LEN {
            bail!("URB iletisi kısa: {} bayt", buf.len());
        }
        let mut setup = [0u8; 8];
        setup.copy_from_slice(&buf[20..28]);
        Ok(UrbMsg {
            port: buf[0],
            endpoint: buf[1],
            flags: buf[2],
            function: u16::from_le_bytes([buf[4], buf[5]]),
            tag: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
            status: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
            buffer_len: u32::from_le_bytes(buf[16..20].try_into().unwrap()),
            setup,
            data: buf[URB_MSG_HEADER_LEN..].to_vec(),
        })
    }
}

/// Tanımlayıcı blob'u: `[0..1]` cihaz tanımlayıcı uzunluğu, `[2..3]` config set uzunluğu,
/// ardından cihaz tanımlayıcısı + config set (sürücü SET_DESC biçimiyle aynı, 512 bayt sınırı).
pub const DESC_BLOB_MAX: usize = 512;

pub fn build_desc_blob(dev_desc: &[u8], cfg_desc: &[u8]) -> Result<Vec<u8>> {
    build_desc_blob_ex(dev_desc, cfg_desc, &[])
}

/// Blob + isteğe bağlı string tanımlayıcı tablosu (sürücü `type=3` isteklerini bundan yanıtlar):
/// `... [idx u8][len u8][veri len] ...` — her giriş 2 baytlık başlık taşır.
pub fn build_desc_blob_ex(dev_desc: &[u8], cfg_desc: &[u8], strings: &[(u8, Vec<u8>)]) -> Result<Vec<u8>> {
    let str_total: usize = strings.iter().map(|(_, v)| 2 + v.len()).sum();
    if 4 + dev_desc.len() + cfg_desc.len() + str_total > DESC_BLOB_MAX {
        bail!(
            "tanımlayıcı blob'u 512 baytı aşıyor: 4 + {} + {} + {}",
            dev_desc.len(),
            cfg_desc.len(),
            str_total
        );
    }
    let mut out = Vec::with_capacity(4 + dev_desc.len() + cfg_desc.len() + str_total);
    out.extend_from_slice(&(dev_desc.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cfg_desc.len() as u16).to_le_bytes());
    out.extend_from_slice(dev_desc);
    out.extend_from_slice(cfg_desc);
    for (idx, v) in strings {
        if v.len() > 250 || *idx == 0 {
            continue;
        }
        out.push(*idx);
        out.push(v.len() as u8);
        out.extend_from_slice(v);
    }
    Ok(out)
}

/// Blob sonundaki string tanımlayıcı tablosunu çözer.
pub fn parse_desc_strings(blob: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    let (dlen, clen) = match parse_desc_blob(blob) {
        Ok((d, c)) => (d.len(), c.len()),
        Err(_) => return out,
    };
    let mut off = 4 + dlen + clen;
    while off + 2 <= blob.len() {
        let idx = blob[off];
        let len = blob[off + 1] as usize;
        if len < 2 || off + 2 + len > blob.len() {
            break;
        }
        out.push((idx, blob[off + 2..off + 2 + len].to_vec()));
        off += 2 + len;
    }
    out
}

/// Blob'u çözer: (cihaz tanımlayıcısı, config set).
pub fn parse_desc_blob(blob: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    if blob.len() < 4 {
        bail!("tanımlayıcı blob'u çok kısa: {} bayt", blob.len());
    }
    let dlen = u16::from_le_bytes([blob[0], blob[1]]) as usize;
    let clen = u16::from_le_bytes([blob[2], blob[3]]) as usize;
    if dlen < 18 || dlen > 32 {
        bail!("cihaz tanımlayıcı uzunluğu geçersiz: {dlen}");
    }
    if 4 + dlen + clen > blob.len() {
        bail!("tanımlayıcı blob'u eksik: 4 + {dlen} + {clen} > {}", blob.len());
    }
    Ok((
        blob[4..4 + dlen].to_vec(),
        blob[4 + dlen..4 + dlen + clen].to_vec(),
    ))
}

/// Blob'dan VID/PID/Speed okur (cihaz tanımlayıcısının 8..12 baytları).
pub fn blob_vid_pid(blob: &[u8]) -> Result<(u16, u16)> {
    let (d, cv) = parse_desc_blob(blob)?;
    if !cv.is_empty() {
        Ok((
            u16::from_le_bytes([d[8], d[9]]),
            u16::from_le_bytes([d[10], d[11]]),
        ))
    } else {
        bail!("config tanımlayıcısı yok")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urb_msg_roundtrip() {
        let m = UrbMsg {
            port: 1,
            endpoint: 0x81,
            flags: URB_FLAG_IN,
            function: URB_FN_BULK_OR_INTERRUPT,
            tag: 7,
            status: 0,
            buffer_len: 4096,
            setup: [0x80, 6, 0, 1, 0, 0, 0x12, 0],
            data: vec![1, 2, 3, 4],
        };
        let raw = m.encode();
        assert_eq!(raw.len(), URB_MSG_HEADER_LEN + 4);
        assert_eq!(UrbMsg::decode(&raw).unwrap(), m);
        assert!(UrbMsg::decode(&raw[..10]).is_err());
    }

    #[test]
    fn desc_blob_roundtrip() {
        let dev: Vec<u8> = (0..18).collect();
        let cfg: Vec<u8> = (0..40).collect();
        let blob = build_desc_blob(&dev, &cfg).unwrap();
        let (d, c) = parse_desc_blob(&blob).unwrap();
        assert_eq!(d, dev);
        assert_eq!(c, cfg);
        assert!(parse_desc_blob(&blob[..10]).is_err());
        let mut big = vec![0u8; 600];
        assert!(build_desc_blob(&big, &big).is_err());
        big.clear();
    }

    #[test]
    fn frame_roundtrip() {
        let f = Frame { kind: KIND_PING, flags: 0, seq: 7, payload: b"merhaba".to_vec() };
        let raw = encode_frame(&f);
        let mut d = FrameDecoder::default();
        d.push(&raw[..5]);
        assert!(d.take_frames().unwrap().is_empty());
        d.push(&raw[5..]);
        let v = d.take_frames().unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].payload, b"merhaba");
        assert_eq!(v[0].seq, 7);
    }

    #[test]
    fn frame_crc_rejects() {
        let f = Frame { kind: KIND_PING, flags: 0, seq: 1, payload: b"abc".to_vec() };
        let mut raw = encode_frame(&f);
        let n = raw.len();
        raw[n - 1] ^= 0xff;
        let mut d = FrameDecoder::default();
        d.push(&raw);
        assert!(d.take_frames().is_err());
    }

    #[test]
    fn zlib_and_lz4_roundtrip() {
        let data: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        for t in [1u8, 2u8] {
            let flags = Flags { auth: false, compress: true, compress_type: t };
            let (f, enc) = compress_payload(&flags, &data);
            assert_ne!(f, 0, "sıkışma etkin olmalı (tür {t})");
            let dec = decompress_payload(f, &enc).unwrap();
            assert_eq!(dec, data);
        }
    }

    #[test]
    fn small_payload_not_compressed() {
        let flags = Flags { auth: false, compress: true, compress_type: 1 };
        let (f, enc) = compress_payload(&flags, b"kisa");
        assert_eq!(f, 0);
        assert_eq!(enc, b"kisa");
    }

    #[test]
    fn b64_roundtrip() {
        for t in [&b"a"[..], b"ab", b"abc", b"abcd", b"\x00\xff\x10"] {
            assert_eq!(base64_decode(&base64_encode(t)).unwrap(), t);
        }
    }

    #[test]
    fn flags_wire() {
        let f = Flags { auth: true, compress: true, compress_type: 2 };
        let s = f.to_wire();
        assert_eq!(Flags::from_wire(&s).unwrap(), f);
        let n = Flags::default();
        assert_eq!(Flags::from_wire(&n.to_wire()).unwrap(), n);
    }

    #[tokio::test]
    async fn handshake_auth_ok_and_wrong() {
        // bellek içi çift yönlü kanal
        let (mut a, mut b) = tokio::io::duplex(4096);
        let flags = Flags { auth: true, compress: false, compress_type: 0 };
        let srv = tokio::spawn(async move {
            server_handshake(&mut b, "{\"id\":\"1-1\"}", &flags, Some("gizli")).await
        });
        let (desc, fl) = client_handshake(&mut a, Some("gizli")).await.unwrap();
        assert_eq!(desc, "{\"id\":\"1-1\"}");
        assert!(fl.auth);
        srv.await.unwrap().unwrap();

        let (mut a, mut b) = tokio::io::duplex(4096);
        let srv = tokio::spawn(async move {
            server_handshake(&mut b, "x", &flags, Some("gizli")).await
        });
        assert!(client_handshake(&mut a, Some("yanlis")).await.is_err());
        assert!(srv.await.unwrap().is_err());
    }
}
