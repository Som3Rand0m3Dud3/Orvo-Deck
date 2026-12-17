// USB identity of the Orvo M1: one serial port (for Orvo Studio) and one keyboard (F13-F24).
#include <string.h>
#include "tusb.h"
#include "pico/unique_id.h"

// Raspberry Pi's vendor ID is kept so Orvo Studio finds the pad the same way as before.
// Before selling, the pad needs its own USB product ID (pid.codes gives them to open hardware).
#define USB_VID 0x2E8A
#define USB_PID 0x4F4D

static const tusb_desc_device_t desc_device = {
    .bLength = sizeof(tusb_desc_device_t),
    .bDescriptorType = TUSB_DESC_DEVICE,
    .bcdUSB = 0x0200,
    .bDeviceClass = TUSB_CLASS_MISC,
    .bDeviceSubClass = MISC_SUBCLASS_COMMON,
    .bDeviceProtocol = MISC_PROTOCOL_IAD,
    .bMaxPacketSize0 = CFG_TUD_ENDPOINT0_SIZE,
    .idVendor = USB_VID,
    .idProduct = USB_PID,
    .bcdDevice = 0x0100,
    .iManufacturer = 1,
    .iProduct = 2,
    .iSerialNumber = 3,
    .bNumConfigurations = 1,
};
uint8_t const *tud_descriptor_device_cb(void) { return (uint8_t const *)&desc_device; }

static const uint8_t desc_hid_report[] = {TUD_HID_REPORT_DESC_KEYBOARD()};
uint8_t const *tud_hid_descriptor_report_cb(uint8_t itf) { (void)itf; return desc_hid_report; }

enum { ITF_CDC = 0, ITF_CDC_DATA, ITF_HID, ITF_TOTAL };
#define CONFIG_LEN (TUD_CONFIG_DESC_LEN + TUD_CDC_DESC_LEN + TUD_HID_DESC_LEN)
static const uint8_t desc_configuration[] = {
    TUD_CONFIG_DESCRIPTOR(1, ITF_TOTAL, 0, CONFIG_LEN, 0x00, 250),
    TUD_CDC_DESCRIPTOR(ITF_CDC, 4, 0x81, 8, 0x02, 0x82, 64),
    TUD_HID_DESCRIPTOR(ITF_HID, 5, HID_ITF_PROTOCOL_KEYBOARD, sizeof(desc_hid_report), 0x83, CFG_TUD_HID_EP_BUFSIZE, 4),
};
uint8_t const *tud_descriptor_configuration_cb(uint8_t index) { (void)index; return desc_configuration; }

static const char *const strings[] = {"", "Orvo", "Orvo M1", NULL, "Orvo M1 serial", "Orvo M1 keys"};
uint16_t const *tud_descriptor_string_cb(uint8_t index, uint16_t langid) {
    (void)langid;
    static uint16_t buf[34];
    static char serial[2 * PICO_UNIQUE_BOARD_ID_SIZE_BYTES + 1];
    unsigned n = 0;
    if (index == 0) {
        buf[1] = 0x0409;
        n = 1;
    } else {
        const char *s;
        if (index == 3) {
            pico_get_unique_board_id_string(serial, sizeof serial);
            s = serial;
        } else if (index < sizeof(strings) / sizeof(strings[0])) {
            s = strings[index];
        } else {
            return NULL;
        }
        n = (unsigned)strlen(s);
        if (n > 32) n = 32;
        for (unsigned i = 0; i < n; i++) buf[1 + i] = (uint16_t)s[i];
    }
    buf[0] = (uint16_t)((TUSB_DESC_STRING << 8) | (2 * n + 2));
    return buf;
}

// The keyboard needs these two, even though the pad neither sends nor receives extra reports.
uint16_t tud_hid_get_report_cb(uint8_t itf, uint8_t id, hid_report_type_t type, uint8_t *buf, uint16_t len) {
    (void)itf; (void)id; (void)type; (void)buf; (void)len;
    return 0;
}
void tud_hid_set_report_cb(uint8_t itf, uint8_t id, hid_report_type_t type, uint8_t const *buf, uint16_t len) {
    (void)itf; (void)id; (void)type; (void)buf; (void)len;
}
