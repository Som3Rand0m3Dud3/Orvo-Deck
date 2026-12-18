// Orvo M1 firmware — RP2350B main board, Pico SDK.
// 12 keys (3 x 4), 2 page keys, 2 dials (turn + push), 2 sliders, 240x320 screen (used sideways, 320x240).
//
// USB: a serial port for Orvo Studio, and a keyboard that is silent unless you turn on "X 1":
//      then Key1-12 send F13-F24 whenever Orvo Studio is not running.
//   device -> PC :  "K<n> 1" / "K<n> 0"   key n pressed / released (1..12 keys, 13 page left, 14 page right)
//                   "D<n> <steps>"        dial n (1..2) turned; steps is signed, one per click, clockwise is +
//                   "DP<n> 1" / "DP<n> 0" dial n pushed / released
//                   "S<n> <0-1000>"       slider n (1..2) position (only when it moves)
//   PC -> device :  "?"                   -> "ORVOM1 <version> KEYS 14 BOX 52 COLS 3 ROWS 4 DIALS 2 SLIDERS 2 DIALBOXES 2"
//                   "h"                   heartbeat (the pad shows the idle logo when these stop)
//                   "I<n> <w> <h>" + w*h*2 bytes (RGB565, little endian) -> picture for box n (1..14:
//                                         1..12 the keys, 13 / 14 the push buttons of dial 1 / 2)
//                   "Z<n> <w> <h> <len>" + len bytes -> same, packed as runs of [count][low][high]
//                   "E<n>"                box n is empty
//                   "L<n> <text>"         text label for box n, drawn as a picture
//                   "P <text>"            page name, shown under the page keys
//                   "F"                   show everything sent so far, all at once
//                   "A <dir>"             the next "F" slides the grid in (1 = from the right, -1 = from the left)
//                   "V <ms>"              slide duration (0 = no slide)
//                   "N<s> <text>"         name of what slider s controls
//                   "Y<s> <0-3>"          icon on slider s's bar: 0 none, 1 speakers, 2 microphone, 3 an app
//                   "G<s> <0-1000>" / "G<s> -1"  show / hide a "move here" mark on slider s's bar
//                   "T<s> 0" / "T<s> 1"   slider s is linear (B) / audio-taper (A)
//                   "R<s> 0" / "R<s> 1"   slider s direction normal / flipped
//                   "C<s>"                calibrate slider s at 5 points (key 1 confirms each)
//                   "M<d> <text>"         name of what dial d's turn controls (shown while it is turned; may be empty)
//                   "Q<d> <0-1000>" / "Q<d> -1"  what dial d is set to now, if it is a level / not a level
//                   "J<d> 0" / "J<d> 1"   dial d direction normal / flipped
//                   "O 0" / "O 1"         screen normal / turned 180 degrees
//                   "U <5-100>"           screen brightness in percent
//                   "W 0" / "W 1"         demo mode off / on (stays awake without the app, numbers in the boxes)
//                   "X 0" / "X 1"         F13-F24 presses without the app: off (default) / on, remembered
//                   "H 0" / "H 1"         (9-key jig command; accepted and ignored)
//                   "B"                   restart into the USB update drive (RP2350)
//   A slider command without a number ("T 1", "C") means slider 1, as on the 9-key jig.
//   Updating without the app: hold both dials in while plugging the pad in.
//
// The whole screen is built in memory first and sent to the display in one burst, so a page
// change appears at once instead of box by box.
#include <math.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pico/stdlib.h"
#include "pico/bootrom.h"
#include "hardware/adc.h"
#include "hardware/flash.h"
#include "hardware/pwm.h"
#include "hardware/spi.h"
#include "hardware/sync.h"
#include "tusb.h"
#include "fonts.h"
#include "logo.h"

#define FW_VERSION "1.1.1"

// ---- pins (from the board netlist) ----
#define N_KEYS 12
#define N_BOXES 14                                     // the keys, then a box per dial push button
#define N_INPUTS 16                                    // 12 keys, 2 page keys, 2 dial pushes
static const uint8_t IN_PIN[N_INPUTS] = {0, 1, 2, 3, 4, 5, 25, 7, 8, 9, 10, 11, 12, 13, 16, 19};
#define IN_PAGE_L 12
#define IN_PAGE_R 13
#define IN_DIAL1 14
#define IN_DIAL2 15
// A and B as they count: turning a dial clockwise gives positive steps
static const uint8_t DIAL_A[2] = {15, 18}, DIAL_B[2] = {14, 17};
#define PIN_LCD_DC 32
#define PIN_LCD_CS 33
#define PIN_LCD_SCK 34
#define PIN_LCD_MOSI 35
#define PIN_LCD_RST 36
#define PIN_LCD_BL 37
static const uint8_t SLIDER_PIN[2] = {44, 46};
static const uint8_t SLIDER_ADC[2] = {4, 6};

// ---- screen and layout ----
#define SW 320
#define SH 240
#define BOX 52
#define GAP 6
#define GX 4
#define GY 7
#define RADIUS 7
#define GRID_W (GX + 3 * BOX + 2 * GAP + 4)            // 176
#define PX (GX + 3 * BOX + 2 * GAP + 8)                // 180: right-hand panel
#define PW (SW - PX - 4)                               // 136
#define PKW ((PW - GAP) / 2)                           // 65: page key, bar and dial width
#define PKH 40
#define NAME_Y (GY + PKH + 5)                          // page name line
#define BAR_Y 68
#define DIALBOX_Y (SH - GY - BOX)                      // 181: a box per dial push button under each bar
#define BAR_H (DIALBOX_Y - GAP - BAR_Y)                // 107: the bars end above the dial boxes

#define C_BG 0x0841
#define C_KEY 0x18E3
#define C_EDGE 0x3186
#define C_TEXT 0xFFFF
#define C_DIM 0x8C71
#define C_ACCENT 0x4C7F                                // Orvo blue
#define C_ORANGE 0xFC47

static uint16_t frame[SW * SH];
static uint16_t boxes[N_BOXES][BOX * BOX];
static bool hasPicture[N_BOXES];
static uint16_t oldGrid[GRID_W * SH];
static uint8_t colBuf[SH * 2];
static char pageName[40] = "";
static int slideDir = 0, slideMs = 180;

// ---- settings kept in flash ----
typedef struct { float lo, hi, pt[5]; uint8_t audio, hasPts, flip, pad; } SliderCal;
typedef struct {
    uint32_t magic;
    SliderCal s[2];
    uint8_t dialFlip[2], rot180, bright;
    uint8_t fkeys;                                      // 1 = keys send F13-F24 while Orvo Studio is not running
} Settings;
#define SET_MAGIC 0x4F4D3102u
// Second-to-last 4 KB of the flash: the very last one is rewritten by every firmware update.
#define SET_OFFSET (PICO_FLASH_SIZE_BYTES - 2 * FLASH_SECTOR_SIZE)
static Settings set;
static bool setDirty = false;
static uint32_t setChangedAt = 0;

