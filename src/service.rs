//! Windows servis entegrasyonu (SCM).
//!
//! Arka plan servisi: GUI olmadan `daemon`'u
//! Windows servisi (LocalSystem, otomatik başlatma) olarak koşturur.
//!
//!   DenizliGaraj-USB service install   → servisi kur (sc create DenizliGarajUSB …)
//!   DenizliGaraj-USB service start     → başlat
//!   DenizliGaraj-USB service stop      → durdur
//!   DenizliGaraj-USB service uninstall → kaldır
//!   DenizliGaraj-USB service run       → SCM'nin çağırdığı giriş noktası (ServiceMain)
//!
//! Ek crate yok — advapi32 FFI doğrudan.

use anyhow::{bail, Result};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::time::Duration;

const SVC_NAME: &str = "DenizliGarajUSB";
const SVC_DISPLAY: &str = "Denizli Garaj USB Paylaşım Servisi";

const SERVICE_WIN32_OWN_PROCESS: u32 = 0x10;
const SERVICE_START_PENDING: u32 = 2;
const SERVICE_STOP_PENDING: u32 = 3;
const SERVICE_RUNNING: u32 = 4;
const SERVICE_STOPPED: u32 = 1;
const SERVICE_ACCEPT_STOP: u32 = 0x1;
const SERVICE_ACCEPT_SHUTDOWN: u32 = 0x4;
const NO_ERROR: u32 = 0;

type HandlerExFn = unsafe extern "system" fn(u32, u32, *mut c_void, *mut c_void) -> u32;
type ServiceMainFn = unsafe extern "system" fn(u32, *mut *mut u16);

#[repr(C)]
struct ServiceTableEntryW {
    name: *const u16,
    proc_: Option<ServiceMainFn>,
}

#[repr(C)]
struct ServiceStatus {
    service_type: u32,
    current_state: u32,
    controls_accepted: u32,
    win32_exit_code: u32,
    service_specific_exit_code: u32,
    check_point: u32,
    wait_hint: u32,
}

#[link(name = "advapi32")]
extern "system" {
    fn StartServiceCtrlDispatcherW(table: *const ServiceTableEntryW) -> i32;
    fn RegisterServiceCtrlHandlerExW(name: *const u16, handler: HandlerExFn, context: *mut c_void) -> *mut c_void;
    fn SetServiceStatus(handle: *mut c_void, status: *mut ServiceStatus) -> i32;
}

static STATUS_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static STOP_REQ: AtomicBool = AtomicBool::new(false);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn report(state: u32, controls: u32, wait_hint: u32) {
    let h = STATUS_HANDLE.load(Ordering::SeqCst);
    if h.is_null() {
        return;
    }
    let mut st = ServiceStatus {
        service_type: SERVICE_WIN32_OWN_PROCESS,
        current_state: state,
        controls_accepted: controls,
        win32_exit_code: NO_ERROR,
        service_specific_exit_code: 0,
        check_point: 0,
        wait_hint,
    };
    SetServiceStatus(h, &mut st);
}

unsafe extern "system" fn svc_ctrl(control: u32, _et: u32, _ed: *mut c_void, _ctx: *mut c_void) -> u32 {
    match control {
        1 | 5 => {
            // SERVICE_CONTROL_STOP / SHUTDOWN — burada exit YOK: SCM "pipe ended" (109)
            // gorur. svc_main dongusu bayragi gorur, STOPPED bildirir, temiz cikis.
            report(SERVICE_STOP_PENDING, 0, 3000);
            STOP_REQ.store(true, Ordering::SeqCst);
        }
        _ => {}
    }
    NO_ERROR
}

unsafe extern "system" fn svc_main(_argc: u32, _argv: *mut *mut u16) {
    let name = wide(SVC_NAME);
    let h = RegisterServiceCtrlHandlerExW(name.as_ptr(), svc_ctrl, ptr::null_mut());
    STATUS_HANDLE.store(h, Ordering::SeqCst);
    report(SERVICE_START_PENDING, 0, 5000);

    // daemon'u ayrı iş parçacığında, kendi tokio runtime'ıyla koştur
    std::thread::spawn(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let _ = rt.block_on(crate::control::run_daemon("127.0.0.1:15476"));
    });

    report(SERVICE_RUNNING, SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN, 0);
    while !STOP_REQ.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(200));
    }
    report(SERVICE_STOPPED, 0, 0);
}

fn run() -> Result<()> {
    let name = wide(SVC_NAME);
    let table = [
        ServiceTableEntryW { name: name.as_ptr(), proc_: Some(svc_main) },
        ServiceTableEntryW { name: ptr::null(), proc_: None },
    ];
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        let e = std::io::Error::last_os_error();
        bail!("servis denetleyicisine bağlanılamadı: {e} (SCM altında çalışmıyor olabilir)");
    }
    Ok(())
}

fn sc(args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("sc.exe").args(args).output()?;
    let txt = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("sc.exe {:?}: {}{}", args, txt.trim(), err.trim());
    }
    Ok(txt)
}

/// `usbnet service <action>` giriş noktası.
pub fn cli(action: Option<&str>) -> Result<()> {
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy().to_string();
    match action.unwrap_or("run") {
        "run" => run(),
        "install" => {
            let bin = format!("\"{}\" service run", exe);
            if let Ok(out) = sc(&[
                "create", SVC_NAME, "binPath=", &bin, "start=", "auto",
                "DisplayName=", SVC_DISPLAY,
            ]) {
                println!("{}", out.trim());
            } else {
                /* servis zaten var (yerinde yükseltme): yapılandırmayı güncelle */
                let out = sc(&[
                    "config", SVC_NAME, "binPath=", &bin, "start=", "auto",
                    "DisplayName=", SVC_DISPLAY,
                ])?;
                println!("{}", out.trim());
            }
            let _ = sc(&["description", SVC_NAME, "Denizli Garaj USB Paylaşım — USB cihazlarını ağ üzerinden paylaşan arka plan servisi"]);
            println!("servis kuruldu: {SVC_NAME} (otomatik başlatma)");
            Ok(())
        }
        "uninstall" | "remove" => {
            let _ = sc(&["stop", SVC_NAME]);
            std::thread::sleep(Duration::from_millis(500));
            let out = sc(&["delete", SVC_NAME])?;
            println!("{}", out.trim());
            println!("servis kaldırıldı: {SVC_NAME}");
            Ok(())
        }
        "start" => match sc(&["start", SVC_NAME]) {
            Ok(out) => {
                println!("{}", out.trim());
                Ok(())
            }
            Err(e) => {
                /* zaten çalışıyorsa hata değil */
                let q = sc(&["query", SVC_NAME]).unwrap_or_default();
                if q.contains("RUNNING") {
                    println!("servis zaten çalışıyor: {SVC_NAME}");
                    Ok(())
                } else {
                    Err(e)
                }
            }
        },
        "stop" => {
            let out = sc(&["stop", SVC_NAME])?;
            println!("{}", out.trim());
            Ok(())
        }
        "status" | "query" => {
            let out = sc(&["query", SVC_NAME])?;
            println!("{}", out.trim());
            Ok(())
        }
        other => bail!("bilinmeyen servis komutu: {other} (install|uninstall|start|stop|status|run)"),
    }
}
