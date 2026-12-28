//! Registers of the PIO blocks, and what the rest of the chip gets to know of them (3.7 of the datasheet).
use crate::gpio::function;
use crate::pio::{Effects, MACHINES};
use crate::soc::{Soc, slot};
use crate::time::NEVER;
use cortexm::Cycles;

const FUNCTIONS: [usize; 2] = [function::PIO0, function::PIO1];

impl Soc {
    /// The machines of a block are due. They run until something happens that the rest of the chip has to know, or until
    /// somebody else is due.
    pub(crate) fn pio_event(&mut self, block: usize, limit: Cycles) {
        // its own place in the calendar is empty now
        let horizon = limit.min(self.earliest());
        let heard =
            Effects { pins: true, fifos: self.pio_is_heard(block) || self.dma.is_busy(), flags: self.pio_is_heard(block) };
        let next = match self.pio[block].run(horizon, heard, &self.gpio.inputs) {
            Ok((at, effects)) => {
                self.now = self.now.max(at);
                self.pio_effects(block, effects);
                self.pio[block].next()
            }
            Err(next) => next,
        };
        self.set_due(slot::PIO + block, next);
    }

    fn pio_effects(&mut self, block: usize, effects: Effects) {
        if effects.pins {
            let pio = &self.pio[block];
            self.gpio.out[FUNCTIONS[block]] = pio.out.into();
            self.gpio.oe[FUNCTIONS[block]] = pio.oe.into();
            self.gpio_update();
        }
        if effects.fifos {
            self.dma_poke();
        }
        if (effects.fifos || effects.flags) && self.pio_is_heard(block) {
            self.irq_changed();
        }
    }
    /// Whether what happens in the block can be seen at its interrupt lines.
    pub(crate) fn pio_is_heard(&self, block: usize) -> bool {
        self.pio_may_interrupt(block) || self.pio[block].force != [0; 2]
    }

    pub(crate) fn pio_schedule(&mut self, block: usize) {
        self.set_due(slot::PIO + block, self.pio[block].next());
    }

    /// Inputs of bank 0 changed.
    pub(crate) fn pio_inputs(&mut self, changed: u32) {
        for block in 0..2 {
            self.pio[block].inputs_changed(changed, self.now, &self.gpio.inputs);
            self.pio_schedule(block);
        }
    }

    /// Whether the FIFO behind a DREQ number wants to be served: transmit FIFOs of the four machines, then receive FIFOs.
    pub(crate) fn pio_wants(&self, block: usize, request: usize) -> bool {
        let machine = &self.pio[block].machines[request % MACHINES];
        if request < MACHINES { machine.tx.len() < machine.tx_room() } else { !machine.rx.is_empty() }
    }
    /// Whether something in the block may raise an interrupt by itself.
    pub(crate) fn pio_may_interrupt(&self, block: usize) -> bool {
        self.pio[block].enable != [0; 2]
    }

    pub(crate) fn pio_read(&mut self, block: usize, offset: u32) -> u32 {
        let now = self.now;
        let pio = &mut self.pio[block];
        if matches!(offset, 0xC8..=0x124) {
            pio.rouse_all(now, &self.gpio.inputs); // where each machine is
        }
        let each = |value: &dyn Fn(&crate::pio::Machine) -> u32| {
            pio.machines.iter().enumerate().fold(0, |all, (index, machine)| all | value(machine) << index)
        };
        match offset {
            0x00 => each(&|m| u32::from(m.enabled)),
            0x04 => {
                each(&|m| u32::from(m.rx.len() >= m.rx_room()))
                    | each(&|m| u32::from(m.rx.is_empty())) << 8
                    | each(&|m| u32::from(m.tx.len() >= m.tx_room())) << 16
                    | each(&|m| u32::from(m.tx.is_empty())) << 24
            }
            0x08 => pio.debug,
            0x0C => pio.machines.iter().rev().fold(0, |all, m| all << 8 | m.tx.len() as u32 | (m.rx.len() as u32) << 4),
            0x20..=0x2C => {
                let value = pio.receive((offset as usize - 0x20) / 4, now, &self.gpio.inputs);
                self.pio_schedule(block);
                self.pio_effects(block, Effects { fifos: true, ..Effects::default() });
                value
            }
            0x30 => pio.flags.into(),
            0x38 => pio.bypass,
            0x3C => pio.out,
            0x40 => pio.oe,
            0x44 => (32 << 16) | (4 << 8) | 4,
            0xC8..=0x124 => {
                let machine = &pio.machines[(offset as usize - 0xC8) / 0x18];
                match (offset - 0xC8) % 0x18 {
                    0x00 => machine.clkdiv,
                    0x04 => machine.execctrl | u32::from(machine.forced.is_some() && machine.stall.is_some()) << 31,
                    0x08 => machine.shiftctrl,
                    0x0C => machine.pc,
                    0x10 => machine.forced.unwrap_or(pio.memory[(machine.pc & 31) as usize]).into(),
                    _ => machine.pinctrl,
                }
            }
            0x128 => pio.raw_interrupts(),
            0x12C | 0x138 => pio.enable[usize::from(offset > 0x130)],
            0x130 | 0x13C => pio.force[usize::from(offset > 0x130)],
            0x134 | 0x140 => {
                let line = usize::from(offset > 0x134);
                pio.raw_interrupts() & pio.enable[line] | pio.force[line]
            }
            _ => 0,
        }
    }

