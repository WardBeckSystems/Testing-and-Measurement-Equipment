//! Instruments on USB (Universal Serial Bus) by USBTMC (USB Test and Measurement Class), through the Linux `usbtmc`
//! driver: each has a `/dev/usbtmcN` file, where one write is one message to the instrument and a read takes its answer.
//! The driver gives up on a silent instrument after its own five seconds.
//!
//! Where an answer ends: at its line end, or where the driver says the instrument ended its message (the end-of-message
//! mark of USBTMC). Why the second rule: an answer with no line end (a block of data) would else be read once more, and
//! that read is a new request to the instrument, which waits out the five seconds. A driver that cannot say (Linux
//! before 4.20) leaves the first rule alone.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

/// The `/dev/usbtmcN` file of the USB device at `port` (its name under `/sys/bus/usb/devices`), if the driver holds it.
pub fn node(port: &str) -> Option<PathBuf> {
    node_in(Path::new("/sys/bus/usb/devices"), port)
}

fn node_in(devices: &Path, port: &str) -> Option<PathBuf> {
    // the driver's file stands below the device's interface: <port>:<configuration>.<number>/usbmisc/usbtmcN
    let interface = format!("{port}:");
    fs::read_dir(devices)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&interface))
        .flat_map(|entry| fs::read_dir(entry.path().join("usbmisc")).into_iter().flatten().flatten())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with("usbtmc"))
        .map(|name| Path::new("/dev").join(name))
}

/// Which device is at the USB port `port`: `<maker number>:<product number>:<serial number>` as the bus gives them; none
/// when the port is empty.
pub fn plugged(port: &str) -> Option<String> {
    plugged_in(Path::new("/sys/bus/usb/devices"), port)
}

fn plugged_in(devices: &Path, port: &str) -> Option<String> {
    let read = |name: &str| fs::read_to_string(devices.join(port).join(name)).map(|text| text.trim().to_owned());
    // a device with no serial number of its own is told apart by maker and product only
    Some(format!("{}:{}:{}", read("idVendor").ok()?, read("idProduct").ok()?, read("serial").unwrap_or_default()))
}

/// The driver's request for the attributes of the message it read last: `_IOR(91, 24, __u8)` in `linux/usb/tmc.h`.
#[cfg(target_os = "linux")]
const MESSAGE_ATTRIBUTES: std::ffi::c_ulong = 0x8001_5B18;
/// The attribute that says the instrument ended its message with that read.
const MESSAGE_ENDED: u8 = 1;

#[cfg(target_os = "linux")]
extern "C" {
    fn ioctl(descriptor: std::ffi::c_int, request: std::ffi::c_ulong, ...) -> std::ffi::c_int;
}

/// The attributes of the message the driver read last from `file`; none when it cannot say (an older driver, or a
/// file that is no instrument's).
#[cfg(target_os = "linux")]
fn message_attributes(file: &File) -> Option<u8> {
    use std::os::fd::AsRawFd;
    let mut attributes: u8 = 0;
    // SAFETY: the request writes one byte to the address it is given, and `attributes` is one byte that lives past the call.
    let result = unsafe { ioctl(file.as_raw_fd(), MESSAGE_ATTRIBUTES, &mut attributes as *mut u8) };
    (result == 0).then_some(attributes)
}

#[cfg(not(target_os = "linux"))]
fn message_attributes(_file: &File) -> Option<u8> {
    None
}

/// Tells if `attributes` say that the instrument ended its message.
fn has_ended(attributes: Option<u8>) -> bool {
    attributes.is_some_and(|attributes| attributes & MESSAGE_ENDED != 0)
}

/// Asks `command` of the instrument behind the file at `path`.
pub fn ask(path: &Path, command: &str) -> Result<String, String> {
    let mut line = OpenOptions::new().read(true).write(true).open(path).map_err(|error| match error.kind() {
        ErrorKind::PermissionDenied => format!("no right to open {}: run install.sh, then plug the instrument in again", path.display()),
        _ => format!("{}: {error}", path.display()),
    })?;
    converse(&mut line, command, |file| has_ended(message_attributes(file)))
}

