//! The files that a program finds in `/dev` and `/sys`: simulated devices only, and what every program needs.
//!
//! They lie in a folder of ours that takes the place of the real ones for the program alone, so they can be changed from
//! here while it runs.
use crate::Description;
use linux::Terminal;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Devices without hardware behind them that programs expect.
const COMMON: [&str; 6] = ["null", "zero", "full", "random", "urandom", "tty"];
/// Where serial ports wait that have no name yet. A device file can only come into the program's `/dev` before it starts,
/// but it can be renamed from outside later. A link would not do: programs look for a port under its real name.
const SPARE: &str = "boardsim";

pub(super) struct Files(PathBuf);

impl Files {
    pub fn new() -> io::Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let place = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|path| path.is_dir());
        let name = format!("boardsim-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let files = Self(place.unwrap_or_else(std::env::temp_dir).join(name));
        fs::create_dir(&files.0)?;
        for folder in ["dev/bus/usb/001", "dev/pts", "dev/shm", "bus/usb/devices", "bus/usb/drivers", "class/tty"] {
            fs::create_dir_all(files.0.join(folder))?;
        }
        fs::create_dir_all(files.0.join("dev").join(SPARE))?;
        fs::create_dir_all(files.0.join("devices/system"))?;
        for name in COMMON {
            fs::write(files.0.join("dev").join(name), "")?;
        }
        let links = [("ptmx", "pts/ptmx"), ("fd", "/proc/self/fd")];
        let standard = [("stdin", "/proc/self/fd/0"), ("stdout", "/proc/self/fd/1"), ("stderr", "/proc/self/fd/2")];
        for (name, target) in links.into_iter().chain(standard) {
            symlink(target, files.0.join("dev").join(name))?;
        }
        Ok(files)
    }

    /// Everything that hardware hides behind is replaced as a whole. What is not listed here does not exist for the
    /// program: serial ports, USB devices, HID, disks. `ports` are the names that terminals have by now, with none for those
    /// that are spare.
    pub fn furnish<'a>(
        &self,
        jail: &mut linux::Jail,
        ports: impl Iterator<Item = (Option<&'a str>, &'a Terminal)>,
    ) -> io::Result<()> {
        let dev = self.0.join("dev");
        for (name, terminal) in ports {
            let place = name.map_or_else(|| self.spare(&terminal.path), |name| dev.join(name));
            jail.replace(&place, &terminal.path)?;
        }
        for name in COMMON.into_iter().chain(["shm"]) {
            let real = Path::new("/dev").join(name);
            if real.exists() {
                jail.replace(&dev.join(name), &real)?;
            }
        }
        jail.add_terminals(&dev.join("pts"))?;
        jail.replace(Path::new("/dev"), &dev)?;
        // the number of processors and the like
        jail.replace(&self.0.join("devices/system"), Path::new("/sys/devices/system"))?;
        for folder in ["devices", "bus/usb", "class/tty"] {
            let real = Path::new("/sys").join(folder);
            if real.exists() {
                jail.replace(&real, &self.0.join(folder))?;
            }
        }
        Ok(())
    }

    // ---- USB devices, as in `Documentation/ABI/testing/sysfs-bus-usb` ----------------------------------------------
    /// The file that programs open to use a device.
    pub fn node(&self, address: u8) -> PathBuf {
        self.0.join(format!("dev/bus/usb/001/{address:03}"))
    }
    /// Name of a device by its place on the bus. The first address belongs to the hub in the computer.
    fn place(address: u8) -> String {
        format!("1-{}", address - 1)
    }
    /// Its folder below `/sys`.
    fn device(address: u8) -> String {
        format!("devices/boardsim/usb1/{}", Self::place(address))
    }

    pub fn add_device(&self, address: u8, device: &Description) -> io::Result<()> {
        let folder = self.0.join(Self::device(address));
        fs::create_dir_all(&folder)?;
        let put = |name: &str, text: String| fs::write(folder.join(name), text + "\n");
        put("busnum", "1".into())?;
        put("devnum", address.to_string())?;
        put("devpath", (address - 1).to_string())?;
        put("speed", if device.is_high_speed() { "480" } else { "12" }.into())?;
        put("version", " 2.00".into())?;
        put("idVendor", format!("{:04x}", device.vendor))?;
        put("idProduct", format!("{:04x}", device.product))?;
        put("bcdDevice", format!("{:04x}", device.release))?;
        for (name, value) in ["bDeviceClass", "bDeviceSubClass", "bDeviceProtocol"].into_iter().zip(device.class) {
            put(name, format!("{value:02x}"))?;
        }
        put("bNumConfigurations", device.configurations.to_string())?;
        put("bConfigurationValue", device.active.to_string())?;
        put("bMaxPacketSize0", device.device.get(7).copied().unwrap_or(64).to_string())?;
        let mut numbers: Vec<u8> = device.interfaces.iter().map(|interface| interface.number).collect();
        numbers.dedup();
        put("bNumInterfaces", format!("{:2}", numbers.len()))?;
        for (name, text) in [("manufacturer", &device.manufacturer), ("product", &device.name), ("serial", &device.serial)] {
            if !text.is_empty() {
                put(name, text.clone())?;
            }
        }
        let descriptors = [&device.device[..], &device.configuration].concat();
        fs::write(folder.join("descriptors"), &descriptors)?;
        fs::write(self.node(address), &descriptors)?;
        let mut event = String::new();
        let minor = u32::from(address) - 1;
        let [class, subclass, protocol] = device.class;
        let _ = write!(event, "MAJOR=189\nMINOR={minor}\nDEVNAME=bus/usb/001/{address:03}\nDEVTYPE=usb_device\nDRIVER=usb");
        let _ = write!(event, "\nPRODUCT={:x}/{:x}/{:x}", device.vendor, device.product, device.release);
        let _ = write!(event, "\nTYPE={class}/{subclass}/{protocol}\nBUSNUM=001\nDEVNUM={address:03}");
        put("uevent", event)?;
        put("dev", format!("189:{minor}"))?;
        symlink("/sys/bus/usb", folder.join("subsystem"))?;
        for interface in device.interfaces.iter().filter(|interface| interface.alternate == 0) {
            let folder = self.0.join(Self::interface(address, device.active, interface.number));
            fs::create_dir_all(&folder)?;
            let put = |name: &str, text: String| fs::write(folder.join(name), text + "\n");
            put("bInterfaceNumber", format!("{:02x}", interface.number))?;
            put("bNumEndpoints", format!("{:02x}", interface.endpoints.len()))?;
            let names = ["bInterfaceClass", "bInterfaceSubClass", "bInterfaceProtocol"];
            for (name, value) in names.into_iter().zip(interface.class) {
                put(name, format!("{value:02x}"))?;
            }
            put("uevent", "DEVTYPE=usb_interface".into())?;
            symlink("/sys/bus/usb", folder.join("subsystem"))?;
        }
        let link = self.0.join("bus/usb/devices").join(Self::place(address));
        symlink(format!("../../../{}", Self::device(address)), link)
    }
    fn interface(address: u8, configuration: u8, number: u8) -> String {
        format!("{}/{}:{configuration}.{number}", Self::device(address), Self::place(address))
    }
    pub fn remove_device(&self, address: u8) {
        // what is gone already need not be removed
        let _ = fs::remove_file(self.0.join("bus/usb/devices").join(Self::place(address)));
        let _ = fs::remove_file(self.node(address));
        let _ = fs::remove_dir_all(self.0.join(Self::device(address)));
    }

    // ---- serial ports --------------------------------------------------------------------------------------------------
    /// `owner`: address, configuration and interface of the USB device it belongs to, if there is one.
    pub fn add_port(&self, name: &str, terminal: &Path, owner: Option<(u8, u8, u8)>) -> io::Result<()> {
        fs::rename(self.spare(terminal), self.0.join("dev").join(name))?;
        // the drivers of chips with a port of their own make a device for it, that of the standard class does not
        let of_its_own = !name.starts_with("ttyACM");
        let parent = match owner {
            Some((address, configuration, interface)) => Self::interface(address, configuration, interface),
            None => "devices/boardsim/ports".to_owned(),
        };
        let parent = if of_its_own { format!("{parent}/{name}") } else { parent };
        let folder = format!("{parent}/tty/{name}");
        fs::create_dir_all(self.0.join(&folder))?;
        if of_its_own {
            symlink("/sys/bus/usb-serial", self.0.join(&parent).join("subsystem"))?;
        }
        let minor: u32 = name.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0);
        let major = if of_its_own { 188 } else { 166 };
        fs::write(self.0.join(&folder).join("dev"), format!("{major}:{minor}\n"))?;
        fs::write(self.0.join(&folder).join("uevent"), format!("MAJOR={major}\nMINOR={minor}\nDEVNAME={name}\n"))?;
        symlink("/sys/class/tty", self.0.join(&folder).join("subsystem"))?;
        if owner.is_some() {
            symlink("../..", self.0.join(&folder).join("device"))?;
        }
        symlink(format!("../../{folder}"), self.0.join("class/tty").join(name))
    }
    /// The place for the device file of a terminal that may become a port.
    pub fn add_spare(&self, terminal: &Terminal) -> io::Result<()> {
        fs::write(self.spare(&terminal.path), "")
    }
    fn spare(&self, terminal: &Path) -> PathBuf {
        self.0.join("dev").join(SPARE).join(terminal.file_name().unwrap_or_default())
    }
    /// `again`: the terminal can serve another port.
    pub fn remove_port(&self, name: &str, terminal: &Path, again: bool) {
        let port = self.0.join("dev").join(name);
        // what is gone already need not be removed
        let _ = if again { fs::rename(port, self.spare(terminal)) } else { fs::remove_file(port) };
        let link = self.0.join("class/tty").join(name);
        if let Ok(target) = fs::read_link(&link) {
            let _ = fs::remove_dir_all(self.0.join("class/tty").join(&target));
            if !name.starts_with("ttyACM")
                && let Some(own) = target.ancestors().nth(2)
            {
                let _ = fs::remove_dir_all(self.0.join("class/tty").join(own));
            }
        }
        let _ = fs::remove_file(link);
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
