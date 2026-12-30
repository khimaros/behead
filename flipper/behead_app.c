#include "behead_core.h"
#include "behead_ui.h"
#include "usb_aoa.h"

#include <dialogs/dialogs.h>
#include <furi.h>
#include <gui/gui.h>
#include <gui/modules/submenu.h>
#include <gui/modules/widget.h>
#include <gui/view.h>
#include <gui/view_dispatcher.h>
#include <stdio.h>
#include <stdlib.h>
#include <storage/storage.h>
#include <string.h>

#define WORKER_STACK_BYTES (6 * 1024)
#define RX_BUF_BYTES       256
#define TX_BUF_BYTES       512
#define UI_REFRESH_MS      100
#define MAX_ASSET_BYTES    (32 * 1024)
#define SPLASH_HEAD_BYTES  128
#define MAX_KEYS           6
#define KEY_PATH_LEN       128
#define CERTS_DIR          APP_DATA_PATH("certs")
#define CERT_PREF_PATH     APP_DATA_PATH("cert.cfg")

typedef enum {
    ViewMenu = 0,
    ViewMonitor,
    ViewCerts,
    ViewAbout,
} BeheadView;

typedef enum {
    MenuLiveMonitor = 0,
    MenuCerts,
    MenuAbout,
} MainMenuItem;

typedef enum {
    EventExit = 1,
    EventBrowseSd = 2,
} BeheadEvent;

typedef struct {
    uint8_t* data;
    size_t len;
} Blob;

typedef struct {
    char name[24];
    char cert_path[KEY_PATH_LEN];
    char key_path[KEY_PATH_LEN];
    bool from_sd;
} KeyEntry;

typedef struct {
    FuriMutex* lock;
    Gui* gui;
    ViewDispatcher* dispatcher;
    Submenu* menu;
    View* monitor_view;
    Submenu* certs_menu;
    Widget* about_widget;

    FuriThread* worker;
    UsbAoa* aoa;

    KeyEntry keys[MAX_KEYS];
    uint8_t key_count;
    uint8_t key_index;

    volatile bool running;
    volatile bool force_keyframe;
    volatile bool reload_session;

    uint8_t page;
    UsbAoaState usb_state;
    TelemetrySnapshot snap;
    char status_note[32];
} BeheadApp;

static void blob_free(Blob* b) {
    free(b->data);
    b->data = NULL;
    b->len = 0;
}

static bool read_file_blob(Storage* storage, const char* path, Blob* out) {
    File* file = storage_file_alloc(storage);
    bool ok = false;
    if(storage_file_open(file, path, FSAM_READ, FSOM_OPEN_EXISTING)) {
        uint64_t sz = storage_file_size(file);
        if(sz > 0 && sz <= MAX_ASSET_BYTES) {
            uint8_t* buf = malloc((size_t)sz);
            if(buf && storage_file_read(file, buf, (size_t)sz) == sz) {
                out->data = buf;
                out->len = (size_t)sz;
                ok = true;
            } else {
                free(buf);
            }
        }
    }
    storage_file_close(file);
    storage_file_free(file);
    return ok;
}

static bool has_suffix(const char* s, const char* suffix) {
    size_t sl = strlen(s);
    size_t sufl = strlen(suffix);
    return sl > sufl && strcmp(s + sl - sufl, suffix) == 0;
}

static void stem_from_path(const char* cpath, char* name, size_t name_sz) {
    const char* slash = strrchr(cpath, '/');
    const char* base = slash ? slash + 1 : cpath;
    size_t blen = strlen(base);
    size_t stem_len = blen > 4 ? blen - 4 : blen;
    if(stem_len >= name_sz) stem_len = name_sz - 1;
    memcpy(name, base, stem_len);
    name[stem_len] = '\0';
}

