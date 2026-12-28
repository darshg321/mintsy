//! The registers, by address: section 5. What the chip does with them is in `lib.rs`.

pub const GCONF: u8 = 0x00;
pub const GSTAT: u8 = 0x01;
pub const IFCNT: u8 = 0x02;
pub const NODECONF: u8 = 0x03;
pub const OTP_READ: u8 = 0x05;
pub const IOIN: u8 = 0x06;
pub const FACTORY_CONF: u8 = 0x07;
pub const IHOLD_IRUN: u8 = 0x10;
pub const TPOWERDOWN: u8 = 0x11;
pub const TSTEP: u8 = 0x12;
pub const TPWMTHRS: u8 = 0x13;
pub const TCOOLTHRS: u8 = 0x14;
pub const VACTUAL: u8 = 0x22;
pub const SGTHRS: u8 = 0x40;
pub const SG_RESULT: u8 = 0x41;
pub const COOLCONF: u8 = 0x42;
pub const MSCNT: u8 = 0x6A;
pub const MSCURACT: u8 = 0x6B;
pub const CHOPCONF: u8 = 0x6C;
pub const DRV_STATUS: u8 = 0x6F;
pub const PWMCONF: u8 = 0x70;
pub const PWM_AUTO: u8 = 0x72;

/// Bits of GSTAT.
pub const RESET: u32 = 1;
pub const DRV_ERR: u32 = 2;

fn is_set(register: u32, bit: u32) -> bool {
    (register >> bit) & 1 == 1
}

/// What can be written, with the bits that exist. The chips without `StallGuard` lack the three registers of it.
#[derive(Debug, Clone)]
pub struct Registers {
    pub gconf: u32,
    pub gstat: u32,
    pub writes: u8,
    pub send_delay: u32,
    factory: u32,
    pub hold: u8,
    pub run: u8,
    /// In steps of 2^18 clocks.
    pub hold_delay: u32,
    pub power_down: u32,
    pub pwm_threshold: u32,
    pub cool_threshold: u32,
    /// Microsteps per 2^24 clocks.
    pub velocity: i32,
    pub stall_threshold: u32,
    cool: u32,
    pub chop: u32,
    pub pwm: u32,
}

impl Default for Registers {
    /// After power-on, with the memory for other defaults (OTP) as from the factory: tables 5.1, 5.2 and 5.5.
    fn default() -> Self {
        Self {
            gconf: 1 << 8 | 1,
            gstat: RESET,
            writes: 0,
            send_delay: 0,
            factory: 0x0F, // the trimming of the clock differs from chip to chip
            hold: 16,
            run: 31,
            hold_delay: 1,
            power_down: 20,
            pwm_threshold: 0,
            cool_threshold: 0,
            velocity: 0,
            stall_threshold: 0,
            cool: 0,
            chop: 0x1000_0053,
            pwm: 0xC10D_0024,
        }
    }
}

impl Registers {
    pub fn scales_by_pin(&self) -> bool {
        is_set(self.gconf, 0)
    }
    pub fn senses_inside(&self) -> bool {
        is_set(self.gconf, 1)
    }
    pub fn spreads(&self) -> bool {
        is_set(self.gconf, 2)
    }
    pub fn turns_back(&self) -> bool {
        is_set(self.gconf, 3)
    }
    pub fn ignores_power_down_pin(&self) -> bool {
        is_set(self.gconf, 6)
    }
    /// Microsteps as entries of the table of 1024, if the register and not the pins say so: 256 divided by the resolution.
    pub fn step(&self) -> Option<i32> {
        is_set(self.gconf, 7).then(|| 1 << (self.chop >> 24 & 0xF).min(8))
    }
    pub fn both_edges(&self) -> bool {
        is_set(self.chop, 29)
    }
    pub fn high_sensitivity(&self) -> bool {
        is_set(self.chop, 17)
    }
    pub fn chopper_is_off(&self) -> bool {
        self.chop.trailing_zeros() >= 4
    }
    /// Shutdown temperature and the one of the warning before it, `FACTORY_CONF`.
    pub fn limits_celsius(&self) -> [f64; 2] {
        match self.factory >> 8 & 3 {
            0 => [143.0, 120.0],
            1 => [150.0, 120.0],
            2 => [150.0, 143.0],
            _ => [157.0, 143.0],
        }
    }

    /// False if there is no such register to write.
    pub fn write(&mut self, register: u8, value: u32, stallguard: bool) -> bool {
        let field = |shift: u32, bits: u32| value >> shift & ((1 << bits) - 1);
        match register {
            GCONF => self.gconf = field(0, 10),
            GSTAT => self.gstat &= !value,
            NODECONF => self.send_delay = field(8, 4),
            0x04 => {} // programming of the OTP memory
            FACTORY_CONF => self.factory = value & 0x31F,
            IHOLD_IRUN => (self.hold, self.run, self.hold_delay) = (field(0, 5) as u8, field(8, 5) as u8, field(16, 4)),
            TPOWERDOWN => self.power_down = field(0, 8),
            TPWMTHRS => self.pwm_threshold = field(0, 20),
            VACTUAL => self.velocity = (value << 8) as i32 >> 8,
            TCOOLTHRS if stallguard => self.cool_threshold = field(0, 20),
            SGTHRS if stallguard => self.stall_threshold = field(0, 8),
            COOLCONF if stallguard => self.cool = field(0, 16),
            CHOPCONF => self.chop = value,
            PWMCONF => self.pwm = value,
            _ => return false,
        }
        self.writes = self.writes.wrapping_add(1);
        true
    }
    /// Those that read as they were written.
    pub fn read(&self, register: u8) -> Option<u32> {
        Some(match register {
            GCONF => self.gconf,
            GSTAT => self.gstat,
            IFCNT => u32::from(self.writes),
            OTP_READ => self.factory & 0x1F,
            FACTORY_CONF => self.factory,
            CHOPCONF => self.chop,
            PWMCONF => self.pwm,
            _ => return None,
        })
    }
}