static void settings_default(void) {
    memset(&set, 0, sizeof set);
    set.magic = SET_MAGIC;
    for (int i = 0; i < 2; i++) { set.s[i].lo = 4095; set.s[i].hi = 0; }
    set.bright = 100;
}
static void settings_load(void) {
    const Settings *f = (const Settings *)(XIP_BASE + SET_OFFSET);
    if (f->magic == SET_MAGIC) set = *f; else settings_default();
    if (set.bright < 5 || set.bright > 100) set.bright = 100;
}
static void settings_save(void) {
    static uint8_t page[FLASH_PAGE_SIZE];
    memset(page, 0xFF, sizeof page);
    memcpy(page, &set, sizeof set);
    uint32_t ints = save_and_disable_interrupts();
    flash_range_erase(SET_OFFSET, FLASH_SECTOR_SIZE);
    flash_range_program(SET_OFFSET, page, FLASH_PAGE_SIZE);
    restore_interrupts(ints);
    setDirty = false;
}

static inline int iround(float v) { return (int)(v < 0 ? v - 0.5f : v + 0.5f); }
static inline uint32_t millis(void) { return to_ms_since_boot(get_absolute_time()); }

// ======================= serial (USB CDC) =======================
static void out(const char *fmt, ...) {
    char b[96];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(b, sizeof b, fmt, ap);
    va_end(ap);
    if (n <= 0 || !tud_mounted()) return;
    if (n > (int)sizeof b - 1) n = sizeof b - 1;
    int sent = 0;
    uint32_t t0 = millis();
    while (sent < n && millis() - t0 < 20) {          // nobody listening: drop it instead of waiting
        sent += (int)tud_cdc_write(b + sent, (uint32_t)(n - sent));
        tud_cdc_write_flush();
        tud_task();
    }
}

static size_t read_bytes(uint8_t *dst, size_t len) {
    size_t got = 0;
    uint32_t last = millis();
    while (got < len) {
        tud_task();
        uint32_t avail = tud_cdc_available();
        if (avail) {
            size_t want = len - got;
            if (avail < want) want = avail;
            got += tud_cdc_read(dst + got, (uint32_t)want);
            last = millis();
        } else if (millis() - last > 1000) {
            break;
        }
    }
    return got;
}

// ======================= display =======================
static void lcd_cmd(uint8_t c, const uint8_t *d, size_t n) {
    gpio_put(PIN_LCD_CS, 0);
    gpio_put(PIN_LCD_DC, 0);
    spi_write_blocking(spi0, &c, 1);
    if (n) {
        gpio_put(PIN_LCD_DC, 1);
        spi_write_blocking(spi0, d, n);
    }
    gpio_put(PIN_LCD_CS, 1);
}
#define CMD(c, ...) do { const uint8_t _d[] = {__VA_ARGS__}; lcd_cmd(c, _d, sizeof(_d)); } while (0)
#define CMD0(c) lcd_cmd(c, NULL, 0)

static void lcd_rotation(void) { CMD(0x36, set.rot180 ? 0xA0 : 0x60); }

static void backlight(bool on) {
    pwm_set_gpio_level(PIN_LCD_BL, on ? (uint16_t)(set.bright * 10) : 0);
}

static void lcd_init(void) {
    gpio_set_function(PIN_LCD_BL, GPIO_FUNC_PWM);      // off first: the panel powers up showing noise
    uint slice = pwm_gpio_to_slice_num(PIN_LCD_BL);
    pwm_set_clkdiv(slice, 6.0f);                       // 150 MHz / 6 / 1000 = 25 kHz
    pwm_set_wrap(slice, 999);
    pwm_set_gpio_level(PIN_LCD_BL, 0);
    pwm_set_enabled(slice, true);

    spi_init(spi0, 40 * 1000 * 1000);
    spi_set_format(spi0, 8, SPI_CPOL_0, SPI_CPHA_0, SPI_MSB_FIRST);
    gpio_set_function(PIN_LCD_SCK, GPIO_FUNC_SPI);
    gpio_set_function(PIN_LCD_MOSI, GPIO_FUNC_SPI);
    const uint8_t outs[] = {PIN_LCD_DC, PIN_LCD_CS, PIN_LCD_RST};
    for (unsigned i = 0; i < sizeof outs; i++) { gpio_init(outs[i]); gpio_set_dir(outs[i], GPIO_OUT); }
    gpio_put(PIN_LCD_CS, 1);
    gpio_put(PIN_LCD_RST, 1); sleep_ms(20);
    gpio_put(PIN_LCD_RST, 0); sleep_ms(20);
    gpio_put(PIN_LCD_RST, 1); sleep_ms(150);
    CMD0(0x11); sleep_ms(130);
    lcd_rotation();
    CMD(0x3A, 0x55);
    CMD(0xB2, 0x0C, 0x0C, 0x00, 0x33, 0x33);
    CMD(0xB7, 0x35);
    CMD(0xBB, 0x19);
    CMD(0xC0, 0x2C);
    CMD(0xC2, 0x01);
    CMD(0xC3, 0x12);
    CMD(0xC4, 0x20);
    CMD(0xC6, 0x0F);
    CMD(0xD0, 0xA4, 0xA1);
    CMD(0xE0, 0xD0, 0x04, 0x0D, 0x11, 0x13, 0x2B, 0x3F, 0x54, 0x4C, 0x18, 0x0D, 0x0B, 0x1F, 0x23);
    CMD(0xE1, 0xD0, 0x04, 0x0C, 0x11, 0x13, 0x2C, 0x3F, 0x44, 0x51, 0x2F, 0x1F, 0x1F, 0x20, 0x23);
    CMD0(0x21);
    CMD0(0x13);
    CMD0(0x29); sleep_ms(20);
}

// Sends one screen column (h pixels starting at x, y) that is already in colBuf.
static void lcd_column(int x, int y, int h) {
    CMD(0x2A, x >> 8, x & 0xFF, x >> 8, x & 0xFF);
    CMD(0x2B, y >> 8, y & 0xFF, (y + h - 1) >> 8, (y + h - 1) & 0xFF);
    uint8_t c = 0x2C;
    gpio_put(PIN_LCD_CS, 0);
    gpio_put(PIN_LCD_DC, 0);
    spi_write_blocking(spi0, &c, 1);
    gpio_put(PIN_LCD_DC, 1);
    spi_write_blocking(spi0, colBuf, (size_t)h * 2);
    gpio_put(PIN_LCD_CS, 1);
}

