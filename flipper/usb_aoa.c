#include "usb_aoa.h"
#include "behead_core.h"

#include <furi.h>
#include <furi_hal_power.h>
#include <furi_hal_usb.h>
#include <stdlib.h>
#include <string.h>
#include <usb.h>
#include <usb_std.h>

#define AOA_EP0_SIZE        8
#define AOA_EP_IN           0x81
#define AOA_EP_OUT          0x02
#define AOA_EP_SIZE         64
#define AOA_RX_STREAM_SIZE  2048
#define AOA_TX_TIMEOUT_MS   5000
#define AOA_REENUM_DELAY_MS 250
/* wIndex value on RELEASE (0xbe/0x6568) requesting an immediate MCU reset from USB EP0 ISR */
#define AOA_RELEASE_REBOOT  1

/* VID/PID matching crates/aap/src/accessory.rs */
#define AOA_INITIAL_VID   0x12d1
#define AOA_INITIAL_PID   0x107e
#define AOA_ACCESSORY_VID 0x18d1
#define AOA_ACCESSORY_PID 0x2d00

struct __attribute__((packed)) AoaConfigDesc {
    struct usb_config_descriptor config;
    struct usb_interface_descriptor intf;
    struct usb_endpoint_descriptor ep_in;
    struct usb_endpoint_descriptor ep_out;
};

static struct usb_device_descriptor aoa_dev_desc_initial = {
    .bLength = sizeof(struct usb_device_descriptor),
    .bDescriptorType = USB_DTYPE_DEVICE,
    .bcdUSB = VERSION_BCD(2, 0, 0),
    .bDeviceClass = 0x00,
    .bDeviceSubClass = 0x00,
    .bDeviceProtocol = 0x00,
    .bMaxPacketSize0 = AOA_EP0_SIZE,
    .idVendor = AOA_INITIAL_VID,
    .idProduct = AOA_INITIAL_PID,
    .bcdDevice = VERSION_BCD(1, 0, 0),
    .iManufacturer = 1,
    .iProduct = 2,
    .iSerialNumber = 3,
    .bNumConfigurations = 1,
};

static struct usb_device_descriptor aoa_dev_desc_accessory = {
    .bLength = sizeof(struct usb_device_descriptor),
    .bDescriptorType = USB_DTYPE_DEVICE,
    .bcdUSB = VERSION_BCD(2, 0, 0),
    .bDeviceClass = 0x00,
    .bDeviceSubClass = 0x00,
    .bDeviceProtocol = 0x00,
    .bMaxPacketSize0 = AOA_EP0_SIZE,
    .idVendor = AOA_ACCESSORY_VID,
    .idProduct = AOA_ACCESSORY_PID,
    .bcdDevice = VERSION_BCD(1, 0, 0),
    .iManufacturer = 1,
    .iProduct = 2,
    .iSerialNumber = 3,
    .bNumConfigurations = 1,
};

static const struct AoaConfigDesc aoa_cfg_desc = {
    .config =
        {
            .bLength = sizeof(struct usb_config_descriptor),
            .bDescriptorType = USB_DTYPE_CONFIGURATION,
            .wTotalLength = sizeof(struct AoaConfigDesc),
            .bNumInterfaces = 1,
            .bConfigurationValue = 1,
            .iConfiguration = NO_DESCRIPTOR,
            .bmAttributes = USB_CFG_ATTR_RESERVED,
            .bMaxPower = USB_CFG_POWER_MA(500),
        },
    .intf =
        {
            .bLength = sizeof(struct usb_interface_descriptor),
            .bDescriptorType = USB_DTYPE_INTERFACE,
            .bInterfaceNumber = 0,
            .bAlternateSetting = 0,
            .bNumEndpoints = 2,
            .bInterfaceClass = USB_CLASS_VENDOR,
            .bInterfaceSubClass = USB_SUBCLASS_VENDOR,
            .bInterfaceProtocol = 0x00,
            .iInterface = NO_DESCRIPTOR,
        },
    .ep_in =
        {
            .bLength = sizeof(struct usb_endpoint_descriptor),
            .bDescriptorType = USB_DTYPE_ENDPOINT,
            .bEndpointAddress = AOA_EP_IN,
            .bmAttributes = USB_EPTYPE_BULK,
            .wMaxPacketSize = AOA_EP_SIZE,
            .bInterval = 0,
        },
    .ep_out =
        {
            .bLength = sizeof(struct usb_endpoint_descriptor),
            .bDescriptorType = USB_DTYPE_ENDPOINT,
            .bEndpointAddress = AOA_EP_OUT,
            .bmAttributes = USB_EPTYPE_BULK,
            .wMaxPacketSize = AOA_EP_SIZE,
            .bInterval = 0,
        },
};