static bool add_key_entry(
    BeheadApp* app,
    const char* name,
    const char* cert_path,
    const char* key_path,
    bool from_sd,
    bool select_entry) {
    for(uint8_t i = 0; i < app->key_count; i++) {
        if(strcmp(app->keys[i].cert_path, cert_path) == 0) {
            if(select_entry) app->key_index = i;
            return true;
        }
    }
    uint8_t slot = app->key_count;
    if(slot >= MAX_KEYS) {
        if(!select_entry) return false;
        slot = MAX_KEYS - 1;
    } else {
        app->key_count++;
    }
    KeyEntry* e = &app->keys[slot];
    snprintf(e->name, sizeof(e->name), "%s", name);
    snprintf(e->cert_path, sizeof(e->cert_path), "%s", cert_path);
    snprintf(e->key_path, sizeof(e->key_path), "%s", key_path);
    e->from_sd = from_sd;
    if(select_entry) app->key_index = slot;
    return true;
}

static void save_selected_cert(Storage* storage, const char* cert_path) {
    if(!cert_path || !cert_path[0]) return;
    File* file = storage_file_alloc(storage);
    if(storage_file_open(file, CERT_PREF_PATH, FSAM_WRITE, FSOM_CREATE_ALWAYS)) {
        storage_file_write(file, cert_path, strlen(cert_path));
    }
    storage_file_close(file);
    storage_file_free(file);
}

static void restore_selected_cert(Storage* storage, BeheadApp* app) {
    if(!storage_file_exists(storage, CERT_PREF_PATH)) return;
    char saved[KEY_PATH_LEN] = {0};
    File* file = storage_file_alloc(storage);
    size_t n = 0;
    if(storage_file_open(file, CERT_PREF_PATH, FSAM_READ, FSOM_OPEN_EXISTING)) {
        n = storage_file_read(file, saved, sizeof(saved) - 1);
    }
    storage_file_close(file);
    storage_file_free(file);
    while(n > 0 && (saved[n - 1] == '\n' || saved[n - 1] == '\r' || saved[n - 1] == ' ')) {
        saved[--n] = '\0';
    }
    if(n == 0) return;

    for(uint8_t i = 0; i < app->key_count; i++) {
        if(strcmp(app->keys[i].cert_path, saved) == 0) {
            app->key_index = i;
            return;
        }
    }
    if(!has_suffix(saved, ".crt") || n >= KEY_PATH_LEN) return;
    char kpath[KEY_PATH_LEN];
    snprintf(kpath, sizeof(kpath), "%.*s.key", (int)(n - 4), saved);
    if(storage_file_exists(storage, saved) && storage_file_exists(storage, kpath)) {
        char name[24];
        stem_from_path(saved, name, sizeof(name));
        add_key_entry(app, name, saved, kpath, true, true);
    }
}

static void sort_keys(KeyEntry* keys, uint8_t count) {
    for(uint8_t i = 1; i < count; i++) {
        KeyEntry cur = keys[i];
        uint8_t j = i;
        while(j > 0 && strcmp(keys[j - 1].name, cur.name) > 0) {
            keys[j] = keys[j - 1];
            j--;
        }
        keys[j] = cur;
    }
}

static void scan_keys(Storage* storage, BeheadApp* app) {
    app->key_count = 0;
    app->key_index = 0;
    storage_simply_mkdir(storage, APP_DATA_PATH(""));
    storage_simply_mkdir(storage, CERTS_DIR);

    // 1. scan /ext/apps_data/behead/certs/*.crt sorted alphabetically
    File* dir = storage_file_alloc(storage);
    if(storage_dir_open(dir, CERTS_DIR)) {
        FileInfo info;
        char fname[64];
        while(storage_dir_read(dir, &info, fname, sizeof(fname))) {
            if(file_info_is_dir(&info) || !has_suffix(fname, ".crt")) continue;
            char stem[24];
            stem_from_path(fname, stem, sizeof(stem));

            char cpath[KEY_PATH_LEN];
            char kpath[KEY_PATH_LEN];
            snprintf(cpath, sizeof(cpath), "%s/%s", CERTS_DIR, fname);
            snprintf(kpath, sizeof(kpath), "%s/%.*s.key", CERTS_DIR, (int)(strlen(fname) - 4), fname);
            if(storage_file_exists(storage, kpath)) {
                add_key_entry(app, stem, cpath, kpath, true, false);
            }
        }
    }
    storage_dir_close(dir);
    storage_file_free(dir);
    if(app->key_count > 1) {
        sort_keys(app->keys, app->key_count);
    }

    // 2. single-pair override /ext/apps_data/behead/phone.{crt,key}
    if(storage_file_exists(storage, APP_DATA_PATH("phone.crt")) &&
       storage_file_exists(storage, APP_DATA_PATH("phone.key"))) {
        add_key_entry(
            app, "phone", APP_DATA_PATH("phone.crt"), APP_DATA_PATH("phone.key"), true, false);
    }

    // 3. bundled fallback inside the .fap
    if(storage_file_exists(storage, APP_ASSETS_PATH("phone.crt")) &&
       storage_file_exists(storage, APP_ASSETS_PATH("phone.key"))) {
        add_key_entry(
            app, "BUILT-IN", APP_ASSETS_PATH("phone.crt"), APP_ASSETS_PATH("phone.key"), false, false);
    }

    // 4. restore last selected or browsed certificate if still present
    restore_selected_cert(storage, app);
}

