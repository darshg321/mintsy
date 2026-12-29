//! Registers of the ESP32-C3 that lie elsewhere or look different in the ESP32-S3, and what they hold after a reset.
//!
//! Made from the register headers of ESP-IDF (`components/soc/esp32c3/register/soc`, `components/soc/esp32s3/...`, Apache-2.0): both
//! chips have the same names for the same registers and fields. A row of a layout is offset in the C3, offset here, fields.
use crate::layout::Layout;

/// `uart_reg.h`
pub(super) static UART: Layout = Layout::new(&[
    (0x24, 0x24, &[(0, 0, 9), (9, 10, 9), (18, 20, 4)]), // CONF1
    (0x3C, 0x3C, &[(0, 0, 9), (9, 10, 8)]),              // SWFC_CONF0
    (0x40, 0x40, &[(0, 0, 9), (9, 10, 8)]),              // SWFC_CONF1
    (0x60, 0x60, &[(1, 1, 15), (16, 17, 12)]),           // MEM_CONF
]);

/// `spi_reg.h`
pub(super) static SPI: Layout = Layout::new(&[
    (0x8, 0x8, &[(3, 3, 1), (5, 5, 2), (8, 8, 2), (14, 14, 2), (18, 18, 4), (25, 23, 1), (26, 25, 1)]), // CTRL
]);

/// `ledc_reg.h`
pub(super) static LEDC: Layout = Layout::new(&[
    (0xC0, 0xC0, &[(0, 0, 10), (10, 12, 6)]), // INT_RAW
    (0xC4, 0xC4, &[(0, 0, 10), (10, 12, 6)]), // INT_ST
    (0xC8, 0xC8, &[(0, 0, 10), (10, 12, 6)]), // INT_ENA
    (0xCC, 0xCC, &[(0, 0, 10), (10, 12, 6)]), // INT_CLR
]);

/// `timer_group_reg.h`
pub(super) static TIMER_GROUP: Layout = Layout::new(&[
    (0x70, 0x70, &[(0, 0, 1), (1, 2, 1)]), // TIMG_INT_ENA_TIMERS
    (0x74, 0x74, &[(0, 0, 1), (1, 2, 1)]), // TIMG_INT_RAW_TIMERS
    (0x78, 0x78, &[(0, 0, 1), (1, 2, 1)]), // TIMG_INT_ST_TIMERS
    (0x7C, 0x7C, &[(0, 0, 1), (1, 2, 1)]), // TIMG_INT_CLR_TIMERS
]);

/// `spi_mem_reg.h`
pub(super) static FLASH_SPI: Layout = Layout::new(&[
    // FLASH_SUS_CMD: the codes, which are in FLASH_SUS_CTRL of the ESP32-S3. What starts them is at 0x9C in both, under the other name
    (0xA0, 0xA0, &[(0, 1, 31)]),
    (0xAC, 0xAC, &[(0, 0, 2), (2, 3, 2), (4, 6, 2), (6, 9, 2)]), // DIN_MODE
    (0xC0, 0xF0, &[]),                                           // INT_ENA
    (0xC4, 0xF4, &[]),                                           // INT_CLR
    (0xC8, 0xF8, &[]),                                           // INT_RAW
    (0xCC, 0xFC, &[]),                                           // INT_ST
    (0xDC, 0xE8, &[]),                                           // CLOCK_GATE
    (0xE0, 0xEC, &[]),                                           // CORE_CLK_SEL
    (0x3FC, 0x3FC, &[(0, 5, 23)]),                               // DATE
]);

