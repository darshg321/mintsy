//! Which unit answers at which address, and where the flag and the enable bit of each interrupt are. Worked out once from the names in the
//! description of the chip.
use crate::chip::Chip;

/// Addresses of registers end here at the latest (the RAM of the largest chips starts at 0x200).
pub(crate) const REGISTERS: usize = 0x200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimerReg {
    /// TCCRnA to E.
    Control(u8),
    CountLow,
    CountHigh,
    CompareLow(u8),
    CompareHigh(u8),
    TopLow,
    TopHigh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UsartReg {
    Data,
    Status,
    /// UCSRnB and C, UBRRn.
    Setup,
}

/// What a register does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Nothing,
    /// Holds what is written to it.
    Plain,
    /// Bits that let interrupts through, and nothing else.
    Enable,
    /// Bits that are cleared by writing a one.
    Flags,
    Pin(u8),
    Ddr(u8),
    Port(u8),
    /// EICRA, EICRB, and MCUCR of the ATtiny chips.
    Sense,
    Mcucr,
    Mcusr,
    DigitalOff,
    Power,
    Prescaler,
    Oscillator,
    Watchdog,
    TimerSync,
    Asynchronous,
    Timer(u8, TimerReg),
    Usart(u8, UsartReg),
    SpiControl,
    SpiStatus,
    SpiData,
    TwiControl,
    TwiStatus,
    TwiData,
    UsiControl,
    UsiStatus,
    UsiData,
    UsiBuffer,
    AdcControl,
    AdcSelect,
    AdcLow,
    AdcHigh,
    Comparator,
    EepromControl,
    ProgramControl,
    Pll,
    /// Number in `usb::REGISTERS`.
    Usb(u8),
    ExternalMemory,
}

/// An interrupt with its flag and its enable bit, as address and mask.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Source {
    pub number: u8,
    pub enable: (u16, u8),
    pub flag: (u16, u8),
    /// The flag stays when the interrupt is taken: something else has to clear it.
    pub stays: bool,
    /// The interrupt is there while the flag is 0.
    pub inverted: bool,
}

fn digit(text: &str) -> Option<u8> {
    text.parse().ok()
}

/// TCNT1L -> (1, "L").
fn numbered<'a>(name: &'a str, prefix: &str) -> Option<(u8, &'a str)> {
    let rest = name.strip_prefix(prefix)?;
    Some((digit(rest.get(..1)?)?, &rest[1..]))
}

fn timer(name: &str) -> Option<Kind> {
    let letter = |text: &str| text.bytes().next().filter(|b| (b'A'..=b'E').contains(b)).map(|b| b - b'A');
    let (n, register) = if let Some((n, rest)) = numbered(name, "TCCR") {
        (n, TimerReg::Control(if rest.is_empty() { 0 } else { letter(rest)? }))
    } else if let Some((n, rest)) = numbered(name, "TCNT") {
        (n, if rest == "H" { TimerReg::CountHigh } else { TimerReg::CountLow })
    } else if let Some((n, rest)) = numbered(name, "OCR") {
        let channel = letter(rest)?;
        (n, if rest.ends_with('H') { TimerReg::CompareHigh(channel) } else { TimerReg::CompareLow(channel) })
    } else if let Some((n, "H")) = numbered(name, "TC") {
        (n, TimerReg::CountHigh)
    } else {
        let (n, rest) = numbered(name, "ICR")?;
        (n, if rest == "H" { TimerReg::TopHigh } else { TimerReg::TopLow })
    };
    Some(Kind::Timer(n, register))
}