static bool load_active_key(Storage* storage, BeheadApp* app) {
    if(app->key_count == 0) return false;
    KeyEntry* e = &app->keys[app->key_index];
    if(!storage_file_exists(storage, e->cert_path) || !storage_file_exists(storage, e->key_path)) {
        return false;
    }
    furi_mutex_acquire(app->lock, FuriWaitForever);
    app->reload_session = true;
    furi_mutex_release(app->lock);
    return true;
}

static void refresh_monitor_model(BeheadApp* app) {
    with_view_model(
        app->monitor_view,
        BeheadUiState * m,
        {
            furi_mutex_acquire(app->lock, FuriWaitForever);
            m->page = app->page;
            m->usb_state = app->usb_state;
            m->snap = app->snap;
            if(app->key_count > 0) {
                const KeyEntry* e = &app->keys[app->key_index];
                m->key_from_sd = e->from_sd;
                snprintf(m->key_name, sizeof(m->key_name), "%s", e->name);
            } else {
                m->key_from_sd = false;
                m->key_name[0] = '\0';
            }
            snprintf(m->status_note, sizeof(m->status_note), "%s", app->status_note);
            m->free_heap_kb = (uint32_t)(memmgr_get_free_heap() / 1024);
            furi_mutex_release(app->lock);
        },
        true);
}

static void monitor_draw_cb(Canvas* canvas, void* model) {
    const BeheadUiState* ui = model;
    behead_ui_draw(canvas, ui);
}

static bool monitor_input_cb(InputEvent* ev, void* ctx) {
    BeheadApp* app = ctx;
    if(ev->type != InputTypeShort) return false;
    if(ev->key == InputKeyRight) {
        furi_mutex_acquire(app->lock, FuriWaitForever);
        app->page = (app->page + 1) % BEHEAD_PAGE_COUNT;
        furi_mutex_release(app->lock);
        refresh_monitor_model(app);
        return true;
    }
    if(ev->key == InputKeyLeft) {
        furi_mutex_acquire(app->lock, FuriWaitForever);
        app->page = (app->page + BEHEAD_PAGE_COUNT - 1) % BEHEAD_PAGE_COUNT;
        furi_mutex_release(app->lock);
        refresh_monitor_model(app);
        return true;
    }
    if(ev->key == InputKeyOk) {
        app->force_keyframe = true;
        return true;
    }
    return false;
}

static void certs_menu_cb(void* ctx, uint32_t index);

static void rebuild_certs_menu(BeheadApp* app) {
    submenu_reset(app->certs_menu);
    submenu_set_header(app->certs_menu, "Certificates");
    for(uint8_t i = 0; i < app->key_count; i++) {
        char label[32];
        snprintf(
            label,
            sizeof(label),
            "%s%.20s",
            i == app->key_index ? "* " : "  ",
            app->keys[i].name);
        submenu_add_item(app->certs_menu, label, i, certs_menu_cb, app);
    }
    submenu_add_item(app->certs_menu, "Browse SD (.crt)...", MAX_KEYS, certs_menu_cb, app);
    submenu_set_selected_item(app->certs_menu, app->key_index);
}