/// `system_reg.h`
pub(super) static SYSTEM: Layout = Layout::new(&[
    (0x0, 0x8, &[]),   // CPU_PERI_CLK_EN
    (0x4, 0xC, &[]),   // CPU_PERI_RST_EN
    (0x8, 0x10, &[]),  // CPU_PER_CONF
    (0xC, 0x14, &[]),  // MEM_PD_MASK
    (0x10, 0x18, &[]), // PERIP_CLK_EN0, whose bits only `clock_bit` knows
    (0x14, 0x1C, &[]), // PERIP_CLK_EN1
    (0x18, 0x20, &[]), // PERIP_RST_EN0
    (0x1C, 0x24, &[]), // PERIP_RST_EN1
    (0x20, 0x28, &[]), // BT_LPCK_DIV_INT
    (0x24, 0x2C, &[]), // BT_LPCK_DIV_FRAC
    (0x28, 0x30, &[]), // CPU_INTR_FROM_CPU_0
    (0x2C, 0x34, &[]), // CPU_INTR_FROM_CPU_1
    (0x30, 0x38, &[]), // CPU_INTR_FROM_CPU_2
    (0x34, 0x3C, &[]), // CPU_INTR_FROM_CPU_3
    (0x38, 0x40, &[]), // RSA_PD_CTRL
    (0x3C, 0x44, &[]), // EDMA_CTRL
    (0x40, 0x48, &[]), // CACHE_CONTROL
    (0x44, 0x4C, &[]), // EXTERNAL_DEVICE_ENCRYPT_DECRYPT_CONTROL
    (0x48, 0x50, &[]), // RTC_FASTMEM_CONFIG
    (0x4C, 0x54, &[]), // RTC_FASTMEM_CRC
    (0x50, 0x58, &[]), // REDUNDANT_ECO_CTRL
    (0x54, 0x5C, &[]), // CLOCK_GATE
    (0x58, 0x60, &[]), // SYSCLK_CONF
    (0x5C, 0x64, &[]), // MEM_PVT
    (0x60, 0x68, &[]), // COMB_PVT_LVT_CONF
    (0x64, 0x6C, &[]), // COMB_PVT_NVT_CONF
    (0x68, 0x70, &[]), // COMB_PVT_HVT_CONF
    (0x6C, 0x74, &[]), // COMB_PVT_ERR_LVT_SITE0
    (0x70, 0x78, &[]), // COMB_PVT_ERR_NVT_SITE0
    (0x74, 0x7C, &[]), // COMB_PVT_ERR_HVT_SITE0
    (0x78, 0x80, &[]), // COMB_PVT_ERR_LVT_SITE1
    (0x7C, 0x84, &[]), // COMB_PVT_ERR_NVT_SITE1
    (0x80, 0x88, &[]), // COMB_PVT_ERR_HVT_SITE1
    (0x84, 0x8C, &[]), // COMB_PVT_ERR_LVT_SITE2
    (0x88, 0x90, &[]), // COMB_PVT_ERR_NVT_SITE2
    (0x8C, 0x94, &[]), // COMB_PVT_ERR_HVT_SITE2
    (0x90, 0x98, &[]), // COMB_PVT_ERR_LVT_SITE3
    (0x94, 0x9C, &[]), // COMB_PVT_ERR_NVT_SITE3
    (0x98, 0xA0, &[]), // COMB_PVT_ERR_HVT_SITE3
]);

/// `rtc_cntl_reg.h`
pub(super) static RTC_CNTL: Layout = Layout::new(&[
    (0x64, 0x64, &[(31, 29, 1)]),    // EXT_WAKEUP_CONF
    (0x70, 0x74, &[]),               // CLK_CONF
    (0x74, 0x78, &[]),               // SLOW_CLK_CONF
    (0x78, 0x7C, &[]),               // SDIO_CONF
    (0x7C, 0x80, &[]),               // BIAS_CONF
    (0x80, 0x84, &[]),               // RTC_CNTL
    (0x84, 0x88, &[]),               // PWC
    (0x88, 0x90, &[]),               // DIG_PWC
    (0x8C, 0x94, &[]),               // DIG_ISO
    (0x90, 0x98, &[]),               // WDTCONFIG0
    (0x94, 0x9C, &[]),               // WDTCONFIG1
    (0x98, 0xA0, &[]),               // WDTCONFIG2
    (0x9C, 0xA4, &[]),               // WDTCONFIG3
    (0xA0, 0xA8, &[]),               // WDTCONFIG4
    (0xA4, 0xAC, &[]),               // WDTFEED
    (0xA8, 0xB0, &[]),               // WDTWPROTECT
    (0xAC, 0xB4, &[]),               // SWD_CONF
    (0xB0, 0xB8, &[]),               // SWD_WPROTECT
    (0xB4, 0xBC, &[]),               // SW_CPU_STALL
    (0xB8, 0xC0, &[]),               // STORE4
    (0xBC, 0xC4, &[]),               // STORE5
    (0xC0, 0xC8, &[]),               // STORE6
    (0xC4, 0xCC, &[]),               // STORE7
    (0xC8, 0xD0, &[]),               // LOW_POWER_ST
    (0xCC, 0xD4, &[]),               // DIAG0
    (0xD0, 0xD8, &[]),               // PAD_HOLD
    (0xD4, 0xDC, &[]),               // DIG_PAD_HOLD
    (0xD8, 0xE8, &[]),               // BROWN_OUT
    (0xDC, 0xEC, &[]),               // TIME_LOW1
    (0xE0, 0xF0, &[]),               // TIME_HIGH1
    (0xE4, 0xF4, &[]),               // XTAL32K_CLK_FACTOR
    (0xE8, 0xF8, &[]),               // XTAL32K_CONF
    (0xEC, 0x120, &[]),              // USB_CONF
    (0xF0, 0x128, &[]),              // SLP_REJECT_CAUSE
    (0xF4, 0x12C, &[]),              // OPTION1
    (0xF8, 0x130, &[]),              // SLP_WAKEUP_CAUSE
    (0xFC, 0x134, &[]),              // ULP_CP_TIMER_1
    (0x100, 0x138, &[]),             // INT_ENA_W1TS
    (0x104, 0x13C, &[]),             // INT_ENA_W1TC
    (0x108, 0x140, &[(18, 16, 14)]), // RETENTION_CTRL
    (0x10C, 0x148, &[]),             // FIB_SEL
    (0x110, 0x310, &[]),             // GPIO_WAKEUP, only here
    (0x114, 0x314, &[]),             // DBG_SEL, only here
    (0x118, 0x318, &[]),             // DBG_MAP, only here
    (0x11C, 0x31C, &[]),             // SENSOR_CTRL, only here
    (0x120, 0x320, &[]),             // DBG_SAR_SEL, only here
    (0x124, 0x144, &[]),             // PG_CTRL
]);

