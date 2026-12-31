//! Instruments on a GPIB (General Purpose Interface Bus) board of this computer, through the linux-gpib library, which
//! `install.sh` installs. The library is opened when it is first needed, so the host runs without it. An instrument is
//! named `gpib:<board>:<primary address>`, as in `gpib:0:22`.

use std::ffi::{c_char, c_int, c_long, c_void, CStr};
use std::fmt;
#[cfg(not(test))]
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// The most boards linux-gpib numbers, and the highest primary address an instrument takes.
const MOST_BOARDS: u8 = 16;
const HIGHEST_PRIMARY: u8 = 30;
/// The library's numbers for: no secondary address, the END line with the last byte.
const NO_SECONDARY: c_int = 0;
const SEND_END: c_int = 1;
/// The status bits of a call: the last byte of a message has come; the time limit passed; the call failed.
const STATUS_END: c_int = 1 << 13;
const STATUS_TIMED_OUT: c_int = 1 << 14;
const STATUS_ERROR: c_int = 1 << 15;
/// The most an answer may be, in bytes.
const LARGEST_ANSWER: usize = 65536;

/// Where one instrument stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Address {
    pub board: u8,
    pub primary: u8,
}

impl Address {
    /// The address `text` names, written `gpib:<board>:<primary>`.
    pub fn parse(text: &str) -> Result<Address, String> {
        let wrong = || format!("write a GPIB address as gpib:0:22 (board 0 to {}, primary address 0 to {HIGHEST_PRIMARY})", MOST_BOARDS - 1);
        let (board, primary) = text.trim().strip_prefix("gpib:").and_then(|rest| rest.split_once(':')).ok_or_else(wrong)?;
        let board = board.parse().ok().filter(|board| *board < MOST_BOARDS).ok_or_else(wrong)?;
        let primary = primary.parse().ok().filter(|primary| *primary <= HIGHEST_PRIMARY).ok_or_else(wrong)?;
        Ok(Address { board, primary })
    }
}

impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "gpib:{}:{}", self.board, self.primary)
    }
}

/// The library's number for the shortest of its time limits (3, 10, 30 or 100 seconds) that covers `milliseconds`.
fn time_limit(milliseconds: u64) -> c_int {
    match milliseconds {
        0..=3_000 => 12,
        3_001..=10_000 => 13,
        10_001..=30_000 => 14,
        _ => 15,
    }
}

/// What a conversation needs of the bus.
trait Bus {
    /// Gives a descriptor for the instrument at `address`, whose calls each get the time limit numbered `limit`.
    fn open(&self, address: Address, limit: c_int) -> Result<c_int, String>;
    fn write(&self, descriptor: c_int, message: &[u8]) -> Result<(), String>;
    /// Reads into `piece`: how many bytes came, and whether they end the message, or why the read failed.
    fn read(&self, descriptor: c_int, piece: &mut [u8]) -> (usize, Result<bool, String>);
    /// Gives the instrument back to its front panel and lets the descriptor go.
    fn close(&self, descriptor: c_int);
}

/// The calls of the linux-gpib library, as its header `gpib/ib.h` declares them.
struct Library {
    ibdev: unsafe extern "C" fn(c_int, c_int, c_int, c_int, c_int, c_int) -> c_int,
    ibwrt: unsafe extern "C" fn(c_int, *const c_void, c_long) -> c_int,
    ibrd: unsafe extern "C" fn(c_int, *mut c_void, c_long) -> c_int,
    ibloc: unsafe extern "C" fn(c_int) -> c_int,
    ibonl: unsafe extern "C" fn(c_int, c_int) -> c_int,
    thread_status: unsafe extern "C" fn() -> c_int,
    thread_error: unsafe extern "C" fn() -> c_int,
    thread_count: unsafe extern "C" fn() -> c_long,
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    /// Keeps the functions above loaded.
    _loaded: libloading::Library,
}

