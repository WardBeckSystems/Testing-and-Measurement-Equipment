// Made by Anthony Kuzub — MIT Licence.
//! `test-equipment-host`: the host of the LAB TEST BENCH.
//!
//! - `test-equipment-host` serves the API (Application Programming Interface) of the XTM (Ward-Beck XTM console) bucket
//!   LAB MANAGER on 127.0.0.1: the bench's containers (docker compose), and the USB (Universal Serial Bus), Ethernet and
//!   GPIB (General Purpose Interface Bus) lists of this computer.
//! - `test-equipment-host instrument` is what runs inside an instrument's container: it answers `/health`.
//!
//! Why it is strict: whoever can drive docker owns the computer. So it listens on the loopback only, takes a page
//! only from an allowed origin and by a loopback host name, changes nothing without its own request header (which a
//! browser sends only after a preflight this program answers), and starts only the services of its own compose file and of the compose files of its repository.

mod addresses;
mod docker;
mod gpib;
#[cfg(test)]
mod gpib_route_tests;
mod driver;
mod drivers;
mod transport;
mod groups;
mod hardware;
mod puck;
mod serial;
mod settings;
#[cfg(test)]
mod simulated_bench;
mod snapshot;
mod instruments;
mod names;
mod network;
mod own_tables;
mod stacks;
mod usbtmc;

use serde_json::{json, Value};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use tiny_http::{Header, Method, Request, Response, Server};

const PORT: u16 = 8791;
/// The header a request that changes something must carry.
const GUARD: &str = "X-Lab-Manager";
/// The pages that may use the API, besides pages of this computer: the addresses that serve the console, which carries the
/// lab's face. A page that has no lab face has no place here: any script on a listed origin can drive the bench.
/// `https://wbsps.ca` is not listed: it serves the archive, which has no lab face and has pages that load scripts from
/// other sites (tools issue 97).
const ORIGINS: [&str; 2] = ["https://xtm.wbsps.ca", "https://ward-beck.ca"];

fn main() {
    if std::env::args().nth(1).as_deref() == Some("instrument") {
        instrument();
        return;
    }
    let server = Server::http(("127.0.0.1", PORT)).expect("the lab manager port is taken");
    println!("test-equipment-host on http://127.0.0.1:{PORT}/api/lab");
    listen(&server);
}

/// The most requests answered at once. One more is told to come back.
const MOST_AT_ONCE: usize = 64;

/// Answers each request of `server` on a thread of its own.
///
/// Why: a slow instrument (seconds for a meter on a serial line, longer on a GPIB (General Purpose Interface Bus)
/// gateway) must hold only the request that asked for it. What has to go one at a time takes its turn where it is
/// used: the serial lines (serial.rs), the gateway's bus (instruments.rs), the names file.
fn listen(server: &Server) {
    static IN_HAND: AtomicUsize = AtomicUsize::new(0);
    /// Counts one request while its thread lives, also when the thread stops by a panic.
    struct Counted;
    impl Drop for Counted {
        fn drop(&mut self) {
            IN_HAND.fetch_sub(1, Ordering::SeqCst);
        }
    }
    for request in server.incoming_requests() {
        if IN_HAND.fetch_add(1, Ordering::SeqCst) >= MOST_AT_ONCE {
            let _counted = Counted;
            let _ = request.respond(Response::from_string(json!({ "error": "busy" }).to_string()).with_status_code(503));
            continue;
        }
        let counted = Counted;
        // A thread that cannot start drops the request (the page asks again) and its count.
        let _ = std::thread::Builder::new().name("lab-request".into()).spawn(move || {
            let _counted = counted;
            serve(request);
        });
    }
}

/// Answers `/health` with the instrument's name, for as long as its container runs.
fn instrument() {
    let name = std::env::var("INSTRUMENT").unwrap_or_default();
    let server = Server::http(("0.0.0.0", PORT)).expect("the instrument port is taken");
    for request in server.incoming_requests() {
        let body = json!({ "id": name, "state": "idle" }).to_string();
        let _ = request.respond(Response::from_string(body));
    }
}

fn value_of<'request>(request: &'request Request, name: &'static str) -> Option<&'request str> {
    request.headers().iter().find(|header| header.field.equiv(name)).map(|header| header.value.as_str())
}

