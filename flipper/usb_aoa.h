#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef enum {
    UsbAoaStateWaiting,
    UsbAoaStateSwitching,
    UsbAoaStateAccessory,
} UsbAoaState;

typedef struct UsbAoa UsbAoa;

UsbAoa* usb_aoa_start(void);
void usb_aoa_abort(UsbAoa* aoa);
void usb_aoa_stop(UsbAoa* aoa);
UsbAoaState usb_aoa_state(const UsbAoa* aoa);
bool usb_aoa_poll_switch(UsbAoa* aoa);
bool usb_aoa_release_requested(const UsbAoa* aoa);
size_t usb_aoa_read(UsbAoa* aoa, uint8_t* dst, size_t max_len, uint32_t timeout_ms);
bool usb_aoa_write(UsbAoa* aoa, const uint8_t* data, size_t len, uint32_t timeout_ms);