static const struct usb_string_descriptor str_manuf = USB_STRING_DESC("khimaros");
static const struct usb_string_descriptor str_prod = USB_STRING_DESC("behead");
static const struct usb_string_descriptor str_serial = USB_STRING_DESC("0001");

struct UsbAoa {
    FuriHalUsbInterface* prev_if;
    bool was_locked;
    usbd_device* dev;
    FuriStreamBuffer* rx_stream;
    FuriSemaphore* tx_sem;
    volatile UsbAoaState state;
    volatile bool configured;
    volatile bool switch_pending;
    volatile bool reset_pending;
    volatile bool release_requested;
    volatile bool rx_paused;
    volatile bool aborted;
    uint8_t ver_reply[2];
};

static UsbAoa* g_aoa = NULL;

static void aoa_ep_rx_cb(usbd_device* dev, uint8_t event, uint8_t ep) {
    if(event != usbd_evt_eprx || !g_aoa) return;
    if(furi_stream_buffer_spaces_available(g_aoa->rx_stream) < AOA_EP_SIZE) {
        /* leave packet in STM32 USB PMA so hardware NAKs the host instead of dropping bytes */
        g_aoa->rx_paused = true;
        return;
    }
    uint8_t pkt[AOA_EP_SIZE];
    int32_t n = usbd_ep_read(dev, ep, pkt, sizeof(pkt));
    if(n > 0) {
        furi_stream_buffer_send(g_aoa->rx_stream, pkt, (size_t)n, 0);
    }
}

static void aoa_ep_tx_cb(usbd_device* dev, uint8_t event, uint8_t ep) {
    (void)dev;
    (void)ep;
    if(event == usbd_evt_eptx && g_aoa) {
        furi_semaphore_release(g_aoa->tx_sem);
    }
}

static void aoa_reboot_cb(usbd_device* dev, usbd_ctlreq* req) {
    (void)dev;
    (void)req;
    furi_hal_power_reset();
}

static usbd_respond aoa_control(usbd_device* dev, usbd_ctlreq* req, usbd_rqc_callback* callback) {
    if((req->bmRequestType & USB_REQ_TYPE) != USB_REQ_VENDOR || !g_aoa) {
        return usbd_fail;
    }
    uint8_t setup[8] = {
        req->bmRequestType,
        req->bRequest,
        (uint8_t)(req->wValue & 0xff),
        (uint8_t)(req->wValue >> 8),
        (uint8_t)(req->wIndex & 0xff),
        (uint8_t)(req->wIndex >> 8),
        (uint8_t)(req->wLength & 0xff),
        (uint8_t)(req->wLength >> 8),
    };
    uint8_t action = behead_fz_aoa_reply(setup, g_aoa->ver_reply);
    if(action == 1) {
        dev->status.data_ptr = g_aoa->ver_reply;
        dev->status.data_count = 2;
        return usbd_ack;
    }
    if(action == 2) {
        return usbd_ack;
    }
    if(action == 3) {
        if(g_aoa->state == UsbAoaStateWaiting) {
            g_aoa->state = UsbAoaStateSwitching;
            g_aoa->switch_pending = true;
        }
        return usbd_ack;
    }
    if(action == 4) {
        if(req->wIndex == AOA_RELEASE_REBOOT) {
            *callback = aoa_reboot_cb;
            return usbd_ack;
        }
        g_aoa->release_requested = true;
        g_aoa->aborted = true;
        furi_semaphore_release(g_aoa->tx_sem);
        return usbd_ack;
    }
    return usbd_fail;
}