static void certs_menu_cb(void* ctx, uint32_t index) {
    BeheadApp* app = ctx;
    if(index == MAX_KEYS) {
        view_dispatcher_send_custom_event(app->dispatcher, EventBrowseSd);
        return;
    }
    if(index < app->key_count) {
        app->key_index = (uint8_t)index;
        Storage* storage = furi_record_open(RECORD_STORAGE);
        if(load_active_key(storage, app)) {
            save_selected_cert(storage, app->keys[app->key_index].cert_path);
        }
        furi_record_close(RECORD_STORAGE);
        furi_mutex_acquire(app->lock, FuriWaitForever);
        app->status_note[0] = '\0';
        furi_mutex_release(app->lock);
        rebuild_certs_menu(app);
    }
}

static void browse_sd_key(BeheadApp* app) {
    DialogsApp* dialogs = furi_record_open(RECORD_DIALOGS);
    DialogsFileBrowserOptions opts;
    dialog_file_browser_set_basic_options(&opts, ".crt", NULL);
    opts.base_path = STORAGE_EXT_PATH_PREFIX;
    opts.hide_ext = false;

    FuriString* start_path = furi_string_alloc_set(CERTS_DIR);
    FuriString* chosen = furi_string_alloc();
    bool picked = dialog_file_browser_show(dialogs, chosen, start_path, &opts);
    furi_record_close(RECORD_DIALOGS);

    if(picked) {
        const char* cpath = furi_string_get_cstr(chosen);
        size_t clen = strlen(cpath);
        if(has_suffix(cpath, ".crt") && clen < KEY_PATH_LEN) {
            char kpath[KEY_PATH_LEN];
            snprintf(kpath, sizeof(kpath), "%.*s.key", (int)(clen - 4), cpath);

            char name[24];
            stem_from_path(cpath, name, sizeof(name));

            Storage* storage = furi_record_open(RECORD_STORAGE);
            if(!storage_file_exists(storage, kpath)) {
                furi_mutex_acquire(app->lock, FuriWaitForever);
                snprintf(app->status_note, sizeof(app->status_note), "MISSING MATCHING .key");
                furi_mutex_release(app->lock);
            } else {
                add_key_entry(app, name, cpath, kpath, true, true);
                if(load_active_key(storage, app)) {
                    save_selected_cert(storage, app->keys[app->key_index].cert_path);
                    furi_mutex_acquire(app->lock, FuriWaitForever);
                    snprintf(app->status_note, sizeof(app->status_note), "LOADED %.14s", name);
                    furi_mutex_release(app->lock);
                } else {
                    furi_mutex_acquire(app->lock, FuriWaitForever);
                    snprintf(app->status_note, sizeof(app->status_note), "FAILED READING KEY");
                    furi_mutex_release(app->lock);
                }
            }
            furi_record_close(RECORD_STORAGE);
        }
    }

    furi_string_free(chosen);
    furi_string_free(start_path);
    rebuild_certs_menu(app);
}

static void refresh_about(BeheadApp* app) {
    char info[224];
    const char* key_name = app->key_count > 0 ? app->keys[app->key_index].name : "NONE";
    const char* key_src = (app->key_count > 0 && app->keys[app->key_index].from_sd) ? "SD" : "Built-in";
    snprintf(
        info,
        sizeof(info),
        "behead for Flipper Zero\n"
        "Android Auto over USB AOA\n\n"
        "Cert: %s (%s)\n"
        "Free RAM: %lu KB\n"
        "SD certs:\n/ext/apps_data/behead/certs/",
        key_name,
        key_src,
        (unsigned long)(memmgr_get_free_heap() / 1024));
    widget_reset(app->about_widget);
    widget_add_text_scroll_element(app->about_widget, 0, 0, 128, 64, info);
}

static void main_menu_cb(void* ctx, uint32_t index) {
    BeheadApp* app = ctx;
    if(index == MenuLiveMonitor) {
        refresh_monitor_model(app);
        view_dispatcher_switch_to_view(app->dispatcher, ViewMonitor);
    } else if(index == MenuCerts) {
        rebuild_certs_menu(app);
        view_dispatcher_switch_to_view(app->dispatcher, ViewCerts);
    } else if(index == MenuAbout) {
        refresh_about(app);
        view_dispatcher_switch_to_view(app->dispatcher, ViewAbout);
    }
}

static uint32_t back_to_exit_cb(void* ctx) {
    (void)ctx;
    return VIEW_NONE;
}

static uint32_t back_to_menu_cb(void* ctx) {
    (void)ctx;
    return ViewMenu;
}

