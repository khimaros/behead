#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define BEHEAD_KEY_ECDSA_P256 1
#define BEHEAD_KEY_RSA        2

typedef struct {
    void* ctx;
    int32_t (*random)(void* ctx, uint8_t* out, size_t len);
    int32_t (*ecdhe_p256_gen)(void* ctx, uint8_t* priv32, uint8_t* pub65);
    int32_t (*ecdhe_p256_shared)(
        void* ctx,
        const uint8_t* priv32,
        const uint8_t* peer_pub65,
        uint8_t* shared32);
    int32_t (*sign_sha256)(
        void* ctx,
        uint8_t key_kind,
        const uint8_t* key_der,
        size_t key_len,
        const uint8_t* hash32,
        uint8_t* sig_out,
        size_t* sig_len);
    bool (*tx_write)(void* ctx, const uint8_t* data, size_t len);
} FzCryptoOps;

typedef struct {
    bool authenticated;
    bool rejected;
    bool video_started;
    uint32_t video_width;
    uint32_t video_height;
    uint32_t video_fps;
    uint32_t frames_sent;
    uint32_t rx_events;

    bool has_location;
    int32_t lat_e7;
    int32_t lon_e7;
    uint32_t accuracy_e3;
    int32_t altitude_e2;
    int32_t gps_speed_e3;
    int32_t bearing_e6;

    bool has_compass;
    int32_t compass_bearing_e6;

    bool has_speed;
    int32_t speed_m_s_e3;
    bool has_rpm;
    int32_t rpm;
    bool has_odometer;
    int32_t odometer_total;
    bool has_fuel;
    int32_t fuel_level;
    int32_t fuel_range;
    bool fuel_low;

    bool has_gear;
    int32_t gear;
    bool has_night_mode;
    bool night_mode;
    bool has_parking_brake;
    bool parking_brake;
    bool has_driving_status;
    int32_t driving_status;

    uint32_t touches;
    uint32_t last_touch_x;
    uint32_t last_touch_y;
    uint32_t last_button;
    int32_t rotary_delta;

    char head_unit[32];
    char car_model[32];
    char last_error[64];
} TelemetrySnapshot;

typedef struct FzHandle FzHandle;

FzHandle* behead_fz_new(
    const FzCryptoOps* ops,
    const uint8_t* cert_pem,
    size_t cert_len,
    const uint8_t* key_pem,
    size_t key_len);
void behead_fz_free(FzHandle* handle);
int32_t behead_fz_receive(
    FzHandle* handle,
    const uint8_t* rx,
    size_t rx_len,
    const uint8_t* splash,
    size_t splash_len,
    uint64_t now_us);
size_t behead_fz_h264_config_len(const uint8_t* prefix, size_t prefix_len);
bool behead_fz_needs_splash(const FzHandle* handle);
int32_t behead_fz_send_splash_stream(
    FzHandle* handle,
    const uint8_t* cfg,
    size_t cfg_len,
    size_t pic_len,
    size_t (*read_cb)(void* ctx, uint8_t* dst, size_t len),
    void* ctx,
    uint64_t now_us);
size_t behead_fz_pop_tx(FzHandle* handle, uint8_t* dst, size_t max_len);
void behead_fz_snapshot(const FzHandle* handle, TelemetrySnapshot* out);
bool behead_fz_is_shutdown(const FzHandle* handle);
void behead_fz_force_keyframe(FzHandle* handle);
uint8_t behead_fz_aoa_reply(const uint8_t* setup8, uint8_t* ver_out2);

void fz_crypto_ops_init(FzCryptoOps* ops);
