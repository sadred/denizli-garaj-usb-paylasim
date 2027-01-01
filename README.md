# Denizli Garaj USB Paylaşım Yazılımı

Bir PC'ye takılı **herhangi bir USB aygıtını** (VAS5054A, seri dönüştürücü, Bluetooth, HID,
dock …) ağ üzerinden başka bir PC'ye bağlamayı sağlar — açık kaynak USB paylaşım yazılımı: **kendi çekirdek sürücüsü** (`usbgate.sys` — sanal USB host controller + stub),
**kendi servisi** (`DenizliGaraj-USB.exe` / daemon), **sade Türkçe arayüz** (`DenizliGaraj-USB-GUI.exe`),
**kendi protokolü** (UNGATE/UNF1). USB/IP, usbipd-win, usbip-win2 **kullanılmaz**.
Lisans: MIT — **aktivasyon/lisans anahtarı yoktur**.

## Özellikler

- Cihazlar tek listede görünür; **Paylaş** tek tıkla paylaşır (stub paketi gerekirse kendiliğinden kurulur).
- İlk paylaşımda cihazın HWID'sine özel stub paketi üretilir (Inf2Cat + signtool + `pnputil` + `devcon`) — INF elle düzenlenmez.
- Karşı PC'de **Bağlan** sanal USB cihazını kurar; gerçek sınıf sürücüsü (FTDI, D-PDU API, ODIS, WinUSB…) aygıtı gerçek USB cihazı gibi görür.
- Kendi paylaşımı `Uzak` görünümünde de görünür; `+ Sunucu Ekle` → sunucu + paylaşılan cihazlar.
- Kalıcı durum (`%ProgramData%\Denizli Garaj\state.json`), açılışta otomatik geri yükleme, artık sanal port temizliği.
- Şifreli + sıkıştırmalı tünel: HMAC-SHA256 kimlik doğrulama, TLS 1.3, zlib/lz4, CRC32.
- **Otomatik güncelleme**: açılışta GitHub'daki `releases/latest` denetlenir; yeni sürüm varsa `DenizliGaraj-USB-<sürüm>.exe` indirilir, sessizce kurulur ve arayüz yeniden açılır (yönetici değilse UAC onayı istenir; `Güncelle` bağlantısıyla elle de denetlenir). Kurulum klasörü `C:\Program Files\Denizli Garaj USB paylaşım`.

## Mimari

```
Paylaşan PC (cihaz tarafı)                              Alıcı PC (host tarafı)
┌───────────────────────────────────────────┐          ┌─────────────────────────────────────────────┐
│ gerçek USB cihazı (VAS5054A …)            │          │  USBGATE\DEVICES\1  (sanal USB cihazı)      │
│   └ usbgate.sys  — STUB rolü              │          │      └ usbgate.sys — vuhub (bus FDO + PDO)  │
│       URB'leri IOCTL ile uygular          │          │          PDO: tanımlayıcıları blob'dan       │
│        ↓ URB kanalı \\.\USBGATE            │          │          sınıf sürücüsü URB'leri PDO'ya verir │
│ DenizliGaraj-USB.exe daemon (share)                 │          │ DenizliGaraj-USB.exe daemon (connect)                  │
│   • tanımlayıcı blob'unu cihazdan okur    │          │   • ADD + SET_DESC ile sanal cihazı kurar    │
│   • UNGATE 1 el sıkışma + HMAC-SHA256     │  TCP     │   • URB kuyruğunu tünele taşır               │
│   • UNF1 çerçeve: CRC32, zlib/lz4, TLS1.3 │◄────────►│                                              │
└───────────────────────────────────────────┘          └─────────────────────────────────────────────┘
```

Tel protokolü (iki katman):

1. **El sıkışma** (metin, satır tabanlı, opsiyonel TLS 1.3):
   `C: UNGATE 1 <istemci-adı>` → `S: OK <device-b64> <flags> <challenge>` → `C: AUTH <hmac>` → `S: OK|ERR`
2. **Veri katmanı** — `UNF1` çerçevesi: `magic | kind u8 | flags u8 | rsv u16 | seq u32 | len u32 | crc32 | payload`
   - `KIND_DEV (6)` cihaz tanımı (JSON: busid/vid/pid/speed/name)
   - `KIND_DESC (9)` tanımlayıcı blob'u (`[u16 dev_len][u16 cfg_len][dev desc][cfg set]`, sürücü SET_DESC biçimi)
   - `KIND_URB_REQ (7)` host → cihaz URB isteği, `KIND_URB_RESP (8)` cihaz → host tamamlanması
     (28 bayt başlık: port, endpoint, flags, function, tag, status, buffer_len, setup[8] + veri)
   - `KIND_PING (3)/KIND_PONG (4)`, `KIND_BYE (5)`, `KIND_URB_ABORT (10)`