static bool custom_event_cb(void* ctx, uint32_t event) {
    BeheadApp* app = ctx;
    if(event == EventExit) {
        view_dispatcher_stop(app->dispatcher);
        return true;
    }
    if(event == EventBrowseSd) {
        browse_sd_key(app);
        return true;
    }
    return false;
}

static bool fz_tx_write(void* ctx, const uint8_t* data, size_t len) {
    UsbAoa* aoa = ctx;
    return usb_aoa_write(aoa, data, len, 0);
}

static void drain_tx(UsbAoa* aoa, FzHandle* session) {
    uint8_t tx[TX_BUF_BYTES];
    size_t n = 0;
    while((n = behead_fz_pop_tx(session, tx, sizeof(tx))) > 0) {
        if(!usb_aoa_write(aoa, tx, n, 0)) break;
    }
}

static FzHandle* open_session(BeheadApp* app, const FzCryptoOps* ops) {
    char cpath[KEY_PATH_LEN] = {0};
    char kpath[KEY_PATH_LEN] = {0};
    furi_mutex_acquire(app->lock, FuriWaitForever);
    if(app->key_count > 0) {
        const KeyEntry* e = &app->keys[app->key_index];
        snprintf(cpath, sizeof(cpath), "%s", e->cert_path);
        snprintf(kpath, sizeof(kpath), "%s", e->key_path);
    }
    app->reload_session = false;
    furi_mutex_release(app->lock);
    if(!cpath[0] || !kpath[0]) return NULL;

    /* read PEM blobs on demand and free immediately so SRAM is not held during the session */
    Blob cert = {0}, key = {0};
    Storage* storage = furi_record_open(RECORD_STORAGE);
    bool ok = read_file_blob(storage, cpath, &cert) && read_file_blob(storage, kpath, &key);
    furi_record_close(RECORD_STORAGE);

    FzHandle* s = ok ? behead_fz_new(ops, cert.data, cert.len, key.data, key.len) : NULL;
    blob_free(&cert);
    blob_free(&key);
    return s;
}

typedef struct {
    File* file;
    const uint8_t* tail;
    size_t tail_len;
    size_t tail_pos;
} SplashStreamCtx;

static size_t splash_file_read_cb(void* ctx, uint8_t* dst, size_t len) {
    SplashStreamCtx* s = ctx;
    if(s->tail_pos < s->tail_len) {
        size_t take = s->tail_len - s->tail_pos;
        if(take > len) take = len;
        memcpy(dst, s->tail + s->tail_pos, take);
        s->tail_pos += take;
        return take;
    }
    return storage_file_read(s->file, dst, len);
}

static bool stream_splash_file(FzHandle* session, uint64_t now_us) {
    Storage* storage = furi_record_open(RECORD_STORAGE);
    const char* path = storage_file_exists(storage, APP_DATA_PATH("splash.h264")) ?
                           APP_DATA_PATH("splash.h264") :
                           APP_ASSETS_PATH("splash.h264");
    File* file = storage_file_alloc(storage);
    bool ok = false;
    if(storage_file_open(file, path, FSAM_READ, FSOM_OPEN_EXISTING)) {
        uint64_t sz = storage_file_size(file);
        if(sz > 0 && sz <= MAX_ASSET_BYTES) {
            uint8_t head[SPLASH_HEAD_BYTES];
            size_t head_n = storage_file_read(file, head, sizeof(head));
            size_t cfg_len = behead_fz_h264_config_len(head, head_n);
            if(cfg_len <= head_n && cfg_len <= sz) {
                SplashStreamCtx sctx = {
                    .file = file,
                    .tail = head + cfg_len,
                    .tail_len = head_n - cfg_len,
                    .tail_pos = 0,
                };
                ok = behead_fz_send_splash_stream(
                         session,
                         head,
                         cfg_len,
                         (size_t)(sz - cfg_len),
                         splash_file_read_cb,
                         &sctx,
                         now_us) > 0;
            }
        }
    }
    storage_file_close(file);
    storage_file_free(file);
    furi_record_close(RECORD_STORAGE);
    return ok;
}