// The picture goes out one column at a time (see the jig firmware: fewer visible tears).
static void push(int x, int y, int w, int h) {
    if (x < 0) { w += x; x = 0; }
    if (y < 0) { h += y; y = 0; }
    if (x + w > SW) w = SW - x;
    if (y + h > SH) h = SH - y;
    if (w <= 0 || h <= 0) return;
    for (int c = w - 1; c >= 0; c--) {
        const uint16_t *src = &frame[y * SW + x + c];
        for (int r = 0; r < h; r++, src += SW) { colBuf[2 * r] = (uint8_t)(*src >> 8); colBuf[2 * r + 1] = (uint8_t)*src; }
        lcd_column(x + c, y, h);
    }
}
static void push_all(void) { push(0, 0, SW, SH); }

// ======================= drawing into the frame =======================
static inline void px(int x, int y, uint16_t c) {
    if ((unsigned)x < SW && (unsigned)y < SH) frame[y * SW + x] = c;
}
static void fill_rect(int x, int y, int w, int h, uint16_t c) {
    for (int j = 0; j < h; j++) for (int i = 0; i < w; i++) px(x + i, y + j, c);
}
static bool rr_inside(int i, int j, int w, int h, int r) {     // inside a w x h rounded rectangle?
    if (i < 0 || j < 0 || i >= w || j >= h) return false;
    int cx = i < r ? r - 1 : (i >= w - r ? w - r : -1);
    int cy = j < r ? r - 1 : (j >= h - r ? h - r : -1);
    if (cx < 0 || cy < 0) return true;
    int dx = i - cx, dy = j - cy;
    return dx * dx + dy * dy <= r * r;
}
static void fill_rrect(int x, int y, int w, int h, int r, uint16_t c) {
    for (int j = 0; j < h; j++) for (int i = 0; i < w; i++) if (rr_inside(i, j, w, h, r)) px(x + i, y + j, c);
}
static void draw_rrect(int x, int y, int w, int h, int r, uint16_t c) {
    for (int j = 0; j < h; j++)
        for (int i = 0; i < w; i++)
            if (rr_inside(i, j, w, h, r) && !rr_inside(i - 1, j - 1, w - 2, h - 2, r - 1)) px(x + i, y + j, c);
}
static void draw_line(int x0, int y0, int x1, int y1, uint16_t c) {
    int dx = abs(x1 - x0), sx = x0 < x1 ? 1 : -1, dy = -abs(y1 - y0), sy = y0 < y1 ? 1 : -1, e = dx + dy;
    for (;;) {
        px(x0, y0, c);
        if (x0 == x1 && y0 == y1) break;
        int e2 = 2 * e;
        if (e2 >= dy) { e += dy; x0 += sx; }
        if (e2 <= dx) { e += dx; y0 += sy; }
    }
}
static void fill_triangle(int x0, int y0, int x1, int y1, int x2, int y2, uint16_t c) {
    int minx = MIN(x0, MIN(x1, x2)), maxx = MAX(x0, MAX(x1, x2));
    int miny = MIN(y0, MIN(y1, y2)), maxy = MAX(y0, MAX(y1, y2));
    for (int y = miny; y <= maxy; y++)
        for (int x = minx; x <= maxx; x++) {
            int a = (x1 - x0) * (y - y0) - (y1 - y0) * (x - x0);
            int b = (x2 - x1) * (y - y1) - (y2 - y1) * (x - x1);
            int d = (x0 - x2) * (y - y2) - (y0 - y2) * (x - x2);
            if ((a >= 0 && b >= 0 && d >= 0) || (a <= 0 && b <= 0 && d <= 0)) px(x, y, c);
        }
}
// quarter circles: 1 top-left, 2 top-right, 4 bottom-right, 8 bottom-left
static void draw_arc(int x0, int y0, int r, int corner, uint16_t c) {
    int f = 1 - r, ddx = 1, ddy = -2 * r, x = 0, y = r;
    while (x < y) {
        if (f >= 0) { y--; ddy += 2; f += ddy; }
        x++; ddx += 2; f += ddx;
        if (corner & 4) { px(x0 + x, y0 + y, c); px(x0 + y, y0 + x, c); }
        if (corner & 2) { px(x0 + x, y0 - y, c); px(x0 + y, y0 - x, c); }
        if (corner & 8) { px(x0 - y, y0 + x, c); px(x0 - x, y0 + y, c); }
        if (corner & 1) { px(x0 - y, y0 - x, c); px(x0 - x, y0 - y, c); }
    }
}
static void fill_circle(int cx, int cy, int r, uint16_t c) {
    for (int j = -r; j <= r; j++) for (int i = -r; i <= r; i++) if (i * i + j * j <= r * r) px(cx + i, cy + j, c);
}
static void draw_ring(int cx, int cy, int r, uint16_t c) {
    for (int j = -r; j <= r; j++)
        for (int i = -r; i <= r; i++) {
            int d = i * i + j * j;
            if (d <= r * r && d > (r - 2) * (r - 2)) px(cx + i, cy + j, c);
        }
}

// font 0 = small (6x12), font 1 = bold (8x16); s = whole-number scale
static int text_w(const char *t, int font, int s) { return (int)strlen(t) * (font ? 8 : 6) * s; }
static void draw_text(int x, int y, const char *t, uint16_t col, int font, int s) {
    int cw = font ? 8 : 6, ch = font ? 16 : 12;
    for (; *t; t++, x += cw * s) {
        unsigned char c = (unsigned char)*t;
        if (c < 32 || c > 126) c = '?';
        const unsigned char *g = font ? font8x16[c - 32] : font6x12[c - 32];
        for (int r = 0; r < ch; r++)
            for (int k = 0; k < cw; k++)
                if (g[r] & (0x80 >> k)) {
                    if (s == 1) px(x + k, y + r, col);
                    else fill_rect(x + k * s, y + r * s, s, s, col);
                }
    }
}
static void text_centre(int cx, int y, const char *t, uint16_t col, int font, int s) {
    draw_text(cx - text_w(t, font, s) / 2, y, t, col, font, s);
}

// ======================= inputs (read in a timer interrupt) =======================
static volatile bool state[N_INPUTS];
static uint8_t inCount[N_INPUTS];
static volatile uint8_t evq[64];
static volatile uint8_t evHead = 0, evTail = 0;
static volatile int dialPending[2];
static int8_t dialAcc[2];
static uint8_t dialPrev[2];
static const int8_t QDEC[16] = {0, -1, 1, 0, 1, 0, 0, -1, -1, 0, 0, 1, 0, 1, -1, 0};

