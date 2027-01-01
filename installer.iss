#define AppName "Denizli Garaj USB Paylaşım Yazılımı"
#define AppVer "1.3.0"
#define SrcDir "dist"
#define DrvDir "..\usb-hub-src\package-gate"

[Setup]
AppId={{3F0C1B7E-9A54-4E2D-B871-6C0E5A2D4F19}
AppName={#AppName}
AppVersion={#AppVer}
AppPublisher=Denizli Garaj
DefaultDirName={autopf}\Denizli Garaj USB paylaşım
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
OutputDir=dist
OutputBaseFilename=DenizliGaraj-USB-{#AppVer}
Compression=lzma2
SolidCompression=yes
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
WizardStyle=modern
SetupIconFile=assets\app.ico
LicenseFile=assets\license.txt
WizardImageFile=assets\wizard.bmp
WizardSmallImageFile=assets\wizard_small.bmp
UninstallDisplayName={#AppName}
UninstallDisplayIcon={app}\DenizliGaraj-USB-GUI.exe
VersionInfoCompany=Denizli Garaj
VersionInfoDescription={#AppName} Kurulumu
VersionInfoProductName={#AppName}
VersionInfoVersion={#AppVer}

[Languages]
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl"

[Files]
Source: "{#SrcDir}\DenizliGaraj-USB.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\DenizliGaraj-USB-GUI.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#DrvDir}\usbgate.sys"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\usbgate.inf"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\usbgate.cat"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\usbgate_stub.inf"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\usbgate_stub.cat"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\usbgate.cer"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\devcon.exe"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\signtool.exe"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\usbgate.pfx"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\Inf2Cat.exe"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\Microsoft.UniversalStore.HardwareWorkflow.SubmissionBuilder.dll"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\Microsoft.UniversalStore.HardwareWorkflow.Cabinets.dll"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\Microsoft.UniversalStore.HardwareWorkflow.Catalogs.dll"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\Microsoft.UniversalStore.HardwareWorkflow.InfReader.dll"; DestDir: "{app}\drv"; Flags: ignoreversion
Source: "{#DrvDir}\WindowsProtectedFiles.xml"; DestDir: "{app}\drv"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\DenizliGaraj-USB-GUI.exe"; WorkingDir: "{app}"
Name: "{group}\{#AppName} Kaldır"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\DenizliGaraj-USB-GUI.exe"; WorkingDir: "{app}"

[Run]
; 1) Sürücü sertifikası → güvenilen yayıncılar + kök
Filename: "certutil.exe"; Parameters: "-addstore -f TrustedPublisher ""{app}\drv\usbgate.cer"""; Flags: runhidden waituntilterminated; StatusMsg: "Sürücü sertifikası güvenilen yayıncılara ekleniyor..."
Filename: "certutil.exe"; Parameters: "-addstore -f Root ""{app}\drv\usbgate.cer"""; Flags: runhidden waituntilterminated; StatusMsg: "Kök sertifika ekleniyor..."
; 2) Sürücü kendi imzamızla → test imzalama açılır
Filename: "bcdedit.exe"; Parameters: "/set testsigning on"; Flags: runhidden waituntilterminated; StatusMsg: "Sürücü yükleme ayarı (test imzalama)..."
; 3) USBGATE sürücü paketi (sanal USB ana denetleyici + PDO)
Filename: "pnputil.exe"; Parameters: "/add-driver ""{app}\drv\usbgate.inf"" /install"; Flags: runhidden waituntilterminated; StatusMsg: "Sürücü kuruluyor (usbgate.sys)..."
; 4) Stub paketi kurulmaz: Paylaş tıklanınca daemon gerekirse kendisi ekler
; 5) Windows servisi (DenizliGarajUSB) — arka plan daemon'u, otomatik başlar
Filename: "{app}\DenizliGaraj-USB.exe"; Parameters: "service install"; Flags: runhidden waituntilterminated; StatusMsg: "Arka plan servisi kuruluyor (DenizliGarajUSB)..."
Filename: "{app}\DenizliGaraj-USB.exe"; Parameters: "service start"; Flags: runhidden waituntilterminated; StatusMsg: "Arka plan servisi başlatılıyor..."
; 6) Güvenlik duvarı: paylaşım dinleyicisi cihaz başına rastgele TCP portunda çalışır
Filename: "netsh.exe"; Parameters: "advfirewall firewall add rule name=""Denizli Garaj USB"" dir=in action=allow program=""{app}\DenizliGaraj-USB.exe"" enable=yes"; Flags: runhidden waituntilterminated; StatusMsg: "Güvenlik duvarı yapılandırılıyor..."
; 7) Arayüzü başlat
Filename: "{app}\DenizliGaraj-USB-GUI.exe"; Description: "{#AppName} başlat"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\DenizliGaraj-USB.exe"; Parameters: "service stop"; Flags: runhidden; RunOnceId: "SvcStop"
Filename: "{app}\DenizliGaraj-USB.exe"; Parameters: "service uninstall"; Flags: runhidden; RunOnceId: "SvcUninstall"
Filename: "taskkill.exe"; Parameters: "/F /IM DenizliGaraj-USB.exe"; Flags: runhidden; RunOnceId: "StopDaemon"
Filename: "taskkill.exe"; Parameters: "/F /IM DenizliGaraj-USB-GUI.exe"; Flags: runhidden; RunOnceId: "StopGui"
; Kaldırma temizliği: sanal aygıt + usbgate* sürücü paketleri + sertifikalar + güvenlik duvarı + veriler;
; test imzalama kapatılır (bcdedit testsigning off) → yeniden başlatmada "Sınama Modu" filigranı kalkar
Filename: "{app}\DenizliGaraj-USB.exe"; Parameters: "cleanup"; Flags: runhidden waituntilterminated; RunOnceId: "CleanupAll"

[UninstallDelete]
; Kaldırıcının kendisi {app} içinde kalabiliyor (unins000.exe, unins001.exe, ...) → kurulum dizinini tamamen sil
Type: filesandordirs; Name: "{app}"

[Code]
var
  FreshInstall: Boolean;

function RootDeviceExists(): Boolean;
var
  Names: TArrayOfString;
  Svc: String;
  i: Integer;
begin
  { Yalnizca BIZIM kok aygit sayilir (Enum\ROOT\USB\* altinda Service = USBGate);
    baska ROOT\USB aygitlari yuzunden ilk kurulumda devcon install atlanmasin
    (Lenovo/ThinkPad gibi PC'lerde baska ROOT\USB\xxx girdileri olabilir) }
  Result := False;
  if not RegGetSubkeyNames(HKLM, 'SYSTEM\CurrentControlSet\Enum\ROOT\USB', Names) then exit;
  for i := 0 to GetArrayLength(Names) - 1 do
    if RegQueryStringValue(HKLM, 'SYSTEM\CurrentControlSet\Enum\ROOT\USB\' + Names[i], 'Service', Svc) then
      if CompareText(Svc, 'USBGate') = 0 then
      begin
        Result := True;
        exit;
      end;
end;

{ İlk kurulumda test imzalama (testsigning) yeni açılır → sürücü ancak yeniden başlatmada yüklenir;
  Inno bu True dönünce bitiş sayfasında "yeniden başlat" seçeneği sunar }
function NeedRestart(): Boolean;
begin
  Result := FreshInstall;
end;

{ Kaldırma: cleanup testsigning'i kapatır — bu ayar ancak yeniden başlatmada etkili olur,
  o yüzden kaldırıcı sonunda "yeniden başlat" önerilir }
function UninstallNeedRestart(): Boolean;
begin
  Result := True;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ErrorCode: Integer;
begin
  if CurStep = ssInstall then
  begin
    FreshInstall := not RootDeviceExists();
    { yükseltme: çalışan servis eski exe'yi kilitler → dosyalar kopyalanmadan önce durdur }
    Exec('net.exe', 'stop DenizliGarajUSB /y', '', SW_HIDE, ewWaitUntilTerminated, ErrorCode);
    { eski sürümün servisi (varsa) temizle }
    Exec('sc.exe', 'stop USBNetGate', '', SW_HIDE, ewWaitUntilTerminated, ErrorCode);
    Exec('sc.exe', 'delete USBNetGate', '', SW_HIDE, ewWaitUntilTerminated, ErrorCode);
    Sleep(1500);
  end;
  if CurStep = ssPostInstall then
  begin
    if not RootDeviceExists() then
      Exec(ExpandConstant('{app}\drv\devcon.exe'),
           'install "' + ExpandConstant('{app}\drv\usbgate.inf') + '" root\USBGATE',
           '', SW_HIDE, ewWaitUntilTerminated, ErrorCode);
  end;
end;