static usbd_respond aoa_set_config(usbd_device* dev, uint8_t cfg) {
    if(cfg == 0) {
        usbd_ep_deconfig(dev, AOA_EP_IN);
        usbd_ep_deconfig(dev, AOA_EP_OUT);
        usbd_reg_endpoint(dev, AOA_EP_IN, NULL);
        usbd_reg_endpoint(dev, AOA_EP_OUT, NULL);
        if(g_aoa) {
            g_aoa->configured = false;
            g_aoa->rx_paused = false;
            if(g_aoa->state == UsbAoaStateAccessory) {
                g_aoa->reset_pending = true;
            }
            furi_semaphore_release(g_aoa->tx_sem);
        }
        return usbd_ack;
    }
    if(cfg == 1) {
        usbd_ep_config(dev, AOA_EP_IN, USB_EPTYPE_BULK, AOA_EP_SIZE);
        usbd_ep_config(dev, AOA_EP_OUT, USB_EPTYPE_BULK, AOA_EP_SIZE);
        usbd_reg_endpoint(dev, AOA_EP_IN, aoa_ep_tx_cb);
        usbd_reg_endpoint(dev, AOA_EP_OUT, aoa_ep_rx_cb);
        if(g_aoa) {
            g_aoa->configured = true;
            g_aoa->rx_paused = false;
            furi_semaphore_release(g_aoa->tx_sem);
        }
        return usbd_ack;
    }
    return usbd_fail;
}

static void aoa_init(usbd_device* dev, FuriHalUsbInterface* intf, void* ctx) {
    (void)intf;
    (void)ctx;
    if(g_aoa) {
        g_aoa->dev = dev;
        g_aoa->configured = false;
        g_aoa->rx_paused = false;
    }
    usbd_reg_config(dev, aoa_set_config);
    usbd_reg_control(dev, aoa_control);
    usbd_connect(dev, true);
}

static void aoa_deinit(usbd_device* dev) {
    usbd_reg_config(dev, NULL);
    usbd_reg_control(dev, NULL);
    if(g_aoa) {
        g_aoa->configured = false;
        g_aoa->rx_paused = false;
        g_aoa->dev = NULL;
    }
}

static void aoa_nop(usbd_device* dev) {
    (void)dev;
}

static FuriHalUsbInterface usb_aoa_initial = {
    .init = aoa_init,
    .deinit = aoa_deinit,
    .wakeup = aoa_nop,
    .suspend = aoa_nop,
    .dev_descr = &aoa_dev_desc_initial,
    .str_manuf_descr = (void*)&str_manuf,
    .str_prod_descr = (void*)&str_prod,
    .str_serial_descr = (void*)&str_serial,
    .cfg_descr = (void*)&aoa_cfg_desc,
};

static FuriHalUsbInterface usb_aoa_accessory = {
    .init = aoa_init,
    .deinit = aoa_deinit,
    .wakeup = aoa_nop,
    .suspend = aoa_nop,
    .dev_descr = &aoa_dev_desc_accessory,
    .str_manuf_descr = (void*)&str_manuf,
    .str_prod_descr = (void*)&str_prod,
    .str_serial_descr = (void*)&str_serial,
    .cfg_descr = (void*)&aoa_cfg_desc,
};

UsbAoa* usb_aoa_start(void) {
    UsbAoa* aoa = calloc(1, sizeof(UsbAoa));
    aoa->rx_stream = furi_stream_buffer_alloc(AOA_RX_STREAM_SIZE, 1);
    aoa->tx_sem = furi_semaphore_alloc(1, 1);
    aoa->state = UsbAoaStateWaiting;
    aoa->prev_if = furi_hal_usb_get_config();
    aoa->was_locked = furi_hal_usb_is_locked();
    g_aoa = aoa;

    furi_hal_usb_unlock();
    furi_hal_usb_set_config(&usb_aoa_initial, NULL);
    return aoa;
}

void usb_aoa_abort(UsbAoa* aoa) {
    if(!aoa) return;
    aoa->aborted = true;
    furi_semaphore_release(aoa->tx_sem);
}

void usb_aoa_stop(UsbAoa* aoa) {
    if(!aoa) return;
    aoa->aborted = true;
    FuriHalUsbInterface* prev = aoa->prev_if;
    bool was_locked = aoa->was_locked;
    g_aoa = NULL;
    furi_hal_usb_set_config(prev, NULL);
    if(was_locked) {
        furi_hal_usb_lock();
    }
    furi_stream_buffer_free(aoa->rx_stream);
    furi_semaphore_free(aoa->tx_sem);
    free(aoa);
}