/// `ports` are the letters of the ports, in the order of their numbers.
fn kind(chip: &Chip, name: &str, ports: &[char]) -> Kind {
    let port = |name: &str, prefix: &str| -> Option<u8> {
        let mut rest = name.strip_prefix(prefix)?.chars();
        let letter = rest.next().filter(|_| rest.as_str().is_empty())?;
        ports.iter().position(|p| *p == letter).map(|n| n as u8)
    };
    if let Some(n) = port(name, "PIN") {
        return Kind::Pin(n);
    }
    if let Some(n) = port(name, "DDR") {
        return Kind::Ddr(n);
    }
    if let Some(n) = port(name, "PORT") {
        return Kind::Port(n);
    }
    if let Some(kind) = timer(name) {
        let Kind::Timer(n, TimerReg::CompareLow(channel)) = kind else { return kind };
        // the two timers with a clock of up to 64 MHz have their top in OCRnC, and the third channel of one is called D
        let fast = chip.register(&format!("TC{n}H")).is_some();
        return match channel {
            2 if fast || chip.register(&format!("TCCR{n}")).is_some() => Kind::Timer(n, TimerReg::TopLow),
            3 if fast => Kind::Timer(n, TimerReg::CompareLow(2)),
            _ => kind,
        };
    }
    if let Some((n, "")) = numbered(name, "UDR") {
        return Kind::Usart(n, UsartReg::Data);
    }
    if let Some((n, rest)) = numbered(name, "UCSR") {
        return Kind::Usart(n, if rest == "A" { UsartReg::Status } else { UsartReg::Setup });
    }
    if let Some((n, _)) = numbered(name, "UBRR") {
        return Kind::Usart(n, UsartReg::Setup);
    }
    if let Some(n) = crate::usb::REGISTERS.iter().position(|known| *known == name) {
        return Kind::Usb(n as u8);
    }
    match name {
        "EICRA" | "EICRB" => Kind::Sense,
        "MCUCR" => Kind::Mcucr,
        "MCUSR" => Kind::Mcusr,
        "PRR" | "PRR0" | "PRR1" => Kind::Power,
        "CLKPR" => Kind::Prescaler,
        "OSCCAL" => Kind::Oscillator,
        "WDTCSR" | "WDTCR" => Kind::Watchdog,
        "GTCCR" => Kind::TimerSync,
        "ASSR" => Kind::Asynchronous,
        "SPCR" => Kind::SpiControl,
        "SPSR" => Kind::SpiStatus,
        "SPDR" => Kind::SpiData,
        "TWCR" => Kind::TwiControl,
        "TWSR" => Kind::TwiStatus,
        "TWDR" => Kind::TwiData,
        "USICR" => Kind::UsiControl,
        "USISR" => Kind::UsiStatus,
        "USIDR" => Kind::UsiData,
        "USIBR" => Kind::UsiBuffer,
        "ADCSRA" => Kind::AdcControl,
        "ADMUX" | "ADCSRB" => Kind::AdcSelect,
        "ADCL" => Kind::AdcLow,
        "ADCH" => Kind::AdcHigh,
        "ACSR" => Kind::Comparator,
        "EECR" => Kind::EepromControl,
        "SPMCSR" => Kind::ProgramControl,
        "PLLCSR" | "PLLFRQ" => Kind::Pll,
        "XMCRA" => Kind::ExternalMemory,
        "EIMSK" | "GIMSK" | "PCICR" | "TIMSK" => Kind::Enable,
        "EIFR" | "GIFR" | "PCIFR" | "TIFR" => Kind::Flags,
        _ if name.starts_with("TIMSK") => Kind::Enable,
        _ if name.starts_with("TIFR") => Kind::Flags,
        _ if name.starts_with("DIDR") => Kind::DigitalOff,
        _ => Kind::Plain,
    }
}

/// Kind and existing bits of every address.
pub(crate) fn registers(chip: &Chip, ports: &[char]) -> (Vec<Kind>, Vec<u8>) {
    let (mut kinds, mut masks) = (vec![Kind::Nothing; REGISTERS], vec![0; REGISTERS]);
    for register in &chip.registers {
        let address = usize::from(register.address);
        if address < REGISTERS {
            (kinds[address], masks[address]) = (kind(chip, &register.name, ports), register.mask);
        }
    }
    (kinds, masks)
}