impl Library {
    fn load() -> Result<Library, String> {
        let missing = |error: libloading::Error| format!("the GPIB library libgpib.so.0 cannot be used ({error}): run install.sh");
        // SAFETY: the library of the linux-gpib release `install.sh` installs, each function typed as its header declares it
        unsafe {
            let loaded = libloading::Library::new("libgpib.so.0").map_err(missing)?;
            Ok(Library {
                ibdev: *loaded.get(b"ibdev\0").map_err(missing)?,
                ibwrt: *loaded.get(b"ibwrt\0").map_err(missing)?,
                ibrd: *loaded.get(b"ibrd\0").map_err(missing)?,
                ibloc: *loaded.get(b"ibloc\0").map_err(missing)?,
                ibonl: *loaded.get(b"ibonl\0").map_err(missing)?,
                thread_status: *loaded.get(b"ThreadIbsta\0").map_err(missing)?,
                thread_error: *loaded.get(b"ThreadIberr\0").map_err(missing)?,
                thread_count: *loaded.get(b"ThreadIbcntl\0").map_err(missing)?,
                error_string: *loaded.get(b"gpib_error_string\0").map_err(missing)?,
                _loaded: loaded,
            })
        }
    }

    /// What the library says went wrong with this thread's last call.
    fn failure(&self) -> String {
        // SAFETY: both only read; the text is one of the library's fixed strings
        unsafe {
            let text = (self.error_string)((self.thread_error)());
            if text.is_null() { "unknown error".to_owned() } else { CStr::from_ptr(text).to_string_lossy().into_owned() }
        }
    }
}

impl Bus for Library {
    fn open(&self, address: Address, limit: c_int) -> Result<c_int, String> {
        // SAFETY: numbers only
        let descriptor = unsafe { (self.ibdev)(address.board.into(), address.primary.into(), NO_SECONDARY, limit, SEND_END, 0) };
        if descriptor < 0 {
            return Err(format!("no link to {address} ({}): is the board set up, and are you in the group gpib?", self.failure()));
        }
        Ok(descriptor)
    }

    fn write(&self, descriptor: c_int, message: &[u8]) -> Result<(), String> {
        // SAFETY: the pointer and the length are those of `message`, which the call only reads
        let status = unsafe { (self.ibwrt)(descriptor, message.as_ptr().cast(), message.len() as c_long) };
        if status & STATUS_ERROR != 0 {
            return Err(format!("the instrument did not take the question ({}): is it on, and the board set up with sudo gpib_config?", self.failure()));
        }
        Ok(())
    }

    fn read(&self, descriptor: c_int, piece: &mut [u8]) -> (usize, Result<bool, String>) {
        // SAFETY: the library writes at most `piece.len()` bytes to `piece`
        let status = unsafe { (self.ibrd)(descriptor, piece.as_mut_ptr().cast(), piece.len() as c_long) };
        // SAFETY: only reads this thread's state
        let status_now = unsafe { (self.thread_status)() };
        // SAFETY: only reads this thread's state
        let count = usize::try_from(unsafe { (self.thread_count)() }).unwrap_or(0).min(piece.len());
        if (status | status_now) & STATUS_ERROR != 0 {
            // after the time limit the count is still of the bytes that came; after other errors it may be an error number
            let came = if (status | status_now) & STATUS_TIMED_OUT != 0 { count } else { 0 };
            return (came, Err(format!("the instrument did not answer ({})", self.failure())));
        }
        (count, Ok(status & STATUS_END != 0))
    }

    fn close(&self, descriptor: c_int) {
        // SAFETY: the descriptor `open` gave, not used after
        unsafe {
            (self.ibloc)(descriptor);
            (self.ibonl)(descriptor, 0);
        }
    }
}