/// Tells if `address` (a host name, with or with no port) is this computer's loopback.
fn is_loopback(address: &str) -> bool {
    let host = address.rsplit_once(':').map_or(address, |(host, _port)| host);
    host == "127.0.0.1" || host == "localhost"
}

/// Tells if a page of `origin` may use the API.
fn origin_allowed(origin: &str) -> bool {
    ORIGINS.contains(&origin) || origin.strip_prefix("http://").is_some_and(is_loopback)
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("a plain header")
}

fn serve(mut request: Request) {
    let origin = value_of(&request, "Origin").map(str::to_owned);
    let refused = !value_of(&request, "Host").is_some_and(is_loopback) || origin.as_deref().is_some_and(|origin| !origin_allowed(origin));
    let (status, body) = if refused { (403, json!({ "error": "not from here" })) } else { answer(&mut request) };
    let mut response: Response<Cursor<Vec<u8>>> = Response::from_string(body.to_string()).with_status_code(status);
    response.add_header(header("Content-Type", "application/json"));
    response.add_header(header("Cache-Control", "no-store"));
    if let Some(origin) = origin.filter(|_| !refused) {
        response.add_header(header("Access-Control-Allow-Origin", &origin));
        response.add_header(header("Access-Control-Allow-Methods", "GET, POST, OPTIONS"));
        response.add_header(header("Access-Control-Allow-Headers", GUARD));
        response.add_header(header("Access-Control-Allow-Private-Network", "true"));
        response.add_header(header("Vary", "Origin"));
    }
    let _ = request.respond(response);
}

/// Sets on the instrument `identifier` what the body names: `{"control","key"}`, `{"control","value"}` or `{"control","steps"}`.
fn set(identifier: &str, request: &mut Request) -> (u16, Value) {
    let asked: Result<Value, String> = serde_json::from_reader(std::io::Read::take(request.as_reader(), 512)).map_err(|error| error.to_string());
    match asked.and_then(|asked| instruments::set(identifier, &asked)) {
        Ok(readings) => (200, json!({ "readings": readings })),
        Err(error) => (400, json!({ "error": error })),
    }
}