/// `extmem_reg.h`
pub(super) static EXTMEM: Layout = Layout::new(&[
    (0x0, 0x60, &[]),                          // ICACHE_CTRL
    (0x4, 0x64, &[]),                          // ICACHE_CTRL1
    (0x8, 0x68, &[]),                          // ICACHE_TAG_POWER_CTRL
    (0xC, 0x6C, &[]),                          // ICACHE_PRELOCK_CTRL
    (0x10, 0x70, &[]),                         // ICACHE_PRELOCK_SCT0_ADDR
    (0x14, 0x74, &[]),                         // ICACHE_PRELOCK_SCT1_ADDR
    (0x18, 0x78, &[]),                         // ICACHE_PRELOCK_SCT_SIZE
    (0x1C, 0x7C, &[]),                         // ICACHE_LOCK_CTRL
    (0x20, 0x80, &[]),                         // ICACHE_LOCK_ADDR
    (0x24, 0x84, &[]),                         // ICACHE_LOCK_SIZE
    (0x28, 0x88, &[]),                         // ICACHE_SYNC_CTRL
    (0x2C, 0x8C, &[]),                         // ICACHE_SYNC_ADDR
    (0x30, 0x90, &[]),                         // ICACHE_SYNC_SIZE
    (0x34, 0x94, &[]),                         // ICACHE_PRELOAD_CTRL
    (0x38, 0x98, &[]),                         // ICACHE_PRELOAD_ADDR
    (0x3C, 0x9C, &[]),                         // ICACHE_PRELOAD_SIZE
    (0x40, 0xA0, &[]),                         // ICACHE_AUTOLOAD_CTRL
    (0x44, 0xA4, &[]),                         // ICACHE_AUTOLOAD_SCT0_ADDR
    (0x48, 0xA8, &[]),                         // ICACHE_AUTOLOAD_SCT0_SIZE
    (0x4C, 0xAC, &[]),                         // ICACHE_AUTOLOAD_SCT1_ADDR
    (0x50, 0xB0, &[]),                         // ICACHE_AUTOLOAD_SCT1_SIZE
    (0x54, 0xB4, &[]),                         // IBUS_TO_FLASH_START_VADDR
    (0x58, 0xB8, &[]),                         // IBUS_TO_FLASH_END_VADDR
    (0x5C, 0xBC, &[]),                         // DBUS_TO_FLASH_START_VADDR
    (0x60, 0xC0, &[]),                         // DBUS_TO_FLASH_END_VADDR
    (0x64, 0xC4, &[]),                         // CACHE_ACS_CNT_CLR
    (0x68, 0xC8, &[]),                         // IBUS_ACS_MISS_CNT
    (0x6C, 0xCC, &[]),                         // IBUS_ACS_CNT
    (0x70, 0xD0, &[]),                         // DBUS_ACS_FLASH_MISS_CNT
    (0x74, 0xD8, &[]),                         // DBUS_ACS_CNT
    (0x78, 0xDC, &[]),                         // CACHE_ILG_INT_ENA
    (0x7C, 0xE0, &[]),                         // CACHE_ILG_INT_CLR
    (0x80, 0xE4, &[]),                         // CACHE_ILG_INT_ST
    (0x84, 0xE8, &[]),                         // CORE0_ACS_CACHE_INT_ENA
    (0x88, 0xEC, &[]),                         // CORE0_ACS_CACHE_INT_CLR
    (0x8C, 0xF0, &[]),                         // CORE0_ACS_CACHE_INT_ST
    (0x90, 0x100, &[(0, 3, 4)]),               // CORE0_DBUS_REJECT_ST
    (0x94, 0x104, &[]),                        // CORE0_DBUS_REJECT_VADDR
    (0x98, 0x108, &[(0, 3, 4)]),               // CORE0_IBUS_REJECT_ST
    (0x9C, 0x10C, &[]),                        // CORE0_IBUS_REJECT_VADDR
    (0xA0, 0x120, &[(0, 0, 10), (10, 16, 4)]), // CACHE_MMU_FAULT_CONTENT
    (0xA4, 0x124, &[]),                        // CACHE_MMU_FAULT_VADDR
    (0xA8, 0x128, &[]),                        // CACHE_WRAP_AROUND_CTRL
    (0xAC, 0x12C, &[]),                        // CACHE_MMU_POWER_CTRL
    (0xB0, 0x130, &[]),                        // CACHE_STATE
    (0xB4, 0x134, &[]),                        // CACHE_ENCRYPT_DECRYPT_RECORD_DISABLE
    (0xB8, 0x138, &[]),                        // CACHE_ENCRYPT_DECRYPT_CLK_FORCE_ON
    (0xBC, 0x140, &[]),                        // CACHE_PRELOAD_INT_CTRL
    (0xC0, 0x144, &[]),                        // CACHE_SYNC_INT_CTRL
    (0xC4, 0x148, &[]),                        // CACHE_MMU_OWNER
    (0xC8, 0x14C, &[]),                        // CACHE_CONF_MISC
    (0xCC, 0x154, &[]),                        // ICACHE_FREEZE
    (0xD0, 0x158, &[]),                        // ICACHE_ATOMIC_OPERATE_ENA
    (0xD4, 0x160, &[]),                        // CACHE_REQUEST
    (0xD8, 0x2D8, &[]),                        // IBUS_PMS_TBL_LOCK, only here
    (0xDC, 0x2DC, &[]),                        // IBUS_PMS_TBL_BOUNDARY0, only here
    (0xE0, 0x2E0, &[]),                        // IBUS_PMS_TBL_BOUNDARY1, only here
    (0xE4, 0x2E4, &[]),                        // IBUS_PMS_TBL_BOUNDARY2, only here
    (0xE8, 0x2E8, &[]),                        // IBUS_PMS_TBL_ATTR, only here
    (0xEC, 0x2EC, &[]),                        // DBUS_PMS_TBL_LOCK, only here
    (0xF0, 0x2F0, &[]),                        // DBUS_PMS_TBL_BOUNDARY0, only here
    (0xF4, 0x2F4, &[]),                        // DBUS_PMS_TBL_BOUNDARY1, only here
    (0xF8, 0x2F8, &[]),                        // DBUS_PMS_TBL_BOUNDARY2, only here
    (0xFC, 0x2FC, &[]),                        // DBUS_PMS_TBL_ATTR, only here
    (0x100, 0x164, &[]),                       // CLOCK_GATE
]);

