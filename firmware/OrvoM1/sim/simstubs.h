#pragma once
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <string.h>
typedef unsigned int uint;
typedef uint64_t absolute_time_t;
typedef struct { int x; } repeating_timer_t;
#define MIN(a,b) ((a)<(b)?(a):(b))
#define MAX(a,b) ((a)>(b)?(a):(b))
#define GPIO_OUT 1
#define GPIO_IN 0
#define GPIO_FUNC_SPI 1
#define GPIO_FUNC_PWM 4
#define SPI_CPOL_0 0
#define SPI_CPHA_0 0
#define SPI_MSB_FIRST 1
#define spi0 0
#define PICO_FLASH_SIZE_BYTES (16*1024*1024)
#define FLASH_SECTOR_SIZE 4096
#define FLASH_PAGE_SIZE 256
#define HID_KEY_F13 0x68
extern uint8_t sim_flash[8192];
#define XIP_BASE ((uintptr_t)sim_flash - (PICO_FLASH_SIZE_BYTES - 8192))
extern uint32_t sim_ms, sim_gpio; extern int sim_dc; extern int sim_adc[8]; extern int sim_adc_sel;
extern char sim_out[65536]; extern int sim_out_n; extern const uint8_t *sim_in; extern size_t sim_in_n;
void sim_spi(const uint8_t *d, size_t n);
static inline absolute_time_t get_absolute_time(void){ sim_ms += 1; return sim_ms; }
static inline uint32_t to_ms_since_boot(absolute_time_t t){ return (uint32_t)t; }
static inline void sleep_ms(uint32_t m){ sim_ms += m; }
static inline void gpio_init(uint p){} static inline void gpio_set_dir(uint p,int d){} static inline void gpio_pull_up(uint p){}
static inline void gpio_set_function(uint p,int f){}
static inline void gpio_put(uint p,int v){ if(p==32) sim_dc=v; }
static inline uint32_t gpio_get_all(void){ return sim_gpio; }
static inline bool gpio_get(uint p){ return (sim_gpio >> p) & 1; }
static inline void spi_init(int s,uint b){} static inline void spi_set_format(int s,int a,int b,int c,int d){}
static inline int spi_write_blocking(int s,const uint8_t*d,size_t n){ sim_spi(d,n); return (int)n; }
static inline uint pwm_gpio_to_slice_num(uint p){return 0;} static inline void pwm_set_clkdiv(uint s,float f){} static inline void pwm_set_wrap(uint s,uint w){}
static inline void pwm_set_gpio_level(uint p,uint16_t l){} static inline void pwm_set_enabled(uint s,bool e){}
static inline void adc_init(void){} static inline void adc_gpio_init(uint p){} static inline void adc_select_input(uint i){ sim_adc_sel=(int)i; } static inline uint16_t adc_read(void){ return (uint16_t)sim_adc[sim_adc_sel]; }
static inline uint32_t save_and_disable_interrupts(void){return 0;} static inline void restore_interrupts(uint32_t i){}
static inline void flash_range_erase(uint32_t o,size_t n){ memset(sim_flash + (o-(PICO_FLASH_SIZE_BYTES-8192)),0xFF,n); }
static inline void flash_range_program(uint32_t o,const uint8_t*d,size_t n){ memcpy(sim_flash + (o-(PICO_FLASH_SIZE_BYTES-8192)),d,n); }
static inline void reset_usb_boot(uint32_t a,uint32_t b){}
static inline bool add_repeating_timer_us(int64_t us,bool(*cb)(repeating_timer_t*),void*u,repeating_timer_t*t){return true;}
static inline void tusb_init(void){} static inline void tud_task(void){}
static inline bool tud_mounted(void){return true;} static inline bool tud_suspended(void){return false;}
static inline uint32_t tud_cdc_write(const void*b,uint32_t n){ memcpy(sim_out+sim_out_n,b,n); sim_out_n+=(int)n; return n; }
static inline void tud_cdc_write_flush(void){}
static inline uint32_t tud_cdc_available(void){ return (uint32_t)sim_in_n; }
static inline uint32_t tud_cdc_read(void*b,uint32_t n){ if(n>sim_in_n)n=(uint32_t)sim_in_n; memcpy(b,sim_in,n); sim_in+=n; sim_in_n-=n; return n; }
static inline int32_t tud_cdc_read_char(void){ if(!sim_in_n) return -1; sim_in_n--; return *sim_in++; }
static inline bool tud_hid_ready(void){return true;} static inline bool tud_hid_keyboard_report(uint8_t id,uint8_t m,uint8_t k[6]){return true;}
