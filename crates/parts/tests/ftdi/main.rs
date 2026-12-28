//! The FT2232H as its drivers see it, and what it puts on its pins. Expected values come from its datasheet, from the
//! baud rate formula in the FT232R datasheet and from what pyftdi, which works with the real chip, sends and expects.
//! FTDI's `AN_108`, the description of the MPSSE commands, was not at hand.
mod aim;
mod bench;
mod lines;
mod mpsse;
mod usb;
