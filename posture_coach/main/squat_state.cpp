#include "squat_state.h"

#include <cmath>
#include <cstring>

#include "esp_err.h"
#include "esp_log.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "nvs.h"
#include "nvs_flash.h"

static const char* TAG = "squat_state";

namespace {

constexpr uint32_t kGoldMagic = 0x314C4F47u;  // bytes "GOL1"
constexpr uint16_t kGoldVersion = 1;
constexpr char kGoldNamespace[] = "posture";
constexpr char kGoldKey[] = "gold";

#pragma pack(push, 1)
struct GoldProfileBlob {
    char name[kGoldNameLen];
    uint8_t reps;
    uint8_t reserved[3];
    float min_knee, torso, asym;
};
struct GoldStoreBlob {
    uint32_t magic;
    uint16_t version;
    uint8_t count;   // 0..8
    uint8_t active;  // profile index, or 0xFF for none
    GoldProfileBlob profiles[kGoldMaxProfiles];
};
#pragma pack(pop)
static_assert(sizeof(GoldProfileBlob) == 40, "GoldProfileBlob");
static_assert(sizeof(GoldStoreBlob) == 328, "GoldStoreBlob");

struct GoldProfile {
    char name[kGoldNameLen];
    GoldStandard standard;
};
struct GoldStore {
    uint8_t count = 0;
    uint8_t active = 0xFF;
    GoldProfile profiles[kGoldMaxProfiles] = {};
};

SemaphoreHandle_t s_mutex = nullptr;         // published snapshot
SemaphoreHandle_t s_engine_mutex = nullptr;  // s_engine
SemaphoreHandle_t s_store_mutex = nullptr;   // s_store and NVS writes
SquatSnapshot s_snapshot;
SquatEngine s_engine;
GoldStore s_store;

bool gold_char_ok(char c) {
    return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') ||
           c == ' ' || c == '-' || c == '_';
}

bool valid_stored_name(const char* name) {
    const size_t len = strnlen(name, kGoldNameLen);
    if (len == 0 || len >= kGoldNameLen) {
        return false;
    }
    for (size_t i = 0; i < len; i++) {
        if (!gold_char_ok(name[i])) {
            return false;
        }
    }
    return true;
}

// Trims ASCII spaces and rejects anything outside the allowed character set.
bool normalize_gold_name(const char* in, char out[kGoldNameLen]) {
    if (in == nullptr) {
        return false;
    }
    size_t begin = 0;
    size_t end = strlen(in);
    while (begin < end && in[begin] == ' ') {
        begin++;
    }
    while (end > begin && in[end - 1] == ' ') {
        end--;
    }
    const size_t len = end - begin;
    if (len == 0 || len >= kGoldNameLen) {
        return false;
    }
    for (size_t i = 0; i < len; i++) {
        if (!gold_char_ok(in[begin + i])) {
            return false;
        }
    }
    memset(out, 0, kGoldNameLen);
    memcpy(out, in + begin, len);
    return true;
}

// Leaves an empty store on a missing key, a corrupt blob, or an unknown
// version. A corrupt blob is not erased: the next save overwrites it.
bool gold_store_load(GoldStore* store) {
    *store = GoldStore{};

    nvs_handle_t handle;
    esp_err_t err = nvs_open(kGoldNamespace, NVS_READONLY, &handle);
    if (err == ESP_ERR_NVS_NOT_FOUND) {
        return true;
    }
    if (err != ESP_OK) {
        ESP_LOGW(TAG, "NVS: gold namespace open failed (%s)", esp_err_to_name(err));
        return false;
    }

    GoldStoreBlob blob;
    size_t len = sizeof(blob);
    err = nvs_get_blob(handle, kGoldKey, &blob, &len);
    if (err == ESP_ERR_NVS_NOT_FOUND) {
        nvs_close(handle);
        return true;
    }
    if (err != ESP_OK) {
        ESP_LOGW(TAG, "NVS: gold read failed (%s)", esp_err_to_name(err));
        nvs_close(handle);
        return true;
    }
    if (len != sizeof(blob) || blob.magic != kGoldMagic || blob.version != kGoldVersion ||
        blob.count > kGoldMaxProfiles || (blob.active != 0xFF && blob.active >= blob.count)) {
        ESP_LOGW(TAG, "NVS: gold blob rejected (len=%u magic=%08lX version=%u count=%u)",
                 (unsigned)len, (unsigned long)blob.magic, (unsigned)blob.version,
                 (unsigned)blob.count);
        nvs_close(handle);
        return true;
    }

    for (uint8_t i = 0; i < blob.count; i++) {
        const GoldProfileBlob& src = blob.profiles[i];
        if (!valid_stored_name(src.name) || src.reps != kGoldReps ||
            !std::isfinite(src.min_knee) || !std::isfinite(src.torso) ||
            !std::isfinite(src.asym) || src.min_knee < 0.f || src.min_knee > 180.f ||
            src.torso < 0.f || src.torso > 180.f || src.asym < 0.f || src.asym > 180.f) {
            ESP_LOGW(TAG, "NVS: gold profile %u rejected", (unsigned)i);
            *store = GoldStore{};
            nvs_close(handle);
            return true;
        }
    }

    for (uint8_t i = 0; i < blob.count; i++) {
        const GoldProfileBlob& src = blob.profiles[i];
        GoldProfile& dst = store->profiles[i];
        memset(&dst, 0, sizeof(dst));
        memcpy(dst.name, src.name, kGoldNameLen);
        dst.standard = {true, src.reps, src.min_knee, src.torso, src.asym};
    }
    store->count = blob.count;
    store->active = blob.active;
    nvs_close(handle);
    return true;
}

bool gold_store_write(const GoldStore& store) {
    nvs_handle_t handle;
    esp_err_t err = nvs_open(kGoldNamespace, NVS_READWRITE, &handle);
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "NVS: gold namespace open failed (%s)", esp_err_to_name(err));
        return false;
    }

    GoldStoreBlob blob;
    memset(&blob, 0, sizeof(blob));
    blob.magic = kGoldMagic;
    blob.version = kGoldVersion;
    blob.count = store.count;
    blob.active = store.active;
    for (uint8_t i = 0; i < store.count && i < kGoldMaxProfiles; i++) {
        GoldProfileBlob& dst = blob.profiles[i];
        memcpy(dst.name, store.profiles[i].name, kGoldNameLen);
        dst.reps = store.profiles[i].standard.reps;
        dst.min_knee = store.profiles[i].standard.min_knee;
        dst.torso = store.profiles[i].standard.torso;
        dst.asym = store.profiles[i].standard.asym;
    }

    err = nvs_set_blob(handle, kGoldKey, &blob, sizeof(blob));
    if (err == ESP_OK) {
        err = nvs_commit(handle);
    }
    nvs_close(handle);
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "NVS: gold write failed (%s)", esp_err_to_name(err));
        return false;
    }
    return true;
}

