//! The description of a chip: memories, registers, interrupts, and which signals can be on which pin. The files in `chips` are made from
//! Microchip's own device descriptions (Apache License 2.0) by `chips/from_atdf.py`, so that another chip of the family is a file
//! and not code. Units are recognised by the names of their registers, which mean the same in all of these chips.
use avr::Shape;
use serde_json::{Map, Value};

/// One register.
#[derive(Debug, Clone, Default)]
pub(crate) struct Register {
    pub name: String,
    pub address: u16,
    /// Bits that exist.
    pub mask: u8,
    fields: Vec<(String, u8)>,
}

/// One pin of a port, and what else it can be: `TC1.OCA`, `USART0.TXD`.
#[derive(Debug, Clone)]
pub(crate) struct Pad {
    pub name: String,
    pub signals: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Fuse {
    pub at: usize,
    pub init: u8,
    fields: Vec<(String, u8)>,
}

#[derive(Debug)]
pub(crate) struct Chip {
    pub name: String,
    pub shape: Shape,
    /// Bytes of a page.
    pub page: u32,
    /// Sizes of the boot section in bytes for BOOTSZ = 3, 2, 1, 0. Empty for chips without one.
    pub boot: Vec<u32>,
    pub eeprom: usize,
    pub signature: [u8; 3],
    /// (name, number)
    pub interrupts: Vec<(String, u8)>,
    pub pads: Vec<Pad>,
    pub registers: Vec<Register>,
    pub fuses: Vec<(String, Fuse)>,
    /// Typical brown-out voltage by the value of BODLEVEL. Others switch the detector off.
    pub bod: Vec<(u8, f64)>,
}

const CHIPS: [&str; 9] = [
    include_str!("../chips/atmega168p.json"),
    include_str!("../chips/atmega328.json"),
    include_str!("../chips/atmega328p.json"),
    include_str!("../chips/atmega1284p.json"),
    include_str!("../chips/atmega2560.json"),
    include_str!("../chips/atmega32u4.json"),
    include_str!("../chips/atmega16u2.json"),
    include_str!("../chips/atmega32u2.json"),
    include_str!("../chips/attiny85.json"),
];

fn field_of(fields: &[(String, u8)], name: &str) -> u8 {
    fields.iter().find(|(known, _)| known == name).map_or(0, |(_, mask)| *mask)
}

impl Register {
    /// Mask of a field, 0 if this chip has none of that name.
    pub fn field(&self, name: &str) -> u8 {
        field_of(&self.fields, name)
    }
}

impl Fuse {
    pub fn field(&self, name: &str) -> u8 {
        field_of(&self.fields, name)
    }
}

impl Chip {
    /// The chip called `name`, upper or lower case.
    pub fn find(name: &str) -> Result<Self, String> {
        let known = |text: &&str| -> Option<Value> {
            let value: Value = serde_json::from_str(text).ok()?;
            value["name"].as_str().is_some_and(|known| known.eq_ignore_ascii_case(name)).then_some(value)
        };
        let value = CHIPS.iter().find_map(known).ok_or_else(|| {
            let names: Vec<String> = CHIPS
                .iter()
                .filter_map(|text| serde_json::from_str::<Value>(text).ok()?["name"].as_str().map(str::to_owned))
                .collect();
            format!("the model AVR8 has no chip {name:?}, only {}", names.join(", "))
        })?;
        Self::read(&value).ok_or_else(|| format!("the description of {name} is incomplete"))
    }

    fn read(value: &Value) -> Option<Self> {
        let number = |value: &Value| value.as_u64();
        let numbers = |value: &Value| -> Option<Vec<u64>> { value.as_array()?.iter().map(Value::as_u64).collect() };
        let object = |key: &str| value[key].as_object();
        let fields = |value: &Value| -> Option<Vec<(String, u8)>> {
            let object: &Map<String, Value> = value.as_object()?;
            object.iter().map(|(name, mask)| Some((name.clone(), mask.as_u64()? as u8))).collect()
        };
        let register = |(name, entry): (&String, &Value)| -> Option<Register> {
            let fields = fields(&entry[2])?;
            let named = fields.iter().fold(0, |all, (_, mask)| all | mask);
            // where the fields have names, the others are reserved and read as 0
            let mask = if named == 0 { number(&entry[1])? as u8 } else { named };
            Some(Register { name: name.clone(), address: number(&entry[0])? as u16, mask, fields })
        };
        let registers: Vec<Register> = object("registers")?.iter().map(register).collect::<Option<_>>()?;
        let mask_of = |name: &str| registers.iter().find(|r| r.name == name).map_or(0, |r| r.mask);
        let (flash, ram, eeprom) = (number(&value["flash"])? as u32, numbers(&value["ram"])?, numbers(&value["eeprom"])?);
        let mut boot: Vec<u32> = numbers(&value["boot"])?.into_iter().map(|bytes| bytes as u32).collect();
        boot.sort_unstable();
        let pad = |(name, signals): (&String, &Value)| -> Option<Pad> {
            let signals = signals.as_array()?.iter().map(|s| Some(s.as_str()?.to_owned())).collect::<Option<_>>()?;
            Some(Pad { name: name.clone(), signals })
        };
        let fuse = |(name, entry): (&String, &Value)| -> Option<(String, Fuse)> {
            let fuse =
                Fuse { at: number(&entry["at"])? as usize, init: number(&entry["init"])? as u8, fields: fields(&entry["bits"])? };
            Some((name.clone(), fuse))
        };
        Some(Self {
            name: value["name"].as_str()?.to_owned(),
            shape: Shape {
                flash_words: flash / 2,
                ram_start: *ram.first()? as u16,
                ram_bytes: *ram.get(1)? as u16,
                sp_mask: u16::from_le_bytes([mask_of("SPL"), mask_of("SPH")]),
                rampz_mask: mask_of("RAMPZ"),
                eind_mask: mask_of("EIND"),
                // the ATtiny chips have the smaller core
                mul: !value["name"].as_str()?.starts_with("ATtiny"),
            },
            page: number(&value["page"])? as u32,
            boot,
            eeprom: *eeprom.first()? as usize,
            signature: numbers(&value["signature"])?.into_iter().map(|b| b as u8).collect::<Vec<_>>().try_into().ok()?,
            interrupts: object("interrupts")?
                .iter()
                .map(|(name, n)| Some((name.clone(), n.as_u64()? as u8)))
                .collect::<Option<_>>()?,
            pads: object("pins")?.iter().map(pad).collect::<Option<_>>()?,
            bod: object("bod")?
                .iter()
                .map(|(level, volts)| Some((level.parse().ok()?, volts.as_f64()?)))
                .collect::<Option<_>>()?,
            fuses: object("fuses")?.iter().map(fuse).collect::<Option<_>>()?,
            registers,
        })
    }

