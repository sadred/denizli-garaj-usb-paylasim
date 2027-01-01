/*
 * usbgate.c — USBGATE sanal USB host controller (saf WDM)
 *
 * MİMARİ: USB Network Gate modeli (REA kanıtı: UNG vuhub.sys NT6x64, 166.328 B,
 * ithal tablosunda YALNIZ ntoskrnl.exe → WDF/UDE/UCX yok). Elle yazılmış
 * controller + hub, cihaz başına PDO, USBDI bus arayüzü, URB'ler kanaldan.
 *
 * Bu sürüm — AŞAMA 1+2:
 *   • Kontrol cihazı \Device\USBGATE + \DosDevices\USBGATE, IOCTL sözleşmesi
 *     (PING / STATUS / ADD / REMOVE) — broker tarafı değişmiyor.
 *   • FDO: IoRegisterDeviceInterface(GUID_DEVINTERFACE_USB_HOST_CONTROLLER),
 *     IoSetDeviceInterfaceState(TRUE).
 *   • ADD ile çocuk PDO oluşturma + IoInvalidateDeviceRelations(BusRelations).
 *   • PDO: PnP QUERY_ID/QUERY_CAPABILITIES, INTERNAL_DEVICE_CONTROL'de URB
 *     (GET_DESCRIPTOR) yanıtı.
 */
#include <ntddk.h>
#include <usb.h>
#include <usbspec.h>
#include <usbioctl.h>
#include <usbdi.h>
#include <usbbusif.h>

#include "../usb_descriptors.h"

#define GTAG               'GbsU'
#define GATE_DEV_NAME      L"\\Device\\USBGATE"
#define GATE_SYM_NAME      L"\\DosDevices\\USBGATE"
#define GATE_MAX_PORTS     8
#define GATE_MAGIC         0x56485542u    /* "VHUB" */
#define GATE_VERSION       1
/* Asama anahtari (bisect): 1 = ADD sadece kaydeder, 2 = PDO olusturur, 3 = BusRelations gecersizlestirir */
#ifndef GATE_STAGE
#define GATE_STAGE 1
#endif
#define GATE_CTL_BASE      0x800

#define IOCTL_GATE_ADD     CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 0, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_GATE_REMOVE  CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 1, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_GATE_STATUS  CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 2, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_GATE_PING    CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 3, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_GATE_SET_DESC CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 4, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_GATE_URB_WAIT CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 5, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_GATE_URB_DONE CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 6, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_GATE_STUB_XFER CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 7, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_GATE_STUB_INFO CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 8, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_GATE_RAW_XFER CTL_CODE(FILE_DEVICE_UNKNOWN, GATE_CTL_BASE + 9, METHOD_BUFFERED, FILE_ANY_ACCESS)

/* Host tarafi tanilama: sanal PDO'ya dogrudan kontrol transferi URB'si gonderir (tunel testi). */
typedef struct _GATE_RAW_XFER {
    ULONG  Port;          /* 1 tabanli sanal port */
    UCHAR  Setup[8];
    ULONG  Len;           /* istek uzunlugu (IN: okunacak, OUT: gonderilecek) */
    ULONG  Status;        /* cikis: USBD_STATUS */
    ULONG  Actual;        /* cikis: aktarilan bayt */
    UCHAR  Data[4096];
} GATE_RAW_XFER, *PGATE_RAW_XFER;

typedef struct _GATE_URB_XFER {
    ULONG  Port;          /* 1 tabanli port */
    ULONG  Function;      /* URB_FUNCTION_* */
    ULONG  Tag;           /* WAIT -> DONE eslesme anahtari (slot) */
    ULONG  BufferLen;     /* veri uzunlugu (OUT: gonderilecek, IN: cevap) */
    ULONG  Status;        /* DONE: USBD_STATUS */
    UCHAR  Setup[8];      /* kontrol transfer setup packet */
    UCHAR  Endpoint;      /* endpoint adresi (0x00 kontrol, 0x81 IN, 0x02 OUT ...) */
    UCHAR  Pad[3];
    UCHAR  Data[65536];   /* buyuk bulk transferler (usbstor 8K/64K okur) sigmali */
} GATE_URB_XFER, *PGATE_URB_XFER;
#define GATE_URB_SLOTS 8
typedef struct _GATE_DESC_REQ { ULONG Port; ULONG DescLen; UCHAR Desc[512]; } GATE_DESC_REQ, *PGATE_DESC_REQ;

/* Paylasima bagli gercek cihaz (stub rolu) bilgisi */
typedef struct _GATE_STUB_INFO {
    ULONG  Present;
    USHORT Vid;
    USHORT Pid;
    USHORT Speed;
    USHORT Reserved;
    WCHAR  BusId[32];
} GATE_STUB_INFO, *PGATE_STUB_INFO;

/* ---- kullanıcı modu sözleşmesi (broker/protocol.md ile aynı) ------------- */

typedef struct _GATE_ADD_REQ {
    ULONG  Port;
    USHORT Vid;
    USHORT Pid;
    USHORT Speed;
    USHORT Reserved;
    WCHAR  BusId[32];
} GATE_ADD_REQ, *PGATE_ADD_REQ;

typedef struct _GATE_PORT_INFO {
    UCHAR  Present;
    UCHAR  Reserved0;
    USHORT Vid;
    USHORT Pid;
    USHORT Speed;
    ULONG  Resets;
    WCHAR  BusId[32];
} GATE_PORT_INFO, *PGATE_PORT_INFO;

typedef struct _GATE_STATUS {
    ULONG          Version;
    ULONG          PortCount;
    GATE_PORT_INFO Ports[GATE_MAX_PORTS];
    ULONG          Dbg[24];      /* [0..15] FDO/PDO, [16..23] stub (g_Stub) */
} GATE_STATUS, *PGATE_STATUS;

typedef struct _GATE_PING {
    ULONG Magic;
    ULONG Version;
    ULONG PortCount;
    ULONG Reserved;
} GATE_PING, *PGATE_PING;

/* ---- bağlam ------------------------------------------------------------- */

#define SIG_FDO 0x4F444647u   /* "GFDO" */
#define SIG_PDO 0x4F445047u   /* "GPDO" */

typedef struct _GATE_PORT {
    BOOLEAN        Present;
    USHORT         Vid;
    USHORT         Pid;
    USHORT         Speed;
    ULONG          Resets;
    WCHAR          BusId[32];
    PDEVICE_OBJECT Pdo;
    USHORT         DescLen;
    UCHAR          Desc[512];   /* [0..1]=dev desc len, [2..3]=config set len, sonra blob */
} GATE_PORT, *PGATE_PORT;

typedef struct _GATE_DEV {
    ULONG           Sig;
    PDEVICE_OBJECT  Self;
    struct _GATE_DEV *Fdo;        /* PDO için: controller uzantısı */
    ULONG           PortIndex;
    USHORT          Vid;
    USHORT          Pid;
    PDEVICE_OBJECT  Lower;        /* FDO: alt cihaz */
    PDEVICE_OBJECT  Physical;     /* FDO: PDO */
    GATE_PORT       Ports[GATE_MAX_PORTS];
    ULONG           Dbg[24];      /* tani sayaclari (gecici) */
    BOOLEAN         IsStub;       /* gercek cihaz ustune attach eden stub FDO */
    LIST_ENTRY      UrbHead;      /* bekleyen URB IRP kuyrugu */
    KSPIN_LOCK      UrbLock;
    PVOID           UrbSlots[8];  /* WAIT ile alinmis, DONE bekleyen IRP'ler */
    /* stub rolu: gercek cihazin pipe handle'lari (endpoint adresine gore) */
    PVOID           Pipes[32];    /* idx = (adres & 0x0F) + (IN ? 16 : 0) */
    BOOLEAN         PipesReady;
    LONG            CfgBusy;
    KEVENT          CfgEv;
    /* PDO: GUID_DEVINTERFACE_USB_DEVICE arayuzu (gercek USB PDO'lar gibi) */
    UNICODE_STRING  UsbIf;
    BOOLEAN         UsbIfOk;
} GATE_DEV, *PGATE_DEV;

/* GUID_DEVINTERFACE_USB_HOST_CONTROLLER (usbiodef.h) — linker sembolü yerine sabit */
static const GUID GATE_HOST_CONTROLLER_GUID =
    { 0x3abf6f2d, 0x71c4, 0x462a, { 0x8a, 0x92, 0x1e, 0x68, 0x61, 0xe6, 0xaf, 0x27 } };

/* GUID_DEVINTERFACE_USB_DEVICE (usbiodef.h) — usbhub3 her PDO icin bunu kaydeder */
static const GUID GATE_USB_DEVICE_GUID =
    { 0xa5dcbf10, 0x6530, 0x11d2, { 0x90, 0x1f, 0x00, 0xc0, 0x4f, 0xb9, 0x51, 0xed } };

static PDEVICE_OBJECT g_Control = NULL;
static PDEVICE_OBJECT g_Fdo     = NULL;
static PDEVICE_OBJECT g_Stub    = NULL;   /* gercek cihaz ustundeki stub FDO */
static USHORT g_StubVid = 0;
static USHORT g_StubPid = 0;
static WCHAR  g_StubBusId[32] = { 0 };


/* CRT yok: kendi hex/dize yardimcilari */
static const WCHAR GateHex[] = L"0123456789ABCDEF";

static ULONG GateAppendHex4(PWCHAR dst, USHORT value)
{
    dst[0] = GateHex[(value >> 12) & 0xF];
    dst[1] = GateHex[(value >> 8) & 0xF];
    dst[2] = GateHex[(value >> 4) & 0xF];
    dst[3] = GateHex[value & 0xF];
    return 4;
}

static ULONG GateAppendStr(PWCHAR dst, const WCHAR *src)
{
    ULONG n = 0;
    while (src[n] != 0) { dst[n] = src[n]; n++; }
    return n;
}

static ULONG GateAppendHex2(PWCHAR dst, UCHAR value)
{
    dst[0] = GateHex[(value >> 4) & 0xF];
    dst[1] = GateHex[value & 0xF];
    return 2;
}

/* Gercek USB hub'in urettigi sinif uyumlu kimlikler:
 * USB\Class_cc&SubClass_ss&Prot_pp ; USB\Class_cc&SubClass_ss ; USB\Class_cc
 * (Windows sinif suruculeri -- USBSTOR, hidusb, usbaudio ... -- bunlarla eslesir) */
static ULONG GateCompatClass(PWCHAR dst, UCHAR cls, UCHAR sub, UCHAR proto)
{
    ULONG n = 0;
    n += GateAppendStr(dst + n, L"USB\\Class_"); n += GateAppendHex2(dst + n, cls);
    n += GateAppendStr(dst + n, L"&SubClass_"); n += GateAppendHex2(dst + n, sub);
    n += GateAppendStr(dst + n, L"&Prot_"); n += GateAppendHex2(dst + n, proto);
    dst[n++] = 0;
    n += GateAppendStr(dst + n, L"USB\\Class_"); n += GateAppendHex2(dst + n, cls);
    n += GateAppendStr(dst + n, L"&SubClass_"); n += GateAppendHex2(dst + n, sub);
    dst[n++] = 0;
    n += GateAppendStr(dst + n, L"USB\\Class_"); n += GateAppendHex2(dst + n, cls);
    dst[n++] = 0;
    return n;
}

static ULONG GateParseHex4(const WCHAR *s)
{
    ULONG v = 0, i;
    for (i = 0; i < 4; i++) {
        WCHAR c = s[i];
        ULONG d;
        if (c >= L'0' && c <= L'9') { d = (ULONG)(c - L'0'); }
        else if ((c | 0x20) >= L'a' && (c | 0x20) <= L'f') { d = (ULONG)((c | 0x20) - L'a') + 10; }
        else { break; }
        v = (v << 4) | d;
    }
    return v;
}

static VOID GateBuildHardwareId(PWCHAR dst, USHORT vid, USHORT pid)
{
    ULONG n = 0;
    const WCHAR prefix[] = L"USB\VID_";
    const WCHAR mid[]    = L"&PID_";
    ULONG i;

    for (i = 0; prefix[i] != 0; i++) { dst[n++] = prefix[i]; }
    n += GateAppendHex4(dst + n, vid);
    for (i = 0; mid[i] != 0; i++) { dst[n++] = mid[i]; }
    n += GateAppendHex4(dst + n, pid);
    dst[n] = 0;
}

static VOID GateCopyFixed(PWCHAR dst, ULONG dstChars, const WCHAR *src)
{
    ULONG i = 0;
    if (src != NULL) {
        while (src[i] != 0 && i + 1 < dstChars) { dst[i] = src[i]; i++; }
    }
    dst[i] = 0;
}

/* ---- yardımcı ----------------------------------------------------------- */

static VOID GateComplete(PIRP Irp, NTSTATUS Status, ULONG_PTR Info)
{
    Irp->IoStatus.Status = Status;
    Irp->IoStatus.Information = Info;
    IoCompleteRequest(Irp, IO_NO_INCREMENT);
}