void build_catalog(const GoldStore& store, GoldCatalog* catalog) {
    memset(catalog, 0, sizeof(*catalog));
    catalog->count = store.count;
    for (uint8_t i = 0; i < store.count && i < kGoldMaxProfiles; i++) {
        memcpy(catalog->names[i], store.profiles[i].name, kGoldNameLen);
    }
    if (store.active != 0xFF && store.active < store.count) {
        memcpy(catalog->active, store.profiles[store.active].name, kGoldNameLen);
    }
}

}  // namespace

void squat_state_init() {
    memset(&s_snapshot, 0, sizeof(s_snapshot));
    s_snapshot.out.state = SQUAT_NO_POSE;
    s_mutex = xSemaphoreCreateMutex();
    s_engine_mutex = xSemaphoreCreateMutex();
    s_store_mutex = xSemaphoreCreateMutex();

    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        ESP_ERROR_CHECK(nvs_flash_init());
    } else {
        ESP_ERROR_CHECK(err);
    }

    s_store = GoldStore{};
    if (!gold_store_load(&s_store)) {
        ESP_LOGW(TAG, "NVS: gold store unavailable; starting empty");
        s_store = GoldStore{};
    }
    build_catalog(s_store, &s_snapshot.gold_catalog);

    if (s_store.active != 0xFF) {
        const GoldProfile& profile = s_store.profiles[s_store.active];
        s_engine.load_gold(profile.standard);
        s_snapshot.out.cal_state = SQUAT_CAL_READY;
        s_snapshot.out.cal_remaining_ms = 0;
        s_snapshot.out.cal_reps = static_cast<uint8_t>(kGoldReps);
        s_snapshot.out.gold = profile.standard;
        s_snapshot.out.verdict = {};
        ESP_LOGI(TAG, "restored gold standard '%s'", profile.name);
    }
}

void squat_state_update(const PoseRecord& rec, uint32_t now_ms) {
    if (s_engine_mutex == nullptr) {
        return;
    }
    xSemaphoreTake(s_engine_mutex, portMAX_DELAY);
    const SquatOutput out = s_engine.update(rec, now_ms);
    const bool gold_changed = s_engine.take_gold_change();
    xSemaphoreGive(s_engine_mutex);

    if (s_mutex == nullptr) {
        return;
    }
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    s_snapshot.out = out;
    if (gold_changed) {
        // A standard completed by the engine is not saved until named.
        s_snapshot.gold_catalog.active[0] = '\0';
    }
    if (rec.header.count == 33) {
        for (int i = 0; i < 33; i++) {
            s_snapshot.lms[i][0] = rec.lms[i].x;
            s_snapshot.lms[i][1] = rec.lms[i].y;
            s_snapshot.lms[i][2] = rec.lms[i].visibility;
        }
    } else {
        // Detection-only message: drop the skeleton instead of drawing stale
        // landmarks.
        for (int i = 0; i < 33; i++) {
            s_snapshot.lms[i][0] = 0.f;
            s_snapshot.lms[i][1] = 0.f;
            s_snapshot.lms[i][2] = 0.f;
        }
    }
    s_snapshot.seq = rec.header.seq;
    s_snapshot.msgs++;
    s_snapshot.last_msg_ms = now_ms;
    xSemaphoreGive(s_mutex);
}