/// `rmt_reg.h`
pub(super) static RMT: Layout = Layout::new(&[
    (0x8, 0x10, &[]),                                                                                   // CH2DATA
    (0xC, 0x14, &[]),                                                                                   // CH3DATA
    (0x10, 0x20, &[]),                                                                                  // CH0CONF0
    (0x14, 0x24, &[]),                                                                                  // CH1CONF0
    (0x18, 0x30, &[]),                                                                                  // CH2CONF0
    (0x1C, 0x34, &[]),                                                                                  // CH2CONF1
    (0x20, 0x38, &[]),                                                                                  // CH3CONF0
    (0x24, 0x3C, &[]),                                                                                  // CH3CONF1
    (0x28, 0x50, &[(0, 0, 9), (9, 22, 3), (12, 11, 9), (22, 25, 2)]),                                   // CH0STATUS
    (0x2C, 0x54, &[(0, 0, 9), (9, 22, 3), (12, 11, 9), (22, 25, 2)]),                                   // CH1STATUS
    (0x30, 0x60, &[]),                                                                                  // CH2STATUS
    (0x34, 0x64, &[]),                                                                                  // CH3STATUS
    (0x38, 0x70, &[(0, 0, 2), (2, 16, 2), (4, 4, 2), (6, 20, 2), (8, 8, 2), (10, 24, 2), (12, 12, 2)]), // INT_RAW
    (0x3C, 0x74, &[(0, 0, 2), (2, 16, 2), (4, 4, 2), (6, 20, 2), (8, 8, 2), (10, 24, 2), (12, 12, 2)]), // INT_ST
    (0x40, 0x78, &[(0, 0, 2), (2, 16, 2), (4, 4, 2), (6, 20, 2), (8, 8, 2), (10, 24, 2), (12, 12, 2)]), // INT_ENA
    (0x44, 0x7C, &[(0, 0, 2), (2, 16, 2), (4, 4, 2), (6, 20, 2), (8, 8, 2), (10, 24, 2), (12, 12, 2)]), // INT_CLR
    (0x48, 0x80, &[]),                                                                                  // CH0CARRIER_DUTY
    (0x4C, 0x84, &[]),                                                                                  // CH1CARRIER_DUTY
    (0x50, 0x90, &[]),                                                                                  // CH2_RX_CARRIER_RM
    (0x54, 0x94, &[]),                                                                                  // CH3_RX_CARRIER_RM
    (0x58, 0xA0, &[]),                                                                                  // CH0_TX_LIM
    (0x5C, 0xA4, &[]),                                                                                  // CH1_TX_LIM
    (0x60, 0xB0, &[]),                                                                                  // CH2_RX_LIM
    (0x64, 0xB4, &[]),                                                                                  // CH3_RX_LIM
    (0x68, 0xC0, &[]),                                                                                  // SYS_CONF
    (0x6C, 0xC4, &[(0, 0, 2), (2, 4, 1)]),                                                              // TX_SIM
    (0x70, 0xC8, &[]),                                                                                  // REF_CNT_RST
])
.with_memory(0x400, 0x800);

