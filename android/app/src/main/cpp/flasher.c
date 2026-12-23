#include <jni.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

#include "esp_loader.h"
#include "esp_loader_stubs.h"

#define USB_BUFFER_SIZE 16384
#define FLASH_BLOCK_SIZE 1024

typedef struct {
    esp_loader_port_t base;
    JNIEnv *env;
    jobject transport;
    jbyteArray buffer;
    jmethodID read;
    jmethodID write;
    jmethodID baud;
    jmethodID boot;
    jmethodID detected;
    jmethodID target;
    jmethodID writing;
    jmethodID verifying;
    int64_t deadline;
    target_chip_t expected;
    bool rom_connected;
} android_port_t;

static int64_t now_ms(void)
{
    struct timespec time;
    clock_gettime(CLOCK_MONOTONIC, &time);
    return (int64_t)time.tv_sec * 1000 + time.tv_nsec / 1000000;
}

static void start_timer(esp_loader_port_t *port, uint32_t ms)
{
    container_of(port, android_port_t, base)->deadline = now_ms() + ms;
}

static uint32_t remaining_time(esp_loader_port_t *port)
{
    int64_t remaining = container_of(port, android_port_t, base)->deadline - now_ms();
    return remaining > 0 ? (uint32_t)remaining : 0;
}

static void delay_ms(esp_loader_port_t *port, uint32_t ms)
{
    (void)port;
    struct timespec duration = { .tv_sec = ms / 1000, .tv_nsec = (ms % 1000) * 1000000L };
    nanosleep(&duration, NULL);
}

static void raise_io(JNIEnv *env, const char *message)
{
    if ((*env)->ExceptionCheck(env)) return;
    jclass type = (*env)->FindClass(env, "java/io/IOException");
    if (type != NULL) (*env)->ThrowNew(env, type, message);
}

static void enter_bootloader(esp_loader_port_t *port)
{
    android_port_t *usb = container_of(port, android_port_t, base);
    (*usb->env)->CallVoidMethod(usb->env, usb->transport, usb->boot);
}

static esp_loader_error_t set_baud(esp_loader_port_t *port, uint32_t baud)
{
    android_port_t *usb = container_of(port, android_port_t, base);
    JNIEnv *env = usb->env;
    if ((*env)->ExceptionCheck(env)) return ESP_LOADER_ERROR_FAIL;
    (*env)->CallVoidMethod(env, usb->transport, usb->baud, (jint)baud);
    return (*env)->ExceptionCheck(env) ? ESP_LOADER_ERROR_FAIL : ESP_LOADER_SUCCESS;
}

static esp_loader_error_t usb_read(esp_loader_port_t *port, uint8_t *data, uint16_t size, uint32_t timeout)
{
    android_port_t *usb = container_of(port, android_port_t, base);
    JNIEnv *env = usb->env;
    if ((*env)->ExceptionCheck(env) || size > USB_BUFFER_SIZE) return ESP_LOADER_ERROR_FAIL;
    jboolean success = (*env)->CallBooleanMethod(env, usb->transport, usb->read,
                                                usb->buffer, (jint)size, (jint)timeout);
    if ((*env)->ExceptionCheck(env)) return ESP_LOADER_ERROR_FAIL;
    if (!success) return ESP_LOADER_ERROR_TIMEOUT;
    (*env)->GetByteArrayRegion(env, usb->buffer, 0, size, (jbyte *)data);
    return (*env)->ExceptionCheck(env) ? ESP_LOADER_ERROR_FAIL : ESP_LOADER_SUCCESS;
}

static esp_loader_error_t usb_write(esp_loader_port_t *port, const uint8_t *data, uint16_t size, uint32_t timeout)
{
    android_port_t *usb = container_of(port, android_port_t, base);
    JNIEnv *env = usb->env;
    if ((*env)->ExceptionCheck(env) || size > USB_BUFFER_SIZE) return ESP_LOADER_ERROR_FAIL;
    (*env)->SetByteArrayRegion(env, usb->buffer, 0, size, (const jbyte *)data);
    if ((*env)->ExceptionCheck(env)) return ESP_LOADER_ERROR_FAIL;
    (*env)->CallVoidMethod(env, usb->transport, usb->write, usb->buffer, (jint)size, (jint)timeout);
    return (*env)->ExceptionCheck(env) ? ESP_LOADER_ERROR_FAIL : ESP_LOADER_SUCCESS;
}

static const esp_loader_port_ops_t port_ops = {
    .enter_bootloader = enter_bootloader,
    .start_timer = start_timer,
    .remaining_time = remaining_time,
    .delay_ms = delay_ms,
    .change_transmission_rate = set_baud,
    .read = usb_read,
    .write = usb_write,
};