static TelemetrySnapshot publish_snapshot(BeheadApp* app, FzHandle* session) {
    TelemetrySnapshot snap;
    behead_fz_snapshot(session, &snap);
    furi_mutex_acquire(app->lock, FuriWaitForever);
    app->snap = snap;
    furi_mutex_release(app->lock);
    /* monitor_view uses ViewModelTypeLocking, so direct model update is thread-safe
     * and avoids blocking worker_fn on ViewDispatcher's custom-event queue */
    refresh_monitor_model(app);
    return snap;
}

static int32_t worker_fn(void* ctx) {
    BeheadApp* app = ctx;
    FzCryptoOps ops;
    fz_crypto_ops_init(&ops);
    ops.ctx = app->aoa;
    ops.tx_write = fz_tx_write;

    FzHandle* session = NULL;
    uint8_t rx[RX_BUF_BYTES];
    uint32_t start_tick = furi_get_tick();
    uint32_t last_ui_tick = 0;

    while(app->running) {
        if(usb_aoa_release_requested(app->aoa)) {
            app->running = false;
            view_dispatcher_send_custom_event(app->dispatcher, EventExit);
            break;
        }
        if(usb_aoa_poll_switch(app->aoa) || (session && app->reload_session)) {
            if(session) {
                behead_fz_free(session);
                session = NULL;
            }
            session = open_session(app, &ops);
            start_tick = furi_get_tick();
        }

        UsbAoaState st = usb_aoa_state(app->aoa);
        if(st != app->usb_state) {
            furi_mutex_acquire(app->lock, FuriWaitForever);
            app->usb_state = st;
            furi_mutex_release(app->lock);
            refresh_monitor_model(app);
        }

        size_t got = usb_aoa_read(app->aoa, rx, sizeof(rx), 50);
        if(usb_aoa_poll_switch(app->aoa)) {
            if(session) {
                behead_fz_free(session);
                session = NULL;
            }
            session = open_session(app, &ops);
            start_tick = furi_get_tick();
        }
        uint64_t now_us = (uint64_t)(furi_get_tick() - start_tick) * 1000ULL;

        if(session && got > 0) {
            bool dirty = false;
            do {
                int32_t rx_rc = behead_fz_receive(session, rx, got, NULL, 0, now_us);
                drain_tx(app->aoa, session);
                TelemetrySnapshot snap;
                behead_fz_snapshot(session, &snap);
                dirty = true;

                if(snap.rejected && app->key_count > 1) {
                    publish_snapshot(app, session);
                    last_ui_tick = furi_get_tick();
                    dirty = false;
                    app->key_index = (app->key_index + 1) % app->key_count;
                    Storage* storage = furi_record_open(RECORD_STORAGE);
                    load_active_key(storage, app);
                    furi_record_close(RECORD_STORAGE);
                    behead_fz_free(session);
                    session = open_session(app, &ops);
                    break;
                } else if(rx_rc < 0 || behead_fz_is_shutdown(session)) {
                    publish_snapshot(app, session);
                    last_ui_tick = furi_get_tick();
                    dirty = false;
                    behead_fz_free(session);
                    session = open_session(app, &ops);
                    if(rx_rc < 0 && session) {
                        /* replay the packet (e.g. VersionRequest) that triggered a session reset */
                        behead_fz_receive(session, rx, got, NULL, 0, now_us);
                        drain_tx(app->aoa, session);
                        publish_snapshot(app, session);
                        last_ui_tick = furi_get_tick();
                    }
                    break;
                }
                uint32_t now_tick = furi_get_tick();
                if(now_tick - last_ui_tick >= UI_REFRESH_MS) {
                    publish_snapshot(app, session);
                    last_ui_tick = now_tick;
                    dirty = false;
                }
                got = usb_aoa_read(app->aoa, rx, sizeof(rx), 0);
            } while(got > 0 && app->running);
            if(dirty && session) {
                publish_snapshot(app, session);
                last_ui_tick = furi_get_tick();
            }
        }

        bool want_frame = app->force_keyframe || (session && behead_fz_needs_splash(session));
        if(session && want_frame) {
            if(app->force_keyframe) {
                app->force_keyframe = false;
                behead_fz_force_keyframe(session);
            }
            if(stream_splash_file(session, now_us)) {
                drain_tx(app->aoa, session);
                publish_snapshot(app, session);
            }
        }
    }

    if(session) behead_fz_free(session);
    return 0;
}