static bool input_tick(repeating_timer_t *t) {
    static uint8_t div = 0;
    uint32_t all = gpio_get_all();
    for (int n = 0; n < 2; n++) {                       // dials: every 0.5 ms
        uint8_t s = (uint8_t)((((all >> DIAL_A[n]) & 1) << 1) | ((all >> DIAL_B[n]) & 1));
        dialAcc[n] += QDEC[(dialPrev[n] << 2) | s];
        dialPrev[n] = s;
        int step = 0;
        if (dialAcc[n] >= 4) { step = 1; dialAcc[n] -= 4; }
        else if (dialAcc[n] <= -4) { step = -1; dialAcc[n] += 4; }
        else if (s == 3 && dialAcc[n]) {                // at rest between clicks: tidy up a missed edge
            if (dialAcc[n] >= 2) step = 1; else if (dialAcc[n] <= -2) step = -1;
            dialAcc[n] = 0;
        }
        if (step) dialPending[n] += step;
    }
    if (++div & 1) return true;
    for (int i = 0; i < N_INPUTS; i++) {                // keys: every 1 ms, 8 ms debounce
        bool raw = !((all >> IN_PIN[i]) & 1);
        if (raw != state[i]) {
            if (++inCount[i] >= 8) {
                inCount[i] = 0;
                state[i] = raw;
                uint8_t next = (uint8_t)((evHead + 1) & 63);
                if (next != evTail) { evq[evHead] = (uint8_t)(i | (raw ? 0x80 : 0)); evHead = next; }
            }
        } else inCount[i] = 0;
    }
    return true;
}

// ======================= keyboard (F13-F24) =======================
static bool hidDirty = false;
static bool idle = true;                                // true while Orvo Studio is not talking to the pad
static void hid_task(void) {
    if (!hidDirty || !tud_hid_ready()) return;
    uint8_t codes[6] = {0};
    int n = 0;
    if (set.fkeys && idle) for (int i = 0; i < N_KEYS && n < 6; i++) if (state[i]) codes[n++] = (uint8_t)(HID_KEY_F13 + i);
    tud_hid_keyboard_report(0, 0, codes);
    hidDirty = false;
}

// ======================= sliders =======================
typedef struct {
    float avg, held;
    int sent, icon, pickup;
    bool dirty;
    uint32_t drawnAt;
    char name[24];
} Slider;
static Slider sl[2] = {{-1, -1, -1, 0, -1, false, 0, "Slider 1"}, {-1, -1, -1, 0, -1, false, 0, "Slider 2"}};
static int calSlider = -1, calStep = -1;               // -1 = not calibrating

// raw ADC (0..4095, smoothed) -> 0..1000
static int slider_value(int k, float raw) {
    SliderCal *c = &set.s[k];
    if (calStep < 0 && !c->hasPts) {                    // learn the real ends
        if (raw < c->lo - 8 || raw > c->hi + 8) {
            if (raw < c->lo) c->lo = raw;
            if (raw > c->hi) c->hi = raw;
            setDirty = true;
            setChangedAt = millis();
        }
    }
    float lo = c->lo, hi = c->hi, x;
    if (hi - lo < 600) { lo = 40; hi = 4055; }          // not learned yet
    if (c->hasPts) {                                    // 5-point calibration
        const float *p = c->pt;
        if (raw <= p[0]) x = 0;
        else if (raw >= p[4]) x = 1;
        else {
            int i = 0;
            while (i < 3 && raw > p[i + 1]) i++;
            float span = p[i + 1] - p[i];
            x = (i + (span > 0 ? (raw - p[i]) / span : 0)) * 0.25f;
        }
    } else {
        float r = (raw - lo) / (hi - lo);
        if (r < 0) r = 0;
        if (r > 1) r = 1;
        // A-type pots: about 10 % of the signal at half travel; undo that curve
        x = c->audio ? logf(1 + r * 80.0f) / logf(81.0f) : r;
    }
    int v = (int)(x * 1000 + 0.5f);
    if (v < 0) v = 0;
    if (v > 1000) v = 1000;
    return c->flip ? 1000 - v : v;
}

// ======================= screen parts =======================
static bool demo = false;
static uint32_t lastHost = 0;
static int dialPos[2];
static char dialName[2][16] = {"", ""};

static int col_x(int k) { return PX + k * (PKW + GAP); }
// A dial's box is as wide as the slider bar above it; its picture sits in the middle.
static int box_x(int i) { return i < N_KEYS ? GX + (i % 3) * (BOX + GAP) : col_x(i - N_KEYS); }
static int box_w(int i) { return i < N_KEYS ? BOX : PKW; }
static int box_y(int i) { return i < N_KEYS ? GY + (i / 3) * (BOX + GAP) : DIALBOX_Y; }
// box i is held down: a key, or (boxes 13 / 14) a dial pushed in
static bool box_pressed(int i) { return i < N_KEYS ? state[i] : state[IN_DIAL1 + i - N_KEYS]; }

static void compose_box(int i) {
    int x0 = box_x(i), y0 = box_y(i), w = box_w(i), off = (w - BOX) / 2;
    for (int y = 0; y < BOX; y++)
        for (int x = 0; x < w; x++) {
            uint16_t c;
            if (!rr_inside(x, y, w, BOX, RADIUS)) c = C_BG;
            else if (hasPicture[i]) {                   // beside the picture: its own edge colour carries on
                int px = x - off;
                c = boxes[i][y * BOX + (px < 0 ? 0 : px >= BOX ? BOX - 1 : px)];
            } else c = C_KEY;
            frame[(y0 + y) * SW + x0 + x] = c;
        }
    if (!hasPicture[i]) {
        draw_rrect(x0, y0, w, BOX, RADIUS, C_EDGE);
        if (demo && i < N_KEYS) {
            char t[4];
            snprintf(t, sizeof t, "%d", i + 1);
            text_centre(x0 + BOX / 2, y0 + 10, t, C_DIM, 1, 2);
        }
    }
    if (box_pressed(i)) {
        draw_rrect(x0, y0, w, BOX, RADIUS, C_ACCENT);
        draw_rrect(x0 + 1, y0 + 1, w - 2, BOX - 2, RADIUS - 1, C_ACCENT);
    }
}

static void compose_pagekey(int k) {
    int x = col_x(k), y = GY;
    bool p = state[IN_PAGE_L + k];
    fill_rect(x, y, PKW, PKH, C_BG);
    fill_rrect(x, y, PKW, PKH, RADIUS, p ? C_ORANGE : C_KEY);
    draw_rrect(x, y, PKW, PKH, RADIUS, p ? C_TEXT : C_EDGE);
    uint16_t c = p ? C_BG : C_TEXT;
    int cx = x + PKW / 2, cy = y + PKH / 2;
    for (int t = -1; t <= 1; t++) {
        if (k == 0) { draw_line(cx + 5 + t, cy - 9, cx - 4 + t, cy, c); draw_line(cx - 4 + t, cy, cx + 5 + t, cy + 9, c); }
        else { draw_line(cx - 5 + t, cy - 9, cx + 4 + t, cy, c); draw_line(cx + 4 + t, cy, cx - 5 + t, cy + 9, c); }
    }
}

