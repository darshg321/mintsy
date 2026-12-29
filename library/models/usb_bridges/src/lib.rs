//! USB bridges: serial ports, and the FTDI chips with their real USB side.
use board::Model;
mod ftdi;
mod texts;
mod usb_front;
mod usb_serial;

pub const USBSERIAL: Model = Model {
    name: "UsbSerial",
    roles: &[
        "VCCIO", "VCC", "VCORE", "VPHY", "VPLL", "VREGIN", "VREGOUT", "V3", "VBUS", "GND", "DP", "DM", "OSCI", "OSCO", "REF",
        "RESET", "TXD_A", "RXD_A", "RTS_A", "CTS_A", "DTR_A", "DSR_A", "DCD_A", "RI_A", "TXD_B", "RXD_B", "RTS_B", "CTS_B",
        "DTR_B", "DSR_B", "DCD_B", "RI_B", "NC",
    ],
    required: &["GND", "DP", "DM", "TXD_A", "RXD_A"],
    supplies: &[("VCCIO", "GND"), ("VCC", "GND"), ("VREGIN", "GND")],
    needs: &["rails", "usb_id", "product", "crystal_hz"],
    ..Model::CHIP
};

pub const FTDI: Model = Model {
    name: "Ftdi",
    roles: &[
        "VCCIO", "VCC", "VCORE", "VPHY", "VPLL", "VREGIN", "VREGOUT", "GND", "DP", "DM", "OSCI", "OSCO", "REF", "RESET", "PWREN",
        "SUSPEND", "TEST", "EECS", "EECLK", "EEDATA", "NC", "ADBUS0", "ADBUS1", "ADBUS2", "ADBUS3", "ADBUS4", "ADBUS5", "ADBUS6",
        "ADBUS7", "ACBUS0", "ACBUS1", "ACBUS2", "ACBUS3", "ACBUS4", "ACBUS5", "ACBUS6", "ACBUS7", "BDBUS0", "BDBUS1", "BDBUS2",
        "BDBUS3", "BDBUS4", "BDBUS5", "BDBUS6", "BDBUS7", "BCBUS0", "BCBUS1", "BCBUS2", "BCBUS3", "BCBUS4", "BCBUS5", "BCBUS6",
        "BCBUS7", "CDBUS0", "CDBUS1", "CDBUS2", "CDBUS3", "CDBUS4", "CDBUS5", "CDBUS6", "CDBUS7", "DDBUS0", "DDBUS1", "DDBUS2",
        "DDBUS3", "DDBUS4", "DDBUS5", "DDBUS6", "DDBUS7", "DBUS0", "DBUS1", "DBUS2", "DBUS3", "DBUS4", "DBUS5", "DBUS6", "DBUS7",
        "CBUS0", "CBUS1", "CBUS2", "CBUS3", "CBUS4",
    ],
    required: &["VCCIO", "GND", "DP", "DM"],
    supplies: &[("VCCIO", "GND"), ("VCC", "GND"), ("VCORE", "GND"), ("VPHY", "GND"), ("VPLL", "GND"), ("VREGIN", "GND")],
    needs: &[
        "rails",
        "usb_id",
        "release",
        "manufacturer",
        "product",
        "max_milliamps",
        "packet",
        "fifo_bytes",
        "mpsse_channels",
        "crystal_hz",
    ],
    ..Model::CHIP
};

board::module! { parts: { &USBSERIAL => |spec| Some(usb_front::new(spec)), &FTDI => |spec| Some(usb_front::new(spec)) } }