static void init_views(BeheadApp* app) {
    app->dispatcher = view_dispatcher_alloc();
    view_dispatcher_set_event_callback_context(app->dispatcher, app);
    view_dispatcher_set_custom_event_callback(app->dispatcher, custom_event_cb);

    app->menu = submenu_alloc();
    submenu_set_header(app->menu, "behead");
    submenu_add_item(app->menu, "Live Monitor", MenuLiveMonitor, main_menu_cb, app);
    submenu_add_item(app->menu, "Certificates", MenuCerts, main_menu_cb, app);
    submenu_add_item(app->menu, "About", MenuAbout, main_menu_cb, app);
    view_set_previous_callback(submenu_get_view(app->menu), back_to_exit_cb);
    view_dispatcher_add_view(app->dispatcher, ViewMenu, submenu_get_view(app->menu));

    app->monitor_view = view_alloc();
    view_allocate_model(app->monitor_view, ViewModelTypeLocking, sizeof(BeheadUiState));
    view_set_context(app->monitor_view, app);
    view_set_draw_callback(app->monitor_view, monitor_draw_cb);
    view_set_input_callback(app->monitor_view, monitor_input_cb);
    view_set_previous_callback(app->monitor_view, back_to_menu_cb);
    view_dispatcher_add_view(app->dispatcher, ViewMonitor, app->monitor_view);

    app->certs_menu = submenu_alloc();
    rebuild_certs_menu(app);
    view_set_previous_callback(submenu_get_view(app->certs_menu), back_to_menu_cb);
    view_dispatcher_add_view(app->dispatcher, ViewCerts, submenu_get_view(app->certs_menu));

    app->about_widget = widget_alloc();
    /* never overwrite widget's internal view context pointer */
    view_set_previous_callback(widget_get_view(app->about_widget), back_to_menu_cb);
    view_dispatcher_add_view(app->dispatcher, ViewAbout, widget_get_view(app->about_widget));
}

static void free_views(BeheadApp* app) {
    view_dispatcher_switch_to_view(app->dispatcher, VIEW_NONE);
    view_dispatcher_remove_view(app->dispatcher, ViewAbout);
    view_dispatcher_remove_view(app->dispatcher, ViewCerts);
    view_dispatcher_remove_view(app->dispatcher, ViewMonitor);
    view_dispatcher_remove_view(app->dispatcher, ViewMenu);
    widget_free(app->about_widget);
    submenu_free(app->certs_menu);
    view_free(app->monitor_view);
    submenu_free(app->menu);
    view_dispatcher_free(app->dispatcher);
}

int32_t behead_app(void* p) {
    (void)p;
    BeheadApp* app = calloc(1, sizeof(BeheadApp));
    if(!app) return -1;
    app->lock = furi_mutex_alloc(FuriMutexTypeNormal);
    app->running = true;

    Storage* storage = furi_record_open(RECORD_STORAGE);
    scan_keys(storage, app);
    bool ok_key = load_active_key(storage, app);
    furi_record_close(RECORD_STORAGE);

    if(!ok_key) {
        snprintf(app->status_note, sizeof(app->status_note), "MISSING CERT ON SD");
    }

    init_views(app);
    app->gui = furi_record_open(RECORD_GUI);
    view_dispatcher_attach_to_gui(app->dispatcher, app->gui, ViewDispatcherTypeFullscreen);
    view_dispatcher_switch_to_view(app->dispatcher, ViewMenu);

    if(ok_key) {
        app->aoa = usb_aoa_start();
        app->worker = furi_thread_alloc_ex("BeheadAA", WORKER_STACK_BYTES, worker_fn, app);
        furi_thread_start(app->worker);
    }

    view_dispatcher_run(app->dispatcher);

    app->running = false;
    if(app->aoa) usb_aoa_abort(app->aoa);
    if(app->worker) {
        furi_thread_join(app->worker);
        furi_thread_free(app->worker);
    }
    if(app->aoa) usb_aoa_stop(app->aoa);

    free_views(app);
    furi_record_close(RECORD_GUI);
    furi_mutex_free(app->lock);
    free(app);
    return 0;
}
