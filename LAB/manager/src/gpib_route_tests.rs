//! The GPIB (General Purpose Interface Bus) requests of the API (Application Programming Interface) from the socket down
//! to the calls of the GPIB library, against a stand-in library (`stand-in/gpib.c`).
//!
//! Why in a process of its own: the library is found by its name through `LD_LIBRARY_PATH`, and the host keeps its files
//! below `HOME`; both are read from the environment, which the other tests of this program share.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Names the scratch folder of the test process; set only by [`the_gpib_requests_reach_a_stand_in_library`].
const FOLDER: &str = "TEST_EQUIPMENT_STAND_IN";
const INSTRUMENT: &str = "address-gpib-0-22";

/// The folder of the device files: the scratch one in the process that has the stand-in library.
pub fn devices() -> PathBuf {
    std::env::var_os(FOLDER).map_or_else(|| PathBuf::from("/dev"), |folder| Path::new(&folder).join("devices"))
}

#[test]
fn the_gpib_requests_reach_a_stand_in_library() {
    let folder = std::env::temp_dir().join(format!("test-equipment-host-gpib-{}", std::process::id()));
    let commands = folder.join("home/.config/test-equipment-host/visa/Generator/STANDIN");
    for made in [&commands, &folder.join("devices"), &folder.join("library")] {
        std::fs::create_dir_all(made).expect("a folder");
    }
    std::fs::write(folder.join("devices/gpib0"), "").expect("a file for the board");
    let table = json!({ "endpoints": { "nab": { "Status": { "scpi": "*STB?;*ESE?" }, "Error": { "scpi": "SYST:ERR?" } } } });
    std::fs::write(commands.join("STANDIN.api.json"), table.to_string()).expect("a command file");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("stand-in/gpib.c");
    // `cc` also links this test, so it is there
    let made = Command::new("cc").args(["-shared", "-fPIC", "-Wall", "-Werror", "-o"]).arg(folder.join("library/libgpib.so.0")).arg(source).status();
    assert!(made.expect("cc").success(), "the stand-in library does not compile");

    let output = Command::new(std::env::current_exe().expect("this test program"))
        .args(["--exact", "gpib_route_tests::in_its_own_process", "--ignored", "--nocapture"])
        .env(FOLDER, &folder)
        .env("HOME", folder.join("home"))
        .env("LD_LIBRARY_PATH", folder.join("library"))
        .env("STAND_IN_GPIB_RECORD", folder.join("record"))
        .env_remove("TEST_EQUIPMENT_COMMANDS")
        .output()
        .expect("the test process");
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success() && said.contains("1 passed"), "{said}");
    std::fs::remove_dir_all(folder).expect("removed");
}

/// Sends one request to the host at `address`, and gives the status and the body of its answer.
fn ask(address: SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(20))).expect("a time limit");
    let (guard, length) = (super::GUARD, body.len());
    write!(stream, "{method} /api/lab/instruments{path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{guard}: 1\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}").expect("sent");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("answered");
    let (head, body) = answer.split_once("\r\n\r\n").expect("a head and a body");
    let status = head.split(' ').nth(1).and_then(|status| status.parse().ok()).expect("a status");
    // a long body comes in pieces with their lengths between them; those lines are not part of the answer
    let whole = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") { joined(body) } else { body.to_owned() };
    (status, serde_json::from_str(&whole).expect("a JSON body"))
}

/// The body whose pieces each come after a line with their length, in hexadecimal digits.
fn joined(mut pieces: &str) -> String {
    let mut whole = String::new();
    while let Some((length, rest)) = pieces.split_once("\r\n") {
        let length = usize::from_str_radix(length, 16).expect("a length");
        if length == 0 {
            break;
        }
        whole.push_str(&rest[..length]);
        pieces = rest[length..].trim_start_matches("\r\n");
    }
    whole
}

