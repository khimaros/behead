#include "behead_ui.h"

#include <gui/elements.h>
#include <stdio.h>

static const char* gear_name(int32_t gear) {
    switch(gear) {
    case 0:
        return "N";
    case 100:
        return "D";
    case 101:
        return "P";
    case 102:
        return "R";
    default:
        return "?";
    }
}

static void draw_header(Canvas* canvas, const char* right, uint8_t page) {
    canvas_draw_box(canvas, 0, 0, 128, 12);
    canvas_set_color(canvas, ColorWhite);
    canvas_set_font(canvas, FontPrimary);
    canvas_draw_str(canvas, 2, 10, "behead");
    canvas_set_font(canvas, FontSecondary);
    char tag[24];
    snprintf(tag, sizeof(tag), "%s %u/%u", right, (unsigned)(page + 1), BEHEAD_PAGE_COUNT);
    canvas_draw_str_aligned(canvas, 126, 9, AlignRight, AlignBottom, tag);
    canvas_set_color(canvas, ColorBlack);
}

static void draw_page_status(Canvas* canvas, const BeheadUiState* ui) {
    const TelemetrySnapshot* s = &ui->snap;
    char line[64];
    const char* state = "WAIT USB";
    if(s->rejected) {
        state = "CERT REJECTED";
    } else if(s->video_started) {
        state = "LIVE";
    } else if(s->authenticated) {
        state = "AUTH OK";
    } else if(ui->usb_state == UsbAoaStateAccessory) {
        state = "TLS/AAP...";
    } else if(ui->usb_state == UsbAoaStateSwitching) {
        state = "AOA SWITCH";
    }
    snprintf(line, sizeof(line), "STATE: %s", state);
    canvas_draw_str(canvas, 2, 22, line);

    if(s->video_width > 0) {
        snprintf(
            line,
            sizeof(line),
            "VID: %lux%lu F:%lu",
            (unsigned long)s->video_width,
            (unsigned long)s->video_height,
            (unsigned long)s->frames_sent);
    } else if(ui->status_note[0]) {
        snprintf(line, sizeof(line), "%s", ui->status_note);
    } else {
        snprintf(line, sizeof(line), "KEY: %.18s", ui->key_name[0] ? ui->key_name : "NONE");
    }
    canvas_draw_str(canvas, 2, 32, line);

    snprintf(
        line,
        sizeof(line),
        "TAP:%lu (%lu,%lu) K:%ld",
        (unsigned long)s->touches,
        (unsigned long)s->last_touch_x,
        (unsigned long)s->last_touch_y,
        (long)s->rotary_delta);
    canvas_draw_str(canvas, 2, 42, line);

    if(s->last_error[0]) {
        snprintf(line, sizeof(line), "ERR: %.20s", s->last_error);
    } else {
        snprintf(
            line,
            sizeof(line),
            "BTN:%lu RAM:%luK",
            (unsigned long)s->last_button,
            (unsigned long)ui->free_heap_kb);
    }
    canvas_draw_str(canvas, 2, 51, line);
}

static void draw_page_car(Canvas* canvas, const BeheadUiState* ui) {
    const TelemetrySnapshot* s = &ui->snap;
    char line[64];
    if(s->has_speed) {
        int32_t kmh = (s->speed_m_s_e3 * 36) / 10000;
        int32_t mph = (s->speed_m_s_e3 * 2237) / 1000000;
        snprintf(line, sizeof(line), "SPD: %ld KMH / %ld MPH", (long)kmh, (long)mph);
    } else {
        snprintf(line, sizeof(line), "SPD: --");
    }
    canvas_draw_str(canvas, 2, 22, line);

    if(s->has_gear) {
        if(s->gear >= 1 && s->gear <= 10) {
            snprintf(line, sizeof(line), "GEAR: %ld  RPM: %ld", (long)s->gear, (long)s->rpm);
        } else {
            snprintf(line, sizeof(line), "GEAR: %s  RPM: %ld", gear_name(s->gear), (long)s->rpm);
        }
    } else {
        snprintf(line, sizeof(line), "GEAR: --  RPM: %s", s->has_rpm ? "OK" : "--");
    }
    canvas_draw_str(canvas, 2, 32, line);

    snprintf(
        line,
        sizeof(line),
        "LIGHT:%s BRK:%s",
        s->has_night_mode ? (s->night_mode ? "NIGHT" : "DAY") : "--",
        s->has_parking_brake ? (s->parking_brake ? "ON" : "OFF") : "--");
    canvas_draw_str(canvas, 2, 42, line);

    if(s->has_fuel) {
        snprintf(
            line,
            sizeof(line),
            "FUEL:%ld%% RNG:%ld%s",
            (long)s->fuel_level,
            (long)s->fuel_range,
            s->fuel_low ? " LOW" : "");
    } else {
        snprintf(
            line,
            sizeof(line),
            "DRV:%s EV:%lu",
            s->has_driving_status ? (s->driving_status == 0 ? "FREE" : "LOCK") : "--",
            (unsigned long)s->rx_events);
    }
    canvas_draw_str(canvas, 2, 51, line);
}

static void draw_page_gps(Canvas* canvas, const BeheadUiState* ui) {
    const TelemetrySnapshot* s = &ui->snap;
    char line[64];
    if(s->has_location) {
        int32_t lat_abs = s->lat_e7 < 0 ? -s->lat_e7 : s->lat_e7;
        int32_t lon_abs = s->lon_e7 < 0 ? -s->lon_e7 : s->lon_e7;
        snprintf(
            line,
            sizeof(line),
            "LAT: %c%ld.%04ld",
            s->lat_e7 < 0 ? '-' : '+',
            (long)(lat_abs / 10000000),
            (long)((lat_abs / 1000) % 10000));
        canvas_draw_str(canvas, 2, 22, line);
        snprintf(
            line,
            sizeof(line),
            "LON: %c%ld.%04ld",
            s->lon_e7 < 0 ? '-' : '+',
            (long)(lon_abs / 10000000),
            (long)((lon_abs / 1000) % 10000));
        canvas_draw_str(canvas, 2, 32, line);
        snprintf(
            line,
            sizeof(line),
            "ALT:%ldm ACC:%lum",
            (long)(s->altitude_e2 / 100),
            (unsigned long)(s->accuracy_e3 / 1000));
        canvas_draw_str(canvas, 2, 42, line);
    } else {
        canvas_draw_str(canvas, 2, 22, "LAT: WAITING FOR GPS");
        canvas_draw_str(canvas, 2, 32, "LON: --");
        canvas_draw_str(canvas, 2, 42, "ALT: --");
    }

    int32_t brg = s->has_compass ? s->compass_bearing_e6 : s->bearing_e6;
    snprintf(line, sizeof(line), "HDG: %ld DEG", (long)(brg / 1000000));
    canvas_draw_str(canvas, 2, 51, line);
}

void behead_ui_draw(Canvas* canvas, const BeheadUiState* ui) {
    const char* titles[BEHEAD_PAGE_COUNT] = {"STATUS", "CAR", "GPS"};
    uint8_t page = ui->page < BEHEAD_PAGE_COUNT ? ui->page : 0;
    canvas_clear(canvas);
    draw_header(canvas, titles[page], page);
    canvas_set_font(canvas, FontSecondary);
    if(page == 0) {
        draw_page_status(canvas, ui);
    } else if(page == 1) {
        draw_page_car(canvas, ui);
    } else {
        draw_page_gps(canvas, ui);
    }
    elements_button_left(canvas, "Prev");
    elements_button_center(canvas, "Sync");
    elements_button_right(canvas, "Next");
}