static void compose_pagename(void) {
    fill_rect(PX, NAME_Y - 1, SW - PX, 14, C_BG);
    char t[23];
    snprintf(t, sizeof t, "%.22s", pageName);
    text_centre(PX + PW / 2, NAME_Y, t, C_DIM, 0, 1);
}

static void draw_speaker(int x, int y, uint16_t c) {   // x, y = left middle
    fill_rect(x, y - 3, 4, 7, c);
    fill_triangle(x + 3, y, x + 9, y - 7, x + 9, y + 7, c);
    fill_rect(x + 3, y - 3, 3, 7, c);
}
static void draw_slider_icon(int icon, int cx, int cy) {
    uint16_t c = C_TEXT;
    if (icon == 1) {
        draw_speaker(cx - 9, cy, c);
        draw_arc(cx + 1, cy, 5, 2 | 4, c);
        draw_arc(cx + 1, cy, 9, 2 | 4, c);
    } else if (icon == 2) {
        fill_rrect(cx - 3, cy - 9, 7, 11, 3, c);
        draw_arc(cx, cy - 2, 6, 4 | 8, c);
        fill_rect(cx - 6, cy - 2, 2, 1, c);
        fill_rect(cx + 5, cy - 2, 2, 1, c);
        fill_rect(cx, cy + 4, 1, 4, c);
        fill_rect(cx - 4, cy + 8, 9, 1, c);
    } else if (icon == 3) {
        draw_rrect(cx - 11, cy - 9, 22, 18, 3, c);
        fill_rect(cx - 11, cy - 5, 22, 1, c);
        draw_speaker(cx - 6, cy + 2, c);
        draw_arc(cx + 3, cy + 2, 4, 2 | 4, c);
    }
}

static void compose_bar(int k) {
    int bx = col_x(k), by = BAR_Y, bw = PKW, bh = BAR_H;
    int pct = sl[k].sent < 0 ? 0 : (sl[k].sent + 5) / 10;
    fill_rect(bx, by, bw, bh, C_BG);
    fill_rrect(bx, by, bw, bh, RADIUS, C_KEY);
    draw_rrect(bx, by, bw, bh, RADIUS, C_EDGE);
    int fh = (bh - 6) * pct / 100;
    if (fh > 0) fill_rrect(bx + 3, by + bh - 3 - fh, bw - 6, fh, fh < 2 * (RADIUS - 2) ? fh / 2 : RADIUS - 2, C_ACCENT);
    if (sl[k].pickup >= 0) {                            // pickup: where the slider has to go to take over
        int my = by + bh - 3 - (bh - 6) * sl[k].pickup / 1000;
        fill_rect(bx + 1, my - 1, bw - 2, 3, C_ORANGE);
    }
    char num[12];
    snprintf(num, sizeof num, "%d", pct);
    text_centre(bx + bw / 2, by + 8, num, C_TEXT, 1, 1);
    draw_slider_icon(sl[k].icon, bx + bw / 2, by + bh - 16);
}

// ---------- dial pop-up ----------
// Turning a dial shows a card over the two bars for a moment: what the dial's turn controls and
// where it is. The dials' push buttons have their own boxes under the bars, like keys.
#define POP_MS 1200
static int popDial = -1;                               // dial whose card is showing, -1 = none
static uint32_t popUntil = 0;
static int dialValue[2] = {-1, -1};                    // 0..1000 when the dial sets a level, else -1

static void compose_popup(void) {
    int k = popDial, x = PX, y = BAR_Y, w = PW, h = BAR_H;
    uint16_t hot = C_ACCENT;
    fill_rect(x, y, w, h, C_BG);
    fill_rrect(x, y, w, h, RADIUS, C_KEY);
    draw_rrect(x, y, w, h, RADIUS, hot);
    draw_rrect(x + 1, y + 1, w - 2, h - 2, RADIUS - 1, hot);
    int cx = x + w / 2, r = 34, cy = y + h / 2;
    char t[24];
    if (dialName[k][0]) {                              // a name only when the turn does something
        snprintf(t, sizeof t, "%.15s", dialName[k]);
        int big = text_w(t, 1, 1) <= w - 12;
        text_centre(cx, y + 6, t, C_TEXT, big ? 1 : 0, 1);
        cy = y + 26 + r;
    }
    for (int i = 0; i < 2; i++) draw_ring(cx, cy, r - 2 * i, C_EDGE);
    float a;
    if (dialValue[k] >= 0) {                           // a level: the dot sweeps 270 degrees, bottom left to bottom right
        float v = (float)dialValue[k] / 1000.0f;
        a = (-135.0f + 270.0f * v) * (3.14159f / 180.0f);
        for (int i = 0; i <= 54; i++) {                // the part of the sweep already covered
            float f = (float)i / 54.0f;
            if (f > v) break;
            float b = (-135.0f + 270.0f * f) * (3.14159f / 180.0f);
            fill_circle(cx + iround(sinf(b) * (r - 2)), cy - iround(cosf(b) * (r - 2)), 2, hot);
        }
        snprintf(t, sizeof t, "%d", (dialValue[k] + 5) / 10);
        text_centre(cx, cy - 16, t, C_TEXT, 1, 2);
    } else {                                           // anything else: the dot goes round with the dial, 20 clicks a turn
        a = (float)(((dialPos[k] % 20) + 20) % 20) * (6.2832f / 20.0f);
        fill_circle(cx, cy, 3, C_EDGE);
    }
    fill_circle(cx + iround(sinf(a) * (r - 2)), cy - iround(cosf(a) * (r - 2)), 5, C_TEXT);
}

static void close_popup(void) {
    if (popDial < 0) return;
    popDial = -1;
    fill_rect(PX, BAR_Y, PW, BAR_H, C_BG);
    compose_bar(0);
    compose_bar(1);
    push(PX, BAR_Y, PW, BAR_H);
}

static void draw_cal_step(void);

static void compose_panel(void) {
    fill_rect(PX, 0, SW - PX, SH, C_BG);
    compose_pagekey(0);
    compose_pagekey(1);
    compose_pagename();
    popDial = -1;                                       // a full redraw always shows the bars
    for (int k = 0; k < 2; k++) compose_bar(k);
    for (int i = N_KEYS; i < N_BOXES; i++) compose_box(i);
}
static void compose_all(void) {
    fill_rect(0, 0, SW, SH, C_BG);
    for (int i = 0; i < N_KEYS; i++) compose_box(i);
    compose_panel();
}
static void push_box(int i) { compose_box(i); push(box_x(i), box_y(i), box_w(i), BOX); }
static void push_pagekey(int k) { compose_pagekey(k); push(col_x(k), GY, PKW, PKH); }
// While a dial's card covers the bars they are not redrawn; they are drawn fresh when it closes.
static void push_bar(int k) { if (popDial >= 0) return; compose_bar(k); push(col_x(k), BAR_Y, PKW, BAR_H); }
static void show_popup(int k, uint32_t now) {
    popDial = k;
    popUntil = now + POP_MS;
    compose_popup();
    push(PX, BAR_Y, PW, BAR_H);
}

