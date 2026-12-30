#pragma once

#include "behead_core.h"
#include "usb_aoa.h"

#include <gui/canvas.h>
#include <stdbool.h>
#include <stdint.h>

#define BEHEAD_PAGE_COUNT 3

typedef struct {
    uint8_t page;
    UsbAoaState usb_state;
    TelemetrySnapshot snap;
    bool key_from_sd;
    char key_name[24];
    char status_note[32];
    uint32_t free_heap_kb;
} BeheadUiState;

void behead_ui_draw(Canvas* canvas, const BeheadUiState* ui);
