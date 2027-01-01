/*
 * usb_descriptors.h — VHUB sanal cihazı için USB tanımlayıcıları (AŞAMA 3)
 *
 * usbccgp.sys cihazı başlatırken bu tanımlayıcıları URB ile ister.
 * Yapı: 1 arayüz (vendor-specific 0xFF), 2 bulk endpoint (IN 0x81 / OUT 0x02).
 * Satıcı/ürün kimlikleri çalışma anında VHUB_CHILD_ID'den doldurulur.
 */
#ifndef VHUB_USB_DESCRIPTORS_H
#define VHUB_USB_DESCRIPTORS_H

#include <ntddk.h>

#define VHUB_DESC_DEVICE        1
#define VHUB_DESC_CONFIG        2
#define VHUB_DESC_STRING        3
#define VHUB_DESC_INTERFACE     4
#define VHUB_DESC_ENDPOINT      5

#define VHUB_EP_IN              0x81
#define VHUB_EP_OUT             0x02
#define VHUB_EP_MAX_PACKET      512

#pragma pack(push, 1)

typedef struct _VHUB_USB_DEVICE_DESCRIPTOR {
    UCHAR  bLength;
    UCHAR  bDescriptorType;
    USHORT bcdUSB;
    UCHAR  bDeviceClass;
    UCHAR  bDeviceSubClass;
    UCHAR  bDeviceProtocol;
    UCHAR  bMaxPacketSize0;
    USHORT idVendor;
    USHORT idProduct;
    USHORT bcdDevice;
    UCHAR  iManufacturer;
    UCHAR  iProduct;
    UCHAR  iSerialNumber;
    UCHAR  bNumConfigurations;
} VHUB_USB_DEVICE_DESCRIPTOR, *PVHUB_USB_DEVICE_DESCRIPTOR;

typedef struct _VHUB_USB_CONFIG_DESCRIPTOR {
    UCHAR  bLength;
    UCHAR  bDescriptorType;
    USHORT wTotalLength;
    UCHAR  bNumInterfaces;
    UCHAR  bConfigurationValue;
    UCHAR  iConfiguration;
    UCHAR  bmAttributes;
    UCHAR  bMaxPower;
} VHUB_USB_CONFIG_DESCRIPTOR, *PVHUB_USB_CONFIG_DESCRIPTOR;

typedef struct _VHUB_USB_INTERFACE_DESCRIPTOR {
    UCHAR bLength;
    UCHAR bDescriptorType;
    UCHAR bInterfaceNumber;
    UCHAR bAlternateSetting;
    UCHAR bNumEndpoints;
    UCHAR bInterfaceClass;
    UCHAR bInterfaceSubClass;
    UCHAR bInterfaceProtocol;
    UCHAR iInterface;
} VHUB_USB_INTERFACE_DESCRIPTOR, *PVHUB_USB_INTERFACE_DESCRIPTOR;

typedef struct _VHUB_USB_ENDPOINT_DESCRIPTOR {
    UCHAR  bLength;
    UCHAR  bDescriptorType;
    UCHAR  bEndpointAddress;
    UCHAR  bmAttributes;      /* 0x02 = bulk */
    USHORT wMaxPacketSize;
    UCHAR  bInterval;
} VHUB_USB_ENDPOINT_DESCRIPTOR, *PVHUB_USB_ENDPOINT_DESCRIPTOR;

typedef struct _VHUB_USB_CONFIG_SET {
    VHUB_USB_CONFIG_DESCRIPTOR    Config;
    VHUB_USB_INTERFACE_DESCRIPTOR Interface;
    VHUB_USB_ENDPOINT_DESCRIPTOR  EpIn;
    VHUB_USB_ENDPOINT_DESCRIPTOR  EpOut;
} VHUB_USB_CONFIG_SET, *PVHUB_USB_CONFIG_SET;

#pragma pack(pop)

#define VHUB_CONFIG_TOTAL (sizeof(VHUB_USB_CONFIG_SET))

/* --- tanımlayıcı doldurucular ------------------------------------------- */

static __inline VOID VhubBuildDeviceDescriptor(
    PVHUB_USB_DEVICE_DESCRIPTOR d, USHORT vid, USHORT pid)
{
    RtlZeroMemory(d, sizeof(*d));
    d->bLength            = sizeof(*d);
    d->bDescriptorType    = VHUB_DESC_DEVICE;
    d->bcdUSB             = 0x0200;      /* USB 2.0 */
    d->bDeviceClass       = 0x00;        /* sınıf arayüzde tanımlı (composite) */
    d->bDeviceSubClass    = 0x00;
    d->bDeviceProtocol    = 0x00;
    d->bMaxPacketSize0    = 64;
    d->idVendor           = vid;
    d->idProduct          = pid;
    d->bcdDevice          = 0x0100;
    d->iManufacturer      = 0;
    d->iProduct           = 0;
    d->iSerialNumber      = 0;
    d->bNumConfigurations = 1;
}

static __inline VOID VhubBuildConfigSet(PVHUB_USB_CONFIG_SET c)
{
    RtlZeroMemory(c, sizeof(*c));

    c->Config.bLength             = sizeof(VHUB_USB_CONFIG_DESCRIPTOR);
    c->Config.bDescriptorType     = VHUB_DESC_CONFIG;
    c->Config.wTotalLength        = (USHORT)sizeof(VHUB_USB_CONFIG_SET);
    c->Config.bNumInterfaces      = 1;
    c->Config.bConfigurationValue = 1;
    c->Config.iConfiguration      = 0;
    c->Config.bmAttributes        = 0x80;   /* bus powered */
    c->Config.bMaxPower           = 50;     /* 100 mA */

    c->Interface.bLength            = sizeof(VHUB_USB_INTERFACE_DESCRIPTOR);
    c->Interface.bDescriptorType    = VHUB_DESC_INTERFACE;
    c->Interface.bInterfaceNumber   = 0;
    c->Interface.bAlternateSetting  = 0;
    c->Interface.bNumEndpoints      = 2;
    c->Interface.bInterfaceClass    = 0xFF;  /* vendor specific (VAS5054A benzeri) */
    c->Interface.bInterfaceSubClass = 0x00;
    c->Interface.bInterfaceProtocol = 0x00;
    c->Interface.iInterface         = 0;

    c->EpIn.bLength          = sizeof(VHUB_USB_ENDPOINT_DESCRIPTOR);
    c->EpIn.bDescriptorType  = VHUB_DESC_ENDPOINT;
    c->EpIn.bEndpointAddress = VHUB_EP_IN;
    c->EpIn.bmAttributes     = 0x02;         /* bulk */
    c->EpIn.wMaxPacketSize   = VHUB_EP_MAX_PACKET;
    c->EpIn.bInterval        = 0;

    c->EpOut.bLength          = sizeof(VHUB_USB_ENDPOINT_DESCRIPTOR);
    c->EpOut.bDescriptorType  = VHUB_DESC_ENDPOINT;
    c->EpOut.bEndpointAddress = VHUB_EP_OUT;
    c->EpOut.bmAttributes     = 0x02;
    c->EpOut.wMaxPacketSize   = VHUB_EP_MAX_PACKET;
    c->EpOut.bInterval        = 0;
}

#endif /* VHUB_USB_DESCRIPTORS_H */