static void snapshot_grid(void) {
    for (int y = 0; y < SH; y++) memcpy(&oldGrid[y * GRID_W], &frame[y * SW], GRID_W * 2);
}
static float ease(float t) { return t < 0.5f ? 2 * t * t : 1 - 2 * (1 - t) * (1 - t); }

// Slides the new grid (already composed in frame) over the old one (oldGrid).
static void slide_grid(int dir) {
    uint32_t start = millis();
    for (;;) {
        float t = slideMs > 0 ? (float)(millis() - start) / (float)slideMs : 1.0f;
        if (t > 1) t = 1;
        int o = (int)(ease(t) * GRID_W + 0.5f);         // how far the new page has come in
        for (int c = GRID_W - 1; c >= 0; c--) {
            // dir 1: new page enters from the right; dir -1: from the left
            int src = dir > 0 ? c + o : c - o;
            bool fromNew = dir > 0 ? src >= GRID_W : src < 0;
            if (fromNew) src = dir > 0 ? src - GRID_W : src + GRID_W;
            for (int r = 0; r < SH; r++) {
                uint16_t v = fromNew ? frame[r * SW + src] : oldGrid[r * GRID_W + src];
                colBuf[2 * r] = (uint8_t)(v >> 8);
                colBuf[2 * r + 1] = (uint8_t)v;
            }
            lcd_column(c, 0, SH);
        }
        tud_task();
        if (t >= 1) break;
    }
}

static void label_to_picture(int i, const char *text) {
    uint16_t *b = boxes[i];
    for (int k = 0; k < BOX * BOX; k++) b[k] = C_KEY;
    int len = (int)strlen(text), font = len > 6 ? 0 : 1, cw = font ? 8 : 6, ch = font ? 16 : 12;
    if (len > 8) len = 8;
    int x0 = (BOX - len * cw) / 2, y0 = (BOX - ch) / 2;
    for (int n = 0; n < len; n++) {
        unsigned char c = (unsigned char)text[n];
        if (c < 32 || c > 126) c = '?';
        const unsigned char *g = font ? font8x16[c - 32] : font6x12[c - 32];
        for (int r = 0; r < ch; r++)
            for (int k = 0; k < cw; k++)
                if (g[r] & (0x80 >> k)) b[(y0 + r) * BOX + x0 + n * cw + k] = C_TEXT;
    }
    hasPicture[i] = text[0] != 0;
}

// ---------- idle screen: the Orvo logo gently floating, shown while Orvo Studio isn't running ----------
#define LOGO_X ((SW - LOGO_SIZE) / 2)
#define IDLE_TOP 26
#define IDLE_H 186
static void draw_idle(uint32_t now) {
    float phase = (float)(now % 3000) / 3000.0f * 6.2832f;
    int bob = iround(sinf(phase) * 6);            // +-6 px, one float every 3 s
    int ly = 38 + bob;
    fill_rect(LOGO_X - 4, IDLE_TOP, LOGO_SIZE + 8, IDLE_H, C_BG);
    for (int y = 0; y < LOGO_SIZE; y++) memcpy(&frame[(ly + y) * SW + LOGO_X], ORVO_LOGO + y * LOGO_SIZE, LOGO_SIZE * 2);
    int sw = 34 + bob * 2;                              // soft shadow: smaller while the logo is higher
    fill_rrect(SW / 2 - sw, IDLE_TOP + IDLE_H - 8, sw * 2, 4, 2, 0x18E3);
    push(LOGO_X - 4, IDLE_TOP, LOGO_SIZE + 8, IDLE_H);
}
static void enter_idle(void) {
    idle = true;
    hidDirty = true;
    for (int i = 0; i < N_BOXES; i++) hasPicture[i] = false;  // don't bring back old pictures later
    sl[0].pickup = sl[1].pickup = -1;
    calStep = calSlider = -1;
    fill_rect(0, 0, SW, SH, C_BG);
    text_centre(SW / 2, SH - 18, "Orvo M1   v" FW_VERSION, C_EDGE, 0, 1);
    push_all();
}
static void leave_idle(void) {
    idle = false;
    hidDirty = true;                                    // let go of any F-key that is still held
    compose_all();
    push_all();
}

// ---------- slider calibration, shown in the panel ----------
static void draw_cal_step(void) {
    static const char *steps[] = {"Slide to the BOTTOM", "Slide to 1/4", "Slide to the MIDDLE", "Slide to 3/4", "Slide to the TOP"};
    int y = GY + PKH + 4;
    fill_rect(PX, y, SW - PX, SH - y, C_BG);
    char t[32];
    snprintf(t, sizeof t, "SLIDER %d CALIBRATION", calSlider + 1);
    draw_text(PX + 4, y + 14, t, C_ORANGE, 0, 1);
    draw_text(PX + 4, y + 40, steps[calStep], C_TEXT, 0, 1);
    draw_text(PX + 4, y + 62, "then press key 1", C_DIM, 0, 1);
    snprintf(t, sizeof t, "%d / 5", calStep + 1);
    draw_text(PX + 4, SH - 20, t, C_DIM, 0, 1);
    push(PX, y, SW - PX, SH - y);
}
static void cal_confirm(void) {
    SliderCal *c = &set.s[calSlider];
    c->pt[calStep] = sl[calSlider].avg;
    if (++calStep <= 4) { draw_cal_step(); return; }
    // points measured with the pot mounted the other way round: store them low to high
    if (c->pt[0] > c->pt[4]) for (int a = 0, b = 4; a < b; a++, b--) { float t = c->pt[a]; c->pt[a] = c->pt[b]; c->pt[b] = t; }
    bool ok = true;
    for (int k = 0; k < 4; k++) if (c->pt[k + 1] <= c->pt[k]) ok = false;
    c->hasPts = ok;
    c->lo = c->pt[0];
    c->hi = c->pt[4];
    settings_save();
    sl[calSlider].sent = -1;
    sl[calSlider].held = -1;
    calStep = calSlider = -1;
    compose_panel();
    push(PX, 0, SW - PX, SH);
}