/// Flag and enable bit of an interrupt, by its name.
fn source(chip: &Chip, name: &str, number: u8) -> Option<Source> {
    let auto = |enable, flag| Some(Source { number, enable: enable?, flag: flag?, stays: false, inverted: false });
    let bit = |registers: &[&str], n: u8| {
        let register = registers.iter().find_map(|name| chip.register(name))?;
        Some((register.address, 1 << n))
    };
    if let Some(n) = name.strip_prefix("INT").and_then(digit) {
        // GIMSK has them at other places than EIMSK
        let enable = chip.field(&["GIMSK"], name).or_else(|| bit(&["EIMSK"], n));
        return auto(enable, chip.field(&["GIFR"], &format!("INTF{n}")).or_else(|| bit(&["EIFR"], n)));
    }
    if let Some(n) = name.strip_prefix("PCINT").and_then(digit) {
        let enable = chip.field(&["GIMSK"], "PCIE").or_else(|| bit(&["PCICR"], n));
        return auto(enable, chip.field(&["GIFR"], "PCIF").or_else(|| bit(&["PCIFR"], n)));
    }
    if let Some((n, what)) = numbered(name, "TIMER") {
        let (enable, flag) = match what {
            "_OVF" => (format!("TOIE{n}"), format!("TOV{n}")),
            "_CAPT" => (format!("ICIE{n}"), format!("ICF{n}")),
            _ => {
                let channel = what.strip_prefix("_COMP")?;
                (format!("OCIE{n}{channel}"), format!("OCF{n}{channel}"))
            }
        };
        let own = [format!("TIMSK{n}"), format!("TIFR{n}")];
        return auto(chip.field(&[&own[0], "TIMSK"], &enable), chip.field(&[&own[1], "TIFR"], &flag));
    }
    if let Some(rest) = name.strip_prefix("USART") {
        // the only one of a chip has no number in the names of its interrupts
        let n = digit(rest.get(..1)?).unwrap_or(0);
        let (a, b) = (format!("UCSR{n}A"), format!("UCSR{n}B"));
        let (enable, flag, stays) = match rest.rsplit('_').next()? {
            "RX" => ("RXCIE", "RXC", true),
            "UDRE" => ("UDRIE", "UDRE", true),
            _ => ("TXCIE", "TXC", false),
        };
        let place = |register: &str, field: &str| chip.field(&[register], &format!("{field}{n}"));
        return Some(Source { stays, ..auto(place(&b, enable), place(&a, flag))? });
    }
    let field = |register: &str, name: &str| chip.field(&[register], name);
    match name {
        "WDT" => auto(chip.field(&["WDTCSR", "WDTCR"], "WDIE"), chip.field(&["WDTCSR", "WDTCR"], "WDIF")),
        "SPI_STC" => auto(field("SPCR", "SPIE"), field("SPSR", "SPIF")),
        "ADC" => auto(field("ADCSRA", "ADIE"), field("ADCSRA", "ADIF")),
        "ANALOG_COMP" | "ANA_COMP" => auto(field("ACSR", "ACIE"), field("ACSR", "ACI")),
        "TWI" => Some(Source { stays: true, ..auto(field("TWCR", "TWIE"), field("TWCR", "TWINT"))? }),
        "USI_START" => Some(Source { stays: true, ..auto(field("USICR", "USISIE"), field("USISR", "USISIF"))? }),
        "USI_OVF" => Some(Source { stays: true, ..auto(field("USICR", "USIOIE"), field("USISR", "USIOIF"))? }),
        "EE_READY" | "EE_RDY" => {
            Some(Source { stays: true, inverted: true, ..auto(field("EECR", "EERIE"), field("EECR", "EEPE"))? })
        }
        "SPM_READY" => Some(Source {
            stays: true,
            inverted: true,
            ..auto(field("SPMCSR", "SPMIE"), field("SPMCSR", "SPMEN").or_else(|| field("SPMCSR", "SELFPRGEN")))?
        }),
        _ => None,
    }
}

pub(crate) fn sources(chip: &Chip) -> Vec<Source> {
    chip.interrupts.iter().filter_map(|(name, number)| source(chip, name, *number)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_interrupt_has_its_flag() {
        for (name, without) in [
            ("ATmega328P", &[][..]),
            ("ATmega2560", &[]),
            // the USB controller has flags of its own, the fault protection is part of Timer/Counter 4
            ("ATmega32U4", &["TIMER4_FPF", "USB_COM", "USB_GEN"]),
            ("ATmega168P", &[]),
            ("ATmega1284P", &[]),
            ("ATmega16U2", &["USB_COM", "USB_GEN"]),
            ("ATtiny85", &[]),
        ] {
            let chip = Chip::find(name).unwrap();
            let sources = sources(&chip);
            let missing: Vec<&str> = chip
                .interrupts
                .iter()
                .filter(|(name, number)| !name.starts_with("RESERVED") && sources.iter().all(|s| s.number != *number))
                .map(|(name, _)| name.as_str())
                .collect();
            assert_eq!(missing, without, "{name}");
        }
        // DS40002061 section 16.11.9: OCF1A is bit 1 of TIFR1 at 0x36
        let chip = Chip::find("ATmega328P").unwrap();
        let source = source(&chip, "TIMER1_COMPA", 11).unwrap();
        assert_eq!((source.enable, source.flag), ((0x6F, 2), (0x36, 2)));
    }
}