void squat_state_note_error() {
    if (s_mutex == nullptr) {
        return;
    }
    if (xSemaphoreTake(s_mutex, pdMS_TO_TICKS(20)) != pdPASS) {
        return;
    }
    s_snapshot.errors++;
    xSemaphoreGive(s_mutex);
}

bool squat_state_snapshot(SquatSnapshot* out) {
    if (out == nullptr || s_mutex == nullptr) {
        return false;
    }
    if (xSemaphoreTake(s_mutex, pdMS_TO_TICKS(20)) != pdPASS) {
        return false;
    }
    *out = s_snapshot;
    xSemaphoreGive(s_mutex);
    return true;
}

bool squat_state_toggle_calibration() {
    if (s_engine_mutex == nullptr) {
        return false;
    }
    xSemaphoreTake(s_engine_mutex, portMAX_DELAY);
    s_engine.toggle_calibration(static_cast<uint32_t>(esp_timer_get_time() / 1000));
    xSemaphoreGive(s_engine_mutex);
    return true;
}

GoldOpResult squat_state_save_gold(const char* raw_name) {
    char name[kGoldNameLen] = {};
    if (!normalize_gold_name(raw_name, name)) {
        return GOLD_OP_INVALID_NAME;
    }

    SquatSnapshot snap;
    if (!squat_state_snapshot(&snap)) {
        return GOLD_OP_BUSY;
    }
    if (snap.out.cal_state != SQUAT_CAL_READY || !snap.out.gold.valid) {
        return GOLD_OP_NO_STANDARD;
    }

    if (s_store_mutex == nullptr) {
        return GOLD_OP_BUSY;
    }
    xSemaphoreTake(s_store_mutex, portMAX_DELAY);

    GoldStore next = s_store;
    int idx = -1;
    for (uint8_t i = 0; i < next.count; i++) {
        if (strcmp(next.profiles[i].name, name) == 0) {
            idx = i;
            break;
        }
    }
    if (idx < 0) {
        if (next.count >= kGoldMaxProfiles) {
            xSemaphoreGive(s_store_mutex);
            return GOLD_OP_FULL;
        }
        idx = next.count++;
        memset(&next.profiles[idx], 0, sizeof(next.profiles[idx]));
        memcpy(next.profiles[idx].name, name, kGoldNameLen);
    }
    next.profiles[idx].standard = snap.out.gold;
    next.active = static_cast<uint8_t>(idx);
    for (uint8_t i = next.count; i < kGoldMaxProfiles; i++) {
        memset(&next.profiles[i], 0, sizeof(next.profiles[i]));
    }

    if (!gold_store_write(next)) {
        xSemaphoreGive(s_store_mutex);
        return GOLD_OP_IO_ERROR;
    }
    s_store = next;
    GoldCatalog catalog;
    build_catalog(s_store, &catalog);
    xSemaphoreGive(s_store_mutex);

    if (s_mutex != nullptr) {
        xSemaphoreTake(s_mutex, portMAX_DELAY);
        s_snapshot.gold_catalog = catalog;
        xSemaphoreGive(s_mutex);
    }
    return GOLD_OP_OK;
}

GoldOpResult squat_state_load_gold(const char* raw_name) {
    char name[kGoldNameLen] = {};
    if (!normalize_gold_name(raw_name, name)) {
        return GOLD_OP_INVALID_NAME;
    }

    if (s_store_mutex == nullptr) {
        return GOLD_OP_BUSY;
    }
    xSemaphoreTake(s_store_mutex, portMAX_DELAY);

    int idx = -1;
    for (uint8_t i = 0; i < s_store.count; i++) {
        if (strcmp(s_store.profiles[i].name, name) == 0) {
            idx = i;
            break;
        }
    }
    if (idx < 0) {
        xSemaphoreGive(s_store_mutex);
        return GOLD_OP_NOT_FOUND;
    }

    GoldStore next = s_store;
    next.active = static_cast<uint8_t>(idx);
    if (!gold_store_write(next)) {
        xSemaphoreGive(s_store_mutex);
        return GOLD_OP_IO_ERROR;
    }
    s_store = next;
    const GoldStandard standard = s_store.profiles[idx].standard;
    GoldCatalog catalog;
    build_catalog(s_store, &catalog);
    xSemaphoreGive(s_store_mutex);

    if (s_engine_mutex != nullptr) {
        xSemaphoreTake(s_engine_mutex, portMAX_DELAY);
        s_engine.load_gold(standard);
        xSemaphoreGive(s_engine_mutex);
    }

    if (s_mutex != nullptr) {
        xSemaphoreTake(s_mutex, portMAX_DELAY);
        s_snapshot.gold_catalog = catalog;
        s_snapshot.out.cal_state = SQUAT_CAL_READY;
        s_snapshot.out.cal_remaining_ms = 0;
        s_snapshot.out.cal_reps = static_cast<uint8_t>(kGoldReps);
        s_snapshot.out.gold = standard;
        s_snapshot.out.verdict = {};
        xSemaphoreGive(s_mutex);
    }
    return GOLD_OP_OK;
}