// Reads both sliders every 2 ms and smooths them lightly. A new value is only taken when the
// slider really moved (hysteresis), and the last ~1 % at each end snaps to exactly 0 / 100.
static void read_sliders(uint32_t now) {
    static uint32_t last = 0;
    if (now - last < 2) return;
    last = now;
    for (int k = 0; k < 2; k++) {
        Slider *s = &sl[k];
        adc_select_input(SLIDER_ADC[k]);
        int raw = adc_read();
        s->avg = s->avg < 0 ? (float)raw : s->avg * 0.7f + (float)raw * 0.3f;
        if (calStep >= 0) continue;                     // calibrating: don't report
        float v = (float)slider_value(k, s->avg);
        if (v <= 10) v = 0;
        if (v >= 990) v = 1000;
        if (s->held < 0 || fabsf(v - s->held) >= 6 || ((v == 0 || v == 1000) && v != s->held)) {
            s->held = v;
            int o = (int)(v + 0.5f);
            if (o != s->sent) {
                s->sent = o;
                out("S%d %d\n", k + 1, o);
                s->dirty = true;
            }
        }
        if (s->dirty && !idle && now - s->drawnAt > 16) {    // redraw the bar at most ~60 times a second
            s->drawnAt = now;
            s->dirty = false;
            close_popup();                              // a slider moved by hand: its bar matters more than a dial's card
            push_bar(k);
        }
    }
    if (setDirty && calStep < 0 && now - setChangedAt > 3000) settings_save();   // learned ends: save once you stop
}

// Screen off while the PC is asleep or the USB cable carries power only.
static void watch_host(uint32_t now) {
    static uint32_t last = 0;
    static int lit = -1;
    if (now - last < 250) return;
    last = now;
    int awake = tud_mounted() && !tud_suspended();
    if (awake != lit) { lit = awake; backlight(awake); }
}

// ======================= commands from the PC =======================
// "T2 1" -> slider index 1 and argument "1"; "T 1" or "T1" style without a number means slider 1.
static int index_arg(const char *buf, const char **arg) {
    int k = 0;
    const char *p = buf + 1;
    if (*p >= '1' && *p <= '9' && (p[1] == ' ' || p[1] == 0)) { k = *p - '1'; p++; }
    while (*p == ' ') p++;
    *arg = p;
    return k;
}

static void handle_line(char *buf) {
    const char *arg;
    lastHost = millis();
    if (buf[0] == 'h') { if (idle) leave_idle(); return; }
    if (idle && buf[0] != '?' && buf[0] != 0) leave_idle();
    switch (buf[0]) {
    case '?':
        out("ORVOM1 " FW_VERSION " KEYS 14 BOX %d COLS 3 ROWS 4 DIALS 2 SLIDERS 2 DIALBOXES 2\n", BOX);
        break;
    case 'I': {                                         // I<n> <w> <h> + pixels
        int k = 0, w = 0, h = 0;
        sscanf(buf + 1, "%d %d %d", &k, &w, &h);
        size_t len = (size_t)w * (size_t)h * 2;
        if (k >= 1 && k <= N_BOXES && w == BOX && h == BOX) {
            hasPicture[k - 1] = read_bytes((uint8_t *)boxes[k - 1], len) == len;
        } else {                                        // wrong size: read and drop it
            uint8_t junk[64];
            while (len) { size_t n = len > sizeof junk ? sizeof junk : len; if (read_bytes(junk, n) != n) break; len -= n; }
        }
        break;
    }
    case 'Z': {                                         // Z<n> <w> <h> <len> + packed pixels
        static uint8_t packed[BOX * BOX * 3];
        int k = 0, w = 0, h = 0, len = 0;
        sscanf(buf + 1, "%d %d %d %d", &k, &w, &h, &len);
        if (len < 0 || len > (int)sizeof packed) len = 0;
        size_t got = read_bytes(packed, (size_t)len);
        if (k >= 1 && k <= N_BOXES && w == BOX && h == BOX && got == (size_t)len) {
            uint16_t *dst = boxes[k - 1];
            int o = 0;
            for (int i = 0; i + 2 < len && o < BOX * BOX; i += 3) {
                uint16_t c = (uint16_t)(packed[i + 1] | (packed[i + 2] << 8));
                for (int r = 0; r < packed[i] && o < BOX * BOX; r++) dst[o++] = c;
            }
            hasPicture[k - 1] = o == BOX * BOX;
        }
        break;
    }
    case 'E': {
        int k = atoi(buf + 1);
        if (k >= 1 && k <= N_BOXES) hasPicture[k - 1] = false;
        break;
    }
    case 'L': {
        int k = atoi(buf + 1);
        char *sp = strchr(buf, ' ');
        if (k >= 1 && k <= N_BOXES) { label_to_picture(k - 1, sp ? sp + 1 : ""); push_box(k - 1); }
        break;
    }
    case 'P':
        snprintf(pageName, sizeof pageName, "%.39s", buf[1] == ' ' ? buf + 2 : buf + 1);
        break;
    case 'A':
        slideDir = atoi(buf + 1) < 0 ? -1 : 1;
        snapshot_grid();
        break;
    case 'V': {
        int v = atoi(buf + 1);
        slideMs = v < 0 ? 0 : (v > 1000 ? 1000 : v);
        break;
    }
    case 'F':
        compose_all();
        if (slideDir != 0 && slideMs > 0) { slide_grid(slideDir); push(GRID_W, 0, SW - GRID_W, SH); }
        else push_all();
        slideDir = 0;
        break;
    case 'N': {
        int k = index_arg(buf, &arg);
        if (k < 2) snprintf(sl[k].name, sizeof sl[k].name, "%.23s", arg);
        break;
    }
    case 'Y': {
        int k = index_arg(buf, &arg);
        if (k < 2) { sl[k].icon = atoi(arg); push_bar(k); }
        break;
    }
    case 'G': {
        int k = index_arg(buf, &arg);
        if (k < 2) { int v = atoi(arg); sl[k].pickup = v > 1000 ? 1000 : v; push_bar(k); }
        break;
    }
    case 'T': {
        int k = index_arg(buf, &arg);
        uint8_t a = atoi(arg) ? 1 : 0;
        if (k < 2 && a != set.s[k].audio) { set.s[k].audio = a; settings_save(); sl[k].sent = -1; sl[k].held = -1; }
        break;
    }
    case 'R': {
        int k = index_arg(buf, &arg);
        uint8_t f = atoi(arg) ? 1 : 0;
        if (k < 2 && f != set.s[k].flip) { set.s[k].flip = f; settings_save(); sl[k].sent = -1; sl[k].held = -1; }
        break;
    }
    case 'C': {
        int k = index_arg(buf, &arg);
        if (k < 2) { calSlider = k; calStep = 0; draw_cal_step(); }
        break;
    }
    case 'M': {
        int k = index_arg(buf, &arg);
        if (k < 2) {
            snprintf(dialName[k], sizeof dialName[k], "%.15s", arg);
            if (popDial == k) { compose_popup(); push(PX, BAR_Y, PW, BAR_H); }
        }
        break;
    }
    case 'Q': {
        int k = index_arg(buf, &arg);
        if (k < 2) {
            int v = atoi(arg);
            dialValue[k] = v < 0 ? -1 : v > 1000 ? 1000 : v;
            if (popDial == k) { compose_popup(); push(PX, BAR_Y, PW, BAR_H); }
        }
        break;
    }
    case 'J': {
        int k = index_arg(buf, &arg);
        uint8_t f = atoi(arg) ? 1 : 0;
        if (k < 2 && f != set.dialFlip[k]) { set.dialFlip[k] = f; settings_save(); }
        break;
    }
    case 'O': {
        uint8_t r = atoi(buf + 1) ? 1 : 0;
        if (r != set.rot180) { set.rot180 = r; settings_save(); lcd_rotation(); push_all(); }
        break;
    }
    case 'U': {
        int b = atoi(buf + 1);
        b = b < 5 ? 5 : (b > 100 ? 100 : b);
        if (b != set.bright) { set.bright = (uint8_t)b; setDirty = true; setChangedAt = millis(); backlight(true); }
        break;
    }
    case 'W':
        demo = atoi(buf + 1) != 0;
        compose_all();
        push_all();
        break;
    case 'X': {
        uint8_t f = atoi(buf + 1) ? 1 : 0;
        if (f != set.fkeys) { set.fkeys = f; settings_save(); hidDirty = true; }
        break;
    }
    case 'H':                                           // jig command: nothing to do here
        break;
    case 'B': {                                         // update requested by Orvo Studio
        uint8_t none[6] = {0};
        if (tud_hid_ready()) tud_hid_keyboard_report(0, 0, none);
        fill_rect(0, 0, SW, SH, C_BG);
        text_centre(SW / 2, 104, "Updating...", C_TEXT, 1, 2);
        push_all();
        out("OK\n");
        for (uint32_t t0 = millis(); millis() - t0 < 150;) tud_task();
        reset_usb_boot(0, 0);
        break;
    }
    default:
        break;
    }
}

