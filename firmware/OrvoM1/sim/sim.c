// Host test: runs the firmware's own drawing and command code against a pretend display.
#include <stdio.h>
#include <stdlib.h>
#include "simstubs.h"
uint8_t sim_flash[8192]; uint32_t sim_ms, sim_gpio = 0xFFFFFFFF; int sim_dc; int sim_adc[8]; int sim_adc_sel;
char sim_out[65536]; int sim_out_n; const uint8_t *sim_in; size_t sim_in_n;
static uint16_t lcd[240][320]; static int cmd, wx0, wx1, wy0, wy1, cx, cy, argn, pixb; static uint8_t args[8], hi; static long pixels;
void sim_spi(const uint8_t *d, size_t n) {
    for (size_t i = 0; i < n; i++) {
        if (!sim_dc) { cmd = d[i]; argn = 0; if (cmd == 0x2C) { cx = wx0; cy = wy0; pixb = 0; } continue; }
        if (cmd == 0x2A || cmd == 0x2B) {
            args[argn++ & 7] = d[i];
            if (argn == 4) { int a = args[0] << 8 | args[1], b = args[2] << 8 | args[3]; if (cmd == 0x2A) { wx0 = a; wx1 = b; } else { wy0 = a; wy1 = b; } }
        } else if (cmd == 0x2C) {
            if (!pixb) { hi = d[i]; pixb = 1; continue; }
            pixb = 0;
            if (cx < 320 && cy < 240) lcd[cy][cx] = (uint16_t)(hi << 8 | d[i]); else { fprintf(stderr, "pixel outside screen %d,%d\n", cx, cy); exit(1); }
            pixels++;
            if (++cx > wx1) { cx = wx0; if (++cy > wy1) cy = wy0; }
        }
    }
}
#define main fw_main
#include "../main.c"
#undef main
static void dump(const char *fn) {
    FILE *f = fopen(fn, "wb"); fprintf(f, "P6\n320 240\n255\n");
    for (int y = 0; y < 240; y++) for (int x = 0; x < 320; x++) { uint16_t c = lcd[y][x]; uint8_t p[3] = {(uint8_t)((c >> 11) * 255 / 31), (uint8_t)(((c >> 5) & 63) * 255 / 63), (uint8_t)((c & 31) * 255 / 31)}; fwrite(p, 1, 3, f); }
    fclose(f);
}
static void feed(const void *d, size_t n) { sim_in = d; sim_in_n = n; handle_serial(); }
static void line(const char *s) { feed(s, strlen(s)); feed("\n", 1); }
static void key(int i, bool down) { if (down) sim_gpio &= ~(1u << IN_PIN[i]); else sim_gpio |= 1u << IN_PIN[i]; for (int t = 0; t < 40; t++) input_tick(NULL); }
static void drain(void) {
    while (evTail != evHead) { uint8_t e = evq[evTail]; evTail = (uint8_t)((evTail + 1) & 63); int i = e & 0x7F; bool p = e & 0x80;
        if (calStep >= 0) { if (i == 0 && p) cal_confirm(); continue; }
        if (i < IN_DIAL1) out("K%d %d\n", i + 1, p ? 1 : 0); else out("DP%d %d\n", i - IN_DIAL1 + 1, p ? 1 : 0);
        if (idle) continue;
        if (i < N_KEYS) push_box(i); else if (i < IN_DIAL1) push_pagekey(i - IN_PAGE_L); else push_box(N_KEYS + i - IN_DIAL1); }
}
static void turn(int n, int clicks) {            // one click = 4 quadrature edges
    static const uint8_t seq[4] = {3, 1, 0, 2};  // A leads
    for (int c = 0; c < abs(clicks); c++) for (int e = 1; e <= 4; e++) {
        uint8_t s = seq[(clicks > 0 ? e : 4 - e) & 3];
        sim_gpio = (sim_gpio & ~((1u << DIAL_A[n]) | (1u << DIAL_B[n]))) | ((uint32_t)(s >> 1) << DIAL_A[n]) | ((uint32_t)(s & 1) << DIAL_B[n]);
        for (int t = 0; t < 6; t++) input_tick(NULL);
    }
}
int main(void) {
    memset(sim_flash, 0xFF, sizeof sim_flash);
    settings_load(); lcd_init();
    sim_adc[4] = 2000; sim_adc[6] = 3500;
    dialPrev[0] = dialPrev[1] = 3;
    enter_idle(); draw_idle(700); dump("idle.ppm");
    line("?");
    line("W 1"); dump("demo.ppm");
    // pictures: raw for key 1, packed for key 5, label for key 12
    static uint8_t raw[BOX * BOX * 2]; for (int i = 0; i < BOX * BOX; i++) { uint16_t c = (uint16_t)(((i % BOX) * 31 / BOX) << 11 | 0x07E0 >> 1); raw[2 * i] = (uint8_t)c; raw[2 * i + 1] = (uint8_t)(c >> 8); }
    static uint8_t big[BOX * BOX * 2 + 32]; int bh = snprintf((char *)big, 32, "I1 %d %d\n", BOX, BOX); memcpy(big + bh, raw, sizeof raw); feed(big, bh + sizeof raw);
    uint8_t packed[BOX * BOX / 200 * 3 + 6]; int pn = 0, left = BOX * BOX; while (left) { int r = left > 200 ? 200 : left; packed[pn++] = (uint8_t)r; packed[pn++] = 0x1F; packed[pn++] = 0xF8; left -= r; }
    static uint8_t msg[256]; int hn = snprintf((char *)msg, sizeof msg, "Z5 %d %d %d\n", BOX, BOX, pn); memcpy(msg + hn, packed, pn); feed(msg, hn + pn);
    line("L12 Mute"); line("P Streaming page"); line("N1 Speakers"); line("Y1 1"); line("Y2 2"); line("G2 700"); line("M1 Volume"); line("M2 "); line("L13 Mute"); line("L14 Play");
    for (int t = 0; t < 400; t++) { sim_ms += 3; read_sliders(sim_ms); }
    line("F");
    key(3, true); drain(); key(IN_PAGE_R, true); drain();
    dump("main.ppm");                                   // bars, and a box under each for the dial push buttons
    turn(0, 3); turn(1, -2);
    printf("dial pending %d %d (want 3 -2)\n", dialPending[0], dialPending[1]);
    dialPos[0] += dialPending[0]; dialPos[1] += dialPending[1]; dialPending[0] = dialPending[1] = 0;
    show_popup(1, sim_ms); dump("pop_turn.ppm");        // dial 2, nothing named: no level, the dot goes round
    line("Q1 640"); show_popup(0, sim_ms); dump("pop_level.ppm");   // dial 1 "Volume" at 64 %
    key(IN_DIAL1, true); drain(); dump("dial_pushed.ppm");
    line("M1 Master volume"); dump("pop_long_name.ppm");
    key(3, false); key(IN_PAGE_R, false); key(IN_DIAL1, false); drain();
    printf("card showing for dial %d (want 0)\n", popDial);
    sim_adc[4] = 2600; for (int t = 0; t < 100; t++) { sim_ms += 3; read_sliders(sim_ms); }
    printf("card after a slider moved: %d (want -1)\n", popDial);
    dump("after_slider.ppm");
    line("A 1"); line("E1"); line("F");                 // slide
    line("C2"); dump("cal.ppm");
    int pts[5] = {300, 900, 2000, 3100, 3900};
    for (int s = 0; s < 5; s++) { sim_adc[6] = pts[s]; for (int t = 0; t < 200; t++) { sim_ms += 3; read_sliders(sim_ms); } key(0, true); drain(); key(0, false); drain(); }
    printf("cal slider2 hasPts=%d pts %.0f %.0f %.0f %.0f %.0f\n", set.s[1].hasPts, set.s[1].pt[0], set.s[1].pt[1], set.s[1].pt[2], set.s[1].pt[3], set.s[1].pt[4]);
    sim_adc[6] = 2000; for (int t = 0; t < 300; t++) { sim_ms += 3; read_sliders(sim_ms); }
    printf("slider2 at mid -> %d (want ~500)\n", sl[1].sent);
    dump("after.ppm");
    Settings back; memcpy(&back, sim_flash + 0, sizeof back);
    printf("settings saved in 2nd-last sector: magic %s\n", back.magic == SET_MAGIC ? "ok" : "MISSING");
    sim_out[sim_out_n] = 0; printf("---- sent to PC ----\n%s", sim_out);
    printf("pixels pushed: %ld\n", pixels);
    return 0;
}
