//! Register numbers and bits, from the register map of the programming guide.
pub const RCVFIFO: usize = 1;
pub const SNDFIFO: usize = 2;
pub const SUDFIFO: usize = 4;
pub const RCVBC: usize = 6;
pub const SNDBC: usize = 7;
pub const USBIRQ: usize = 13;
pub const USBIEN: usize = 14;
pub const USBCTL: usize = 15;
pub const CPUCTL: usize = 16;
pub const PINCTL: usize = 17;
pub const REVISION: usize = 18;
pub const IOPINS1: usize = 20;
pub const IOPINS2: usize = 21;
pub const GPINIRQ: usize = 22;
pub const GPINIEN: usize = 23;
pub const GPINPOL: usize = 24;
pub const HIRQ: usize = 25;
pub const HIEN: usize = 26;
pub const MODE: usize = 27;
pub const PERADDR: usize = 28;
pub const HCTL: usize = 29;
pub const HXFR: usize = 30;
pub const HRSL: usize = 31;

// USBIRQ
pub const OSCOKIRQ: u8 = 1 << 0;
pub const NOVBUSIRQ: u8 = 1 << 5;
pub const VBUSIRQ: u8 = 1 << 6;
// USBCTL
pub const CONNECT: u8 = 1 << 3;
pub const PWRDOWN: u8 = 1 << 4;
pub const CHIPRES: u8 = 1 << 5;
// PINCTL
pub const POSINT: u8 = 1 << 2;
pub const INTLEVEL: u8 = 1 << 3;
pub const FDUPSPI: u8 = 1 << 4;
// HIRQ
pub const BUSEVENTIRQ: u8 = 1 << 0;
pub const RCVDAVIRQ: u8 = 1 << 2;
pub const SNDBAVIRQ: u8 = 1 << 3;
pub const SUSDNIRQ: u8 = 1 << 4;
pub const CONDETIRQ: u8 = 1 << 5;
pub const FRAMEIRQ: u8 = 1 << 6;
pub const HXFRDNIRQ: u8 = 1 << 7;
// MODE
pub const HOST: u8 = 1 << 0;
pub const LOWSPEED: u8 = 1 << 1;
pub const SOFKAENAB: u8 = 1 << 3;
pub const SEPIRQ: u8 = 1 << 4;
pub const DMPULLDN: u8 = 1 << 6;
pub const DPPULLDN: u8 = 1 << 7;
// HCTL
pub const BUSRST: u8 = 1 << 0;
pub const FRMRST: u8 = 1 << 1;
pub const SAMPLEBUS: u8 = 1 << 2;
pub const SIGRSM: u8 = 1 << 3;
// HRSL
pub const RCVTOGRD: u8 = 1 << 4;
pub const SNDTOGRD: u8 = 1 << 5;
pub const KSTATUS: u8 = 1 << 6;
pub const JSTATUS: u8 = 1 << 7;
/// Table 6.
pub const HR_SUCCESS: u8 = 0x00;
pub const HR_BUSY: u8 = 0x01;
pub const HR_BAD_REQUEST: u8 = 0x02;
pub const HR_NAK: u8 = 0x04;
pub const HR_STALL: u8 = 0x05;
pub const HR_TOGGLE: u8 = 0x06;
pub const HR_WRONG_PID: u8 = 0x07;
pub const HR_BAD_COUNT: u8 = 0x08;
pub const HR_TIMEOUT: u8 = 0x0E;
pub const HR_BABBLE: u8 = 0x0F;
