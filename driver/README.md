# usbgate.sys — sürücü kaynağı

Tek çekirdek sürücüsü, üç rolde çalışır (bkz. ana `README.md`):

| Rol | Tespit | Görev |
|---|---|---|
| vuhub / kontrolcü | root cihaz `root\USBGATE` | `\\.\USBGATE` kontrol kanalı (IOCTL 0x800..0x809), sanal portlar (PDO) |
| Çocuk FDO | PDO → aynı sürücü | URB'leri alt PDO'ya geçirir |
| Stub | `USB\VID_…&PID_…` (gerçek cihaz) | URB'leri kanala taşır, gerçek aygıta uygular |

## Derleme

Gereksinim: **Visual Studio 2022 Build Tools** + **Windows 10/11 WDK**
(`Windows Kits\10\Include\10.0.22621.0\km` + `Lib\...\km\x64`).

```cmd
build-wdm.cmd
```

Çıktı: `build\x64\usbgate.sys`. `build-wdm.cmd` içindeki `STAGE`
(`/DGATE_STAGE=n`) üretim aşaması bayrağıdır; normal derleme `1`'dir.

## Paketleme ve imza

Sürücü test imzasıyla (`testsigning`) yüklenir. Paketler `Inf2Cat` + `signtool`
ile üretilir (MakeCat kullanılmaz):

```cmd
Inf2Cat /driver:. /os:10_X64
signtool sign /fd SHA256 /f usbgate.pfx /p <parola> usbgate.cat
signtool sign /fd SHA256 /f usbgate.pfx /p <parola> usbgate.sys
```

- `usbgate.inf` — root cihaz (`root\USBGATE`) ve sanal PDO'lar için ana paket.
- `usbgate_stub.inf` — paylaşan PC'de gerçek USB cihazını stub rolüne bağlayan
  şablon (örnek HWID'ler: VAS5054A `USB\VID_077E&PID_0220`, FTDI
  `USB\VID_0403&PID_FA21`). `DenizliGaraj-USB.exe` (servis/daemon) paylaşım anında her cihaz için
  bu şablondan **HWID'ye özel bir paket** üretir (`%ProgramData%\Denizli Garaj\dyn\<VID>_<PID>\`),
  Inf2Cat + signtool sonrası `pnputil /add-driver` + `devcon update` ile bağlar;
  paylaşım bitince siler. Kurulum sihirbazı bu stub paketini kurmaz.