static void handle_serial(void) {
    static char buf[96];
    static uint8_t n = 0;
    while (tud_cdc_available()) {
        char c = (char)tud_cdc_read_char();
        if (c == '\r') continue;
        if (c != '\n' && n < sizeof buf - 1) { buf[n++] = c; continue; }
        buf[n] = 0;
        n = 0;
        handle_line(buf);
    }
}

// ======================= main =======================
int main(void) {
    settings_load();
    for (int i = 0; i < N_INPUTS; i++) { gpio_init(IN_PIN[i]); gpio_set_dir(IN_PIN[i], GPIO_IN); gpio_pull_up(IN_PIN[i]); }
    // Both dials held in while the pad is plugged in: go straight to the USB update drive.
    sleep_ms(30);
    int held = 0;
    for (int t = 0; t < 20; t++) { if (!gpio_get(IN_PIN[IN_DIAL1]) && !gpio_get(IN_PIN[IN_DIAL2])) held++; sleep_ms(5); }
    if (held == 20) reset_usb_boot(0, 0);
    for (int n = 0; n < 2; n++) {
        gpio_init(DIAL_A[n]); gpio_set_dir(DIAL_A[n], GPIO_IN); gpio_pull_up(DIAL_A[n]);
        gpio_init(DIAL_B[n]); gpio_set_dir(DIAL_B[n], GPIO_IN); gpio_pull_up(DIAL_B[n]);
    }
    adc_init();
    adc_gpio_init(SLIDER_PIN[0]);
    adc_gpio_init(SLIDER_PIN[1]);

    lcd_init();
    fill_rect(0, 0, SW, SH, C_BG);
    text_centre(SW / 2, SH - 18, "Orvo M1   v" FW_VERSION, C_EDGE, 0, 1);
    push_all();
    draw_idle(0);                                       // screen is clean; watch_host() lights it once the PC is there

    tusb_init();
    sleep_ms(2);
    uint32_t all = gpio_get_all();
    for (int n = 0; n < 2; n++) dialPrev[n] = (uint8_t)((((all >> DIAL_A[n]) & 1) << 1) | ((all >> DIAL_B[n]) & 1));
    static repeating_timer_t timer;
    add_repeating_timer_us(-500, input_tick, NULL, &timer);

    uint32_t idleDrawn = 0, dialDrawn[2] = {0, 0};
    bool dialDirty[2] = {false, false};
    bool swallowRelease = false;

    for (;;) {
        tud_task();
        uint32_t now = millis();
        watch_host(now);
        if (!idle && !demo && lastHost && now - lastHost > 3500) enter_idle();
        if (idle && now - idleDrawn >= 33) { idleDrawn = now; draw_idle(now); }   // ~30 frames a second
        read_sliders(now);

        // key, page-key and dial-push changes, in the order they happened
        while (evTail != evHead) {
            uint8_t e = evq[evTail];
            evTail = (uint8_t)((evTail + 1) & 63);
            int i = e & 0x7F;
            bool p = (e & 0x80) != 0;
            if (calStep >= 0) {                         // calibrating: key 1 confirms the step
                if (i == 0 && p) { cal_confirm(); swallowRelease = calStep < 0; }
                continue;
            }
            if (swallowRelease && i == 0 && !p) { swallowRelease = false; continue; }   // key 1 let go after the last step
            if (i < IN_DIAL1) out("K%d %d\n", i + 1, p ? 1 : 0);
            else out("DP%d %d\n", i - IN_DIAL1 + 1, p ? 1 : 0);
            if (i < N_KEYS) hidDirty = true;
            if (idle) continue;                         // instant press feedback, drawn on the pad itself
            if (i < N_KEYS) push_box(i);
            else if (i < IN_DIAL1) push_pagekey(i - IN_PAGE_L);
            else push_box(N_KEYS + i - IN_DIAL1);        // a dial's push button: its own box
        }

        for (int n = 0; n < 2; n++) {                   // dial turns
            if (dialPending[n]) {
                uint32_t ints = save_and_disable_interrupts();
                int d = dialPending[n];
                dialPending[n] = 0;
                restore_interrupts(ints);
                if (set.dialFlip[n]) d = -d;
                if (calStep < 0) out("D%d %d\n", n + 1, d);
                dialPos[n] += d;
                dialDirty[n] = true;
            }
            if (dialDirty[n] && !idle && calStep < 0 && now - dialDrawn[n] > 16) {
                dialDrawn[n] = now;
                dialDirty[n] = false;
                show_popup(n, now);
            }
        }
        // the card goes away a moment after the dial was last turned
        if (popDial >= 0 && (int32_t)(now - popUntil) >= 0) close_popup();
        if (popDial >= 0 && (idle || calStep >= 0)) popDial = -1;

        hid_task();
        handle_serial();
    }
}