    pub fn register(&self, name: &str) -> Option<&Register> {
        self.registers.iter().find(|register| register.name == name)
    }
    /// Address of a register, 0 if there is none: that is working register 0, which no unit uses.
    pub fn address(&self, name: &str) -> u16 {
        self.register(name).map_or(0, |register| register.address)
    }
    /// Address and mask of a field, looked for in several registers because chips differ in where they put it.
    pub fn field(&self, registers: &[&str], name: &str) -> Option<(u16, u8)> {
        registers.iter().filter_map(|register| self.register(register)).find_map(|register| {
            let mask = register.field(name);
            (mask != 0).then_some((register.address, mask))
        })
    }
    pub fn interrupt(&self, names: &[&str]) -> Option<u8> {
        self.interrupts.iter().find(|(name, _)| names.contains(&name.as_str())).map(|(_, number)| *number)
    }
    /// (port letter, pin) of a pad like PB5.
    pub fn place(name: &str) -> Option<(char, u8)> {
        let mut letters = name.strip_prefix('P')?.chars();
        let port = letters.next().filter(char::is_ascii_uppercase)?;
        let pin = letters.as_str().parse().ok().filter(|pin| *pin < 8)?;
        Some((port, pin))
    }
    /// Where a signal is.
    pub fn pad(&self, signal: &str) -> Option<(char, u8)> {
        self.pads.iter().find(|pad| pad.signals.iter().any(|s| s == signal)).and_then(|pad| Self::place(&pad.name))
    }
    /// Words of a vector: chips with JMP have room for one.
    pub fn vector_words(&self) -> u32 {
        if self.shape.has_jmp() { 2 } else { 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_agree_with_the_datasheets() {
        // DS40002061 sections 8, 12 and 31; DS40002211 the same; Atmel-7766; Atmel-2586
        let chip = Chip::find("atmega328p").unwrap();
        assert_eq!(
            chip.shape,
            Shape {
                flash_words: 16384,
                ram_start: 0x100,
                ram_bytes: 2048,
                sp_mask: 0xFFF,
                rampz_mask: 0,
                eind_mask: 0,
                mul: true
            }
        );
        assert_eq!(
            (chip.signature, chip.page, chip.boot.as_slice()),
            ([0x1E, 0x95, 0x0F], 128, [512, 1024, 2048, 4096].as_slice())
        );
        assert_eq!((chip.interrupt(&["USART_RX"]), chip.vector_words()), (Some(18), 2));
        assert_eq!(
            [chip.pad("SPI.SCK"), chip.pad("TC1.OCA"), chip.pad("USART0.TXD")],
            [Some(('B', 5)), Some(('B', 1)), Some(('D', 1))]
        );
        let chip = Chip::find("ATmega2560").unwrap();
        assert_eq!(
            (chip.shape.flash_words, chip.shape.ram_bytes, chip.shape.rampz_mask, chip.shape.eind_mask),
            (0x2_0000, 8192, 3, 1)
        );
        assert_eq!((chip.signature, chip.page, chip.eeprom), ([0x1E, 0x98, 0x01], 256, 4096));
        assert_eq!(
            [chip.pad("SPI.SCK"), chip.pad("TC4.OCA"), chip.pad("TWI.SCL")],
            [Some(('B', 1)), Some(('H', 3)), Some(('D', 0))]
        );
        let chip = Chip::find("ATmega32U4").unwrap();
        assert_eq!((chip.signature, chip.shape.ram_bytes, chip.interrupt(&["USB_GEN"])), ([0x1E, 0x95, 0x87], 2560, Some(10)));
        let chip = Chip::find("ATtiny85").unwrap();
        assert_eq!((chip.signature, chip.vector_words(), chip.boot.len(), chip.shape.mul), ([0x1E, 0x93, 0x0B], 1, 0, false));
        assert!(Chip::find("ATmega9999").unwrap_err().contains("ATmega328P"));
    }
}