/* GET_DESCRIPTOR / diğer URB'ler */
static NTSTATUS GateAnswerUrb(PGATE_DEV Ext, PURB Urb)
{
    PUCHAR out = NULL;
    USHORT want, type;

    if (Urb == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    Urb->UrbHeader.Status = USBD_STATUS_SUCCESS;

    if (Urb->UrbHeader.Function != URB_FUNCTION_GET_DESCRIPTOR_FROM_DEVICE) {
        /* AŞAMA 3: tanımlayıcı dışındaki URB'ler başarılı sayılır */
        if (Urb->UrbHeader.Function == URB_FUNCTION_SELECT_CONFIGURATION ||
            Urb->UrbHeader.Function == URB_FUNCTION_SELECT_INTERFACE ||
            Urb->UrbHeader.Function == URB_FUNCTION_ABORT_PIPE   ||
            Urb->UrbHeader.Function == URB_FUNCTION_SYNC_RESET_PIPE_AND_CLEAR_STALL) {
            return STATUS_SUCCESS;
        }
        return STATUS_SUCCESS;
    }

    if (Urb->UrbControlTransfer.TransferBuffer != NULL) {
        out = (PUCHAR)Urb->UrbControlTransfer.TransferBuffer;
    } else if (Urb->UrbControlTransfer.TransferBufferMDL != NULL) {
        out = (PUCHAR)MmGetSystemAddressForMdlSafe(Urb->UrbControlTransfer.TransferBufferMDL,
                                                   NormalPagePriority | MdlMappingNoExecute);
    }
    if (out == NULL) {
        Urb->UrbHeader.Status = USBD_STATUS_INVALID_PARAMETER;
        return STATUS_INVALID_PARAMETER;
    }

    type = Urb->UrbControlTransfer.SetupPacket[3];
    /* GET_DESCRIPTOR_FROM_DEVICE URB'si _URB_CONTROL_DESCRIPTOR_REQUEST bicimindedir
       (UsbBuildGetDescriptorRequest). Bu bicimde SetupPacket alani YOKTUR; 0x50..0x57
       sadece karsilik: 0x52=Index, 0x53=DescriptorType, 0x54=LanguageId, 0x56=Reserved2(0).
       Istenen uzunluk 0x24'teki TransferBufferLength alanidir (iki bicimde de ayni ofset).
       Eski kod SetupPacket[6..7]'den okudugu icin want hep 0 cikiyordu → 9 baytlik
       config-header tamponuna 44 bayt kopyalaniyordu (tasra). */
    want = (USHORT)(Urb->UrbControlTransfer.TransferBufferLength & 0xFFFF);

    /* gercek cihaz descriptor blob'u (IOCTL_GATE_SET_DESC) varsa ondan cevapla */
    {
        PGATE_DEV f = Ext->Fdo;
        PGATE_PORT sl = (f != NULL && Ext->PortIndex < GATE_MAX_PORTS) ? &f->Ports[Ext->PortIndex] : NULL;
        if (sl != NULL && sl->DescLen >= 4) {
            USHORT dlen = *(USHORT *)sl->Desc;
            USHORT clen = *(USHORT *)(sl->Desc + 2);
            const UCHAR *blob = NULL;
            USHORT blen = 0;
            if (type == VHUB_DESC_DEVICE && dlen != 0 && (4u + dlen) <= sl->DescLen) {
                blob = sl->Desc + 4; blen = dlen;
            } else if (type == VHUB_DESC_CONFIG && clen != 0 && (4u + dlen + clen) <= sl->DescLen) {
                blob = sl->Desc + 4 + dlen; blen = clen;
            }
            if (blob != NULL) {
                if (want == 0 || want > blen) { want = blen; }
                RtlCopyMemory(out, blob, want);
                Urb->UrbControlTransfer.TransferBufferLength = want;
                return STATUS_SUCCESS;
            }
        }
    }

    if (type == VHUB_DESC_DEVICE) {
        VHUB_USB_DEVICE_DESCRIPTOR d;
        VhubBuildDeviceDescriptor(&d, Ext->Vid, Ext->Pid);
        d.bDeviceClass    = 0x00;         /* sınıf arayüzde → usbccgp */
        d.bDeviceSubClass = 0x00;
        d.bDeviceProtocol = 0x00;
        if (want == 0 || want > sizeof(d)) { want = (USHORT)sizeof(d); }
        RtlCopyMemory(out, &d, want);
        Urb->UrbControlTransfer.TransferBufferLength = want;
    } else if (type == VHUB_DESC_CONFIG) {
        VHUB_USB_CONFIG_SET c;
        VhubBuildConfigSet(&c);
        if (want == 0 || want > sizeof(c)) { want = (USHORT)sizeof(c); }
        RtlCopyMemory(out, &c, want);
        Urb->UrbControlTransfer.TransferBufferLength = want;
    } else if (type == 3) {
        /* string tanimlayicisi: blob sonundaki [idx][len][veri] tablosundan */
        static const UCHAR langid[4] = { 4, 3, 0x09, 0x04 };
        UCHAR idx = Urb->UrbControlTransfer.SetupPacket[2];
        const UCHAR *found = NULL;
        USHORT flen = 0;
        const UCHAR *table = NULL;
        ULONG tlen = 0;
        PGATE_DEV f2 = Ext->Fdo;
        PGATE_PORT sl2 = (f2 != NULL && Ext->PortIndex < GATE_MAX_PORTS) ? &f2->Ports[Ext->PortIndex] : NULL;
        if (sl2 != NULL && sl2->DescLen >= 4) {
            USHORT dl2 = *(USHORT *)sl2->Desc;
            USHORT cl2 = *(USHORT *)(sl2->Desc + 2);
            if ((ULONG)4 + dl2 + cl2 < sl2->DescLen) {
                table = sl2->Desc + 4 + dl2 + cl2;
                tlen = sl2->DescLen - (4u + dl2 + cl2);
            }
        }
        if (idx == 0) {
            found = langid; flen = 4;
        } else if (table != NULL) {
            ULONG o = 0;
            while (o + 2 <= tlen) {
                UCHAR si = table[o], sl = table[o + 1];
                if ((ULONG)o + 2 + sl > tlen || sl < 2) { break; }
                if (si == idx) { found = table + o + 2; flen = sl; break; }
                o += 2 + sl;
            }
        }
        if (found == NULL) {
            Urb->UrbHeader.Status = USBD_STATUS_STALL_PID;
            Urb->UrbControlTransfer.TransferBufferLength = 0;
        } else {
            USHORT n2 = want;
            if (n2 == 0 || n2 > flen) { n2 = flen; }
            RtlCopyMemory(out, found, n2);
            Urb->UrbControlTransfer.TransferBufferLength = n2;
        }
    } else {
        Urb->UrbHeader.Status = USBD_STATUS_STALL_PID;
        Urb->UrbControlTransfer.TransferBufferLength = 0;
    }
    return STATUS_SUCCESS;
}

/* ---- çocuk PDO: PnP ----------------------------------------------------- */

/* Tanimlayici blob'undan seri numarasi dizesi (iSerialNumber string'i, UTF-16LE).
   Softing EDIC/D-PDU API instance id'de "PID_xxxx\<seri>" kalibini arar. */
static BOOLEAN GatePdoSerialStr(PGATE_DEV Ext, WCHAR *out, ULONG outChars)
{
    PGATE_DEV f = Ext->Fdo;
    const UCHAR *b;
    ULONG blen, devLen, cfgLen, off, end;
    UCHAR iser;

    if (f == NULL || Ext->PortIndex >= GATE_MAX_PORTS) { return FALSE; }
    blen = f->Ports[Ext->PortIndex].DescLen;
    if (blen < 22) { return FALSE; }
    b = f->Ports[Ext->PortIndex].Desc;
    devLen = (ULONG)b[0] | ((ULONG)b[1] << 8);
    cfgLen = (ULONG)b[2] | ((ULONG)b[3] << 8);
    if (devLen < 18 || 4 + devLen > blen) { return FALSE; }
    iser = b[4 + 16];
    if (iser == 0) { return FALSE; }
    off = 4 + devLen + cfgLen;
    end = blen;
    while (off + 2 <= end) {
        UCHAR idx = b[off], l = b[off + 1];
        if (off + 2 + l > end) { break; }
        if (idx == iser && l >= 2) {
            ULONG k = 0, c;
            for (c = 0; c + 1 < l && k + 1 < outChars; c += 2) {
                WCHAR ch = (WCHAR)(b[off + 2 + c] | ((WCHAR)b[off + 2 + c + 1] << 8));
                if ((ch >= L'0' && ch <= L'9') || (ch >= L'A' && ch <= L'Z') ||
                    (ch >= L'a' && ch <= L'z') || ch == L'-' || ch == L'_') {
                    out[k++] = ch;
                }
            }
            out[k] = 0;
            return (k > 0);
        }
        off += 2 + l;
    }
    return FALSE;
}

static NTSTATUS GatePdoQueryId(PGATE_DEV Ext, PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    PCWSTR text = NULL;
    WCHAR digits[12];
    WCHAR hwid[64];
    UNICODE_STRING str;
    PVOID mem;
    ULONG len, i, n;

    switch (sp->Parameters.QueryId.IdType) {
    case BusQueryDeviceID: {
        /* Gercek USB cihazi gibi: DeviceID = USB\VID_xxxx&PID_yyyy, InstanceID = seri no
           -> tam instance "USB\VID_xxxx&PID_yyyy\<seri>" (Softing EDIC/D-PDU API bu kalibi arar). */
        PWCHAR p;
        mem = ExAllocatePool2(POOL_FLAG_PAGED, 64 * sizeof(WCHAR), GTAG);
        if (mem == NULL) { return STATUS_INSUFFICIENT_RESOURCES; }
        RtlZeroMemory(mem, 64 * sizeof(WCHAR));
        p = (PWCHAR)mem;
        n = 0;
        n += GateAppendStr(p + n, L"USB\\VID_"); n += GateAppendHex4(p + n, Ext->Vid);
        n += GateAppendStr(p + n, L"&PID_"); n += GateAppendHex4(p + n, Ext->Pid);
        p[n] = 0;
        Irp->IoStatus.Information = (ULONG_PTR)mem;
        return STATUS_SUCCESS;
    }
    case BusQueryHardwareIDs: {
        /* Gercek cihazin kimligi: sinif surucusu (or. FTDI) baglanabilsin diye
         * USB\VID_xxxx&PID_yyyy en onde; ardindan kendi numaralandiricimiz. */
        PWCHAR p;
        USHORT cls = 0, sub = 0, proto = 0;
        PGATE_DEV f = Ext->Fdo;
        if (f != NULL && Ext->PortIndex < GATE_MAX_PORTS && f->Ports[Ext->PortIndex].DescLen >= 22) {
            const UCHAR *d = f->Ports[Ext->PortIndex].Desc + 4;   /* blob: 4 bayt baslik + dev desc */
            cls = d[4]; sub = d[5]; proto = d[6];
        }
        mem = ExAllocatePool2(POOL_FLAG_PAGED, 320 * sizeof(WCHAR), GTAG);
        if (mem == NULL) { return STATUS_INSUFFICIENT_RESOURCES; }
        RtlZeroMemory(mem, 320 * sizeof(WCHAR));
        p = (PWCHAR)mem;
        n = 0;
        n += GateAppendStr(p + n, L"USB\\VID_"); n += GateAppendHex4(p + n, Ext->Vid);
        n += GateAppendStr(p + n, L"&PID_"); n += GateAppendHex4(p + n, Ext->Pid);
        p[n++] = 0;
        (void)cls; (void)sub; (void)proto;
        p[n++] = 0;
        Irp->IoStatus.Information = (ULONG_PTR)mem;
        return STATUS_SUCCESS;
    }
    case BusQueryCompatibleIDs: {
        /* Gercek USB hub gibi sinif uyumlu kimlikler uret (HWID eslesmezse Windows
         * sinif surucusunu bunlarla secer; or. kart okuyucu -> USB\Class_08&SubClass_06&Prot_50 -> USBSTOR) */
        PWCHAR p;
        ULONG cap = 768;
        PGATE_DEV f = Ext->Fdo;
        mem = ExAllocatePool2(POOL_FLAG_PAGED, cap * sizeof(WCHAR), GTAG);
        if (mem == NULL) { return STATUS_INSUFFICIENT_RESOURCES; }
        RtlZeroMemory(mem, cap * sizeof(WCHAR));
        p = (PWCHAR)mem;
        n = 0;
        if (f != NULL && Ext->PortIndex < GATE_MAX_PORTS && f->Ports[Ext->PortIndex].DescLen >= 4 + 18) {
            PGATE_PORT sl = &f->Ports[Ext->PortIndex];
            USHORT dlen = (USHORT)(sl->Desc[0] | ((USHORT)sl->Desc[1] << 8));
            USHORT clen = (USHORT)(sl->Desc[2] | ((USHORT)sl->Desc[3] << 8));
            const UCHAR *dev = sl->Desc + 4;
            if ((ULONG)4 + dlen > sl->DescLen) { dlen = 18; clen = 0; }
            else if ((ULONG)4 + dlen + clen > sl->DescLen) { clen = (USHORT)(sl->DescLen - 4 - dlen); }
            if (dlen >= 18 && dev[4] != 0 && (n + 64) < cap) {
                n += GateCompatClass(p + n, dev[4], dev[5], dev[6]);
            }
            {
                const UCHAR *cfg = sl->Desc + 4 + dlen;
                ULONG off = 0;
                while (off + 2 <= clen) {
                    UCHAR bl = cfg[off], bt = cfg[off + 1];
                    if (bl < 2 || off + bl > clen) { break; }
                    if (bt == 4 && bl >= 9 && (n + 96) < cap) {
                        n += GateCompatClass(p + n, cfg[off + 5], cfg[off + 6], cfg[off + 7]);
                    }
                    off += bl;
                }
            }
        }
        if (n == 0) {
            n = GateAppendStr(p, L"*UsbGateDevice"); p[n++] = 0;
        }
        p[n++] = 0;
        Irp->IoStatus.Information = (ULONG_PTR)mem;
        return STATUS_SUCCESS;
    }
    case BusQueryInstanceID: {
        WCHAR ser[64];
        if (!GatePdoSerialStr(Ext, ser, 64)) {
            ULONG v = Ext->PortIndex + 1;   /* 1 tabanli (seri yoksa) */
            n = 0;
            while (v > 0 && n < 11) { digits[n++] = (WCHAR)(L'0' + (v % 10)); v /= 10; }
            for (i = 0; i < n / 2; i++) { WCHAR t = digits[i]; digits[i] = digits[n-1-i]; digits[n-1-i] = t; }
            digits[n] = 0;
            RtlCopyMemory(ser, digits, (n + 1) * sizeof(WCHAR));
        }
        RtlInitUnicodeString(&str, ser);
        mem = ExAllocatePool2(POOL_FLAG_PAGED, str.MaximumLength + sizeof(WCHAR), GTAG);
        if (mem == NULL) { return STATUS_INSUFFICIENT_RESOURCES; }
        RtlCopyMemory(mem, str.Buffer, str.MaximumLength);
        *((WCHAR *)((PUCHAR)mem + str.MaximumLength)) = 0;
        Irp->IoStatus.Information = (ULONG_PTR)mem;
        return STATUS_SUCCESS;
    }
    default:
        return STATUS_NOT_SUPPORTED;
    }

    len = 0; while (text[len] != 0) { len++; }
    mem = ExAllocatePool2(POOL_FLAG_PAGED, (len + 2) * sizeof(WCHAR), GTAG);
    if (mem == NULL) { return STATUS_INSUFFICIENT_RESOURCES; }
    RtlZeroMemory(mem, (len + 2) * sizeof(WCHAR));
    RtlCopyMemory(mem, text, len * sizeof(WCHAR));
    (void)hwid;
    Irp->IoStatus.Information = (ULONG_PTR)mem;
    return STATUS_SUCCESS;
}

/* ---- USBDI (USB_BUS_INTERFACE_USBDI_GUID) -------------------------------
 * usbccgp / sınıf sürücüleri PDO'da IRP_MN_QUERY_INTERFACE ile bu arayüzü ister.
 * Verilmezse sürücü STATUS_INVALID_PARAMETER (0xC000000D / 0xC0000030) ile düşer.
 */
static const GUID GateUsbdiGuid = { 0xb1a96a13, 0x3de0, 0x4574, { 0x9b, 0x01, 0xc0, 0x8f, 0xea, 0xb3, 0x18, 0xd6 } };

static VOID GateUsbdiReference(PVOID Context) { UNREFERENCED_PARAMETER(Context); }
static VOID GateUsbdiDereference(PVOID Context) { UNREFERENCED_PARAMETER(Context); }

static NTSTATUS USB_BUSIFFN GateUsbdiGetVersion(PVOID BusContext,
                                                PUSBD_VERSION_INFORMATION Info,
                                                PULONG HcdCapabilities)
{
    UNREFERENCED_PARAMETER(BusContext);
    if (Info != NULL) {
        Info->USBDI_Version = 0x00000600;
        Info->Supported_USB_Version = 0x00000200;   /* USB 2.0 */
    }
    if (HcdCapabilities != NULL) {
        *HcdCapabilities = 0;
    }
    return STATUS_SUCCESS;
}

static NTSTATUS USB_BUSIFFN GateUsbdiQueryBusTime(PVOID BusContext, PULONG Frame)
{
    static LONG fake;
    UNREFERENCED_PARAMETER(BusContext);
    if (Frame == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    *Frame = (ULONG)InterlockedIncrement(&fake);
    return STATUS_SUCCESS;
}

static NTSTATUS USB_BUSIFFN GateUsbdiQueryBusTimeEx(PVOID BusContext, PULONG HsFrame)
{
    NTSTATUS st;
    if (HsFrame == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    st = GateUsbdiQueryBusTime(BusContext, HsFrame);
    if (NT_SUCCESS(st)) {
        *HsFrame <<= 3;
    }
    return st;
}

static NTSTATUS USB_BUSIFFN GateUsbdiSubmitIsoOutUrb(PVOID BusContext, PURB Urb)
{
    UNREFERENCED_PARAMETER(BusContext);
    UNREFERENCED_PARAMETER(Urb);
    return STATUS_NOT_SUPPORTED;
}

static NTSTATUS USB_BUSIFFN GateUsbdiQueryBusInformation(PVOID BusContext, ULONG Level,
                                                         PVOID Buf, PULONG BufLen,
                                                         PULONG Actual)
{
    UNREFERENCED_PARAMETER(BusContext);
    if (BufLen == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    if (Level == 0) {
        if (Buf == NULL || *BufLen < sizeof(USB_BUS_INFORMATION_LEVEL_0)) {
            *BufLen = sizeof(USB_BUS_INFORMATION_LEVEL_0);
            return STATUS_BUFFER_TOO_SMALL;
        }
        ((PUSB_BUS_INFORMATION_LEVEL_0)Buf)->TotalBandwidth = 480000000;
        ((PUSB_BUS_INFORMATION_LEVEL_0)Buf)->ConsumedBandwidth = 0;
        *BufLen = sizeof(USB_BUS_INFORMATION_LEVEL_0);
        if (Actual != NULL) { *Actual = sizeof(USB_BUS_INFORMATION_LEVEL_0); }
        return STATUS_SUCCESS;
    }
    return STATUS_UNSUCCESSFUL;
}

static BOOLEAN USB_BUSIFFN GateUsbdiIsDeviceHighSpeed(PVOID BusContext)
{
    UNREFERENCED_PARAMETER(BusContext);
    return TRUE;
}

static NTSTATUS USB_BUSIFFN GateUsbdiEnumLogEntry(PVOID BusContext, ULONG a, ULONG b, ULONG c, ULONG d)
{
    UNREFERENCED_PARAMETER(BusContext); UNREFERENCED_PARAMETER(a);
    UNREFERENCED_PARAMETER(b); UNREFERENCED_PARAMETER(c); UNREFERENCED_PARAMETER(d);
    return STATUS_SUCCESS;
}

static NTSTATUS USB_BUSIFFN GateUsbdiQueryControllerType(PVOID BusContext, PULONG Flags,
                                                         PUSHORT PciVid, PUSHORT PciDid,
                                                         PUCHAR PciClass, PUCHAR PciSub,
                                                         PUCHAR PciRev, PUCHAR PciProgIf)
{
    UNREFERENCED_PARAMETER(BusContext);
    if (Flags != NULL) { *Flags = 0; }
    if (PciVid != NULL) { *PciVid = 0; }
    if (PciDid != NULL) { *PciDid = 0; }
    if (PciClass != NULL) { *PciClass = 0; }
    if (PciSub != NULL) { *PciSub = 0; }
    if (PciRev != NULL) { *PciRev = 0; }
    if (PciProgIf != NULL) { *PciProgIf = 0; }
    return STATUS_SUCCESS;
}

static NTSTATUS GatePdoQueryUsbdi(PGATE_DEV Ext, PIO_STACK_LOCATION sp)
{
    PUSB_BUS_INTERFACE_USBDI_V3 v3 = (PUSB_BUS_INTERFACE_USBDI_V3)sp->Parameters.QueryInterface.Interface;
    const ULONG req = sp->Parameters.QueryInterface.Size;
    const ULONG v1sz = (ULONG)sizeof(USB_BUS_INTERFACE_USBDI_V1);
    const ULONG v2sz = (ULONG)sizeof(USB_BUS_INTERFACE_USBDI_V2);
    const ULONG v3sz = (ULONG)sizeof(USB_BUS_INTERFACE_USBDI_V3);

    if (v3 == NULL || req < v1sz) {
        return STATUS_BUFFER_TOO_SMALL;
    }
    RtlZeroMemory(v3, req);
    v3->BusContext = Ext;
    v3->InterfaceReference = GateUsbdiReference;
    v3->InterfaceDereference = GateUsbdiDereference;
    v3->GetUSBDIVersion = GateUsbdiGetVersion;
    v3->QueryBusTime = GateUsbdiQueryBusTime;
    v3->SubmitIsoOutUrb = GateUsbdiSubmitIsoOutUrb;
    v3->QueryBusInformation = GateUsbdiQueryBusInformation;
    v3->IsDeviceHighSpeed = GateUsbdiIsDeviceHighSpeed;

    if (req >= v3sz) {
        v3->EnumLogEntry = GateUsbdiEnumLogEntry;
        v3->QueryBusTimeEx = GateUsbdiQueryBusTimeEx;
        v3->QueryControllerType = GateUsbdiQueryControllerType;
        v3->Size = (USHORT)v3sz;
        v3->Version = USB_BUSIF_USBDI_VERSION_3;
    } else if (req >= v2sz) {
        v3->EnumLogEntry = GateUsbdiEnumLogEntry;
        v3->Size = (USHORT)v2sz;
        v3->Version = USB_BUSIF_USBDI_VERSION_2;
    } else {
        v3->Size = (USHORT)v1sz;
        v3->Version = USB_BUSIF_USBDI_VERSION_1;
    }
    return STATUS_SUCCESS;
}

/* Bir sanal portun bekleyen URB'lerini iptal eder: hem IRP kuyruğundaki hem de
 * kullanıcı moduna verilmiş (WAIT edilmiş) URB'ler. Port kaldırılırken çağrılır;
 * yoksa sahipsiz IRP'ler (ve slotlar) kalır, PDO silinince erişim ihlali olur. */
/* Bir URB IRP'sinden URB isaretcisi: Parameters.Others.Argument1 (usb.h URB_FROM_IRP),
   bos ise Type3InputBuffer. */
static PURB GateUrbFromIrp(PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    PURB u = (PURB)sp->Parameters.Others.Argument1;
    if (u == NULL) { u = (PURB)sp->Parameters.DeviceIoControl.Type3InputBuffer; }
    return u;
}

/* Yapısal kontrol URB'leri (vendor/class/status/feature): hepsi 136 baytlik ayni duzen —
   TransferBufferLength@36, TransferBuffer@40 (kontrol transferiyle ayni ofsetler).
   Setup paketini kurar; tanimadigi fonksiyon icin FALSE. */
static BOOLEAN GateUrbIsFeature(USHORT fn)
{
    return (fn >= URB_FUNCTION_SET_FEATURE_TO_DEVICE && fn <= URB_FUNCTION_CLEAR_FEATURE_TO_ENDPOINT) ||
           fn == URB_FUNCTION_CLEAR_FEATURE_TO_OTHER || fn == URB_FUNCTION_SET_FEATURE_TO_OTHER;
}

static BOOLEAN GateUrbCtlSetup(PURB u, UCHAR s[8])
{
    USHORT fn = u->UrbHeader.Function;
    RtlZeroMemory(s, 8);

    switch (fn) {
    case URB_FUNCTION_VENDOR_DEVICE:
    case URB_FUNCTION_VENDOR_INTERFACE:
    case URB_FUNCTION_VENDOR_ENDPOINT:
    case URB_FUNCTION_VENDOR_OTHER:
    case URB_FUNCTION_CLASS_DEVICE:
    case URB_FUNCTION_CLASS_INTERFACE:
    case URB_FUNCTION_CLASS_ENDPOINT:
    case URB_FUNCTION_CLASS_OTHER: {
        UCHAR typ, rcpt;
        switch (fn) {
        case URB_FUNCTION_VENDOR_DEVICE:    typ = 0x40; rcpt = 0; break;
        case URB_FUNCTION_VENDOR_INTERFACE: typ = 0x40; rcpt = 1; break;
        case URB_FUNCTION_VENDOR_ENDPOINT:  typ = 0x40; rcpt = 2; break;
        case URB_FUNCTION_VENDOR_OTHER:     typ = 0x40; rcpt = 3; break;
        case URB_FUNCTION_CLASS_DEVICE:     typ = 0x20; rcpt = 0; break;
        case URB_FUNCTION_CLASS_INTERFACE:  typ = 0x20; rcpt = 1; break;
        case URB_FUNCTION_CLASS_ENDPOINT:   typ = 0x20; rcpt = 2; break;
        default:                            typ = 0x20; rcpt = 3; break;
        }
        s[0] = (UCHAR)(typ | rcpt |
                ((u->UrbControlVendorClassRequest.TransferFlags & USBD_TRANSFER_DIRECTION_IN) ? 0x80u : 0u));
        s[1] = u->UrbControlVendorClassRequest.Request;
        s[2] = (UCHAR)(u->UrbControlVendorClassRequest.Value & 0xFF);
        s[3] = (UCHAR)(u->UrbControlVendorClassRequest.Value >> 8);
        s[4] = (UCHAR)(u->UrbControlVendorClassRequest.Index & 0xFF);
        s[5] = (UCHAR)(u->UrbControlVendorClassRequest.Index >> 8);
        {
            ULONG l = u->UrbControlVendorClassRequest.TransferBufferLength;
            s[6] = (UCHAR)(l & 0xFF);
            s[7] = (UCHAR)(l >> 8);
        }
        return TRUE;
    }
    case URB_FUNCTION_GET_STATUS_FROM_DEVICE:
    case URB_FUNCTION_GET_STATUS_FROM_INTERFACE:
    case URB_FUNCTION_GET_STATUS_FROM_ENDPOINT:
    case URB_FUNCTION_GET_STATUS_FROM_OTHER: {
        UCHAR rcpt = (fn == URB_FUNCTION_GET_STATUS_FROM_DEVICE) ? 0 :
                     (fn == URB_FUNCTION_GET_STATUS_FROM_INTERFACE) ? 1 :
                     (fn == URB_FUNCTION_GET_STATUS_FROM_ENDPOINT) ? 2 : 3;
        USHORT idx = u->UrbControlGetStatusRequest.Index;
        s[0] = (UCHAR)(0x80u | rcpt);
        s[4] = (UCHAR)(idx & 0xFF);
        s[5] = (UCHAR)(idx >> 8);
        s[6] = 0x02;
        s[7] = 0x00;
        return TRUE;
    }
    case URB_FUNCTION_SET_FEATURE_TO_DEVICE:
    case URB_FUNCTION_SET_FEATURE_TO_INTERFACE:
    case URB_FUNCTION_SET_FEATURE_TO_ENDPOINT:
    case URB_FUNCTION_SET_FEATURE_TO_OTHER:
    case URB_FUNCTION_CLEAR_FEATURE_TO_DEVICE:
    case URB_FUNCTION_CLEAR_FEATURE_TO_INTERFACE:
    case URB_FUNCTION_CLEAR_FEATURE_TO_ENDPOINT:
    case URB_FUNCTION_CLEAR_FEATURE_TO_OTHER: {
        UCHAR rcpt, brq;
        USHORT feat = u->UrbControlFeatureRequest.FeatureSelector;
        USHORT idx = u->UrbControlFeatureRequest.Index;
        switch (fn) {
        case URB_FUNCTION_SET_FEATURE_TO_DEVICE:      rcpt = 0; brq = 0x03; break;
        case URB_FUNCTION_SET_FEATURE_TO_INTERFACE:   rcpt = 1; brq = 0x03; break;
        case URB_FUNCTION_SET_FEATURE_TO_ENDPOINT:    rcpt = 2; brq = 0x03; break;
        case URB_FUNCTION_SET_FEATURE_TO_OTHER:       rcpt = 3; brq = 0x03; break;
        case URB_FUNCTION_CLEAR_FEATURE_TO_DEVICE:    rcpt = 0; brq = 0x01; break;
        case URB_FUNCTION_CLEAR_FEATURE_TO_INTERFACE: rcpt = 1; brq = 0x01; break;
        case URB_FUNCTION_CLEAR_FEATURE_TO_ENDPOINT:  rcpt = 2; brq = 0x01; break;
        default:                                      rcpt = 3; brq = 0x01; break;
        }
        s[0] = rcpt;                    /* standart, host->device */
        s[1] = brq;
        s[2] = (UCHAR)(feat & 0xFF);
        s[3] = (UCHAR)(feat >> 8);
        s[4] = (UCHAR)(idx & 0xFF);
        s[5] = (UCHAR)(idx >> 8);
        return TRUE;
    }
    default:
        return FALSE;
    }
}

static VOID GatePurgePortUrbs(PGATE_DEV Fdo, ULONG idx)
{
    LIST_ENTRY keep;
    KSPIN_LOCK keepLock;
    PLIST_ENTRY e;
    PIRP urbp;
    PIO_STACK_LOCATION sp;
    PURB u;
    ULONG i;

    InitializeListHead(&keep);
    KeInitializeSpinLock(&keepLock);

    for (;;) {
        e = ExInterlockedRemoveHeadList(&Fdo->UrbHead, &Fdo->UrbLock);
        if (e == NULL) { break; }
        urbp = CONTAINING_RECORD(e, IRP, Tail.Overlay.ListEntry);
        sp = IoGetCurrentIrpStackLocation(urbp);
        if (sp->DeviceObject != NULL) {
            PGATE_DEV pe = (PGATE_DEV)sp->DeviceObject->DeviceExtension;
            if (pe != NULL && pe->Sig == SIG_PDO && pe->PortIndex == idx) {
                u = (PURB)sp->Parameters.Others.Argument1; if (u == NULL) { u = (PURB)sp->Parameters.DeviceIoControl.Type3InputBuffer; }
                if (u != NULL) { u->UrbHeader.Status = USBD_STATUS_CANCELED; }
                GateComplete(urbp, STATUS_CANCELLED, 0);
                continue;
            }
        }
        ExInterlockedInsertTailList(&keep, e, &keepLock);
    }
    while ((e = ExInterlockedRemoveHeadList(&keep, &keepLock)) != NULL) {
        ExInterlockedInsertTailList(&Fdo->UrbHead, e, &Fdo->UrbLock);
    }

    for (i = 0; i < GATE_URB_SLOTS; i++) {
        if (Fdo->UrbSlots[i] == NULL) { continue; }
        urbp = (PIRP)Fdo->UrbSlots[i];
        sp = IoGetCurrentIrpStackLocation(urbp);
        if (sp->DeviceObject != NULL) {
            PGATE_DEV pe = (PGATE_DEV)sp->DeviceObject->DeviceExtension;
            if (pe != NULL && pe->Sig == SIG_PDO && pe->PortIndex == idx) {
                u = (PURB)sp->Parameters.Others.Argument1; if (u == NULL) { u = (PURB)sp->Parameters.DeviceIoControl.Type3InputBuffer; }
                if (u != NULL) { u->UrbHeader.Status = USBD_STATUS_CANCELED; }
                Fdo->UrbSlots[i] = NULL;
                GateComplete(urbp, STATUS_CANCELLED, 0);
            }
        }
    }

    /* kuyruğa bu arada eklenmiş olabilecek aynı port URB'leri için ikinci tur */
    for (;;) {
        BOOLEAN any = FALSE;
        for (;;) {
            e = ExInterlockedRemoveHeadList(&Fdo->UrbHead, &Fdo->UrbLock);
            if (e == NULL) { break; }
            urbp = CONTAINING_RECORD(e, IRP, Tail.Overlay.ListEntry);
            sp = IoGetCurrentIrpStackLocation(urbp);
            if (sp->DeviceObject != NULL) {
                PGATE_DEV pe = (PGATE_DEV)sp->DeviceObject->DeviceExtension;
                if (pe != NULL && pe->Sig == SIG_PDO && pe->PortIndex == idx) {
                    u = (PURB)sp->Parameters.Others.Argument1; if (u == NULL) { u = (PURB)sp->Parameters.DeviceIoControl.Type3InputBuffer; }
                    if (u != NULL) { u->UrbHeader.Status = USBD_STATUS_CANCELED; }
                    GateComplete(urbp, STATUS_CANCELLED, 0);
                    any = TRUE;
                    continue;
                }
            }
            ExInterlockedInsertTailList(&keep, e, &keepLock);
        }
        while ((e = ExInterlockedRemoveHeadList(&keep, &keepLock)) != NULL) {
            ExInterlockedInsertTailList(&Fdo->UrbHead, e, &Fdo->UrbLock);
        }
        if (!any) { break; }
    }
}

static NTSTATUS GatePdoPnp(PGATE_DEV Ext, PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    NTSTATUS status = STATUS_SUCCESS;
    ULONG_PTR info = 0;

    if (Ext->Fdo != NULL) {
        PGATE_DEV f = Ext->Fdo;
        f->Dbg[2]++;
        if (sp->MinorFunction < 32) { f->Dbg[0] |= (1UL << sp->MinorFunction); }
        f->Dbg[7] = (ULONG)sp->MinorFunction;
    }

    switch (sp->MinorFunction) {
    case IRP_MN_START_DEVICE: {
        /* Gercek USB PDO'lari gibi GUID_DEVINTERFACE_USB_DEVICE kaydet: USB istemcileri
           (D-PDU API, libusb, WinUSB secimi vb.) sanal cihazi USB aygiti olarak listeler. */
        if (!Ext->UsbIfOk) {
            UNICODE_STRING ifn;
            RtlZeroMemory(&ifn, sizeof(ifn));
            if (NT_SUCCESS(IoRegisterDeviceInterface(Ext->Self, &GATE_USB_DEVICE_GUID, NULL, &ifn))) {
                Ext->UsbIf = ifn;
                Ext->UsbIfOk = TRUE;
                IoSetDeviceInterfaceState(&Ext->UsbIf, TRUE);
            }
        }
        status = STATUS_SUCCESS;
        break;
    }

    case IRP_MN_QUERY_ID:
        if (Ext->Fdo != NULL) {
            ULONG t = (ULONG)sp->Parameters.QueryId.IdType;
            Ext->Fdo->Dbg[4] |= (1UL << (t & 31));
            Ext->Fdo->Dbg[5] = t;
        }
        status = GatePdoQueryId(Ext, Irp);
        info = Irp->IoStatus.Information;
        break;

    case IRP_MN_QUERY_CAPABILITIES: {
        /* UNG vuhub FUN_1cce8 ile ayni: Flags -> Removable|UniqueID|SilentInstall|SurpriseRemovalOK,
         * DeviceState: calisma D0, uyku durumlari D3, Address/UINumber = 0xFFFFFFFF / port. */
        PDEVICE_CAPABILITIES caps = sp->Parameters.DeviceCapabilities.Capabilities;
        if (caps != NULL && caps->Size >= sizeof(DEVICE_CAPABILITIES)) {
            caps->DeviceD1 = 0; caps->DeviceD2 = 0;
            caps->LockSupported = 0; caps->EjectSupported = 0;
            caps->Removable = 1; caps->DockDevice = 0;
            caps->UniqueID = 1; caps->SilentInstall = 1;
            caps->RawDeviceOK = 0; caps->SurpriseRemovalOK = 1;
            caps->WakeFromD0 = 0; caps->WakeFromD1 = 0; caps->WakeFromD2 = 0; caps->WakeFromD3 = 0;
            caps->Address = 0xFFFFFFFF;
            caps->UINumber = Ext->PortIndex + 1;
            caps->DeviceState[PowerSystemWorking] = PowerDeviceD0;
            caps->DeviceState[PowerSystemSleeping1] = PowerDeviceD0;
            caps->DeviceState[PowerSystemSleeping2] = PowerDeviceD3;
            caps->DeviceState[PowerSystemSleeping3] = PowerDeviceD3;
            caps->DeviceState[PowerSystemHibernate] = PowerDeviceD3;
            caps->DeviceState[PowerSystemShutdown] = PowerDeviceD3;
            caps->SystemWake = PowerSystemUnspecified;
            caps->DeviceWake = PowerDeviceUnspecified;
            caps->D1Latency = 0; caps->D2Latency = 0; caps->D3Latency = 0;
        }
        break;
    }

    case IRP_MN_QUERY_DEVICE_TEXT:
        status = STATUS_SUCCESS;      /* metin yok: Information = 0 */
        break;

    case IRP_MN_QUERY_RESOURCES:
    case IRP_MN_QUERY_RESOURCE_REQUIREMENTS:
        status = STATUS_SUCCESS;      /* kaynak listesi yok: Information = 0 */
        break;

    case IRP_MN_QUERY_BUS_INFORMATION: {
        if (Ext->Fdo != NULL) { Ext->Fdo->Dbg[3]++; }
        /* ZORUNLU: PnP bu IRP'nin Information'inda PNP_BUS_INFORMATION bekler.
         * CEVAPLAMAZSAK PnpQueryBusInformation -> PnpBusTypeGuidGetIndex -> RtlCompareMemory AV (0x1000007E). */
        static const GUID GateBusTypeUsb = { 0x9d7debbc, 0xc85d, 0x11d1, { 0x9e, 0xb4, 0x00, 0x60, 0x08, 0xc3, 0xa1, 0x9a } };
        PPNP_BUS_INFORMATION bi = (PPNP_BUS_INFORMATION)ExAllocatePool2(POOL_FLAG_PAGED, sizeof(PNP_BUS_INFORMATION), GTAG);
        if (bi == NULL) { status = STATUS_INSUFFICIENT_RESOURCES; break; }
        bi->BusTypeGuid = GateBusTypeUsb;
        bi->LegacyBusType = PNPBus;
        bi->BusNumber = 0;
        info = (ULONG_PTR)bi;
        status = STATUS_SUCCESS;
        break;
    }

    case IRP_MN_QUERY_PNP_DEVICE_STATE:
        status = STATUS_SUCCESS;   /* ek PnP durumu yok */
        break;

    case IRP_MN_REMOVE_DEVICE: {
        PGATE_DEV f = Ext->Fdo;
        ULONG pidx = Ext->PortIndex;
        BOOLEAN mine = (f != NULL && pidx < GATE_MAX_PORTS && f->Ports[pidx].Pdo == Ext->Self);
        BOOLEAN omitted = (f != NULL && pidx < GATE_MAX_PORTS && !f->Ports[pidx].Present);
        if (Ext->UsbIfOk) {
            IoSetDeviceInterfaceState(&Ext->UsbIf, FALSE);
            RtlFreeUnicodeString(&Ext->UsbIf);
            Ext->UsbIfOk = FALSE;
        }
        if (f != NULL) { GatePurgePortUrbs(f, pidx); }
        if (mine && omitted) {
            /* yolcu: port BusRelations'tan cikarildi -> PDO yu biz siliyoruz (MS doktrini) */
            f->Ports[pidx].Pdo = NULL;
            GateComplete(Irp, STATUS_SUCCESS, 0);
            IoDeleteDevice(Ext->Self);
        } else {
            /* cihaz hala bizim listemizde (devre disi birakma / basarisiz baslatma temizligi):
             * PDO korunur ve BusRelations'ta raporlanmaya devam eder; ikinci bir REMOVE_DEVICE
             * geldiginde (port kaldirildiginda) silinir. Cift IoDeleteDevice, IoDeleteDevice
             * icinde DriverObject cihaz listesini bozup 0xA'ya goturuyordu. */
            GateComplete(Irp, STATUS_SUCCESS, 0);
        }
        return STATUS_SUCCESS;
    }

    case IRP_MN_QUERY_REMOVE_DEVICE:
    case IRP_MN_CANCEL_REMOVE_DEVICE:
    case IRP_MN_SURPRISE_REMOVAL:
    case IRP_MN_QUERY_STOP_DEVICE:
    case IRP_MN_STOP_DEVICE:
    case IRP_MN_CANCEL_STOP_DEVICE:
        status = STATUS_SUCCESS;
        break;

    case IRP_MN_QUERY_DEVICE_RELATIONS: {
        if (Ext->Fdo != NULL) { Ext->Fdo->Dbg[20]++; Ext->Fdo->Dbg[21] = (ULONG)sp->Parameters.QueryDeviceRelations.Type; }
        /* PDO: TargetDeviceRelation zorunlu (PnP devnode->PDO eslesmesini bununla cozer). */
        if (sp->Parameters.QueryDeviceRelations.Type == TargetDeviceRelation) {
            PDEVICE_RELATIONS rel = (PDEVICE_RELATIONS)ExAllocatePool2(
                POOL_FLAG_PAGED, sizeof(DEVICE_RELATIONS), GTAG);
            if (rel == NULL) { status = STATUS_INSUFFICIENT_RESOURCES; break; }
            ObReferenceObject(Ext->Self);
            rel->Count = 1;
            rel->Objects[0] = Ext->Self;
            info = (ULONG_PTR)rel;
            status = STATUS_SUCCESS;
        } else if (sp->Parameters.QueryDeviceRelations.Type == BusRelations) {
            /* USTTEKI islev surucusu (usbstor) BusRelations'i ISLEYIP IRP'yi bize
               forward eder ve kendi cocuk listesini IoStatus.Information'a yazar
               (usbstor!USBSTOR_FdoQueryDeviceRelations: listeyi kurar, sonra
               IofCallDriver ile asagi yollar). Biz PDO olarak bos liste donup
               Information'i ezersek o liste KAYBOLUR → PnP USBSTOR\Disk... cocuk
               PDO'sunu hic gormez. Information zaten doluysa DOKUNMA. */
            if (Irp->IoStatus.Information != 0) {
                info = Irp->IoStatus.Information;
                status = STATUS_SUCCESS;
                break;
            }
            /* cocugu olmayan bir PDO: bos liste (UNG FUN_1d7bc ile ayni sozlesme) */
            PDEVICE_RELATIONS rel = (PDEVICE_RELATIONS)ExAllocatePool2(
                POOL_FLAG_PAGED, sizeof(DEVICE_RELATIONS), GTAG);
            if (rel == NULL) { status = STATUS_INSUFFICIENT_RESOURCES; break; }
            rel->Count = 0;
            info = (ULONG_PTR)rel;
            status = STATUS_SUCCESS;
        } else {
            status = STATUS_NOT_SUPPORTED;
        }
        break;
    }

    case IRP_MN_QUERY_INTERFACE: {
        /* AŞAMA 4: USBDI arayüzü */
        if (Ext->Fdo != NULL) { Ext->Fdo->Dbg[5]++; }
        const GUID *g = sp->Parameters.QueryInterface.InterfaceType;
        if (g != NULL && IsEqualGUID(g, &GateUsbdiGuid)) {
            status = GatePdoQueryUsbdi(Ext, sp);
        } else {
            status = STATUS_NOT_SUPPORTED;
        }
        break;
    }

    default:
        /* UNG deseni (FUN_1c750): tanimadigimiz minorlarda (0x19 DEVICE_ENUMERATED vb.)
         * mevcut IoStatus.Status korunur (= SUCCESS), Information 0 kalir. */
        status = STATUS_SUCCESS;
        break;
    }

    if (Ext->Fdo != NULL) { Ext->Fdo->Dbg[6] = (ULONG)status; }
    GateComplete(Irp, status, info);
    return status;
}

/* ---- sanal PDO: SELECT_CONFIGURATION / SELECT_INTERFACE ------------------
 * Sınıf sürücüsü URB ile gelir. Biz uç nokta bilgilerini saklı tanımlayıcı
 * blob'undan (gerekirse) tamamlar, sahte pipe handle atarız:
 *     PipeHandle = (USBD_PIPE_HANDLE)(0x100 | EndpointAddress)
 * Kanalda uç nokta adresi bu handle'dan geri okunur.
 */
static PUSB_ENDPOINT_DESCRIPTOR GateFindEndpoint(PGATE_DEV Ext, USHORT ifaceNum, USHORT alt,
                                                 UCHAR epAddr, USHORT j)
{
    PGATE_DEV f = Ext->Fdo;
    PGATE_PORT slot;
    USHORT dlen, clen, off, end;
    const UCHAR *blob;
    BOOLEAN inIfc = FALSE;
    USHORT idx = 0;

    if (f == NULL || Ext->PortIndex >= GATE_MAX_PORTS) { return NULL; }
    slot = &f->Ports[Ext->PortIndex];
    if (slot->DescLen < 4) { return NULL; }
    dlen = *(USHORT *)slot->Desc;
    clen = *(USHORT *)(slot->Desc + 2);
    if ((ULONG)4 + dlen + clen > slot->DescLen) { return NULL; }
    blob = slot->Desc + 4 + dlen;
    off = 0;
    end = clen;
    while (off + 2 <= end) {
        UCHAR blen = blob[off], btype = blob[off + 1];
        if (blen < 2 || (ULONG)off + blen > end) { break; }
        if (btype == 4 && blen >= 9) {          /* interface */
            inIfc = (blob[off + 2] == ifaceNum) && (blob[off + 3] == alt);
            idx = 0;
        } else if (btype == 5 && inIfc && blen >= 7) {  /* endpoint */
            if (epAddr != 0 && blob[off + 2] == epAddr) {
                return (PUSB_ENDPOINT_DESCRIPTOR)(blob + off);
            }
            if (idx == j) {
                return (PUSB_ENDPOINT_DESCRIPTOR)(blob + off);
            }
            idx++;
        }
        off += blen;
    }
    return NULL;
}

static VOID GatePdoFillPipe(PUSHORT MaxPacketSize, PUCHAR Interval, USBD_PIPE_TYPE *PipeType,
                            UCHAR EpAddr, PUSB_ENDPOINT_DESCRIPTOR Epd)
{
    if (Epd != NULL) {
        EpAddr = Epd->bEndpointAddress;
        *MaxPacketSize = (USHORT)(Epd->wMaxPacketSize & 0x07FF);
        *Interval = Epd->bInterval;
        switch (Epd->bmAttributes & 0x03) {
        case 0: *PipeType = UsbdPipeTypeControl; break;
        case 1: *PipeType = UsbdPipeTypeIsochronous; break;
        case 2: *PipeType = UsbdPipeTypeBulk; break;
        default: *PipeType = UsbdPipeTypeInterrupt; break;
        }
    }
    (void)EpAddr;
}

static VOID GatePdoSetupInterface(PGATE_DEV Ext, PUSBD_INTERFACE_INFORMATION Ifc)
{
    ULONG j;
    for (j = 0; j < Ifc->NumberOfPipes; j++) {
        PUSBD_PIPE_INFORMATION p = &Ifc->Pipes[j];
        PUSB_ENDPOINT_DESCRIPTOR epd =
            GateFindEndpoint(Ext, Ifc->InterfaceNumber, Ifc->AlternateSetting, p->EndpointAddress, (USHORT)j);
        GatePdoFillPipe(&p->MaximumPacketSize, &p->Interval, &p->PipeType, p->EndpointAddress, epd);
        /* Bazi istemciler (or. Softing edicusb) pipe dizisini bos gonderir (EndpointAddress=0);
           adresi blob'daki uc nokta tanimlayicisindan tamamla. */
        if (epd != NULL) { p->EndpointAddress = epd->bEndpointAddress; }
        if (p->MaximumPacketSize == 0) { p->MaximumPacketSize = 64; }
        if (p->MaximumTransferSize == 0) { p->MaximumTransferSize = 4096; }
        p->PipeFlags = 0;
        p->PipeHandle = (USBD_PIPE_HANDLE)(ULONG_PTR)(0x100u | (ULONG)p->EndpointAddress);
    }
}

static NTSTATUS GatePdoSelectConfig(PGATE_DEV Ext, PURB Urb)
{
    PUSBD_INTERFACE_INFORMATION ifc = &Urb->UrbSelectConfiguration.Interface;
    ULONG n, i;

    if (Urb->UrbSelectConfiguration.ConfigurationDescriptor == NULL) {
        Urb->UrbHeader.Status = USBD_STATUS_SUCCESS;   /* yapilandirmayi kaldir */
        return STATUS_SUCCESS;
    }
    n = Urb->UrbSelectConfiguration.ConfigurationDescriptor->bNumInterfaces;
    if (n == 0) {
        Urb->UrbHeader.Status = USBD_STATUS_SUCCESS;
        return STATUS_SUCCESS;
    }
    for (i = 0; i < n; i++) {
        GatePdoSetupInterface(Ext, ifc);
        if (ifc->Length == 0) { break; }
        ifc = (PUSBD_INTERFACE_INFORMATION)((PUCHAR)ifc + ifc->Length);
    }
    Urb->UrbSelectConfiguration.ConfigurationHandle = (USBD_CONFIGURATION_HANDLE)(ULONG_PTR)1;
    Urb->UrbHeader.Status = USBD_STATUS_SUCCESS;
    return STATUS_SUCCESS;
}

static NTSTATUS GatePdoSelectInterface(PGATE_DEV Ext, PURB Urb)
{
    PUSBD_INTERFACE_INFORMATION ifc = &Urb->UrbSelectInterface.Interface;
    GatePdoSetupInterface(Ext, ifc);
    Urb->UrbHeader.Status = USBD_STATUS_SUCCESS;
    return STATUS_SUCCESS;
}

static NTSTATUS GatePdoInternal(PGATE_DEV Ext, PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    NTSTATUS status = STATUS_INVALID_DEVICE_REQUEST;
    ULONG_PTR info = 0;

    if (sp->Parameters.DeviceIoControl.IoControlCode == IOCTL_INTERNAL_USB_SUBMIT_URB) {
        /* USB yigininda URB isaretcisinin standart yeri: Parameters.Others.Argument1
           (usb.h: URB_FROM_IRP(Irp) == IoGetCurrentIrpStackLocation(Irp)->Parameters.Others.Argument1,
           sp+0x08). FTDIBUS ve UsbHub3 bunu kullanir. Type3InputBuffer (sp+0x20) yalnizca
           bazi kodlarin ikinci alani: Argument1 bos ise oraya bak. */
        PURB urb = (PURB)sp->Parameters.Others.Argument1;
        PGATE_DEV fdo = Ext->Fdo;
        if (urb == NULL) {
            urb = (PURB)sp->Parameters.DeviceIoControl.Type3InputBuffer;
            if (urb != NULL && fdo != NULL) { fdo->Dbg[12]++; fdo->Dbg[13] = 0xFFFF0003u; }
        }
        if (fdo != NULL) {
            fdo->Dbg[9] = (urb != NULL) ? (0x10000u | (ULONG)urb->UrbHeader.Function) : 0xFFFFu;
        }
        if (urb != NULL && urb->UrbHeader.Function == URB_FUNCTION_GET_DESCRIPTOR_FROM_DEVICE) {
            if (fdo != NULL && fdo->Dbg[14] < 6u) {
                ULONG wl = urb->UrbControlTransfer.TransferBufferLength;
                if (wl > 0xFFFFu) { wl = 0xFFFFu; }
                ULONG v = ((ULONG)urb->UrbControlTransfer.SetupPacket[3] << 24)
                    | ((ULONG)urb->UrbControlTransfer.SetupPacket[2] << 16)
                    | wl;
                if (fdo->Dbg[14] < 4u) { fdo->Dbg[16 + fdo->Dbg[14]] = v; }
                else { fdo->Dbg[18 + fdo->Dbg[14]] = v; }   /* 4->22, 5->23 */
            }
            status = GateAnswerUrb(Ext, urb);
            if (fdo != NULL) { fdo->Dbg[14]++; if (urb->UrbHeader.Status != USBD_STATUS_SUCCESS) { fdo->Dbg[15]++; } }
            info = urb->UrbHeader.Length;
        } else if (urb != NULL && urb->UrbHeader.Function == URB_FUNCTION_SELECT_CONFIGURATION) {
            status = GatePdoSelectConfig(Ext, urb);
            if (fdo != NULL) { fdo->Dbg[8]++; fdo->Dbg[10] = (ULONG)status; }
            info = urb->UrbHeader.Length;
        } else if (urb != NULL && urb->UrbHeader.Function == URB_FUNCTION_SELECT_INTERFACE) {
            status = GatePdoSelectInterface(Ext, urb);
            if (fdo != NULL) { fdo->Dbg[11]++; }
            info = urb->UrbHeader.Length;
        } else if (urb != NULL && fdo != NULL) {
            /* veri URB'si: kullanici modu (usbnet) cekene kadar beklet */
            if (fdo != NULL) { fdo->Dbg[3]++; fdo->Dbg[6] = urb->UrbHeader.Function; fdo->Dbg[7]++; }
            IoMarkIrpPending(Irp);
            ExInterlockedInsertTailList(&fdo->UrbHead, &Irp->Tail.Overlay.ListEntry, &fdo->UrbLock);
            return STATUS_PENDING;
        } else {
            status = STATUS_INVALID_PARAMETER;
        }
    } else if (sp->Parameters.DeviceIoControl.IoControlCode == IOCTL_INTERNAL_USB_RESET_PORT) {
        PGATE_DEV fdo = Ext->Fdo;
        if (fdo != NULL && Ext->PortIndex < GATE_MAX_PORTS) {
            fdo->Ports[Ext->PortIndex].Resets++;
        }
        status = STATUS_SUCCESS;
    } else if (sp->Parameters.DeviceIoControl.IoControlCode == IOCTL_INTERNAL_USB_GET_TOPOLOGY_ADDRESS) {
        /* USBSTOR (USBD kutuphanesi) cihaz baslarken ister; cevapsiz kalirsa Code 10 (baslatilamadi) */
        if (sp->Parameters.DeviceIoControl.OutputBufferLength >= sizeof(USB_TOPOLOGY_ADDRESS) &&
            Irp->AssociatedIrp.SystemBuffer != NULL) {
            PUSB_TOPOLOGY_ADDRESS ta = (PUSB_TOPOLOGY_ADDRESS)Irp->AssociatedIrp.SystemBuffer;
            RtlZeroMemory(ta, sizeof(USB_TOPOLOGY_ADDRESS));
            ta->RootHubPortNumber = (USHORT)(Ext->PortIndex + 1);
            info = sizeof(USB_TOPOLOGY_ADDRESS);
            status = STATUS_SUCCESS;
        } else {
            status = STATUS_BUFFER_TOO_SMALL;
        }
    } else if (sp->Parameters.DeviceIoControl.IoControlCode == IOCTL_INTERNAL_USB_GET_PORT_STATUS) {
        /* islev suruculeri (or. FTDIBUS) baglanti durumunu sorar: enabled|connected */
        PGATE_DEV fdo = Ext->Fdo;
        if (fdo != NULL) { fdo->Dbg[12]++; fdo->Dbg[13] = 0xFFFF0001u; }
        if (sp->Parameters.DeviceIoControl.OutputBufferLength >= sizeof(ULONG) &&
            Irp->AssociatedIrp.SystemBuffer != NULL) {
            *(PULONG)Irp->AssociatedIrp.SystemBuffer = 3u;   /* USBD_PORT_ENABLED|USBD_PORT_CONNECTED */
            info = sizeof(ULONG);
        }
        status = STATUS_SUCCESS;
    } else {
        PGATE_DEV fdo2 = Ext->Fdo;
        ULONG code = sp->Parameters.DeviceIoControl.IoControlCode;
        if (fdo2 != NULL && code != 0) {
            fdo2->Dbg[12]++;
            fdo2->Dbg[13] = code;
        }
        status = STATUS_INVALID_DEVICE_REQUEST;
    }

    GateComplete(Irp, status, info);
    return status;
}

/* ---- FDO: PnP ----------------------------------------------------------- */

/* Ayni seri numarali iki PDO (ayni cihaza iki es zamanli baglanti) PnP'de
 * 0xCA Duplicate PDO yapar: onceki porta ait PDO varsa sonrakini raporlama. */
static BOOLEAN GatePortDuplicate(PGATE_DEV Fdo, ULONG i)
{
    WCHAR si[64], sj[64];
    ULONG j, k, n;

    if (Fdo->Ports[i].Pdo == NULL) { return FALSE; }
    if (!GatePdoSerialStr((PGATE_DEV)Fdo->Ports[i].Pdo->DeviceExtension, si, 64)) { return FALSE; }
    for (j = 0; j < i; j++) {
        if (!Fdo->Ports[j].Present || Fdo->Ports[j].Pdo == NULL) { continue; }
        if (!GatePdoSerialStr((PGATE_DEV)Fdo->Ports[j].Pdo->DeviceExtension, sj, 64)) { continue; }
        for (k = 0; si[k] != 0 && sj[k] != 0; k++) {
            if (si[k] != sj[k]) { break; }
        }
        n = k;
        if (si[n] == 0 && sj[n] == 0) { return TRUE; }
    }
    return FALSE;
}

/* BusRelations — UNG vuhub deseni (FUN_1957c / FUN_1d7bc):
 *  mevcut IoStatus.Information listesini koru, kendi PDO'larini ekle, eskisini serbest birak,
 *  Status=0 + Information=yeni liste, IRP'yi tamamla. */
static NTSTATUS GateFdoBusRelations(PGATE_DEV Ext, PIRP Irp)
{
    PDEVICE_RELATIONS old = (PDEVICE_RELATIONS)Irp->IoStatus.Information;
    ULONG oldCount = (old != NULL) ? old->Count : 0;
    Ext->Dbg[0]++;
    ULONG mine = 0, i, n = 0;
    PDEVICE_RELATIONS rel;

    for (i = 0; i < GATE_MAX_PORTS; i++) {
        if (Ext->Ports[i].Present && Ext->Ports[i].Pdo != NULL && !GatePortDuplicate(Ext, i)) { mine++; }
    }

    rel = (PDEVICE_RELATIONS)ExAllocatePool2(
              POOL_FLAG_PAGED,
              FIELD_OFFSET(DEVICE_RELATIONS, Objects) + (oldCount + mine) * sizeof(PDEVICE_OBJECT),
              GTAG);
    if (rel == NULL) {
        GateComplete(Irp, STATUS_INSUFFICIENT_RESOURCES, 0);
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    rel->Count = oldCount + mine;
    for (i = 0; i < oldCount; i++) {
        rel->Objects[n++] = old->Objects[i];        /* referanslar devredilir */
    }
    for (i = 0; i < GATE_MAX_PORTS; i++) {
        if (Ext->Ports[i].Present && Ext->Ports[i].Pdo != NULL && !GatePortDuplicate(Ext, i)) {
            ObReferenceObject(Ext->Ports[i].Pdo);
            rel->Objects[n++] = Ext->Ports[i].Pdo;
        }
    }
    if (old != NULL) {
        ExFreePool(old);
    }
    Irp->IoStatus.Status = STATUS_SUCCESS;
    Irp->IoStatus.Information = (ULONG_PTR)rel;
    IoCompleteRequest(Irp, IO_NO_INCREMENT);
    return STATUS_SUCCESS;
}

/* PnP izi — kalici: HKLM\...\Services\USBGate\Parameters\PnpCounts (128 bayt, minor basi DWORD sayac).
 * Restart hang'ini (0x9F(4) DeviceNodeStartCompletion) cozmek icin: reboot sonrasi hang anina kadar
 * FDO'ya hangi PnP IRP'leri geldi, kac kez — kayitli kalir. */
static ULONG g_PnpCounts[32];

static VOID GateTraceWrite(VOID)
{
    UNICODE_STRING keyName;
    OBJECT_ATTRIBUTES oa;
    HANDLE h = NULL;
    NTSTATUS st;

    RtlInitUnicodeString(&keyName, L"\Registry\Machine\System\CurrentControlSet\Services\USBGate\Parameters");
    InitializeObjectAttributes(&oa, &keyName, OBJ_CASE_INSENSITIVE | OBJ_KERNEL_HANDLE, NULL, NULL);
    st = ZwOpenKey(&h, KEY_SET_VALUE, &oa);
    if (!NT_SUCCESS(st)) {
        st = ZwCreateKey(&h, KEY_SET_VALUE, &oa, 0, NULL, REG_OPTION_NON_VOLATILE, NULL);
    }
    if (!NT_SUCCESS(st)) { return; }
    {
        UNICODE_STRING vn;
        RtlInitUnicodeString(&vn, L"PnpCounts");
        ZwSetValueKey(h, &vn, 0, REG_BINARY, g_PnpCounts, sizeof(g_PnpCounts));
    }
    ZwClose(h);
}

static NTSTATUS GateStartComplete(PDEVICE_OBJECT Dev, PIRP Irp, PVOID Ctx)
{
    UNREFERENCED_PARAMETER(Dev);
    UNREFERENCED_PARAMETER(Ctx);
    /* sonucu degistirmeden yukari birak */
    return STATUS_SUCCESS;
}

static NTSTATUS GateFdoPnp(PGATE_DEV Ext, PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);

    if (sp->MinorFunction < 32) {
        Ext->Dbg[1] |= (1UL << sp->MinorFunction);
        g_PnpCounts[sp->MinorFunction]++;
        GateTraceWrite();
    }

    switch (sp->MinorFunction) {
    case IRP_MN_QUERY_DEVICE_RELATIONS:
        if (sp->Parameters.QueryDeviceRelations.Type == BusRelations) {
            return GateFdoBusRelations(Ext, Irp);
        }
        break;   /* diger iliski tipleri alta gider */

    case IRP_MN_START_DEVICE:
        /* 2.0.3.64'te kendimiz tamamladik -> restart duzeldi AMA PDO baslamadi
         * (URB'ler 0xC0010000 DEV_NOT_RESPONDING). 2.0.3.65: alta, KOPYALANMIS
         * stack location + completion ile gecir (IoSkip START'ta kullanilmaz:
         * PnP bitis kaydini kendi stack location'undan izler). */
        IoCopyCurrentIrpStackLocationToNext(Irp);
        IoSetCompletionRoutine(Irp, GateStartComplete, NULL, TRUE, TRUE, TRUE);
        return IoCallDriver(Ext->Lower, Irp);

    case IRP_MN_QUERY_CAPABILITIES: {
        PDEVICE_CAPABILITIES caps = sp->Parameters.DeviceCapabilities.Capabilities;
        Ext->Dbg[7]++;
        if (caps != NULL) {
            caps->Removable = FALSE;
            caps->SurpriseRemovalOK = TRUE;
        }
        GateComplete(Irp, STATUS_SUCCESS, 0);
        return STATUS_SUCCESS;
    }

    case IRP_MN_REMOVE_DEVICE: {
        PDEVICE_OBJECT lower = Ext->Lower;
        if (g_Fdo == Ext->Self) { g_Fdo = NULL; }
        if (g_Stub == Ext->Self) { g_Stub = NULL; }
        Ext->Lower = NULL;
        if (lower != NULL) { IoDetachDevice(lower); }
        IoDeleteDevice(Ext->Self);
        /* FDO: silindikten SONRA IRP'yi alta gecir (toaster deseni). Eskiden burada
         * GateComplete ediliyordu; PnP "restart device" (PiRestartDevice ->
         * PnpDeviceCompletionQueueGetCompletedRequest) alt PDO'dan remove'un
         * tamamlanmasini bekliyor, gelmeyince 300 s sonra 0x9F(4) bugcheck. */
        if (lower != NULL) {
            IoSkipCurrentIrpStackLocation(Irp);
            return IoCallDriver(lower, Irp);
        }
        GateComplete(Irp, STATUS_SUCCESS, 0);
        return STATUS_SUCCESS;
    }

    default:
        break;
    }

    /* Tanimadigimiz PnP IRP'lerini alt cihaza gecir (UNG filtre deseni; verifier 0x22e bunu ister) */
    Ext->Dbg[6]++;
    if (Ext->Lower != NULL) {
        IoSkipCurrentIrpStackLocation(Irp);
        return IoCallDriver(Ext->Lower, Irp);
    }
    GateComplete(Irp, STATUS_NOT_SUPPORTED, 0);
    return STATUS_NOT_SUPPORTED;
}

/* ---- tek dispatcher ----------------------------------------------------- */

static NTSTATUS GateDispatch(PDEVICE_OBJECT DeviceObject, PIRP Irp)
{
    PGATE_DEV ext = (PGATE_DEV)DeviceObject->DeviceExtension;
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);

    if (ext == NULL || (ext->Sig != SIG_FDO && ext->Sig != SIG_PDO)) {
        /* kontrol cihazı */
        if (DeviceObject == g_Control && sp->MajorFunction == IRP_MJ_DEVICE_CONTROL) {
            return STATUS_INVALID_DEVICE_REQUEST;
        }
        GateComplete(Irp, STATUS_INVALID_DEVICE_REQUEST, 0);
        return STATUS_INVALID_DEVICE_REQUEST;
    }

    if (sp->MajorFunction == IRP_MJ_PNP) {
        return (ext->Sig == SIG_FDO) ? GateFdoPnp(ext, Irp) : GatePdoPnp(ext, Irp);
    }
    if (sp->MajorFunction == IRP_MJ_INTERNAL_DEVICE_CONTROL) {
        if (ext->Sig == SIG_PDO) {
            return GatePdoInternal(ext, Irp);
        }
        /* stub FDO (gercek cihaz ustunde): URB'leri servis kuyruguna al */
        if (ext->Sig == SIG_FDO && ext->IsStub) {
            ext->Dbg[3]++;
            IoMarkIrpPending(Irp);
            ExInterlockedInsertTailList(&ext->UrbHead, &Irp->Tail.Overlay.ListEntry, &ext->UrbLock);
            return STATUS_PENDING;
        }
        /* cocuk FDO: URB'leri (IOCTL_INTERNAL_USB_SUBMIT_URB) alt PDO'ya gecir */
        if (ext->Sig == SIG_FDO && ext->Lower != NULL) {
            IoSkipCurrentIrpStackLocation(Irp);
            return IoCallDriver(ext->Lower, Irp);
        }
        GateComplete(Irp, STATUS_INVALID_DEVICE_REQUEST, 0);
        return STATUS_INVALID_DEVICE_REQUEST;
    }
    if (sp->MajorFunction == IRP_MJ_POWER) {
        /* Guc IRP'leri burada tamamlanir — ASAGIYA GECIRILMEZ.
         * Eskiden stub FDO power IRP'lerini IoSkipCurrentIrpStackLocation + PoCallDriver
         * ile PDO'ya geciyordu; bu WDM'de yasak (power IRP'de atlanan stack location
         * bozulur) ve uyku/hibernate gecisinde PnP senkronizasyonu takiliyordu
         * (0x9F/4 PopBuildDeviceNotifyListWatchdog, UsbHub3). Biz virtual/arac
         * surucuyuz: aygit gucunu kendimiz yonetmiyoruz, tamamliyoruz. */
        PoStartNextPowerIrp(Irp);
        GateComplete(Irp, STATUS_SUCCESS, 0);
        return STATUS_SUCCESS;
    }

    if (ext->Sig == SIG_PDO && ext->Fdo != NULL) {
        ext->Fdo->Dbg[22]++;
        ext->Fdo->Dbg[23] = ((ULONG)sp->MajorFunction << 16) | (ULONG)(sp->MinorFunction & 0xFFFF);
    }
    GateComplete(Irp, STATUS_INVALID_DEVICE_REQUEST, 0);
    return STATUS_INVALID_DEVICE_REQUEST;
}

/* ---- çocuk PDO oluştur -------------------------------------------------- */

static NTSTATUS GateCreatePdo(PGATE_DEV Fdo, ULONG index)
{
    NTSTATUS status;
    PDEVICE_OBJECT pdo = NULL;
    PGATE_DEV pext;
    PGATE_PORT slot = &Fdo->Ports[index];

    if (slot->Pdo != NULL) {
        return STATUS_SUCCESS;
    }

    status = IoCreateDevice(Fdo->Self->DriverObject, sizeof(GATE_DEV), NULL,
                            FILE_DEVICE_UNKNOWN, FILE_AUTOGENERATED_DEVICE_NAME,
                            FALSE, &pdo);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    pext = (PGATE_DEV)pdo->DeviceExtension;
    RtlZeroMemory(pext, sizeof(*pext));
    pext->Sig = SIG_PDO;
    pext->Self = pdo;
    pext->Fdo = Fdo;
    pext->PortIndex = index;
    pext->Vid = slot->Vid;
    pext->Pid = slot->Pid;

    pdo->Flags |= DO_BUS_ENUMERATED_DEVICE;
    pdo->Flags &= ~DO_DEVICE_INITIALIZING;

    slot->Pdo = pdo;
    return STATUS_SUCCESS;
}

/* ---- stub: gerçek cihazın alt PDO'suna URB uygulama ----------------------
 * Paylaşan tarafta `usbgate.sys` gerçek USB aygıtının işlev sürücüsüdür.
 * Kullanıcı modu (usbnet) tünelden gelen URB'yi IOCTL_GATE_STUB_XFER ile verir;
 * burada URB kurulup alt PDO'ya (usbhub) gönderilir, tamamlanma beklenir.
 * İlk istekte yapılandırma kendiliğinden seçilir (pipe handle'lar önbelleğe alınır).
 */
#define GATE_STUB_DATA_MAX 65536
#define GATE_STUB_WAIT_MS  300000   /* bulk IN okumalari veri gelene kadar bekleyebilir (5 dk) */

typedef struct _STUB_XFER_CTX {
    KEVENT      Ev;
    PURB        Urb;
    ULONG       Actual;
    USBD_STATUS UrbStatus;
} STUB_XFER_CTX, *PSTUB_XFER_CTX;

static IO_COMPLETION_ROUTINE GateStubComplete;
static NTSTATUS GateStubComplete(PDEVICE_OBJECT Dev, PIRP Irp, PVOID Ctx)
{
    PSTUB_XFER_CTX c = (PSTUB_XFER_CTX)Ctx;
    PURB u = c->Urb;
    UNREFERENCED_PARAMETER(Dev);
    UNREFERENCED_PARAMETER(Irp);
    c->UrbStatus = u->UrbHeader.Status;
    c->Actual = 0;
    if (u->UrbHeader.Status == USBD_STATUS_SUCCESS) {
        if (u->UrbHeader.Function == URB_FUNCTION_CONTROL_TRANSFER) {
            c->Actual = u->UrbControlTransfer.TransferBufferLength;
        } else if (u->UrbHeader.Function == URB_FUNCTION_BULK_OR_INTERRUPT_TRANSFER) {
            c->Actual = u->UrbBulkOrInterruptTransfer.TransferBufferLength;
        }
    }
    KeSetEvent(&c->Ev, IO_NO_INCREMENT, FALSE);
    return STATUS_MORE_PROCESSING_REQUIRED;
}

/* URB'yi alt PDO'ya gönderir, bloklayıcı bekler (PASSIVE_LEVEL beklenir). */
static NTSTATUS GateStubIssue(PGATE_DEV Stub, PSTUB_XFER_CTX Ctx, PURB Urb,
                              PULONG Actual, USBD_STATUS *UrbStatus)
{
    PIRP irp;
    PIO_STACK_LOCATION sp;
    LARGE_INTEGER timeout;
    NTSTATUS st;

    irp = IoAllocateIrp(Stub->Lower->StackSize, FALSE);
    if (irp == NULL) { return STATUS_INSUFFICIENT_RESOURCES; }
    Ctx->Urb = Urb;
    Ctx->Actual = 0;
    Ctx->UrbStatus = USBD_STATUS_NOT_SUPPORTED;
    KeInitializeEvent(&Ctx->Ev, NotificationEvent, FALSE);

    sp = IoGetNextIrpStackLocation(irp);
    sp->MajorFunction = IRP_MJ_INTERNAL_DEVICE_CONTROL;
    sp->Parameters.DeviceIoControl.IoControlCode = IOCTL_INTERNAL_USB_SUBMIT_URB;
    /* UsbHub3 (HUBPDO_EvtDeviceWdmIrpPreprocess) URB'yi Parameters.Others.Argument1'den okur
       (usb.h URB_FROM_IRP); yoksa movzx ecx,word [rax+2] AV (bugcheck 0x3B). Iki alani da doldur. */
    sp->Parameters.Others.Argument1 = (ULONG_PTR)Urb;
    sp->Parameters.DeviceIoControl.Type3InputBuffer = Urb;
    IoSetCompletionRoutine(irp, GateStubComplete, Ctx, TRUE, TRUE, TRUE);

    st = IoCallDriver(Stub->Lower, irp);
    if (st == STATUS_PENDING) {
        timeout.QuadPart = -10000LL * GATE_STUB_WAIT_MS;
        st = KeWaitForSingleObject(&Ctx->Ev, Executive, KernelMode, FALSE, &timeout);
        if (st == STATUS_TIMEOUT) {
            IoCancelIrp(irp);
            timeout.QuadPart = -10000LL * 2000;
            st = KeWaitForSingleObject(&Ctx->Ev, Executive, KernelMode, FALSE, &timeout);
        }
    }
    if (st != STATUS_SUCCESS) {
        /* tamamlanmadi: IRP/bellek sahipligi completion tarafinda kaldi (sizinti)
           Tani: Dbg[5] = NTSTATUS; eger URB gercekten tamamlandiysa Ctx->UrbStatus */
        *UrbStatus = USBD_STATUS_TIMEOUT;
        *Actual = 0;
        Stub->Dbg[5] = (Ctx->UrbStatus != USBD_STATUS_NOT_SUPPORTED)
                           ? (ULONG)Ctx->UrbStatus : (ULONG)st;
        Stub->Dbg[7] = (ULONG)Urb->UrbHeader.Function;
        return STATUS_IO_TIMEOUT;
    }
    IoFreeIrp(irp);
    *Actual = Ctx->Actual;
    *UrbStatus = Ctx->UrbStatus;
    Stub->Dbg[5] = (ULONG)Ctx->UrbStatus;
    Stub->Dbg[7] = (ULONG)Urb->UrbHeader.Function;
    return (Ctx->UrbStatus == USBD_STATUS_SUCCESS) ? STATUS_SUCCESS : STATUS_UNSUCCESSFUL;
}

/* Kontrol transferi (kurucu saglar; veri tamponu non-paged olmali). */
static NTSTATUS GateStubCtrl(PGATE_DEV Stub, const UCHAR Setup[8], PUCHAR Buf, ULONG BufLen,
                             PULONG Actual, USBD_STATUS *UrbStatus)
{
    PSTUB_XFER_CTX ctx;
    PURB urb;
    PVOID block;
    NTSTATUS st;

    block = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(STUB_XFER_CTX) + 256, GTAG);
    if (block == NULL) { return STATUS_INSUFFICIENT_RESOURCES; }
    ctx = (PSTUB_XFER_CTX)block;
    urb = (PURB)((PUCHAR)block + sizeof(STUB_XFER_CTX));
    RtlZeroMemory(urb, 256);
    urb->UrbHeader.Length = (USHORT)sizeof(struct _URB_CONTROL_TRANSFER);
    urb->UrbHeader.Function = URB_FUNCTION_CONTROL_TRANSFER;
    urb->UrbHeader.Status = USBD_STATUS_SUCCESS;
    urb->UrbControlTransfer.PipeHandle = NULL;
    urb->UrbControlTransfer.TransferFlags =
        (((Setup[0] & 0x80) != 0) ? USBD_TRANSFER_DIRECTION_IN : 0) | USBD_SHORT_TRANSFER_OK |
        USBD_DEFAULT_PIPE_TRANSFER;   /* PipeHandle=NULL icin zorunlu (usb.h) */
    urb->UrbControlTransfer.TransferBufferLength = BufLen;
    urb->UrbControlTransfer.TransferBuffer = Buf;
    RtlCopyMemory(urb->UrbControlTransfer.SetupPacket, Setup, 8);

    st = GateStubIssue(Stub, ctx, urb, Actual, UrbStatus);
    ExFreePool(block);
    return st;
}

/* İlk kullanımda: config tanimlayicisini oku, yapilandirmayi sec, pipe handle'lari sakla. */
static NTSTATUS GateStubAutoConfig(PGATE_DEV Stub)
{
    NTSTATUS st;
    USBD_STATUS us = USBD_STATUS_SUCCESS;
    ULONG actual = 0;
    PUCHAR buf;
    PVOID block;
    UCHAR setup[8] = { 0x80, 0x06, 0x00, 0x02, 0x00, 0x00, 0x09, 0x00 };
    USHORT total;
    PURB urb;
    PUSBD_INTERFACE_INFORMATION ifc;
    ULONG ifcOff, urbLen, j, nIfc;
    USHORT off;

    block = ExAllocatePool2(POOL_FLAG_NON_PAGED, 1024, GTAG);
    if (block == NULL) { return STATUS_INSUFFICIENT_RESOURCES; }
    buf = (PUCHAR)block;

    st = GateStubCtrl(Stub, setup, buf, 9, &actual, &us);
    if (!NT_SUCCESS(st) || actual < 9) { ExFreePool(block); return STATUS_UNSUCCESSFUL; }
    total = (USHORT)(buf[2] | ((USHORT)buf[3] << 8));
    if (total < 9 || total > 1024) { ExFreePool(block); return STATUS_UNSUCCESSFUL; }
    Stub->Dbg[1] = (ULONG)total;
    setup[6] = (UCHAR)(total & 0xFF);
    setup[7] = (UCHAR)(total >> 8);
    RtlZeroMemory(buf, 1024);
    st = GateStubCtrl(Stub, setup, buf, total, &actual, &us);
    if (!NT_SUCCESS(st) || actual < 9) { ExFreePool(block); return STATUS_UNSUCCESSFUL; }

    /* SELECT_CONFIGURATION URB'si: arayuz/uç nokta tablosunu tanimlayicidan kur */
    nIfc = 0;
    off = 0;
    while (off + 2 <= total) {
        UCHAR bl = buf[off], bt = buf[off + 1];
        if (bl < 2 || (ULONG)off + bl > total) { break; }
        if (bt == 4 && buf[off + 3] == 0) { nIfc++; }   /* yalniz alt=0: alternatif ayarlar ayni arayuzdur */
        off += bl;
    }
    if (nIfc == 0) { ExFreePool(block); return STATUS_UNSUCCESSFUL; }
    Stub->Dbg[2] = nIfc;

    /* toplam boyut = struct _URB_SELECT_CONFIGURATION (1 pipe dahil) - 1 pipe + tum arayuz bloklari */
    urbLen = FIELD_OFFSET(struct _URB_SELECT_CONFIGURATION, Interface);
    {
        ULONG cursor = 0;
        ULONG epSum = 0;
        while (cursor + 2 <= total) {
            UCHAR bl = buf[cursor], bt = buf[cursor + 1];
            ULONG next;
            if (bl < 2 || cursor + bl > total) { break; }
            if (bt == 4 && buf[cursor + 3] == 0) {
                ULONG ep = 0;
                next = cursor + bl;
                while (next + 2 <= total) {
                    UCHAR bl2 = buf[next], bt2 = buf[next + 1];
                    if (bl2 < 2 || next + bl2 > total || bt2 == 4) { break; }
                    if (bt2 == 5) { ep++; }
                    next += bl2;
                }
                urbLen += (ULONG)sizeof(USBD_INTERFACE_INFORMATION)
                          + ((ep > 0) ? (ep - 1) * sizeof(USBD_PIPE_INFORMATION) : 0);
                epSum += ep;
                cursor = next;
            } else {
                cursor += bl;
            }
        }
        Stub->Dbg[0] = epSum;
    }
    if (urbLen > 1024) { ExFreePool(block); return STATUS_UNSUCCESSFUL; }
    Stub->Dbg[3] = urbLen;

    {
        PVOID ublock = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(STUB_XFER_CTX) + urbLen + 64, GTAG);
        PSTUB_XFER_CTX ctx;
        PUSB_CONFIGURATION_DESCRIPTOR cfgd;
        if (ublock == NULL) { ExFreePool(block); return STATUS_INSUFFICIENT_RESOURCES; }
        ctx = (PSTUB_XFER_CTX)ublock;
        urb = (PURB)((PUCHAR)ublock + sizeof(STUB_XFER_CTX));
        RtlZeroMemory(urb, urbLen);
        cfgd = (PUSB_CONFIGURATION_DESCRIPTOR)buf;
        urb->UrbHeader.Length = (USHORT)urbLen;
        urb->UrbHeader.Function = URB_FUNCTION_SELECT_CONFIGURATION;
        urb->UrbHeader.Status = USBD_STATUS_SUCCESS;
        urb->UrbSelectConfiguration.ConfigurationDescriptor = cfgd;
        urb->UrbSelectConfiguration.ConfigurationHandle = NULL;

        ifcOff = FIELD_OFFSET(struct _URB_SELECT_CONFIGURATION, Interface);
        ifc = (PUSBD_INTERFACE_INFORMATION)((PUCHAR)urb + ifcOff);
        {
            ULONG cursor = 0;
            ULONG k = 0;
            while (cursor + 2 <= total && k < nIfc) {
                UCHAR bl = buf[cursor], bt = buf[cursor + 1];
                ULONG next;
                if (bl < 2 || cursor + bl > total) { break; }
                if (bt == 4 && buf[cursor + 3] == 0) {
                    const UCHAR *idsc = buf + cursor;
                    ULONG ep = 0, e;
                    next = cursor + bl;
                    while (next + 2 <= total) {
                        UCHAR bl2 = buf[next], bt2 = buf[next + 1];
                        if (bl2 < 2 || next + bl2 > total || bt2 == 4) { break; }
                        if (bt2 == 5) { ep++; }
                        next += bl2;
                    }
                    {
                        USHORT ilen = (USHORT)(sizeof(USBD_INTERFACE_INFORMATION)
                                        + ((ep > 0) ? (ep - 1) * sizeof(USBD_PIPE_INFORMATION) : 0));
                        RtlZeroMemory(ifc, ilen);
                        ifc->Length = ilen;
                        ifc->InterfaceNumber = idsc[2];
                        ifc->AlternateSetting = idsc[3];
                        ifc->NumberOfPipes = (USHORT)ep;
                        ifc->Class = idsc[5];
                        ifc->SubClass = idsc[6];
                        ifc->Protocol = idsc[7];
                        /* uç noktalari doldur */
                        e = 0;
                        {
                            ULONG p = cursor + bl;
                            while (p + 2 <= total && e < ep) {
                                UCHAR bl2 = buf[p], bt2 = buf[p + 1];
                                if (bl2 < 2 || p + bl2 > total || bt2 == 4) { break; }
                                if (bt2 == 5 && bl2 >= 7) {
                                    PUSBD_PIPE_INFORMATION pipe = &ifc->Pipes[e];
                                    pipe->EndpointAddress = buf[p + 2];
                                    pipe->MaximumPacketSize = (USHORT)(buf[p + 4] | ((USHORT)buf[p + 5] << 8));
                                    pipe->MaximumPacketSize &= 0x07FF;
                                    pipe->Interval = buf[p + 6];
                                    switch (buf[p + 3] & 0x03) {
                                    case 1: pipe->PipeType = UsbdPipeTypeIsochronous; break;
                                    case 2: pipe->PipeType = UsbdPipeTypeBulk; break;
                                    case 3: pipe->PipeType = UsbdPipeTypeInterrupt; break;
                                    default: pipe->PipeType = UsbdPipeTypeControl; break;
                                    }
                                    pipe->MaximumTransferSize = GATE_STUB_DATA_MAX;
                                    pipe->PipeFlags = 0;
                                    e++;
                                }
                                p += bl2;
                            }
                        }
                        ifc = (PUSBD_INTERFACE_INFORMATION)((PUCHAR)ifc + ilen);
                        k++;
                    }
                    cursor = next;
                } else {
                    cursor += bl;
                }
            }
        }
        st = GateStubIssue(Stub, ctx, urb, &actual, &us);
        if (NT_SUCCESS(st)) {
            /* pipe handle'lari topla */
            ULONG i2;
            ifc = (PUSBD_INTERFACE_INFORMATION)((PUCHAR)urb + ifcOff);
            for (i2 = 0; i2 < nIfc; i2++) {
                for (j = 0; j < ifc->NumberOfPipes; j++) {
                    PUSBD_PIPE_INFORMATION pipe = &ifc->Pipes[j];
                    UCHAR ea = pipe->EndpointAddress;
                    ULONG idx = (ULONG)(ea & 0x0F) + ((ea & 0x80) ? 16u : 0u);
                    if (idx < 32) { Stub->Pipes[idx] = pipe->PipeHandle; }
                }
                if (ifc->Length == 0) { break; }
                ifc = (PUSBD_INTERFACE_INFORMATION)((PUCHAR)ifc + ifc->Length);
            }
            Stub->PipesReady = TRUE;
            Stub->Dbg[4] = nIfc;
            Stub->Dbg[5] = (ULONG)us;
        } else {
            Stub->Dbg[5] = (ULONG)us;
            Stub->Dbg[6] |= 0x80000000u;
        }
        ExFreePool(ublock);
    }
    ExFreePool(block);
    return st;
}

/* Kullanıcı modundan gelen URB'yi gerçek cihaza uygular (IOCTL_GATE_STUB_XFER). */
static NTSTATUS GateStubSubmit(PGATE_DEV Stub, PGATE_URB_XFER X)
{
    NTSTATUS st = STATUS_SUCCESS;
    USBD_STATUS us = USBD_STATUS_SUCCESS;
    ULONG actual = 0;
    ULONG fn = X->Function;
    ULONG len = X->BufferLen;
    BOOLEAN isIn;
    PVOID block;
    PUCHAR buf;
    PURB urb;
    PSTUB_XFER_CTX ctx;

    if (Stub->Lower == NULL) {
        X->Status = USBD_STATUS_DEVICE_GONE;
        X->BufferLen = 0;
        return STATUS_DEVICE_NOT_CONNECTED;
    }
    if (!Stub->PipesReady) {
        /* yalniz bir iş parçacığı yapılandırsın; diğerleri olayı bekler */
        if (InterlockedCompareExchange(&Stub->CfgBusy, 1, 0) == 0) {
            st = GateStubAutoConfig(Stub);
            InterlockedExchange(&Stub->CfgBusy, 0);
            KeSetEvent(&Stub->CfgEv, IO_NO_INCREMENT, FALSE);
        } else {
            LARGE_INTEGER t;
            t.QuadPart = -10000LL * (8000 + 2000);   /* baska is parcaciginin config'ini bekleme */
            KeWaitForSingleObject(&Stub->CfgEv, Executive, KernelMode, FALSE, &t);
            st = Stub->PipesReady ? STATUS_SUCCESS : STATUS_UNSUCCESSFUL;
        }
        if (!NT_SUCCESS(st)) {
            X->Status = USBD_STATUS_NOT_SUPPORTED;
            X->BufferLen = 0;
            return st;
        }
    }
    if (len > GATE_STUB_DATA_MAX) { len = GATE_STUB_DATA_MAX; }

    block = ExAllocatePool2(POOL_FLAG_NON_PAGED,
                            sizeof(STUB_XFER_CTX) + 256 + GATE_STUB_DATA_MAX, GTAG);
    if (block == NULL) {
        X->Status = USBD_STATUS_INSUFFICIENT_RESOURCES;
        X->BufferLen = 0;
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    ctx = (PSTUB_XFER_CTX)block;
    urb = (PURB)((PUCHAR)block + sizeof(STUB_XFER_CTX));
    buf = (PUCHAR)block + sizeof(STUB_XFER_CTX) + 256;
    RtlZeroMemory(urb, 256);
    RtlZeroMemory(buf, GATE_STUB_DATA_MAX);

    if (fn == URB_FUNCTION_CONTROL_TRANSFER) {
        isIn = (X->Setup[0] & 0x80) != 0;
        if (!isIn && len > 0) { RtlCopyMemory(buf, X->Data, len); }
        urb->UrbHeader.Length = (USHORT)sizeof(struct _URB_CONTROL_TRANSFER);
        urb->UrbHeader.Function = URB_FUNCTION_CONTROL_TRANSFER;
        urb->UrbHeader.Status = USBD_STATUS_SUCCESS;
        urb->UrbControlTransfer.PipeHandle = NULL;
        urb->UrbControlTransfer.TransferFlags =
            (isIn ? USBD_TRANSFER_DIRECTION_IN : 0) | USBD_SHORT_TRANSFER_OK |
            USBD_DEFAULT_PIPE_TRANSFER;   /* PipeHandle=NULL icin zorunlu (usb.h) */
        urb->UrbControlTransfer.TransferBufferLength = len;
        urb->UrbControlTransfer.TransferBuffer = buf;
        RtlCopyMemory(urb->UrbControlTransfer.SetupPacket, X->Setup, 8);
    } else if (fn == URB_FUNCTION_BULK_OR_INTERRUPT_TRANSFER) {
        UCHAR ep = X->Endpoint;
        ULONG idx = (ULONG)(ep & 0x0F) + ((ep & 0x80) ? 16u : 0u);
        if (idx >= 32 || Stub->Pipes[idx] == NULL) {
            ExFreePool(block);
            X->Status = USBD_STATUS_INVALID_PIPE_HANDLE;
            X->BufferLen = 0;
            return STATUS_INVALID_PARAMETER;
        }
        isIn = (ep & 0x80) != 0;
        if (!isIn && len > 0) { RtlCopyMemory(buf, X->Data, len); }
        urb->UrbHeader.Length = (USHORT)sizeof(struct _URB_BULK_OR_INTERRUPT_TRANSFER);
        urb->UrbHeader.Function = URB_FUNCTION_BULK_OR_INTERRUPT_TRANSFER;
        urb->UrbHeader.Status = USBD_STATUS_SUCCESS;
        urb->UrbBulkOrInterruptTransfer.PipeHandle = Stub->Pipes[idx];
        urb->UrbBulkOrInterruptTransfer.TransferFlags =
            (isIn ? USBD_TRANSFER_DIRECTION_IN : 0) | USBD_SHORT_TRANSFER_OK;
        urb->UrbBulkOrInterruptTransfer.TransferBufferLength = len;
        urb->UrbBulkOrInterruptTransfer.TransferBuffer = buf;
    } else if (fn == URB_FUNCTION_ABORT_PIPE || fn == URB_FUNCTION_SYNC_RESET_PIPE ||
               fn == URB_FUNCTION_SYNC_CLEAR_STALL ||
               fn == URB_FUNCTION_SYNC_RESET_PIPE_AND_CLEAR_STALL) {
        /* boru idaresi: gercek cihaza URB olarak uygula (stall/halt temizligi) */
        UCHAR ep = X->Endpoint;
        ULONG idx = (ULONG)(ep & 0x0F) + ((ep & 0x80) ? 16u : 0u);
        if (idx >= 32 || Stub->Pipes[idx] == NULL) {
            ExFreePool(block);
            X->Status = USBD_STATUS_INVALID_PIPE_HANDLE;
            X->BufferLen = 0;
            return STATUS_INVALID_PARAMETER;
        }
        urb->UrbHeader.Length = (USHORT)sizeof(struct _URB_PIPE_REQUEST);
        urb->UrbHeader.Function = fn;
        urb->UrbHeader.Status = USBD_STATUS_SUCCESS;
        urb->UrbPipeRequest.PipeHandle = Stub->Pipes[idx];
    } else if (fn == URB_FUNCTION_SELECT_CONFIGURATION || fn == URB_FUNCTION_SELECT_INTERFACE) {
        /* bunlar host tarafinda yerelde islenir; gelirse basarili say */
        ExFreePool(block);
        X->Status = USBD_STATUS_SUCCESS;
        X->BufferLen = 0;
        return STATUS_SUCCESS;
    } else {
        ExFreePool(block);
        X->Status = USBD_STATUS_NOT_SUPPORTED;
        X->BufferLen = 0;
        return STATUS_INVALID_DEVICE_REQUEST;
    }

    st = GateStubIssue(Stub, ctx, urb, &actual, &us);
    X->Status = (ULONG)us;
    X->BufferLen = 0;
    if (NT_SUCCESS(st)) {
        if (actual > len) { actual = len; }
        X->BufferLen = actual;
        if (isIn && actual > 0) { RtlCopyMemory(X->Data, buf, actual); }
    }
    if (st == STATUS_IO_TIMEOUT) {
        /* IRP hala UsbHub3'te: urb+buf (block icinde) serbest BIRAKILMAZ (sizinti) */
        return STATUS_SUCCESS;
    }
    ExFreePool(block);
    /* URB'nin kendi durumu (stall, invalid pipe vb.) X->Status'ta tasinir; IOCTL basarili doner
       ki kullanici tarafi gercek USBD_STATUS kodunu gorebilsin. */
    return STATUS_SUCCESS;
}

/* ---- ham URB tanilama (host tarafi) ------------------------------------ */

/* Zaman asiminda IRP PDO kuyrugunda/slotta kalabilir (usbnet onu sonra URB_DONE ile
   tamamlar). Bu yuzden IRP'yi/bellekleri sahiplik netlesmeden SERBEST BIRAKMA:
   erken IoFreeIrp -> kuyrukta sarkan IRP -> URB_DONE'da AV (bugcheck 0x3B). */
typedef struct _GATE_RAW_CTX {
    KEVENT Ev;
    LONG   Gone;      /* 1 = bekleme vazgecti (zaman asimi) */
} GATE_RAW_CTX, *PGATE_RAW_CTX;

static IO_COMPLETION_ROUTINE GateRawDone;
static NTSTATUS GateRawDone(PDEVICE_OBJECT Dev, PIRP Irp, PVOID Ctx)
{
    PGATE_RAW_CTX c = (PGATE_RAW_CTX)Ctx;
    UNREFERENCED_PARAMETER(Dev);
    UNREFERENCED_PARAMETER(Irp);
    if (InterlockedCompareExchange(&c->Gone, 0, 0) == 1) {
        return STATUS_MORE_PROCESSING_REQUIRED;   /* sahip yok: dokunma (sizinti kabul) */
    }
    KeSetEvent(&c->Ev, IO_NO_INCREMENT, FALSE);
    return STATUS_MORE_PROCESSING_REQUIRED;
}

/* Donus STATUS_IO_TIMEOUT ise: IRP/Urb/buf hala kuyrukta referansli — cagiran
   bunlari SERBEST BIRAKMAZ (tani yolu, kucuk sizinti). */
static NTSTATUS GateRawSubmit(PDEVICE_OBJECT Pdo, PURB Urb, ULONG TimeoutMs)
{
    PIRP irp;
    PIO_STACK_LOCATION sp;
    PGATE_RAW_CTX ctx;
    LARGE_INTEGER to;
    NTSTATUS st;

    irp = IoAllocateIrp(Pdo->StackSize, FALSE);
    if (irp == NULL) { return STATUS_INSUFFICIENT_RESOURCES; }
    ctx = (PGATE_RAW_CTX)ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(*ctx), GTAG);
    if (ctx == NULL) { IoFreeIrp(irp); return STATUS_INSUFFICIENT_RESOURCES; }
    ctx->Gone = 0;
    KeInitializeEvent(&ctx->Ev, NotificationEvent, FALSE);
    sp = IoGetNextIrpStackLocation(irp);
    sp->MajorFunction = IRP_MJ_INTERNAL_DEVICE_CONTROL;
    sp->Parameters.DeviceIoControl.IoControlCode = IOCTL_INTERNAL_USB_SUBMIT_URB;
    sp->Parameters.Others.Argument1 = (ULONG_PTR)Urb;
    sp->Parameters.DeviceIoControl.Type3InputBuffer = Urb;
    IoSetCompletionRoutine(irp, GateRawDone, ctx, TRUE, TRUE, TRUE);

    st = IoCallDriver(Pdo, irp);
    if (st == STATUS_PENDING) {
        to.QuadPart = -10000LL * (LONGLONG)TimeoutMs;
        st = KeWaitForSingleObject(&ctx->Ev, Executive, KernelMode, FALSE, &to);
        if (st == STATUS_TIMEOUT) {
            InterlockedExchange(&ctx->Gone, 1);
            if (KeReadStateEvent(&ctx->Ev)) { st = STATUS_SUCCESS; }
        }
    }
    if (st == STATUS_TIMEOUT) {
        return STATUS_IO_TIMEOUT;   /* IRP hala kuyrukta: dokunma */
    }
    st = irp->IoStatus.Status;
    IoFreeIrp(irp);
    ExFreePool(ctx);
    return st;
}

/* ---- kontrol cihazı IOCTL ---------------------------------------------- */

static NTSTATUS GateControlIoctl(PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    NTSTATUS status = STATUS_INVALID_DEVICE_REQUEST;
    ULONG_PTR info = 0;

    if (g_Fdo == NULL) {
        GateComplete(Irp, STATUS_DEVICE_NOT_READY, 0);
        return STATUS_DEVICE_NOT_READY;
    }

    switch (sp->Parameters.DeviceIoControl.IoControlCode) {

    case IOCTL_GATE_RAW_XFER: {
        PGATE_RAW_XFER rq;
        PGATE_DEV fdo = (PGATE_DEV)g_Fdo->DeviceExtension;
        PDEVICE_OBJECT pdo = NULL;
        PURB urb;
        PUCHAR buf;
        ULONG len;
        BOOLEAN isIn;
        NTSTATUS st2;

        if (sp->Parameters.DeviceIoControl.OutputBufferLength < sizeof(GATE_RAW_XFER)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        rq = (PGATE_RAW_XFER)Irp->AssociatedIrp.SystemBuffer;
        if (rq->Port == 0 || rq->Port > GATE_MAX_PORTS) { status = STATUS_INVALID_PARAMETER; break; }
        pdo = fdo->Ports[rq->Port - 1].Pdo;
        if (pdo == NULL) { status = STATUS_NO_SUCH_DEVICE; break; }
        len = rq->Len;
        if (len > sizeof(rq->Data)) { len = sizeof(rq->Data); }

        urb = (PURB)ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(struct _URB_CONTROL_TRANSFER), GTAG);
        buf = (PUCHAR)ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(rq->Data), GTAG);
        if (urb == NULL || buf == NULL) {
            if (urb != NULL) { ExFreePool(urb); }
            if (buf != NULL) { ExFreePool(buf); }
            status = STATUS_INSUFFICIENT_RESOURCES;
            break;
        }
        RtlZeroMemory(urb, sizeof(struct _URB_CONTROL_TRANSFER));
        RtlZeroMemory(buf, sizeof(rq->Data));
        isIn = (rq->Setup[0] & 0x80) != 0;
        if (!isIn && len > 0) { RtlCopyMemory(buf, rq->Data, len); }

        urb->UrbHeader.Length = (USHORT)sizeof(struct _URB_CONTROL_TRANSFER);
        urb->UrbHeader.Function = URB_FUNCTION_CONTROL_TRANSFER;
        urb->UrbHeader.Status = USBD_STATUS_SUCCESS;
        urb->UrbControlTransfer.PipeHandle = NULL;
        urb->UrbControlTransfer.TransferFlags =
            (isIn ? USBD_TRANSFER_DIRECTION_IN : 0) | USBD_SHORT_TRANSFER_OK |
            USBD_DEFAULT_PIPE_TRANSFER;
        urb->UrbControlTransfer.TransferBufferLength = len;
        urb->UrbControlTransfer.TransferBuffer = buf;
        RtlCopyMemory(urb->UrbControlTransfer.SetupPacket, rq->Setup, 8);

        st2 = GateRawSubmit(pdo, urb, 15000);
        if (st2 == STATUS_IO_TIMEOUT) {
            /* kuyrukta kaldi: urb/buf'a dokunma (sizinti) */
            rq->Status = (ULONG)USBD_STATUS_TIMEOUT;
            rq->Actual = 0;
        } else {
            rq->Status = (ULONG)urb->UrbHeader.Status;
            rq->Actual = urb->UrbControlTransfer.TransferBufferLength;
            if (isIn) {
                ULONG n = rq->Actual;
                if (n > len) { n = len; }
                if (n > 0) { RtlCopyMemory(rq->Data, buf, n); }
            }
            ExFreePool(urb);
            ExFreePool(buf);
        }
        info = sizeof(GATE_RAW_XFER);
        status = STATUS_SUCCESS;
        break;
    }

    case IOCTL_GATE_PING: {
        PGATE_PING p;
        if (sp->Parameters.DeviceIoControl.OutputBufferLength < sizeof(GATE_PING)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        p = (PGATE_PING)Irp->AssociatedIrp.SystemBuffer;
        p->Magic = GATE_MAGIC;
        p->Version = GATE_VERSION | ((ULONG)GATE_STAGE << 8);
        p->PortCount = 0;
        /* surum imzasi: GATE_URB_XFER boyu. Kullanici modu bekledigi boyla karsilastirir;
           eski surucu 0 doner → ensure_stub stub surucusunu yeniler. */
        p->Reserved = (ULONG)sizeof(GATE_URB_XFER);
        {
            PGATE_DEV fdo0 = (PGATE_DEV)g_Fdo->DeviceExtension;
            ULONG k;
            for (k = 0; k < GATE_MAX_PORTS; k++) { if (fdo0->Ports[k].Present) { p->PortCount++; } }
        }
        info = sizeof(GATE_PING);
        status = STATUS_SUCCESS;
        break;
    }

    case IOCTL_GATE_STATUS: {
        PGATE_STATUS st;
        PGATE_DEV fdo = (PGATE_DEV)g_Fdo->DeviceExtension;
        ULONG i;
        if (sp->Parameters.DeviceIoControl.OutputBufferLength < sizeof(GATE_STATUS)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        st = (PGATE_STATUS)Irp->AssociatedIrp.SystemBuffer;
        RtlZeroMemory(st, sizeof(*st));
        st->Version = GATE_VERSION;
        for (i = 0; i < GATE_MAX_PORTS; i++) {
            if (!fdo->Ports[i].Present) { continue; }
            st->Ports[st->PortCount].Present = 1;
            st->Ports[st->PortCount].Vid = fdo->Ports[i].Vid;
            st->Ports[st->PortCount].Pid = fdo->Ports[i].Pid;
            st->Ports[st->PortCount].Speed = fdo->Ports[i].Speed;
            st->Ports[st->PortCount].Resets = fdo->Ports[i].Resets;
            GateCopyFixed(st->Ports[st->PortCount].BusId, 32, fdo->Ports[i].BusId);
            st->PortCount++;
        }
        for (i = 0; i < 24; i++) { st->Dbg[i] = fdo->Dbg[i]; }
        info = sizeof(GATE_STATUS);
        status = STATUS_SUCCESS;
        break;
    }

    case IOCTL_GATE_URB_WAIT: {
        PGATE_DEV fdo = (PGATE_DEV)g_Fdo->DeviceExtension;
        PGATE_URB_XFER x;
        PLIST_ENTRY e;
        PIRP urbp;
        PURB u;
        ULONG i, slot = 0xFFFFFFFF, len;
        if (sp->Parameters.DeviceIoControl.OutputBufferLength < sizeof(GATE_URB_XFER)) { status = STATUS_BUFFER_TOO_SMALL; break; }
        x = (PGATE_URB_XFER)Irp->AssociatedIrp.SystemBuffer;
        RtlZeroMemory(x, sizeof(*x));
        e = ExInterlockedRemoveHeadList(&fdo->UrbHead, &fdo->UrbLock);
        if (e == NULL && g_Stub != NULL) {
            PGATE_DEV se = (PGATE_DEV)g_Stub->DeviceExtension;
            e = ExInterlockedRemoveHeadList(&se->UrbHead, &se->UrbLock);
            if (e != NULL) { fdo = se; }   /* stub kaynagi: Port = 0 */
        }
        if (e == NULL) { status = STATUS_NO_MORE_ENTRIES; break; }
        urbp = CONTAINING_RECORD(e, IRP, Tail.Overlay.ListEntry);
        u = GateUrbFromIrp(urbp);
        if (u == NULL) { GateComplete(urbp, STATUS_INVALID_PARAMETER, 0); status = STATUS_NO_MORE_ENTRIES; break; }
        for (i = 0; i < GATE_URB_SLOTS; i++) { if (fdo->UrbSlots[i] == NULL) { slot = i; break; } }
        if (slot == 0xFFFFFFFF) { GateComplete(urbp, STATUS_INSUFFICIENT_RESOURCES, 0); status = STATUS_NO_MORE_ENTRIES; break; }
        fdo->UrbSlots[slot] = urbp;
        if (fdo->IsStub) {
            x->Port = 0;    /* kaynak: gercek cihaz ustundeki stub */
        } else {
            PDEVICE_OBJECT pdoobj = ((PIO_STACK_LOCATION)IoGetCurrentIrpStackLocation(urbp))->DeviceObject;
            PGATE_DEV pe = (PGATE_DEV)pdoobj->DeviceExtension;
            x->Port = (pe != NULL && pe->Sig == SIG_PDO) ? (pe->PortIndex + 1) : 0;
        }
        x->Function = u->UrbHeader.Function;
        x->Tag = slot;
        x->Endpoint = 0;
        len = 0;
        {
            UCHAR ctl[8];
            BOOLEAN isCtl = FALSE;
            if (u->UrbHeader.Function == URB_FUNCTION_CONTROL_TRANSFER) {
                RtlCopyMemory(ctl, u->UrbControlTransfer.SetupPacket, 8);
                isCtl = TRUE;
            } else if (GateUrbCtlSetup(u, ctl)) {
                isCtl = TRUE;   /* vendor/class/status/feature → kontrol transferi gibi tasinir */
            }
            if (isCtl) {
                PUCHAR tb = NULL;
                x->Function = URB_FUNCTION_CONTROL_TRANSFER;   /* kanalda tek bicim: kontrol transferi */
                RtlCopyMemory(x->Setup, ctl, 8);
                len = GateUrbIsFeature(u->UrbHeader.Function) ? 0 : u->UrbControlTransfer.TransferBufferLength;
                if (len > sizeof(x->Data)) { len = sizeof(x->Data); }
                if ((x->Setup[0] & 0x80) == 0) {
                    /* OUT: veriyi kanala ver */
                    if (len > 0) {
                        tb = (u->UrbControlTransfer.TransferBuffer != NULL)
                                 ? (PUCHAR)u->UrbControlTransfer.TransferBuffer
                                 : ((u->UrbControlTransfer.TransferBufferMDL != NULL)
                                        ? (PUCHAR)MmGetSystemAddressForMdlSafe(
                                              u->UrbControlTransfer.TransferBufferMDL,
                                              NormalPagePriority | MdlMappingNoExecute)
                                        : NULL);
                        if (tb != NULL) { RtlCopyMemory(x->Data, tb, len); }
                    }
                    x->BufferLen = len;
                } else {
                    /* IN: veri cevapta gelecek */
                    x->BufferLen = len;
                }
            } else if (u->UrbHeader.Function == URB_FUNCTION_ABORT_PIPE ||
                       u->UrbHeader.Function == URB_FUNCTION_SYNC_RESET_PIPE ||
                       u->UrbHeader.Function == URB_FUNCTION_SYNC_CLEAR_STALL ||
                       u->UrbHeader.Function == URB_FUNCTION_SYNC_RESET_PIPE_AND_CLEAR_STALL) {
                /* boru idaresi (stall/halt temizligi, pipe reset): cihaz tarafinda
                   gercek URB olarak uygulanmali — yerelde yanitlamak cihazdaki HALT'i birakir. */
                x->Endpoint = (UCHAR)((ULONG_PTR)u->UrbPipeRequest.PipeHandle & 0xFF);
                x->BufferLen = 0;
                if (fdo != NULL) { fdo->Dbg[5] = (ULONG)u->UrbHeader.Function; fdo->Dbg[6]++; }
            } else if (u->UrbHeader.Function == URB_FUNCTION_BULK_OR_INTERRUPT_TRANSFER) {
                UCHAR ea = (UCHAR)((ULONG_PTR)u->UrbBulkOrInterruptTransfer.PipeHandle & 0xFF);
                len = u->UrbBulkOrInterruptTransfer.TransferBufferLength;
                x->Endpoint = ea;
                if (len > sizeof(x->Data)) { len = sizeof(x->Data); }
                if ((ea & 0x80) == 0 && len > 0) {
                    /* OUT: veriyi kanala ver */
                    PUCHAR tb = (u->UrbBulkOrInterruptTransfer.TransferBuffer != NULL)
                                    ? (PUCHAR)u->UrbBulkOrInterruptTransfer.TransferBuffer
                                    : ((u->UrbBulkOrInterruptTransfer.TransferBufferMDL != NULL)
                                           ? (PUCHAR)MmGetSystemAddressForMdlSafe(
                                                 u->UrbBulkOrInterruptTransfer.TransferBufferMDL,
                                                 NormalPagePriority | MdlMappingNoExecute)
                                           : NULL);
                    if (tb != NULL) { RtlCopyMemory(x->Data, tb, len); }
                }
                x->BufferLen = len;
            } else {
                /* tanimadigimiz URB: bos istek olarak kanala ver, basarili tamamla */
                x->BufferLen = 0;
            }
        }
        status = STATUS_SUCCESS;
        info = sizeof(GATE_URB_XFER);
        break;
    }

    case IOCTL_GATE_URB_DONE: {
        PGATE_DEV fdo = (PGATE_DEV)g_Fdo->DeviceExtension;
        PGATE_URB_XFER x;
        PIRP urbp;
        PURB u;
        ULONG len;
        if (sp->Parameters.DeviceIoControl.InputBufferLength < sizeof(GATE_URB_XFER)) { status = STATUS_BUFFER_TOO_SMALL; break; }
        x = (PGATE_URB_XFER)Irp->AssociatedIrp.SystemBuffer;
        if (x->Tag >= GATE_URB_SLOTS || fdo->UrbSlots[x->Tag] == NULL) { status = STATUS_INVALID_PARAMETER; break; }
        urbp = (PIRP)fdo->UrbSlots[x->Tag];
        fdo->UrbSlots[x->Tag] = NULL;
        u = GateUrbFromIrp(urbp);
        if (u != NULL) {
            UCHAR ctl2[8];
            BOOLEAN isCtl2 = FALSE;
            len = x->BufferLen; if (len > sizeof(x->Data)) { len = sizeof(x->Data); }
            if (u->UrbHeader.Function == URB_FUNCTION_CONTROL_TRANSFER) {
                RtlCopyMemory(ctl2, u->UrbControlTransfer.SetupPacket, 8);
                isCtl2 = TRUE;
            } else if (GateUrbCtlSetup(u, ctl2)) {
                isCtl2 = TRUE;
            }
            if (isCtl2) {
                BOOLEAN in = (ctl2[0] & 0x80) != 0;
                if (in && len > 0) {
                    PUCHAR tb = (u->UrbControlTransfer.TransferBuffer != NULL)
                                    ? (PUCHAR)u->UrbControlTransfer.TransferBuffer
                                    : ((u->UrbControlTransfer.TransferBufferMDL != NULL)
                                           ? (PUCHAR)MmGetSystemAddressForMdlSafe(
                                                 u->UrbControlTransfer.TransferBufferMDL,
                                                 NormalPagePriority | MdlMappingNoExecute)
                                           : NULL);
                    if (tb != NULL) { RtlCopyMemory(tb, x->Data, len); }
                }
                if (!GateUrbIsFeature(u->UrbHeader.Function)) {
                    u->UrbControlTransfer.TransferBufferLength = len;
                }
            } else if (u->UrbHeader.Function == URB_FUNCTION_BULK_OR_INTERRUPT_TRANSFER) {
                UCHAR ea = (UCHAR)((ULONG_PTR)u->UrbBulkOrInterruptTransfer.PipeHandle & 0xFF);
                if ((ea & 0x80) != 0 && len > 0) {
                    PUCHAR tb = (u->UrbBulkOrInterruptTransfer.TransferBuffer != NULL)
                                    ? (PUCHAR)u->UrbBulkOrInterruptTransfer.TransferBuffer
                                    : ((u->UrbBulkOrInterruptTransfer.TransferBufferMDL != NULL)
                                           ? (PUCHAR)MmGetSystemAddressForMdlSafe(
                                                 u->UrbBulkOrInterruptTransfer.TransferBufferMDL,
                                                 NormalPagePriority | MdlMappingNoExecute)
                                           : NULL);
                    if (tb != NULL) { RtlCopyMemory(tb, x->Data, len); }
                }
                u->UrbBulkOrInterruptTransfer.TransferBufferLength = len;
            }
            u->UrbHeader.Status = x->Status;
            GateComplete(urbp, (x->Status == 0) ? STATUS_SUCCESS : STATUS_UNSUCCESSFUL, u->UrbHeader.Length);
        } else {
            GateComplete(urbp, STATUS_INVALID_PARAMETER, 0);
        }
        status = STATUS_SUCCESS;
        info = 0;
        break;
    }

    case IOCTL_GATE_SET_DESC: {
        PGATE_DESC_REQ req;
        PGATE_DEV fdo = (PGATE_DEV)g_Fdo->DeviceExtension;
        ULONG idx, len;
        if (sp->Parameters.DeviceIoControl.InputBufferLength < sizeof(GATE_DESC_REQ)) { status = STATUS_BUFFER_TOO_SMALL; break; }
        req = (PGATE_DESC_REQ)Irp->AssociatedIrp.SystemBuffer;
        idx = (req->Port == 0) ? 0 : req->Port - 1;
        if (idx >= GATE_MAX_PORTS) { status = STATUS_INVALID_PARAMETER; break; }
        len = req->DescLen; if (len > sizeof(fdo->Ports[idx].Desc)) { len = sizeof(fdo->Ports[idx].Desc); }
        RtlZeroMemory(fdo->Ports[idx].Desc, sizeof(fdo->Ports[idx].Desc));
        RtlCopyMemory(fdo->Ports[idx].Desc, req->Desc, len);
        fdo->Ports[idx].DescLen = (USHORT)len;
        status = STATUS_SUCCESS; info = 0;
        break;
    }

    case IOCTL_GATE_STUB_XFER: {
        PGATE_URB_XFER x;
        PGATE_DEV stub;
        if (g_Stub == NULL) {
            status = STATUS_DEVICE_NOT_CONNECTED;
            break;
        }
        if (sp->Parameters.DeviceIoControl.InputBufferLength < sizeof(GATE_URB_XFER) ||
            sp->Parameters.DeviceIoControl.OutputBufferLength < sizeof(GATE_URB_XFER)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        if (KeGetCurrentIrql() != PASSIVE_LEVEL) {
            status = STATUS_INVALID_DEVICE_STATE;
            break;
        }
        stub = (PGATE_DEV)g_Stub->DeviceExtension;
        x = (PGATE_URB_XFER)Irp->AssociatedIrp.SystemBuffer;
        status = GateStubSubmit(stub, x);
        info = sizeof(GATE_URB_XFER);
        break;
    }

    case IOCTL_GATE_STUB_INFO: {
        PGATE_STUB_INFO si;
        if (sp->Parameters.DeviceIoControl.OutputBufferLength < sizeof(GATE_STUB_INFO)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        si = (PGATE_STUB_INFO)Irp->AssociatedIrp.SystemBuffer;
        RtlZeroMemory(si, sizeof(*si));
        if (g_Stub != NULL) {
            si->Present = 1;
            si->Vid = g_StubVid;
            si->Pid = g_StubPid;
            si->Speed = 2;
            GateCopyFixed(si->BusId, 32, g_StubBusId);
        }
        info = sizeof(GATE_STUB_INFO);
        status = STATUS_SUCCESS;
        break;
    }

    case IOCTL_GATE_ADD: {
        PGATE_ADD_REQ req;
        PGATE_DEV fdo = (PGATE_DEV)g_Fdo->DeviceExtension;
        ULONG idx;

        if (sp->Parameters.DeviceIoControl.InputBufferLength < sizeof(GATE_ADD_REQ)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        req = (PGATE_ADD_REQ)Irp->AssociatedIrp.SystemBuffer;
        idx = (req->Port == 0) ? 0 : req->Port - 1;
        if (idx >= GATE_MAX_PORTS) {
            status = STATUS_INVALID_PARAMETER;
            break;
        }

        fdo->Ports[idx].Present = TRUE;
        fdo->Ports[idx].Vid = req->Vid;
        fdo->Ports[idx].Pid = req->Pid;
        fdo->Ports[idx].Speed = req->Speed;
        fdo->Ports[idx].Resets = 0;
        GateCopyFixed(fdo->Ports[idx].BusId, 32, req->BusId);

#if GATE_STAGE >= 2
        status = GateCreatePdo(fdo, idx);
#else
        status = STATUS_SUCCESS;
#endif
#if GATE_STAGE >= 3
        if (NT_SUCCESS(status)) {
            IoInvalidateDeviceRelations(fdo->Physical, BusRelations);
        }
#endif
        info = 0;
        break;
    }

    case IOCTL_GATE_REMOVE: {
        PGATE_DEV fdo = (PGATE_DEV)g_Fdo->DeviceExtension;
        ULONG port, idx;

        if (sp->Parameters.DeviceIoControl.InputBufferLength < sizeof(ULONG)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        port = *(ULONG *)Irp->AssociatedIrp.SystemBuffer;
        idx = (port == 0) ? 0 : port - 1;
        if (idx >= GATE_MAX_PORTS) {
            status = STATUS_INVALID_PARAMETER;
            break;
        }
        fdo->Ports[idx].Present = FALSE;
        GatePurgePortUrbs(fdo, idx);
        IoInvalidateDeviceRelations(fdo->Physical, BusRelations);
        status = STATUS_SUCCESS;
        break;
    }

    default:
        status = STATUS_INVALID_DEVICE_REQUEST;
        break;
    }

    GateComplete(Irp, status, info);
    return status;
}

static NTSTATUS GateDispatchControl(PDEVICE_OBJECT DeviceObject, PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);

    UNREFERENCED_PARAMETER(DeviceObject);

    if (sp->MajorFunction == IRP_MJ_CREATE || sp->MajorFunction == IRP_MJ_CLOSE) {
        GateComplete(Irp, STATUS_SUCCESS, 0);
        return STATUS_SUCCESS;
    }
    if (sp->MajorFunction == IRP_MJ_DEVICE_CONTROL) {
        return GateControlIoctl(Irp);
    }
    GateComplete(Irp, STATUS_INVALID_DEVICE_REQUEST, 0);
    return STATUS_INVALID_DEVICE_REQUEST;
}

/* ---- AddDevice / giriş -------------------------------------------------- */

static NTSTATUS GateAddDevice(PDRIVER_OBJECT DriverObject, PDEVICE_OBJECT PhysicalDeviceObject)
{
    NTSTATUS status;
    PDEVICE_OBJECT fdo = NULL;
    PGATE_DEV ext;
    UNICODE_STRING ifname;

    status = IoCreateDevice(DriverObject, sizeof(GATE_DEV), NULL,
                            FILE_DEVICE_CONTROLLER, FILE_DEVICE_SECURE_OPEN,
                            FALSE, &fdo);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    ext = (PGATE_DEV)fdo->DeviceExtension;
    RtlZeroMemory(ext, sizeof(*ext));
    ext->Sig = SIG_FDO;
    ext->Self = fdo;
    InitializeListHead(&ext->UrbHead);
    KeInitializeSpinLock(&ext->UrbLock);
    ext->Physical = PhysicalDeviceObject;
    ext->Lower = IoAttachDeviceToDeviceStack(fdo, PhysicalDeviceObject);
    if (ext->Lower == NULL) {
        IoDeleteDevice(fdo);
        return STATUS_UNSUCCESSFUL;
    }

    fdo->Flags &= ~DO_DEVICE_INITIALIZING;

    /* Cocuk PDO'ya (bizim GateCreatePdo ile yarattigimiz) baglaniyorsak stub FDO'yuz:
     * kontrol cihazi/interface yok, g_Fdo degismez. Root PDO'nun DriverObject'u PnP'nindir. */
    if (PhysicalDeviceObject->DriverObject == DriverObject) {
        return STATUS_SUCCESS;
    }

    /* root cihaz mi (ROOT\USBGATE), gercek USB cihazi mi? -> gercek cihazda stub rolu */
    {
        WCHAR hwid[256];
        ULONG hwidLen = 0;
        BOOLEAN isRoot = TRUE;
        if (NT_SUCCESS(IoGetDeviceProperty(PhysicalDeviceObject, DevicePropertyHardwareID,
                                           sizeof(hwid), hwid, &hwidLen)) && hwidLen >= 4) {
            /* multi-sz: ilk kimlikte "USBGATE" geciyorsa root cihaz (case-insensitive) */
            ULONG k;
            isRoot = FALSE;
            for (k = 0; k + 7 < hwidLen / sizeof(WCHAR) && hwid[k] != 0; k++) {
                WCHAR a = hwid[k], b = hwid[k+1], c = hwid[k+2], d = hwid[k+3], e2 = hwid[k+4], f2 = hwid[k+5], g2 = hwid[k+6];
                if ((a|0x20) == L'u' && (b|0x20) == L's' && (c|0x20) == L'b' && (d|0x20) == L'g' && (e2|0x20) == L'a' && (f2|0x20) == L't' && (g2|0x20) == L'e') { isRoot = TRUE; break; }
            }
        }
        if (!isRoot) {
            /* stub: gercek cihaz. HWID'den VID/PID cikar (or. USB\VID_0403&PID_FA21) */
            ULONG q;
            USHORT vid = 0, pid = 0;
            for (q = 0; q + 8 < hwidLen / sizeof(WCHAR) && hwid[q] != 0; q++) {
                if ((hwid[q] | 0x20) == L'v' && (hwid[q + 1] | 0x20) == L'i' &&
                    (hwid[q + 2] | 0x20) == L'd' && hwid[q + 3] == L'_') {
                    vid = (USHORT)GateParseHex4(&hwid[q + 4]);
                }
                if ((hwid[q] | 0x20) == L'p' && (hwid[q + 1] | 0x20) == L'i' &&
                    (hwid[q + 2] | 0x20) == L'd' && hwid[q + 3] == L'_') {
                    pid = (USHORT)GateParseHex4(&hwid[q + 4]);
                }
            }
            g_StubVid = vid;
            g_StubPid = pid;
            {
                ULONG b = 0;
                b += GateAppendHex4(g_StubBusId + b, vid);
                g_StubBusId[b++] = L':';
                b += GateAppendHex4(g_StubBusId + b, pid);
                g_StubBusId[b] = 0;
            }
            ext->PipesReady = FALSE;
            ext->CfgBusy = 0;
            KeInitializeEvent(&ext->CfgEv, NotificationEvent, FALSE);
            ext->IsStub = TRUE;
            g_Stub = fdo;
            return STATUS_SUCCESS;
        }
    }

    g_Fdo = fdo;

    /* USB host controller olarak görün (USB yığını bu arayüzü arar) */
    status = IoRegisterDeviceInterface(PhysicalDeviceObject,
                                       &GATE_HOST_CONTROLLER_GUID,
                                       NULL, &ifname);
    if (NT_SUCCESS(status)) {
        IoSetDeviceInterfaceState(&ifname, TRUE);
        RtlFreeUnicodeString(&ifname);
    }

    return STATUS_SUCCESS;
}

static VOID GateUnload(PDRIVER_OBJECT DriverObject)
{
    UNICODE_STRING sym;
    ULONG i;

    if (g_Fdo != NULL) {
        PGATE_DEV ext = (PGATE_DEV)g_Fdo->DeviceExtension;
        for (i = 0; i < GATE_MAX_PORTS; i++) {
            if (ext->Ports[i].Pdo != NULL) {
                IoDeleteDevice(ext->Ports[i].Pdo);
                ext->Ports[i].Pdo = NULL;
            }
        }
        if (ext->Lower != NULL) { IoDetachDevice(ext->Lower); }
        IoDeleteDevice(g_Fdo);
        g_Fdo = NULL;
    }

    if (g_Control != NULL) {
        RtlInitUnicodeString(&sym, GATE_SYM_NAME);
        IoDeleteSymbolicLink(&sym);
        IoDeleteDevice(g_Control);
        g_Control = NULL;
    }
    UNREFERENCED_PARAMETER(DriverObject);
}

NTSTATUS DriverEntry(PDRIVER_OBJECT DriverObject, PUNICODE_STRING RegistryPath)
{
    NTSTATUS status;
    ULONG i;
    UNICODE_STRING name, sym;
    PDEVICE_OBJECT ctl = NULL;

    UNREFERENCED_PARAMETER(RegistryPath);

    for (i = 0; i <= IRP_MJ_MAXIMUM_FUNCTION; i++) {
        DriverObject->MajorFunction[i] = GateDispatchControl;
    }
    DriverObject->MajorFunction[IRP_MJ_PNP] = GateDispatch;
    DriverObject->MajorFunction[IRP_MJ_INTERNAL_DEVICE_CONTROL] = GateDispatch;
    DriverObject->MajorFunction[IRP_MJ_POWER] = GateDispatch;
    DriverObject->DriverExtension->AddDevice = GateAddDevice;
    DriverObject->DriverUnload = GateUnload;

    RtlInitUnicodeString(&name, GATE_DEV_NAME);
    status = IoCreateDevice(DriverObject, 0, &name, FILE_DEVICE_UNKNOWN,
                            FILE_DEVICE_SECURE_OPEN, FALSE, &ctl);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    RtlInitUnicodeString(&sym, GATE_SYM_NAME);
    status = IoCreateSymbolicLink(&sym, &name);
    if (!NT_SUCCESS(status)) {
        IoDeleteDevice(ctl);
        return status;
    }
    ctl->Flags &= ~DO_DEVICE_INITIALIZING;
    g_Control = ctl;

    DbgPrint("USBGATE: yuklendi (surum %u)\n", GATE_VERSION);
    return STATUS_SUCCESS;
}