#[test]
#[ignore = "run by the_gpib_requests_reach_a_stand_in_library, which makes the stand-in library"]
fn in_its_own_process() {
    let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) else { return };
    // SAFETY: loading runs no code of this library; the symbol is only looked for
    let stand_in = unsafe { libloading::Library::new("libgpib.so.0").is_ok_and(|library| library.get::<unsafe extern "C" fn() -> i32>(b"stand_in_for_tests\0").is_ok()) };
    assert!(stand_in, "this must never speak to a real bus");
    let server = tiny_http::Server::http(("127.0.0.1", 0)).expect("a free port");
    let host = server.server_addr().to_ip().expect("an address");
    std::thread::spawn(move || super::listen(&server));
    let record = folder.join("record");
    let calls = || {
        let calls = std::fs::read_to_string(&record).unwrap_or_default();
        let _ = std::fs::remove_file(&record);
        calls.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    let query = |command: &str| ask(host, "POST", &format!("/{INSTRUMENT}/query"), command);

    // the address is set: the instrument is asked who it is, and is kept in the scratch home
    let (status, listed) = ask(host, "POST", "/address", " gpib:0:22 ");
    assert_eq!((status, listed["id"].as_str(), listed["model"].as_str(), listed.get("error")), (200, Some(INSTRUMENT), Some("STANDIN"), None), "{listed}");
    assert_eq!(calls(), ["ibdev 0 22 0 12 1 0", "ibwrt 7 *IDN?", "ibloc", "ibonl 7 0"]);
    let kept = |name: &str| std::fs::read_to_string(folder.join("home").join(name)).unwrap_or_default();
    assert_eq!(kept(".config/test-equipment-host/addresses").trim(), "gpib:0:22");
    assert!(kept(".cache/test-equipment-host/instruments.json").contains("STANDIN"));

    questions(&query);
    let _ = calls();
    a_place_without_an_instrument(host);
    let _ = calls();
    groups_and_snapshot(host);
    assert!(calls().iter().all(|call| !call.contains("ERR?")), "a snapshot must not empty the error queue");

    // questions sent together take their turn on the bus
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| assert_eq!(query("*STB?"), (200, json!({ "answer": "16" }))));
        }
    });
    let together = calls();
    assert_eq!(together.iter().filter(|call| call.starts_with("ibdev")).count(), 6);
    assert!(!together.contains(&"OVERLAP".to_owned()), "{together:?}");

    // what a scan does with an address set by hand; the scan itself would search this computer's network and lines
    let addresses = crate::addresses::read(&crate::addresses::file());
    let answers = crate::instruments::on_addresses(addresses);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].1.as_deref(), Ok("HEWLETT-PACKARD,STANDIN,0,1"));

    assert_eq!(ask(host, "POST", &format!("/{INSTRUMENT}/forget"), "").0, 200);
    assert_eq!(kept(".config/test-equipment-host/addresses").trim(), "");
    assert_eq!(ask(host, "GET", "", "").1["instruments"], json!([]));
}

/// The kinds of answer the library gives, and what the host makes of each.
fn questions(query: &impl Fn(&str) -> (u16, Value)) {
    assert_eq!(query("*STB?"), (200, json!({ "answer": "16" })));
    // some older instruments end with a line feed only: the read runs out of time with the whole line in it
    assert_eq!(query("NOEND?"), (200, json!({ "answer": "3235A" })));
    for silent in ["SILENT?", "HALF?"] {
        assert_eq!(query(silent), (400, json!({ "error": "the instrument did not answer (stand-in: time limit)" })), "{silent}");
    }
    for empty in ["EMPTY?", "NOTHING?"] {
        assert_eq!(query(empty), (400, json!({ "error": "no answer" })), "{empty}");
    }
    let (status, full) = query("SIZE? 65536");
    assert_eq!((status, full["answer"].as_str().map(str::len)), (200, Some(65536)));
    assert_eq!(query("SIZE? 65537"), (400, json!({ "error": crate::instruments::TOO_LONG })));
    assert_eq!(query("*RST").0, 400);
}

fn a_place_without_an_instrument(host: SocketAddr) {
    let (status, absent) = ask(host, "POST", "/address", "gpib:0:5");
    assert_eq!(status, 200);
    assert!(absent["error"].as_str().is_some_and(|error| error.contains("did not take the question (stand-in: no listener)")), "{absent}");
    assert_eq!(ask(host, "POST", "/address-gpib-0-5/forget", "").0, 200);
    let (status, no_board) = ask(host, "POST", "/address", "gpib:1:22");
    assert_eq!(status, 200);
    assert!(no_board["error"].as_str().is_some_and(|error| error.contains("gpib1 is not there")), "{no_board}");
    assert_eq!(ask(host, "POST", "/address-gpib-1-22/forget", "").0, 200);
    assert_eq!(ask(host, "POST", "/address", "gpib:0:31").0, 400);
}

fn groups_and_snapshot(host: SocketAddr) {
    let path = |verb: &str| format!("/{INSTRUMENT}/{verb}");
    assert_eq!(ask(host, "GET", &path("groups"), "").1["groups"].as_array().map(Vec::len), Some(2));
    assert_eq!(ask(host, "POST", &path("nab"), "Status"), (200, json!({ "answer": "16" })));
    assert_eq!(ask(host, "POST", &path("snapshot"), "").0, 202);
    for _ in 0..100 {
        let state = ask(host, "GET", &path("snapshot"), "").1;
        if state["running"] == false {
            assert_eq!((state["done"].as_u64(), state["total"].as_u64(), state["stopped"].as_str()), (Some(1), Some(1), Some("")));
            assert_eq!(state["readings"][0], json!({ "group": "Status", "name": state["readings"][0]["name"], "question": "*STB?", "value": "16" }));
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the snapshot did not end");
}