/// One question over an open instrument file; `ended` tells, after a read, if the instrument ended its message there.
fn converse<Line: Read + Write>(line: &mut Line, command: &str, ended: impl Fn(&Line) -> bool) -> Result<String, String> {
    // one write, the whole message: the driver ends the message where the write ends
    line.write_all(format!("{command}\n").as_bytes()).map_err(|error| format!("the instrument did not take the question: {error}"))?;
    crate::instruments::read_answer_until(line, ended)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    /// A stand-in instrument file: it keeps each write apart and hands out its answer a piece at a time, then is silent
    /// as the driver is when its time is over.
    #[derive(Default)]
    struct StandIn {
        written: Vec<Vec<u8>>,
        pieces: Vec<&'static [u8]>,
    }

    impl Read for StandIn {
        fn read(&mut self, piece: &mut [u8]) -> std::io::Result<usize> {
            if self.pieces.is_empty() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            let next = self.pieces.remove(0);
            piece[..next.len()].copy_from_slice(next);
            Ok(next.len())
        }
    }

    impl Write for StandIn {
        fn write(&mut self, piece: &[u8]) -> std::io::Result<usize> {
            self.written.push(piece.to_vec());
            Ok(piece.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_question_is_one_message_and_its_answer_is_read_to_the_line_end() {
        let mut instrument = StandIn { pieces: vec![b"Agilent Technologies,33220A,", b"MY1,2.02\n", b"not to be read"], ..StandIn::default() };
        assert_eq!(super::converse(&mut instrument, "*IDN?", |_| false).as_deref(), Ok("Agilent Technologies,33220A,MY1,2.02"));
        assert_eq!(instrument.written, [b"*IDN?\n".to_vec()]);
        assert_eq!(instrument.pieces.len(), 1);
    }

    #[test]
    fn a_long_answer_that_comes_in_one_read_is_taken_whole() {
        // the driver drops what does not fit in the buffer of a read, so the buffer holds the longest answer
        let long: &'static [u8] = Box::leak([vec![b'7'; 65_000], b"\n".to_vec()].concat().into_boxed_slice());
        let mut instrument = StandIn { pieces: vec![long], ..StandIn::default() };
        assert_eq!(super::converse(&mut instrument, "CURVE?", |_| false).map(|answer| answer.len()), Ok(65_000));
    }

    #[test]
    fn a_silent_instrument_is_an_error_and_an_answer_with_no_line_end_is_kept() {
        assert_eq!(super::converse(&mut StandIn::default(), "*IDN?", |_| false), Err("no answer".to_owned()));
        assert_eq!(super::converse(&mut StandIn { pieces: vec![b"1"], ..StandIn::default() }, "*OPC?", |_| false).as_deref(), Ok("1"));
    }

    #[test]
    fn an_answer_with_no_line_end_stops_at_the_end_of_the_message() {
        // the driver marks the end with the first read: the second piece would be the answer to a new request
        let mut instrument = StandIn { pieces: vec![b"#15ABCDE", b"not to be read"], ..StandIn::default() };
        assert_eq!(super::converse(&mut instrument, "CURVE?", |line| line.pieces.len() == 1).as_deref(), Ok("#15ABCDE"));
        assert_eq!(instrument.pieces.len(), 1);
        assert!(super::has_ended(Some(1)) && super::has_ended(Some(3)));
        assert!(!super::has_ended(Some(0)) && !super::has_ended(Some(2)) && !super::has_ended(None));
    }

    #[test]
    fn a_file_that_is_no_instruments_cannot_say_where_a_message_ended() {
        let path = std::env::temp_dir().join(format!("test-equipment-host-plain-{}", std::process::id()));
        std::fs::write(&path, "1\n").expect("a file");
        assert_eq!(super::message_attributes(&std::fs::File::open(&path).expect("opened")), None);
        std::fs::remove_file(path).expect("removed");
    }

    #[test]
    fn the_device_at_a_port_is_known_by_maker_product_and_serial_number() {
        let devices = std::env::temp_dir().join(format!("test-equipment-host-plugged-{}", std::process::id()));
        for (port, serial) in [("1-2", Some("MY1\n")), ("1-3", None)] {
            std::fs::create_dir_all(devices.join(port)).expect("a folder");
            std::fs::write(devices.join(port).join("idVendor"), "0957\n").expect("written");
            std::fs::write(devices.join(port).join("idProduct"), "1507\n").expect("written");
            if let Some(serial) = serial {
                std::fs::write(devices.join(port).join("serial"), serial).expect("written");
            }
        }
        assert_eq!(super::plugged_in(&devices, "1-2").as_deref(), Some("0957:1507:MY1"));
        assert_eq!(super::plugged_in(&devices, "1-3").as_deref(), Some("0957:1507:"));
        assert_eq!(super::plugged_in(&devices, "1-4"), None);
        std::fs::remove_dir_all(devices).expect("removed");
    }

    #[test]
    fn a_missing_file_is_named_in_the_error() {
        let error = super::ask(std::path::Path::new("/dev/usbtmc-not-there"), "*IDN?").expect_err("no such file");
        assert!(error.starts_with("/dev/usbtmc-not-there: "), "{error}");
    }

    #[test]
    fn the_file_is_found_below_the_interface_of_its_own_device() {
        let devices = std::env::temp_dir().join(format!("test-equipment-host-usbtmc-{}", std::process::id()));
        for folder in ["1-2", "1-2:1.0/usbmisc/usbtmc3", "1-20:1.0/usbmisc/usbtmc4", "1-3:1.0/usbmisc/hiddev0"] {
            std::fs::create_dir_all(devices.join(folder)).expect("a folder");
        }
        assert_eq!(super::node_in(&devices, "1-2"), Some("/dev/usbtmc3".into()));
        assert_eq!(super::node_in(&devices, "1-3"), None);
        assert_eq!(super::node_in(&devices, "1-4"), None);
        std::fs::remove_dir_all(devices).expect("removed");
    }
}