fn answer(request: &mut Request) -> (u16, Value) {
    let path = request.url().split('?').next().unwrap_or_default().trim_end_matches('/').to_owned();
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (request.method().clone(), parts.as_slice()) {
        (Method::Get, ["api", "lab", "instruments"]) => (200, instruments::state()),
        (Method::Get, ["api", "lab", "instruments", identifier, "snapshot"]) => (200, snapshot::state(identifier)),
        (Method::Get, ["api", "lab", "instruments", identifier, "groups"]) => match instruments::groups(identifier) {
            Ok(groups) => (200, json!({ "groups": groups })),
            Err(error) => (404, json!({ "error": error })),
        },
        (Method::Get, ["api", "lab", "instruments", identifier, "controls"]) => match instruments::model(identifier) {
            Ok(model) => (200, json!({ "controls": settings::offered(&model) })),
            Err(error) => (404, json!({ "error": error })),
        },
        (Method::Post, ["api", "lab", "instruments", rest @ ..]) => {
            if value_of(request, GUARD).is_none() {
                return (403, json!({ "error": "the request header is missing" }));
            }
            match rest {
                // the whole one is a person's press; the steady one is what a face may ask by itself
                [identifier, "snapshot", rest @ ..] if rest.is_empty() || rest == ["steady"] => match instruments::model(identifier).and_then(|model| snapshot::take(identifier, model, rest.is_empty())) {
                    Ok(()) => (202, json!({ "asked": if rest.is_empty() { "snapshot" } else { "steady snapshot" } })),
                    Err(error) => (400, json!({ "error": error })),
                },
                ["address"] => {
                    let mut address = String::new();
                    let read = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 256), &mut address);
                    match read.map_err(|error| error.to_string()).and_then(|_| instruments::set_address(&address)) {
                        Ok(listed) => (200, listed),
                        Err(error) => (400, json!({ "error": error })),
                    }
                }
                [identifier, "forget"] => match instruments::forget(identifier) {
                    Ok(()) => (200, json!({ "asked": "forget" })),
                    Err(error) => (400, json!({ "error": error })),
                },
                ["scan"] => {
                    instruments::scan();
                    (202, json!({ "asked": "scan" }))
                }
                [identifier, "set"] => set(identifier, request),
                [identifier, verb @ ("query" | "nab" | "alias" | "model")] => {
                    let mut command = String::new();
                    let read = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 256), &mut command);
                    match read.map_err(|error| error.to_string()).and_then(|_| match *verb {
                        "nab" => instruments::nab(identifier, &command),
                        "alias" => instruments::rename(identifier, &command),
                        "model" => instruments::name_model(identifier, &command),
                        _ => instruments::query(identifier, &command),
                    }) {
                        Ok(answered) => (200, json!({ "answer": answered })),
                        Err(error) => (400, json!({ "error": error })),
                    }
                }
                _ => (404, json!({ "error": "no such address" })),
            }
        }
        (Method::Get, ["api", "lab", "network"]) => (200, network::state()),
        (Method::Post, ["api", "lab", "network", verb @ ("scan" | "stop")]) => {
            if value_of(request, GUARD).is_none() {
                return (403, json!({ "error": "the request header is missing" }));
            }
            if *verb == "stop" {
                network::stop();
                return (202, json!({ "asked": "stop" }));
            }
            let mut asked = String::new();
            let read = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 2048), &mut asked);
            match read.map_err(|error| error.to_string()).and_then(|_| network::start(&asked)) {
                Ok(()) => (202, json!({ "asked": "scan" })),
                Err(error) => (400, json!({ "error": error })),
            }
        }
        (Method::Options, _) => (200, json!({})),
        (Method::Get, ["api", "lab"]) => (200, docker::state()),
        (Method::Get, ["api", "lab", "stacks"]) => (200, json!({ "stacks": stacks::state() })),
        (Method::Get, ["api", "lab", "usb"]) => (200, instruments::mark_adapters(hardware::usb())),
        (Method::Get, ["api", "lab", "ethernet"]) => (200, hardware::ethernet()),
        (Method::Get, ["api", "lab", "gpib"]) => (200, hardware::gpib()),
        (Method::Get, ["api", "lab", "puck"]) => (200, puck::state()),
        (Method::Post, ["api", "lab", kind @ ("modules" | "stacks"), id, verb @ ("start" | "stop")]) => {
            if value_of(request, GUARD).is_none() {
                return (403, json!({ "error": "the request header is missing" }));
            }
            let changed = if *kind == "stacks" { stacks::change(id, verb) } else { docker::change(id, verb) };
            match changed {
                Ok(()) => (202, json!({ "asked": verb })),
                Err(error) => (404, json!({ "error": error })),
            }
        }
        _ => (404, json!({ "error": "no such address" })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request that is still being read (as one that waits for a slow instrument) does not hold the next one.
    #[test]
    fn a_waiting_request_holds_no_other() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        let server = Server::http(("127.0.0.1", 0)).expect("a free port");
        let address = server.server_addr().to_ip().expect("an address");
        std::thread::spawn(move || listen(&server));
        let mut waiting = TcpStream::connect(address).expect("connect");
        // A body that is promised and never comes: its thread stays in the read.
        write!(waiting, "POST /api/lab/instruments/none/query HTTP/1.1\r\nHost: 127.0.0.1\r\n{GUARD}: 1\r\nContent-Length: 5000\r\n\r\n").expect("send");
        std::thread::sleep(std::time::Duration::from_millis(200));
        let mut second = TcpStream::connect(address).expect("connect");
        second.set_read_timeout(Some(std::time::Duration::from_secs(5))).expect("a time limit");
        write!(second, "GET /api/lab/nothing HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").expect("send");
        let mut answer = String::new();
        second.read_to_string(&mut answer).expect("answered while the first still waits");
        assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
    }

    /// The two requests for addresses set by hand: each needs the header, and reaches its function. Both are refused
    /// before anything is written or asked.
    #[test]
    fn an_address_is_set_and_forgotten_only_with_the_header() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        let server = Server::http(("127.0.0.1", 0)).expect("a free port");
        let address = server.server_addr().to_ip().expect("an address");
        std::thread::spawn(move || listen(&server));
        let post = |path: &str, guard: &str, body: &str| {
            let mut stream = TcpStream::connect(address).expect("connect");
            let length = body.len();
            write!(stream, "POST /api/lab/instruments/{path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{guard}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}").expect("send");
            let mut answer = String::new();
            stream.read_to_string(&mut answer).expect("answered");
            answer
        };
        let guard = format!("{GUARD}: 1\r\n");
        for path in ["address", "address-10-0-0-5-5025/forget"] {
            assert!(post(path, "", "10.0.0.5").starts_with("HTTP/1.1 403"), "{path}");
        }
        let refused = post("address", &guard, "8.8.8.8");
        assert!(refused.starts_with("HTTP/1.1 400") && refused.contains("local network"), "{refused}");
        let unknown = post("none/forget", &guard, "");
        assert!(unknown.starts_with("HTTP/1.1 400") && unknown.contains("set by hand"), "{unknown}");
    }

    /// A network scan needs the header, and goes to no address outside the local networks.
    #[test]
    fn a_network_scan_needs_the_header_and_a_local_network() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        let server = Server::http(("127.0.0.1", 0)).expect("a free port");
        let address = server.server_addr().to_ip().expect("an address");
        std::thread::spawn(move || listen(&server));
        let ask = |method: &str, path: &str, guard: &str, body: &str| {
            let mut stream = TcpStream::connect(address).expect("connect");
            let length = body.len();
            write!(stream, "{method} /api/lab/network{path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{guard}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}").expect("send");
            let mut answer = String::new();
            stream.read_to_string(&mut answer).expect("answered");
            answer
        };
        let (guard, far) = (format!("{GUARD}: 1\r\n"), r#"{"addresses":"8.8.8.8","ports":"53"}"#);
        assert!(ask("POST", "/scan", "", far).starts_with("HTTP/1.1 403"));
        assert!(ask("POST", "/stop", "", "").starts_with("HTTP/1.1 403"));
        let refused = ask("POST", "/scan", &guard, far);
        assert!(refused.starts_with("HTTP/1.1 400") && refused.contains("local network"), "{refused}");
        let state = ask("GET", "", "", "");
        assert!(state.starts_with("HTTP/1.1 200") && state.contains("\"scanning\":false"), "{state}");
    }

    /// Both snapshots are asked for by their own address, with the header; neither reaches an instrument that is not listed.
    #[test]
    fn a_whole_and_a_steady_snapshot_have_their_own_addresses() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        let server = Server::http(("127.0.0.1", 0)).expect("a free port");
        let address = server.server_addr().to_ip().expect("an address");
        std::thread::spawn(move || listen(&server));
        let post = |path: &str, guard: &str| {
            let mut stream = TcpStream::connect(address).expect("connect");
            write!(stream, "POST /api/lab/instruments/{path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{guard}Content-Length: 0\r\nConnection: close\r\n\r\n").expect("send");
            let mut answer = String::new();
            stream.read_to_string(&mut answer).expect("answered");
            answer
        };
        let guard = format!("{GUARD}: 1\r\n");
        for path in ["not-listed/snapshot", "not-listed/snapshot/steady"] {
            assert!(post(path, "").starts_with("HTTP/1.1 403"), "{path}");
            let answer = post(path, &guard);
            assert!(answer.starts_with("HTTP/1.1 400") && answer.contains("no such instrument"), "{path}: {answer}");
        }
        assert!(post("not-listed/snapshot/other", &guard).starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn only_this_computer_and_the_console() {
        assert!(origin_allowed("https://xtm.wbsps.ca"));
        assert!(origin_allowed("http://127.0.0.1:8467"));
        assert!(!origin_allowed("https://wbsps.ca"), "the archive has no lab face");
        assert!(origin_allowed("https://ward-beck.ca"));
        assert!(!origin_allowed("https://apk.audio"));
        assert!(!origin_allowed("https://wardbecksystems.github.io"));
        assert!(!origin_allowed("https://example.com"));
        assert!(!origin_allowed("http://localhost.example.com"));
        assert!(is_loopback("localhost:8791"));
        assert!(!is_loopback("lab.example.com:8791"));
    }
}