UsbAoaState usb_aoa_state(const UsbAoa* aoa) {
    return aoa ? aoa->state : UsbAoaStateWaiting;
}

bool usb_aoa_poll_switch(UsbAoa* aoa) {
    if(!aoa) return false;
    if(aoa->switch_pending) {
        aoa->switch_pending = false;
        aoa->reset_pending = false;
        aoa->rx_paused = false;
        furi_stream_buffer_reset(aoa->rx_stream);
        aoa->state = UsbAoaStateAccessory;
        /* furi_hal_usb_set_config disconnects, waits 500ms, and starts the new descriptor */
        furi_hal_usb_set_config(&usb_aoa_accessory, NULL);
        return true;
    }
    if(aoa->reset_pending) {
        aoa->reset_pending = false;
        /* do not flush rx_stream here: the new host may already have sent VersionRequest
         * right after SET_CONFIGURATION(1), before worker_fn polled reset_pending */
        return true;
    }
    return false;
}

bool usb_aoa_release_requested(const UsbAoa* aoa) {
    return aoa && aoa->release_requested;
}

size_t usb_aoa_read(UsbAoa* aoa, uint8_t* dst, size_t max_len, uint32_t timeout_ms) {
    if(!aoa || aoa->aborted) return 0;
    if(aoa->state != UsbAoaStateAccessory) {
        if(timeout_ms) furi_delay_ms(timeout_ms);
        return 0;
    }
    uint32_t wait = aoa->rx_paused ? 0 : timeout_ms;
    size_t got = furi_stream_buffer_receive(aoa->rx_stream, dst, max_len, wait);
    /* once rx_stream is empty, pull the single paused PMA packet directly into dst+got in strict FIFO order
     * before re-arming EP_OUT; no RX ISR can fire while rx_paused is true */
    if(aoa->rx_paused && aoa->configured && aoa->dev && got + AOA_EP_SIZE <= max_len &&
       furi_stream_buffer_is_empty(aoa->rx_stream)) {
        aoa->rx_paused = false;
        int32_t n = usbd_ep_read(aoa->dev, AOA_EP_OUT, dst + got, AOA_EP_SIZE);
        if(n > 0) {
            got += (size_t)n;
        }
    }
    return got;
}

bool usb_aoa_write(UsbAoa* aoa, const uint8_t* data, size_t len, uint32_t timeout_ms) {
    if(!aoa || aoa->aborted || aoa->state != UsbAoaStateAccessory || aoa->reset_pending) {
        return false;
    }
    size_t sent = 0;
    while(sent < len) {
        if(aoa->aborted || !aoa->configured || !aoa->dev) return false;
        if(furi_semaphore_acquire(aoa->tx_sem, timeout_ms ? timeout_ms : AOA_TX_TIMEOUT_MS) !=
           FuriStatusOk) {
            return false;
        }
        if(aoa->aborted || !aoa->configured || !aoa->dev) return false;
        size_t chunk = len - sent;
        if(chunk > AOA_EP_SIZE) chunk = AOA_EP_SIZE;
        int32_t n = usbd_ep_write(aoa->dev, AOA_EP_IN, data + sent, (uint16_t)chunk);
        if(n < 0) {
            furi_semaphore_release(aoa->tx_sem);
            return false;
        }
        sent += (size_t)chunk;
    }
    /* terminate 64-byte-aligned bulk transfers with a ZLP so large host reads return immediately */
    if(len > 0 && len % AOA_EP_SIZE == 0 && !aoa->aborted && aoa->configured && aoa->dev) {
        if(furi_semaphore_acquire(aoa->tx_sem, timeout_ms ? timeout_ms : AOA_TX_TIMEOUT_MS) ==
           FuriStatusOk) {
            if(aoa->aborted || !aoa->configured || !aoa->dev) return false;
            uint8_t zlp = 0;
            if(usbd_ep_write(aoa->dev, AOA_EP_IN, &zlp, 0) < 0) {
                furi_semaphore_release(aoa->tx_sem);
                return false;
            }
        }
    }
    return true;
}
