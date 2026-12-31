//! Instruments on USB (Universal Serial Bus) by USBTMC (USB Test and Measurement Class), through the Linux `usbtmc`
//! driver: each has a `/dev/usbtmcN` file, where one write is one message to the instrument and a read takes its answer.
//! The driver gives up on a silent instrument after its own five seconds.

use std::fs::{self, OpenOptions};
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

/// Asks `command` of the instrument behind the file at `path`.
pub fn ask(path: &Path, command: &str) -> Result<String, String> {
    let mut line = OpenOptions::new().read(true).write(true).open(path).map_err(|error| match error.kind() {
        ErrorKind::PermissionDenied => format!("no right to open {}: run install.sh, then plug the instrument in again", path.display()),
        _ => format!("{}: {error}", path.display()),
    })?;
    converse(&mut line, command)
}

/// One question over an open instrument file.
fn converse(line: &mut (impl Read + Write), command: &str) -> Result<String, String> {
    // one write, the whole message: the driver ends the message where the write ends
    line.write_all(format!("{command}\n").as_bytes()).map_err(|error| format!("the instrument did not take the question: {error}"))?;
    crate::instruments::read_answer(line)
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
        assert_eq!(super::converse(&mut instrument, "*IDN?").as_deref(), Ok("Agilent Technologies,33220A,MY1,2.02"));
        assert_eq!(instrument.written, [b"*IDN?\n".to_vec()]);
        assert_eq!(instrument.pieces.len(), 1);
    }

    #[test]
    fn a_long_answer_that_comes_in_one_read_is_taken_whole() {
        // the driver drops what does not fit in the buffer of a read, so the buffer holds the longest answer
        let long: &'static [u8] = Box::leak([vec![b'7'; 65_000], b"\n".to_vec()].concat().into_boxed_slice());
        let mut instrument = StandIn { pieces: vec![long], ..StandIn::default() };
        assert_eq!(super::converse(&mut instrument, "CURVE?").map(|answer| answer.len()), Ok(65_000));
    }

    #[test]
    fn a_silent_instrument_is_an_error_and_an_answer_with_no_line_end_is_kept() {
        assert_eq!(super::converse(&mut StandIn::default(), "*IDN?"), Err("no answer".to_owned()));
        assert_eq!(super::converse(&mut StandIn { pieces: vec![b"1"], ..StandIn::default() }, "*OPC?").as_deref(), Ok("1"));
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