/// One question and its answer, each call given at least `milliseconds`.
fn converse(bus: &impl Bus, address: Address, command: &str, milliseconds: u64) -> Result<String, String> {
    let descriptor = bus.open(address, time_limit(milliseconds))?;
    let answer = bus.write(descriptor, format!("{command}\n").as_bytes()).and_then(|()| {
        let mut answer = Vec::new();
        let mut piece = vec![0u8; LARGEST_ANSWER];
        loop {
            let (count, ended) = bus.read(descriptor, &mut piece);
            answer.extend_from_slice(&piece[..count]);
            match ended {
                // some older instruments end with a line feed and no END line: the whole line has come
                Err(_) if answer.ends_with(b"\n") => break,
                Err(error) => return Err(error),
                Ok(ended) if ended || count == 0 => break,
                Ok(_) if answer.len() >= LARGEST_ANSWER => return Err(crate::instruments::TOO_LONG.to_owned()),
                Ok(_) => {}
            }
        }
        Ok(String::from_utf8_lossy(&answer).trim().to_owned())
    });
    bus.close(descriptor);
    answer.and_then(|answer| if answer.is_empty() { Err("no answer".to_owned()) } else { Ok(answer) })
}

#[cfg(test)]
use crate::gpib_route_tests::devices;

/// The folder of the boards' files.
#[cfg(not(test))]
fn devices() -> PathBuf {
    PathBuf::from("/dev")
}

/// Asks `command` of the instrument at `address`, one question at a time on the computer's boards, each call given at
/// least `milliseconds`.
pub fn ask(address: Address, command: &str, milliseconds: u64) -> Result<String, String> {
    static TURN: Mutex<()> = Mutex::new(());
    // kept once it loads; a library installed while the host runs is found at the next question
    static LIBRARY: OnceLock<Library> = OnceLock::new();
    let _turn = TURN.lock().map_err(|_| "the bus is not free")?;
    let library = match LIBRARY.get() {
        Some(library) => library,
        None => {
            let loaded = Library::load()?;
            LIBRARY.get_or_init(|| loaded)
        }
    };
    // the kernel makes all sixteen files when its GPIB module loads, so a file does not show that a board is set up
    let board = devices().join(format!("gpib{}", address.board));
    if !board.exists() {
        return Err(format!("{} is not there: run install.sh if the GPIB kernel modules are not installed, set the board in /etc/gpib.conf, then sudo gpib_config", board.display()));
    }
    converse(library, address, command, milliseconds)
}

#[cfg(test)]
mod tests {
    use super::{Address, Bus, Library};
    use std::cell::RefCell;
    use std::ffi::c_int;

    /// A simulated bus with one instrument: it keeps what it is asked to do, and hands out its answer a piece at a time.
    struct Simulated {
        primary: u8,
        heard: RefCell<Vec<String>>,
        pieces: RefCell<Vec<&'static [u8]>>,
        limit: RefCell<c_int>,
    }

    impl Simulated {
        fn new(pieces: &[&'static [u8]]) -> Simulated {
            Simulated { primary: 22, heard: RefCell::default(), pieces: RefCell::new(pieces.to_vec()), limit: RefCell::default() }
        }
    }

    impl Bus for Simulated {
        fn open(&self, address: Address, limit: c_int) -> Result<c_int, String> {
            *self.limit.borrow_mut() = limit;
            self.heard.borrow_mut().push(format!("open {address}"));
            Ok(7)
        }
        fn write(&self, _descriptor: c_int, message: &[u8]) -> Result<(), String> {
            self.heard.borrow_mut().push(format!("write {}", String::from_utf8_lossy(message)));
            if self.heard.borrow()[0] == format!("open gpib:0:{}", self.primary) { Ok(()) } else { Err("no listeners".to_owned()) }
        }
        fn read(&self, _descriptor: c_int, piece: &mut [u8]) -> (usize, Result<bool, String>) {
            let mut pieces = self.pieces.borrow_mut();
            if pieces.is_empty() {
                return (0, Err("time limit".to_owned()));
            }
            let next = pieces.remove(0);
            piece[..next.len()].copy_from_slice(next);
            // a last piece that ends in `;` stands for one with the END line; without it, none is flagged
            (next.len(), Ok(pieces.is_empty() && next.ends_with(b";")))
        }
        fn close(&self, _descriptor: c_int) {
            self.heard.borrow_mut().push("close".to_owned());
        }
    }