## Sürücü (`usbgate.sys`) — tek sürücü, üç rol

Kaynak: [`driver/`](driver/) (`usbgate.c`, `usbgate.inf`, `usbgate_stub.inf`, `build-wdm.cmd`).

| Rol | Tespit | Davranış |
|---|---|---|
| Kontrolcü / vuhub | root cihaz, HWID `USBGATE` | kontrol cihazı `\\.\USBGATE`, sanal portlar (PDO), USBDI arayüzü |
| Çocuk FDO | `PDO->DriverObject == DriverObject` | URB'leri `IoCallDriver(Lower)` ile PDO'ya geçirir |
| Stub | gerçek USB cihazı (`USB\VID_…&PID_…`) | URB'leri kanaldan alır, alt PDO'ya uygular (aşağıda) |

Kontrol kanalı IOCTL (`CTL_CODE(FILE_DEVICE_UNKNOWN, 0x800+n, METHOD_BUFFERED, FILE_ANY_ACCESS)`):

| n | Ad | Yön | Yapı |
|---|---|---|---|
| 0 | ADD | in | `{Port, Vid, Pid, Speed, Rsv, BusId[32]}` → sanal port + PDO |
| 1 | REMOVE | in | `ULONG Port` |
| 2 | STATUS | out | `{Version, PortCount, Ports[8], Dbg[8]}` |
| 3 | PING | out | `{Magic=0x56485542, Version=1\|(stage<<8), PortCount, 0}` |
| 4 | SET_DESC | in | `{Port, DescLen, Desc[512]}` |
| 5 | URB_WAIT | out | `GATE_URB_XFER` (bekleyen yoksa `ERROR_NO_MORE_ITEMS`) |
| 6 | URB_DONE | in | `GATE_URB_XFER` (host tarafı tamamlama) |
| 7 | STUB_XFER | in/out | `GATE_URB_XFER` — cihaz tarafı: URB'yi gerçek aygıta uygular, tamamlanmayı döner |
| 8 | STUB_INFO | out | `{Present, Vid, Pid, Speed, Rsv, BusId[32]}` |
| 9 | RAW_XFER | in/out | `GATE_URB_XFER` (doğrudan taşıma) |

`GATE_URB_XFER`: `{Port, Function, Tag, BufferLen, Status, Setup[8], Endpoint u8, Pad[3], Data[4096]}`.
Port aralığı 1..8; aynı seri numaralı ikinci PDO reddedilir (`GatePortDuplicate`).

## Hızlı başlangıç (CLI)

```powershell
# --- Alıcı PC (cihazı kullanacak) ---
DenizliGaraj-USB.exe doctor                                  # sürücü kanalı + kendini sınama
DenizliGaraj-USB.exe connect --remote 192.168.10.40:3777 --password gizli --crypt --port 1

# --- Paylaşan PC (cihazın takılı olduğu) ---
DenizliGaraj-USB.exe gate-stub                               # stub cihazı görünüyor mu?
DenizliGaraj-USB.exe share --port 3777 --password gizli --crypt --compress --compress-type 2
DenizliGaraj-USB.exe daemon                                  # GUI için yönetim kanalı (127.0.0.1:15476)
```

Cihaz listesi: `DenizliGaraj-USB.exe devices` · Paylaşım listesi: `DenizliGaraj-USB.exe enumerate --server <ip>:15473`
Keşif: `DenizliGaraj-USB.exe discover` · Sürücü kanalı: `gate-ping`, `gate-status`, `gate-stub`,
`gate-add <port> <vid> <pid> <busid>`, `gate-desc <port> <blob>`, `gate-urb`, `gate-bridge`.

Portlar: **paylaşım** rastgele 10000–60000 (veya `--port`), **liste** TCP 15473,
**UDP keşif** 15474 → yanıt 15475, **daemon denetim** 127.0.0.1:15476.

## GUI (`DenizliGaraj-USB-GUI.exe`)

Sade, Türkçe arayüz (tkinter + PIL ikonlar) — Açık / Koyu / Sistem teması (üst sağdaki "Tema" düğmesi; Sistem Windows ayarını canlı izler):

- Üstte `Yerel | Uzak` geçişi, `+ Sunucu Ekle`, `Sadece paylaşılanlar` ve `Yenile`.
- Tek düz liste: 34 px ikon (Bluetooth kapsülü, klavye+fare, USB karesi), ad + alt yazı, sağda eylem
  (`Paylaş` / `Durdur` / `Bağlan` / `Bağlantıyı Kes`) ve `⋯` menüsü (paylaşım seçenekleri, parolayla bağlan, sunucuyu kaldır…).