static esp_loader_error_t check_security(esp_loader_t *loader, target_chip_t chip)
{
    if (chip == ESP32S3_CHIP) {
        esp_loader_target_security_info_t info = {0};
        RETURN_ON_ERROR(esp_loader_get_security_info(loader, &info));
        return info.secure_boot_enabled || info.secure_download_mode_enabled || info.flash_encryption_enabled
               ? ESP_LOADER_ERROR_INVALID_TARGET : ESP_LOADER_SUCCESS;
    }

    // ESP32 ROM does not implement GET_SECURITY_INFO. Read its security eFuses.
    uint32_t crypt_count;
    uint32_t secure_boot;
    RETURN_ON_ERROR(esp_loader_read_register(loader, 0x3ff5a000, &crypt_count));
    RETURN_ON_ERROR(esp_loader_read_register(loader, 0x3ff5a018, &secure_boot));
    bool encrypted = (__builtin_popcount((crypt_count >> 20) & 0x7f) & 1) != 0;
    return encrypted || (secure_boot & 0x30) != 0
           ? ESP_LOADER_ERROR_INVALID_TARGET : ESP_LOADER_SUCCESS;
}

static const esp_stub_t *choose_stub(esp_loader_t *loader, target_chip_t chip, void *context)
{
    android_port_t *usb = context;
    usb->rom_connected = true;
    JNIEnv *env = usb->env;
    uint8_t mac[6];
    jbyteArray address = NULL;
    if ((chip == ESP32_CHIP || chip == ESP32S3_CHIP)
            && esp_loader_read_mac(loader, mac) == ESP_LOADER_SUCCESS) {
        address = (*env)->NewByteArray(env, sizeof(mac));
        if (address == NULL) return NULL;
        (*env)->SetByteArrayRegion(env, address, 0, sizeof(mac), (const jbyte *)mac);
    }
    if ((*env)->ExceptionCheck(env)) return NULL;
    (*env)->CallVoidMethod(env, usb->transport, usb->detected, (jint)chip, address);
    if (address != NULL) (*env)->DeleteLocalRef(env, address);
    if ((*env)->ExceptionCheck(env)) return NULL;
    if (chip != usb->expected) {
        raise_io(usb->env, "Wrong chip. Connect a board that matches the selected firmware.");
        return NULL;
    }
    if (check_security(loader, chip) != ESP_LOADER_SUCCESS) {
        raise_io(usb->env, "This board has flash security enabled or its security settings could not be read.");
        return NULL;
    }
    return chip == ESP32_CHIP ? &esp_stub_esp32 : &esp_stub_esp32s3;
}

static esp_loader_error_t write_part(android_port_t *usb, esp_loader_t *loader, FILE *file,
                                    int index, uint32_t address, uint32_t size)
{
    JNIEnv *env = usb->env;
    uint32_t padded_size = (size + 3) & ~3u;
    esp_loader_flash_cfg_t config = {
        .offset = address, .image_size = padded_size, .block_size = FLASH_BLOCK_SIZE,
    };
    (*env)->CallVoidMethod(env, usb->transport, usb->writing, (jint)index, 0);
    if ((*env)->ExceptionCheck(env)) return ESP_LOADER_ERROR_FAIL;
    RETURN_ON_ERROR(esp_loader_flash_start(loader, &config));
    uint8_t block[FLASH_BLOCK_SIZE];
    uint32_t remaining = size;
    while (remaining > 0) {
        uint32_t count = remaining < sizeof(block) ? remaining : sizeof(block);
        uint32_t padded_count = (count + 3) & ~3u;
        if (fread(block, 1, count, file) != count) {
            raise_io(env, "Could not read the saved firmware file.");
            return ESP_LOADER_ERROR_FAIL;
        }
        memset(block + count, 0xff, padded_count - count);
        RETURN_ON_ERROR(esp_loader_flash_write(loader, &config, block, padded_count));
        remaining -= count;
        (*env)->CallVoidMethod(env, usb->transport, usb->writing, (jint)index, (jint)count);
        if ((*env)->ExceptionCheck(env)) return ESP_LOADER_ERROR_FAIL;
    }
    (*env)->CallVoidMethod(env, usb->transport, usb->verifying, (jint)index);
    if ((*env)->ExceptionCheck(env)) return ESP_LOADER_ERROR_FAIL;
    return esp_loader_flash_finish(loader, &config);
}