/// `apb_saradc_reg.h`
pub(super) static ADC: Layout = Layout::new(&[
    (0x0, 0x400, &[]),                                      // CTRL, only here
    (0x18, 0x418, &[]),                                     // SAR_PATT_TAB1, only here
    (0x1C, 0x41C, &[]),                                     // SAR_PATT_TAB2, only here
    (0x20, 0x420, &[]),                                     // ONETIME_SAMPLE, only here
    (0x24, 0x38, &[]),                                      // APB_ADC_ARB_CTRL
    (0x28, 0x3C, &[(18, 14, 4), (22, 19, 4), (31, 31, 1)]), // FILTER_CTRL0
    (0x2C, 0x42C, &[]),                                     // 1_DATA_STATUS, only here
    (0x30, 0x430, &[]),                                     // 2_DATA_STATUS, only here
    (0x34, 0x44, &[]),                                      // THRES0_CTRL
    (0x38, 0x48, &[]),                                      // THRES1_CTRL
    (0x3C, 0x58, &[]),                                      // THRES_CTRL
    (0x40, 0x5C, &[]),                                      // INT_ENA
    (0x44, 0x60, &[]),                                      // INT_RAW
    (0x48, 0x64, &[]),                                      // INT_ST
    (0x4C, 0x68, &[]),                                      // INT_CLR
    (0x50, 0x6C, &[]),                                      // DMA_CONF
    (0x54, 0x70, &[]),                                      // APB_ADC_CLKM_CONF
    (0x58, 0x458, &[]),                                     // APB_TSENS_CTRL, only here
    (0x5C, 0x45C, &[]),                                     // APB_TSENS_CTRL2, only here
    (0x60, 0x460, &[]),                                     // CALI, only here
]);