    const INSTRUMENT: Address = Address { board: 0, primary: 22 };

    #[test]
    fn a_simulated_instrument_answers_and_is_given_back() {
        let bus = Simulated::new(&[b"HEWLETT-PACKARD,3235A,", b"0,1;"]);
        assert_eq!(super::converse(&bus, INSTRUMENT, "*IDN?", 3000).as_deref(), Ok("HEWLETT-PACKARD,3235A,0,1;"));
        assert_eq!(*bus.heard.borrow(), ["open gpib:0:22", "write *IDN?\n", "close"]);
    }

    #[test]
    fn a_silent_or_absent_instrument_is_an_error_and_is_still_given_back() {
        let silent = Simulated::new(&[]);
        assert_eq!(super::converse(&silent, INSTRUMENT, "*IDN?", 3000), Err("time limit".to_owned()));
        assert_eq!(silent.heard.borrow().last().map(String::as_str), Some("close"));
        let absent = Simulated::new(&[]);
        assert_eq!(super::converse(&absent, Address { board: 0, primary: 5 }, "*IDN?", 3000), Err("no listeners".to_owned()));
        assert_eq!(absent.heard.borrow().last().map(String::as_str), Some("close"));
    }

    #[test]
    fn a_line_without_the_end_line_is_an_answer_and_half_a_line_is_not() {
        let whole = Simulated::new(&[b"3235A\n"]);
        assert_eq!(super::converse(&whole, INSTRUMENT, "ID?", 3000).as_deref(), Ok("3235A"));
        let half = Simulated::new(&[b"32"]);
        assert_eq!(super::converse(&half, INSTRUMENT, "ID?", 3000), Err("time limit".to_owned()));
    }

    #[test]
    fn a_longer_question_gets_a_longer_time_limit() {
        for (milliseconds, limit) in [(3000, 12), (3250, 13), (8250, 13), (10_250, 14), (30_250, 15)] {
            let bus = Simulated::new(&[b"1;"]);
            assert!(super::converse(&bus, INSTRUMENT, "*IDN?", milliseconds).is_ok());
            assert_eq!(*bus.limit.borrow(), limit, "{milliseconds}");
        }
    }

    #[test]
    fn an_address_is_a_board_and_a_primary_address() {
        assert_eq!(Address::parse(" gpib:0:22 "), Ok(INSTRUMENT));
        assert_eq!(Address::parse("gpib:15:30").map(|address| address.to_string()), Ok("gpib:15:30".to_owned()));
        for wrong in ["gpib:16:1", "gpib:0:31", "gpib:0", "gpib:0:22:1", "gpib::22", "0:22"] {
            assert!(Address::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_board_that_is_not_there_is_named_in_the_error() {
        // with the kernel's GPIB module loaded the file is there with no board behind it
        if std::path::Path::new("/dev/gpib15").exists() {
            return;
        }
        let error = super::ask(Address { board: 15, primary: 22 }, "*IDN?", 3000).expect_err("no board 15");
        let wanted = if Library::load().is_ok() { "/dev/gpib15 is not there" } else { "the GPIB library libgpib.so.0 cannot be used" };
        assert!(error.starts_with(wanted), "{error}");
    }

    /// With linux-gpib installed this finds every function by its name and calls it for a board that is not there; with
    /// none it says how to get it.
    #[test]
    fn the_library_loads_or_says_how_to_get_it() {
        match Library::load() {
            Ok(library) => {
                if !std::path::Path::new("/dev/gpib15").exists() {
                    let asked = super::converse(&library, Address { board: 15, primary: 22 }, "*IDN?", 3000);
                    println!("linux-gpib installed: {asked:?}");
                    assert!(asked.is_err());
                }
            }
            Err(error) => assert!(error.contains("install.sh"), "{error}"),
        }
    }
}