- Paylaşılan cihazın alt yazısı yeşil: `Paylaşılıyor · Port N` veya `Bağlı: <PC>`.
- Alt durum satırı: `N cihaz · M paylaşım açık` / `N sunucu · M bağlantı` + `Hakkında`.
- `--remote` Uzak görünümü, `--screenshot` test ekran görüntüsü, `--demo` sahte veri.

## Paylaşan PC'de stub: otomatik dinamik paket

Paylaşım anında daemon cihazın HWID'sine özel paketi kendisi üretir (UNG'nin `eusbstub` karşılığı):

1. `%ProgramData%\Denizli Garaj\dyn\<VID>_<PID>\usbgatedyn.inf` (şablondan, model = `USB\VID_x&PID_y`)
2. `Inf2Cat /driver:. /os:10_X64` → `signtool sign /fd SHA256 /f usbgate.pfx` → `pnputil /add-driver <inf> /install`
3. `devcon update <inf> <hwid>` (sıra önemli: önce INF)
4. Paylaşım bitince (`Unshare`): paket(ler) silinir, `devcon rescan` cihazı özgün sürücüsüne döndürür.

Kurulum sihirbazı stub paketini **kurmaz**; el ile yol: [`driver/README.md`](driver/README.md).
Sürücü test imzasıyla yüklenir (`testsigning on`); ilk kurulumda yeniden başlatma gerekir.

## Güvenlik

- Parola doğrulaması: `HMAC-SHA256(parola, challenge)` (sabit zamanlı karşılaştırma)
- Taşıma şifrelemesi: TLS 1.3 (ALPN `denizli-garaj/1`), opsiyonel
- Sıkıştırma: zlib (1) / lz4 (2), `>=64` bayt yüklerde
- Çerçeve bütünlüğü: CRC32

## Derleme ve test

```bash
cargo build --release
cargo test                                   # proto/tünel birimleri + uçtan uca (sahte cihaz, sürücüsüz)
target/release/DenizliGaraj-USB.exe demo               # 3 senaryo: düz, zlib+parola, TLS+lz4+parola
```

GUI: `cd gui && python -m PyInstaller --noconfirm usbnet-gui.spec` → `gui/dist/DenizliGaraj-USB-GUI.exe`.
Kurulum: `ISCC.exe installer.iss` (Inno Setup 6) → `dist/DenizliGaraj-USB-<ver>.exe`
(GUI'yi, `DenizliGaraj-USB.exe`'yi, servisi, sürücü paketlerini, Inf2Cat/signtool araçlarını ve
`usbgate.pfx` test sertifikasını paketler).

`DenizliGaraj-USB demo` sürücü gerektirmez: `MockDevice` (VAS5054A benzeri tanımlayıcılar + satıcı
istekleri + bulk geri yankı) → `serve_share` → tünel → `connect_with` → `MockHost`
(sanal vuhub kanalı). Sınananlar: el sıkışma, tanımlayıcı blob'u, kontrol IN/OUT, STALL,
1000 baytlık bulk geri yankı, 8 paralel URB'nin tag eşleşmesi, bozuk URB çerçevesinin
köprüyü düşürmemesi.

## Depo düzeni

```
src/proto.rs    UNGATE/UNF1 tel kodeği, UrbMsg, tanımlayıcı blob yardımcıları
src/tunnel.rs   çerçeve okuyucu/yazıcı, TLS (rustls), sıkıştırma, akış relay
src/bridge.rs   DeviceIo / VirtualHost trait'leri, serve_tunnel / drive_tunnel, blob okuma
src/server.rs   paylaşım dinleyicisi, PnP cihaz listesi, keşif (UDP 15474/15475), liste (TCP 15473)
src/client.rs   connect (sanal cihaz kurulumu + URB pompası), enumerate, discover
src/gate.rs     \\.\USBGATE IOCTL istemcisi (Windows), GateVhost / GateDevice
src/control.rs  daemon denetim kanalı (TCP 15476, tek satır JSON) — GUI bunu kullanır; share/unshare,
                dinamik stub paketi, state.json, sunucu/keşif yönetimi
src/service.rs  Windows servisi (DenizliGarajUSB, SCM)
src/mock.rs     sahte cihaz / sahte host (sürücüsüz sınamalar)
src/demo.rs     `DenizliGaraj-USB demo` senaryoları
gui/            tkinter GUI (UNG tarzı) + PyInstaller spec
driver/         usbgate.sys kaynağı (usbgate.c), INF'ler, build-wdm.cmd
assets/         ikonlar, sihirbaz görselleri, lisans metni
installer.iss   Inno Setup kurulumu (drv araçları + servis + kısayol)
dist/           derlenmiş DenizliGaraj-USB.exe, DenizliGaraj-USB-GUI.exe, kurulum exe'si
tests/          uçtan uca testler
```

## Lisans

MIT — bkz. [LICENSE](LICENSE). Aktivasyon, lisans anahtarı veya deneme süresi yoktur.