/// `gdma_reg.h`
pub(super) static GDMA: Layout = Layout::new(&[
    (0x0, 0x8, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_RAW_CH0, receiving
    (0x0, 0x68, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x4, 0xC, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_ST_CH0, receiving
    (0x4, 0x6C, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x8, 0x10, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_ENA_CH0, receiving
    (0x8, 0x70, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0xC, 0x14, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_CLR_CH0, receiving
    (0xC, 0x74, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x10, 0xC8, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_RAW_CH1, receiving
    (0x10, 0x128, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x14, 0xCC, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_ST_CH1, receiving
    (0x14, 0x12C, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x18, 0xD0, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_ENA_CH1, receiving
    (0x18, 0x130, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x1C, 0xD4, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_CLR_CH1, receiving
    (0x1C, 0x134, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x20, 0x188, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_RAW_CH2, receiving
    (0x20, 0x1E8, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x24, 0x18C, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_ST_CH2, receiving
    (0x24, 0x1EC, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x28, 0x190, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_ENA_CH2, receiving
    (0x28, 0x1F0, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x2C, 0x194, &[(0, 0, 3), (5, 3, 1), (7, 4, 1), (9, 6, 2)]), // INT_CLR_CH2, receiving
    (0x2C, 0x1F4, &[(3, 0, 2), (6, 2, 1), (8, 3, 1), (11, 4, 2)]), // and sending
    (0x44, 0x3C8, &[(0, 0, 1), (2, 2, 1), (3, 4, 1)]),         // MISC_CONF
    (0x48, 0x40C, &[]),                                        // DATE
    (0x70, 0x0, &[]),                                          // IN_CONF0_CH0
    (0x74, 0x4, &[]),                                          // IN_CONF1_CH0
    (0x78, 0x18, &[(27, 28, 1)]),                              // INFIFO_STATUS_CH0
    (0x7C, 0x1C, &[]),                                         // IN_POP_CH0
    (0x80, 0x20, &[]),                                         // IN_LINK_CH0
    (0x84, 0x24, &[]),                                         // IN_STATE_CH0
    (0x88, 0x28, &[]),                                         // IN_SUC_EOF_DES_ADDR_CH0
    (0x8C, 0x2C, &[]),                                         // IN_ERR_EOF_DES_ADDR_CH0
    (0x90, 0x30, &[]),                                         // IN_DSCR_CH0
    (0x94, 0x34, &[]),                                         // IN_DSCR_BF0_CH0
    (0x98, 0x38, &[]),                                         // IN_DSCR_BF1_CH0
    (0x9C, 0x44, &[]),                                         // IN_PRI_CH0
    (0xA0, 0x48, &[]),                                         // IN_PERI_SEL_CH0
    (0xD0, 0x60, &[]),                                         // OUT_CONF0_CH0
    (0xD4, 0x64, &[]),                                         // OUT_CONF1_CH0
    (0xD8, 0x78, &[]),                                         // OUTFIFO_STATUS_CH0
    (0xDC, 0x7C, &[]),                                         // OUT_PUSH_CH0
    (0xE0, 0x80, &[]),                                         // OUT_LINK_CH0
    (0xE4, 0x84, &[]),                                         // OUT_STATE_CH0
    (0xE8, 0x88, &[]),                                         // OUT_EOF_DES_ADDR_CH0
    (0xEC, 0x8C, &[]),                                         // OUT_EOF_BFR_DES_ADDR_CH0
    (0xF0, 0x90, &[]),                                         // OUT_DSCR_CH0
    (0xF4, 0x94, &[]),                                         // OUT_DSCR_BF0_CH0
    (0xF8, 0x98, &[]),                                         // OUT_DSCR_BF1_CH0
    (0xFC, 0xA4, &[]),                                         // OUT_PRI_CH0
    (0x100, 0xA8, &[]),                                        // OUT_PERI_SEL_CH0
    (0x130, 0xC0, &[]),                                        // IN_CONF0_CH1
    (0x134, 0xC4, &[]),                                        // IN_CONF1_CH1
    (0x138, 0xD8, &[(27, 28, 1)]),                             // INFIFO_STATUS_CH1
    (0x13C, 0xDC, &[]),                                        // IN_POP_CH1
    (0x140, 0xE0, &[]),                                        // IN_LINK_CH1
    (0x144, 0xE4, &[]),                                        // IN_STATE_CH1
    (0x148, 0xE8, &[]),                                        // IN_SUC_EOF_DES_ADDR_CH1
    (0x14C, 0xEC, &[]),                                        // IN_ERR_EOF_DES_ADDR_CH1
    (0x150, 0xF0, &[]),                                        // IN_DSCR_CH1
    (0x154, 0xF4, &[]),                                        // IN_DSCR_BF0_CH1
    (0x158, 0xF8, &[]),                                        // IN_DSCR_BF1_CH1
    (0x15C, 0x104, &[]),                                       // IN_PRI_CH1
    (0x160, 0x108, &[]),                                       // IN_PERI_SEL_CH1
    (0x190, 0x120, &[]),                                       // OUT_CONF0_CH1
    (0x194, 0x124, &[]),                                       // OUT_CONF1_CH1
    (0x198, 0x138, &[]),                                       // OUTFIFO_STATUS_CH1
    (0x19C, 0x13C, &[]),                                       // OUT_PUSH_CH1
    (0x1A0, 0x140, &[]),                                       // OUT_LINK_CH1
    (0x1A4, 0x144, &[]),                                       // OUT_STATE_CH1
    (0x1A8, 0x148, &[]),                                       // OUT_EOF_DES_ADDR_CH1
    (0x1AC, 0x14C, &[]),                                       // OUT_EOF_BFR_DES_ADDR_CH1
    (0x1B0, 0x150, &[]),                                       // OUT_DSCR_CH1
    (0x1B4, 0x154, &[]),                                       // OUT_DSCR_BF0_CH1
    (0x1B8, 0x158, &[]),                                       // OUT_DSCR_BF1_CH1
    (0x1BC, 0x164, &[]),                                       // OUT_PRI_CH1
    (0x1C0, 0x168, &[]),                                       // OUT_PERI_SEL_CH1
    (0x1F0, 0x180, &[]),                                       // IN_CONF0_CH2
    (0x1F4, 0x184, &[]),                                       // IN_CONF1_CH2
    (0x1F8, 0x198, &[(27, 28, 1)]),                            // INFIFO_STATUS_CH2
    (0x1FC, 0x19C, &[]),                                       // IN_POP_CH2
    (0x200, 0x1A0, &[]),                                       // IN_LINK_CH2
    (0x204, 0x1A4, &[]),                                       // IN_STATE_CH2
    (0x208, 0x1A8, &[]),                                       // IN_SUC_EOF_DES_ADDR_CH2
    (0x20C, 0x1AC, &[]),                                       // IN_ERR_EOF_DES_ADDR_CH2
    (0x210, 0x1B0, &[]),                                       // IN_DSCR_CH2
    (0x214, 0x1B4, &[]),                                       // IN_DSCR_BF0_CH2
    (0x218, 0x1B8, &[]),                                       // IN_DSCR_BF1_CH2
    (0x21C, 0x1C4, &[]),                                       // IN_PRI_CH2
    (0x220, 0x1C8, &[]),                                       // IN_PERI_SEL_CH2
    (0x250, 0x1E0, &[]),                                       // OUT_CONF0_CH2
    (0x254, 0x1E4, &[]),                                       // OUT_CONF1_CH2
    (0x258, 0x1F8, &[]),                                       // OUTFIFO_STATUS_CH2
    (0x25C, 0x1FC, &[]),                                       // OUT_PUSH_CH2
    (0x260, 0x200, &[]),                                       // OUT_LINK_CH2
    (0x264, 0x204, &[]),                                       // OUT_STATE_CH2
    (0x268, 0x208, &[]),                                       // OUT_EOF_DES_ADDR_CH2
    (0x26C, 0x20C, &[]),                                       // OUT_EOF_BFR_DES_ADDR_CH2
    (0x270, 0x210, &[]),                                       // OUT_DSCR_CH2
    (0x274, 0x214, &[]),                                       // OUT_DSCR_BF0_CH2
    (0x278, 0x218, &[]),                                       // OUT_DSCR_BF1_CH2
    (0x27C, 0x224, &[]),                                       // OUT_PRI_CH2
    (0x280, 0x228, &[]),                                       // OUT_PERI_SEL_CH2
]);

/// `rtc_cntl_reg.h`, at our offsets.
pub(super) const RTC_RESET: &[(usize, u32)] = &[
    (0x0, 0x1C00A000),
    (0x1C, 0x28140403),
    (0x20, 0x1000000),
    (0x24, 0xA080A08),
    (0x28, 0x10200A08),
    (0x2C, 0x8000),
    (0x30, 0xA080000),
    (0x34, 0xC40000),
    (0x38, 0x3000),
    (0x3C, 0x60000),
    (0x60, 0x66C80),
    (0x74, 0x11583218),
    (0x78, 0x400000),
    (0x7C, 0xAB0BE0A),
    (0x80, 0x10800),
    (0x84, 0xA0000000),
    (0x90, 0x555010),
    (0x94, 0xAA805080),
    (0x98, 0x13214),
    (0x9C, 0x30D40),
    (0xA0, 0x13880),
    (0xA4, 0xFFF),
    (0xA8, 0xFFF),
    (0xB0, 0x50D83AA1),
    (0xB4, 0x4B00000),
    (0xB8, 0x8F1D312A),
    (0xE8, 0x43FF0010),
    (0xF8, 0xFF00000),
    (0x134, 0xC800),
    (0x140, 0x28340000),
    (0x148, 0x7),
];

/// `system_reg.h`, at our offsets.
pub(super) const SYSTEM_RESET: &[(usize, u32)] = &[
    (0xC, 0xC0),
    (0x10, 0xC),
    (0x14, 0x1),
    (0x28, 0xFF),
    (0x2C, 0x2001001),
    (0x40, 0x1),
    (0x44, 0x1),
    (0x48, 0x5),
    (0x50, 0x7FF00000),
    (0x5C, 0x1),
    (0x60, 0x1),
    (0x64, 0x3),
    (0x68, 0x3),
    (0x6C, 0x3),
    (0x70, 0x3),
];

/// `extmem_reg.h`, at our offsets.
pub(super) const CACHE_RESET: &[(usize, u32)] = &[
    (0x64, 0x3),
    (0x68, 0x5),
    (0x7C, 0x4),
    (0x88, 0x1),
    (0x94, 0x2),
    (0xA0, 0x8),
    (0xB4, 0x42000000),
    (0xB8, 0x427FFFFF),
    (0xBC, 0x3C000000),
    (0xC0, 0x3C7FFFFF),
    (0x104, 0xFFFFFFFF),
    (0x10C, 0xFFFFFFFF),
    (0x12C, 0x5),
    (0x130, 0x1),
    (0x138, 0x7),
    (0x14C, 0x7),
    (0x158, 0x1),
    (0x164, 0x1),
    (0x2E0, 0x800),
    (0x2E4, 0x800),
    (0x2E8, 0xFF),
    (0x2F4, 0x800),
    (0x2F8, 0x800),
    (0x2FC, 0xF),
    (0x3FC, 0x2007160),
];

/// `sensitive_reg.h`
pub(super) const SENSITIVE: &[(u32, u32)] = &[
    (0x14, 0x1),
    (0x1C, 0xF),
    (0x2C, 0xF),
    (0x34, 0x3),
    (0x3C, 0xFF0FF),
    (0x44, 0xFF0FF),
    (0x4C, 0xFF0FF),
    (0x54, 0xFF0FF),
    (0x5C, 0xFF0FF),
    (0x64, 0xFF0FF),
    (0x6C, 0xFF0FF),
    (0x74, 0xFF0FF),
    (0x7C, 0xFF0FF),
    (0x84, 0x3),
    (0xAC, 0x1C7FFF),
    (0xB0, 0x1C7FFF),
    (0xB8, 0x3),
    (0xC4, 0xF0FF0FF),
    (0xCC, 0x3),
    (0xDC, 0xCF0FFFFF),
    (0xE0, 0xFCC30CF3),
    (0xE4, 0x3CC0CC33),
    (0xE8, 0xFFFFF3FC),
    (0xEC, 0xCF0FFFFF),
    (0xF0, 0xFCC30CF3),
    (0xF4, 0x3CC0CC33),
    (0xF8, 0xFFFFF3FC),
    (0xFC, 0x3FFFFF),
    (0x100, 0xFFF),
    (0x108, 0x3FFF),
    (0x10C, 0x3FFF),
    (0x134, 0x3),
    (0x140, 0x3),
    (0x150, 0xCF0FFFFF),
    (0x154, 0xFCC30CF3),
    (0x158, 0x3CC0CC33),
    (0x15C, 0xF3FC),
    (0x164, 0x3),
    (0x170, 0x1),
    (0xFFC, 0x2010200),
];

/// `assist_debug_reg.h`
pub(super) const ASSIST_DEBUG: &[(u32, u32)] = &[
    (0x10, 0xFFFFFFFF),
    (0x18, 0xFFFFFFFF),
    (0x20, 0xFFFFFFFF),
    (0x28, 0xFFFFFFFF),
    (0x3C, 0xFFFFFFFF),
    (0x70, 0x80),
    (0x1FC, 0x2008010),
];

/// `syscon_reg.h`
pub(super) const SYSCON: &[(u32, u32)] = &[
    (0x0, 0x1),
    (0x4, 0x10727),
    (0x8, 0x7FF),
    (0x14, 0xFFFCE030),
    (0x18, 0xFFFCE030),
    (0x28, 0x3),
    (0x2C, 0x3),
    (0x30, 0x3),
    (0x34, 0x3),
    (0x3C, 0x400000),
    (0x40, 0x800000),
    (0x44, 0xC00000),
    (0x48, 0x400),
    (0x4C, 0x400),
    (0x50, 0x400),
    (0x54, 0x400),
    (0x9C, 0x15),
    (0xA4, 0x3F),
    (0xAC, 0x3F),
    (0xB4, 0x6480),
    (0x3FC, 0x2007210),
];