JNIEXPORT void JNICALL Java_com_devicebreeder_otg_EspFlasher_runLoader(
        JNIEnv *env, jobject transport, jobjectArray paths, jintArray addresses,
        jintArray sizes, jint expected, jint baud, jint trials)
{
    jclass type = (*env)->GetObjectClass(env, transport);
    android_port_t usb = {
        .base = { .ops = &port_ops }, .env = env, .transport = transport,
        .expected = (target_chip_t)expected,
    };
    usb.buffer = (*env)->NewByteArray(env, USB_BUFFER_SIZE);
    if (usb.buffer == NULL) return;

#define FIND_METHOD(member, name, signature) \
    usb.member = (*env)->GetMethodID(env, type, name, signature); \
    if (usb.member == NULL) return;
    FIND_METHOD(read, "read", "([BII)Z")
    FIND_METHOD(write, "write", "([BII)V")
    FIND_METHOD(boot, "enterBootloader", "()V")
    FIND_METHOD(detected, "detected", "(I[B)V")
    FIND_METHOD(baud, "setBaud", "(I)V")
    FIND_METHOD(target, "checkTarget", "(IJ)V")
    FIND_METHOD(writing, "writing", "(II)V")
    FIND_METHOD(verifying, "verifying", "(I)V")
#undef FIND_METHOD

    esp_loader_t loader;
    esp_loader_connect_args_t args = ESP_LOADER_CONNECT_DEFAULT();
    args.trials = trials;
    // Each sync command must receive all eight ROM replies within this deadline.
    args.sync_timeout = 650;
    const char *stage = "Could not enter the bootloader. Hold BOOT, tap EN/RESET, release BOOT, then tap Retry";
    esp_loader_error_t result = esp_loader_init_serial(&loader, &usb.base);
    if (result == ESP_LOADER_SUCCESS) {
        result = esp_loader_connect_with_stub_provider(&loader, &args, choose_stub, &usb);
        if (usb.rom_connected) stage = "Could not start the RAM flasher";
    }
    uint32_t capacity;
    if (result == ESP_LOADER_SUCCESS) {
        stage = "Could not detect flash capacity";
        result = esp_loader_flash_detect_size(&loader, &capacity);
    }
    if (result == ESP_LOADER_SUCCESS) {
        (*env)->CallVoidMethod(env, transport, usb.target, (jint)esp_loader_get_target(&loader), (jlong)capacity);
        if ((*env)->ExceptionCheck(env)) result = ESP_LOADER_ERROR_FAIL;
    }
    if (result == ESP_LOADER_SUCCESS && baud != 115200) {
        stage = "Could not set the firmware upload baud rate";
        result = esp_loader_change_transmission_rate(&loader, (uint32_t)baud);
    }
    jsize count = (*env)->ExceptionCheck(env) ? 0 : (*env)->GetArrayLength(env, paths);
    for (jsize index = 0; result == ESP_LOADER_SUCCESS && index < count; index++) {
        stage = "Flash write failed";
        jint address;
        jint size;
        (*env)->GetIntArrayRegion(env, addresses, index, 1, &address);
        (*env)->GetIntArrayRegion(env, sizes, index, 1, &size);
        if ((*env)->ExceptionCheck(env)) break;
        jbyteArray path = (*env)->GetObjectArrayElement(env, paths, index);
        if (path == NULL) break;
        jbyte *filename = (*env)->GetByteArrayElements(env, path, NULL);
        if (filename == NULL) break;
        FILE *file = fopen((const char *)filename, "rb");
        (*env)->ReleaseByteArrayElements(env, path, filename, JNI_ABORT);
        (*env)->DeleteLocalRef(env, path);
        if (file == NULL) {
            raise_io(env, "Could not open the saved firmware file.");
            break;
        }
        result = write_part(&usb, &loader, file, index, (uint32_t)address, (uint32_t)size);
        fclose(file);
    }
    esp_loader_deinit(&loader);
    if (result != ESP_LOADER_SUCCESS && !(*env)->ExceptionCheck(env)) {
        char message[160];
        if (result == ESP_LOADER_ERROR_INVALID_MD5) stage = "Flash verification failed (MD5 mismatch)";
        snprintf(message, sizeof(message), "%s. (Loader error %d)", stage, (int)result);
        if (!usb.rom_connected && (result == ESP_LOADER_ERROR_TIMEOUT
                || result == ESP_LOADER_ERROR_INVALID_RESPONSE)) {
            jclass error = (*env)->FindClass(env, "com/devicebreeder/otg/EspFlasher$BootloaderException");
            if (error != NULL) (*env)->ThrowNew(env, error, message);
        } else {
            raise_io(env, message);
        }
    }
}