    pub(crate) fn pio_write(&mut self, block: usize, offset: u32, value: u32) {
        let now = self.now;
        let pio = &mut self.pio[block];
        let mut effects = Effects::default();
        if !matches!(offset, 0x10..=0x1C) {
            pio.rouse_all(now, &self.gpio.inputs);
        }
        match offset {
            0x00 => {
                for (index, machine) in pio.machines.iter_mut().enumerate() {
                    if (value >> (4 + index)) & 1 != 0 {
                        machine.restart();
                    }
                    if (value >> (8 + index)) & 1 != 0 {
                        machine.restart_clock(now);
                    }
                    let on = (value >> index) & 1 != 0;
                    let was = std::mem::replace(&mut machine.enabled, on);
                    if !on && machine.forced.is_none() {
                        machine.next = NEVER;
                    } else if on && (!was || (value >> (4 + index)) & 1 != 0) {
                        machine.wake(now + 1);
                    }
                }
            }
            0x08 => {
                pio.debug &= !value;
                pio.still_stalled();
            }
            0x10..=0x1C => {
                pio.send((offset as usize - 0x10) / 4, value, now, &self.gpio.inputs);
                effects.fifos = true;
            }
            0x30 | 0x34 => {
                let flags = if offset == 0x30 { pio.flags & !(value as u8) } else { pio.flags | value as u8 };
                pio.set_flags(flags, now, &self.gpio.inputs);
                effects.flags = true;
            }
            0x38 => pio.bypass = value,
            0x48..=0xC4 => pio.memory[(offset as usize - 0x48) / 4] = value as u16,
            0xC8..=0x124 => {
                let machine = &mut pio.machines[(offset as usize - 0xC8) / 0x18];
                match (offset - 0xC8) % 0x18 {
                    0x00 => machine.set_divider(value, now),
                    0x04 => machine.execctrl = value & 0x7FFF_FF9F,
                    0x08 => {
                        // changing how the FIFOs are joined empties them (3.7, SM0_SHIFTCTRL)
                        if (machine.shiftctrl ^ value) >> 30 != 0 {
                            machine.tx.clear();
                            machine.rx.clear();
                        }
                        machine.shiftctrl = value & 0xFFFF_0000;
                        effects.fifos = true;
                    }
                    0x10 => machine.force(value as u16, now),
                    0x14 => machine.pinctrl = value,
                    _ => {}
                }
            }
            0x12C | 0x138 => {
                pio.enable[usize::from(offset > 0x130)] = value & 0xFFF;
                self.irq_changed();
            }
            0x130 | 0x13C => {
                pio.force[usize::from(offset > 0x130)] = value & 0xFFF;
                self.irq_changed();
            }
            _ => {}
        }
        self.pio_schedule(block);
        self.pio_effects(block, effects);
    }

    pub(crate) fn pio_reset(&mut self, block: usize) {
        self.pio[block] = crate::pio::Pio::new();
        self.pio_schedule(block);
        self.pio_effects(block, Effects { pins: true, fifos: true, flags: true });
        self.irq_changed();
    }

    /// See `Bus::steady`.
    pub(crate) fn pio_steady(&self, block: usize, offset: u32) -> Cycles {
        // reading a FIFO takes something out; the rest only changes when a machine does something
        if matches!(offset, 0x20..=0x2C | 0xC8..=0x124) { 0 } else { self.pio[block].next() }
    }
}
