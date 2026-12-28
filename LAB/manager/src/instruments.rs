//! The instruments this computer reaches: on the local network by SCPI (Standard Commands for Programmable
//! Instruments) and VXI-11 (the instrument bus over the network), on the GPIB (General Purpose Interface Bus) bus of
//! an Agilent E5810 gateway, and on USB (Universal Serial Bus, usbtmc.rs). A scan only asks; queries only (ending in `?`).

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// The ports an instrument may answer SCPI on.
const SCPI_PORTS: [u16; 2] = [5025, 5555];
/// The port mapper of VXI-11, and the VXI-11 core program.
const PORT_MAPPER: u16 = 111;
const CORE_PROGRAM: u32 = 0x0607AF;
/// The most an answer may be, in bytes.
const LARGEST_ANSWER: usize = 65536;
/// The most scans that may miss an instrument before the list drops it.
const MOST_MISSES: u64 = 2;
/// What is wrong with a USB instrument that has no file to ask it through.
const NO_USB_FILE: &str = "no /dev/usbtmc file for it: is it still plugged in, and is the kernel module usbtmc loaded?";

struct State {
    scanning: bool,
    scanned: bool,
    instruments: Vec<Value>,
}

fn saved_file() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".cache/test-equipment-host/instruments.json")
}

fn shared() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| {
        let saved: Option<Vec<Value>> = std::fs::read(saved_file()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Mutex::new(State { scanning: false, scanned: saved.is_some(), instruments: saved.unwrap_or_default() })
    })
}

/// The last scan's instruments, and whether a scan runs now.
pub fn state() -> Value {
    let state = shared().lock().expect("the instrument list");
    json!({ "scanning": state.scanning, "scanned": state.scanned, "instruments": state.instruments })
}

/// Marks each USB device that carries a serial line on which the last scan found an instrument.
pub fn mark_adapters(mut usb: Value) -> Value {
    let lines: Vec<String> = {
        let state = shared().lock().expect("the instrument list");
        state
            .instruments
            .iter()
            .filter(|instrument| instrument["link"] == "serial" && instrument["missed"].as_u64().unwrap_or(0) == 0)
            .filter_map(|instrument| std::fs::canonicalize(instrument["device"].as_str()?).ok())
            .filter_map(|line| std::fs::canonicalize(std::path::Path::new("/sys/class/tty").join(line.file_name()?).join("device")).ok())
            .map(|folder| folder.to_string_lossy().into_owned())
            .collect()
    };
    for device in usb["devices"].as_array_mut().into_iter().flatten() {
        // the line's folder stands below the interface `<port>:<configuration>.<number>` of its device
        let interface = format!("/{}:", device["port"].as_str().unwrap_or_default());
        let puck = crate::puck::find().is_some_and(|(_, name)| device["name"].as_str().is_some_and(|product| !product.is_empty() && name.contains(product)));
        if puck || lines.iter().any(|line| line.contains(&interface)) {
            device["instrument"] = Value::Bool(true);
        }
    }
    usb
}

/// Starts a scan in the background, unless one runs.
pub fn scan() {
    {
        let mut state = shared().lock().expect("the instrument list");
        if state.scanning {
            return;
        }
        state.scanning = true;
    }
    thread::spawn(|| {
        let mut found = on_network();
        found.extend(on_usb());
        found.extend(on_serial());
        if let Some((node, name)) = crate::puck::find() {
            found.push(json!({ "id": "puck", "maker": "3Dconnexion", "model": name.trim_start_matches("3Dconnexion "), "serial": "", "firmware": "",
                               "host": "", "link": "puck", "port": 0, "device": node.to_string_lossy(), "through": "USB" }));
        }
        // the scan is the only writer of the list, and only one runs at a time
        let before = shared().lock().expect("the instrument list").instruments.clone();
        let mut found = with_missed(&before, found);
        found.sort_by_key(|instrument| instrument["id"].as_str().unwrap_or_default().to_owned());
        let mut state = shared().lock().expect("the instrument list");
        // a name given while the scan ran stands
        for instrument in found.iter_mut().filter(|instrument| instrument["link"] == "serial") {
            instrument["alias"] = json!(crate::serial::alias(instrument["device"].as_str().unwrap_or_default()));
        }
        save(&found);
        *state = State { scanning: false, scanned: true, instruments: found };
    });
}

/// Keeps the list for the host's next start.
fn save(instruments: &[Value]) {
    let file = saved_file();
    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(&file, serde_json::to_vec(instruments).unwrap_or_default());
}

/// Names the serial instrument `identifier`: written to `aliases.ini` for its adapter, and shown at once.
pub fn rename(identifier: &str, name: &str) -> Result<String, String> {
    let instrument = listed(identifier)?;
    if instrument["link"] != "serial" {
        return Err("only a meter on a serial line can be named".to_owned());
    }
    let written = crate::serial::set_alias(instrument["device"].as_str().unwrap_or_default(), name)?;
    let mut state = shared().lock().expect("the instrument list");
    for listed in state.instruments.iter_mut().filter(|listed| listed["id"] == identifier) {
        listed["alias"] = json!(written);
    }
    save(&state.instruments);
    Ok(written)
}

/// The list after a scan: what was found, with `missed` 0, and what an earlier scan listed and this one did not find, with
/// `missed` counting the scans since it answered. Why: the bench shows the first miss in yellow and the second in red; the
/// third drops the instrument from the list.
fn with_missed(before: &[Value], mut found: Vec<Value>) -> Vec<Value> {
    for instrument in &mut found {
        instrument["missed"] = json!(0);
    }
    for earlier in before {
        if found.iter().any(|instrument| instrument["id"] == earlier["id"]) {
            continue;
        }
        let missed = earlier["missed"].as_u64().unwrap_or(0) + 1;
        if missed > MOST_MISSES {
            continue;
        }
        let mut lost = earlier.clone();
        lost["missed"] = json!(missed);
        found.push(lost);
    }
    found
}

/// Asks the instrument `identifier` one query.
pub fn query(identifier: &str, command: &str) -> Result<String, String> {
    let command = command.trim();
    if !is_query(command) {
        return Err("queries only: one command that has a ? and no ;".to_owned());
    }
    send(identifier, command)
}

fn listed(identifier: &str) -> Result<Value, String> {
    let state = shared().lock().expect("the instrument list");
    state.instruments.iter().find(|instrument| instrument["id"] == identifier).cloned().ok_or_else(|| "no such instrument: scan again".to_owned())
}

/// The model of the instrument `identifier`.
pub fn model(identifier: &str) -> Result<String, String> {
    Ok(listed(identifier)?["model"].as_str().unwrap_or_default().to_owned())
}

/// The NAB groups of the instrument `identifier`.
pub fn groups(identifier: &str) -> Result<Vec<Value>, String> {
    Ok(crate::groups::of_model(listed(identifier)?["model"].as_str().unwrap_or_default()))
}

/// Sends the group `name` of the instrument's table, whole, and gives its answer. Only the table's own groups go out.
pub fn nab(identifier: &str, name: &str) -> Result<String, String> {
    let group = groups(identifier)?.into_iter().find(|group| group["name"] == name.trim()).ok_or("no such group for this model")?;
    let messages = group["messages"].as_array().cloned().unwrap_or_default();
    let answers: Vec<String> = messages.iter().map(|message| send(identifier, message.as_str().unwrap_or_default())).collect::<Result<_, _>>()?;
    Ok(answers.join(";"))
}

fn send(identifier: &str, command: &str) -> Result<String, String> {
    send_to(&listed(identifier)?, command, crate::usbtmc::node)
}

/// Sends `command` over the link of `instrument`; `node` gives the file of the instrument at a USB port.
fn send_to(instrument: &Value, command: &str, node: impl Fn(&str) -> Option<PathBuf>) -> Result<String, String> {
    if instrument["link"] == "serial" {
        let text = |name: &str| instrument[name].as_str().unwrap_or_default().to_owned();
        return crate::serial::ask(&text("device"), command, patience(command));
    }
    if instrument["link"] == "usb" {
        let port = usb_port(instrument["id"].as_str().unwrap_or_default()).ok_or(NO_USB_FILE)?;
        return ask_usb(&port, command, node);
    }
    let address: Ipv4Addr = instrument["host"].as_str().unwrap_or_default().parse().map_err(|_| "this one takes no queries")?;
    match instrument["link"].as_str().unwrap_or_default() {
        "scpi" => {
            // one question at a time to each instrument: many take one connection only
            let turn = turn_of(&address.to_string());
            let _turn = turn.lock().map_err(|_| "the instrument is not free")?;
            let port = instrument["port"].as_u64().unwrap_or(5025) as u16;
            ask_socket(address, port, command).or_else(|_| {
                thread::sleep(Duration::from_millis(300));
                ask_socket(address, port, command)
            })
        }
        "vxi11" => {
            // one question at a time on a gateway's bus: instruments asked together fall silent
            static BUS: Mutex<()> = Mutex::new(());
            let _turn = BUS.lock().map_err(|_| "the bus is not free")?;
            ask_bus(address, instrument["device"].as_str().unwrap_or("inst0"), command)
        }
        _ => Err("this one takes no queries".to_owned()),
    }
}

/// The USB port of the instrument `identifier`: `usb-1-2-4` is at port `1-2.4`.
fn usb_port(identifier: &str) -> Option<String> {
    let (bus, ports) = identifier.strip_prefix("usb-")?.split_once('-')?;
    Some(format!("{bus}-{}", ports.replace('-', ".")))
}

/// One question at a time to the instrument at each USB port. Why the file is looked up here, at each question: Linux
/// gives a free `/dev/usbtmcN` number to the next instrument plugged in, so the file a scan saw may now be another's.
fn ask_usb(port: &str, command: &str, node: impl Fn(&str) -> Option<PathBuf>) -> Result<String, String> {
    let turn = turn_of(&format!("usb-{port}"));
    let _turn = turn.lock().map_err(|_| "the instrument is not free")?;
    let file = node(port).ok_or(NO_USB_FILE)?;
    crate::usbtmc::ask(&file, command)
}

/// The turn of the instrument at `address` (a network address or a USB port). Why: requests are answered side by side (main.rs), and one instrument's
/// questions still go one after another, while another instrument's do not wait.
fn turn_of(address: &str) -> Arc<Mutex<()>> {
    static TURNS: Mutex<BTreeMap<String, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    TURNS.lock().expect("the turns").entry(address.to_owned()).or_default().clone()
}

/// Tells if a header starts a self-test or a calibration: written like a query, and more than a question.
pub fn acts(header: &str) -> bool {
    ["*TST?", "*CAL?", "CAL?", "CALIBRATION?", "CAL:ALL?", "CALIBRATION:ALL?"].iter().any(|word| header.trim_start_matches(':').eq_ignore_ascii_case(word))
}

fn is_query(command: &str) -> bool {
    let header = command.split_whitespace().next().unwrap_or_default();
    !acts(header) && header.ends_with('?') && command.len() <= 200 && !command.contains([';', '\n', '\r'])
}

/// The first three parts of each address of this computer's hardware ports: the networks to scan.
fn networks() -> Vec<[u8; 3]> {
    let listed = Command::new("ip").args(["-4", "-o", "address", "show", "scope", "global"]).output();
    let listed = listed.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default();
    let mut found: Vec<[u8; 3]> = Vec::new();
    for line in listed.lines() {
        let mut words = line.split_whitespace().skip(1);
        let (Some(port), Some(_family), Some(address)) = (words.next(), words.next(), words.next()) else { continue };
        if !std::path::Path::new("/sys/class/net").join(port).join("device").exists() {
            continue;
        }
        let Ok(address) = address.split('/').next().unwrap_or_default().parse::<Ipv4Addr>() else { continue };
        let [first, second, third, _] = address.octets();
        if !found.contains(&[first, second, third]) {
            found.push([first, second, third]);
        }
    }
    found
}

fn on_network() -> Vec<Value> {
    let hosts: Vec<Ipv4Addr> = networks()
        .into_iter()
        .flat_map(|[first, second, third]| (1..255).map(move |last| Ipv4Addr::new(first, second, third, last)))
        .collect();
    let workers: Vec<_> = hosts
        .chunks(8)
        .map(|chunk| {
            let chunk = chunk.to_vec();
            thread::spawn(move || chunk.into_iter().flat_map(at_host).collect::<Vec<_>>())
        })
        .collect();
    workers.into_iter().flat_map(|worker| worker.join().unwrap_or_default()).collect()
}

/// The instruments at one address: the instrument itself, or a gateway and what is on its bus.
fn at_host(address: Ipv4Addr) -> Vec<Value> {
    for port in SCPI_PORTS {
        if let Ok(identity) = ask_socket(address, port, "*IDN?") {
            return vec![entry(&identity, address, "scpi", port, "", "LAN")];
        }
    }
    if connect(address, PORT_MAPPER, 600).is_err() {
        return Vec::new();
    }
    let page = web_page(address, "/");
    if page.contains("E5810") {
        let mut found = vec![entry("Agilent,E5810,,", address, "gateway", 0, "", "LAN")];
        for device in bus_addresses(&web_page(address, "/html/instrumentspage.html?whichbutton=find&timeout=2")) {
            let identity = ask_bus(address, &device, "*IDN?")
                .or_else(|_| ask_bus(address, &device, "ID?").map(|model| format!(",{model},,")))
                .unwrap_or_else(|_| ",NO IDENTITY,,".to_owned());
            found.push(entry(&identity, address, "vxi11", 0, &device, "GPIB"));
        }
        return found;
    }
    ask_bus(address, "inst0", "*IDN?").map(|identity| vec![entry(&identity, address, "vxi11", 0, "inst0", "LAN")]).unwrap_or_default()
}

/// The `gpib<interface>,<primary>` and `gpib<interface>,<primary>,<secondary>` names in the options of the gateway's Find
/// page.
fn bus_addresses(page: &str) -> Vec<String> {
    let mut found = Vec::new();
    for part in page.split("gpib").skip(1) {
        let name: String = part.chars().take_while(|character| character.is_ascii_digit() || *character == ',').collect();
        let numbers: Vec<&str> = name.split(',').collect();
        let device = format!("gpib{name}");
        if (2..=3).contains(&numbers.len()) && numbers.iter().all(|number| !number.is_empty()) && !found.contains(&device) {
            found.push(device);
        }
    }
    found
}

/// The maker, model, serial and firmware of a `*IDN?` answer.
fn identity_parts(identity: &str) -> [String; 4] {
    let mut parts = identity.split(',').map(str::trim);
    std::array::from_fn(|_| parts.next().unwrap_or_default().to_owned())
}

/// One instrument of the list, from its `*IDN?` answer: maker, model, serial, firmware.
fn entry(identity: &str, address: Ipv4Addr, link: &str, port: u16, device: &str, through: &str) -> Value {
    let [maker, model, serial, firmware] = identity_parts(identity);
    let identifier: String = format!("{address}-{device}").chars().map(|character| if character.is_ascii_alphanumeric() { character } else { '-' }).collect();
    json!({ "id": identifier, "maker": maker, "model": model, "serial": serial, "firmware": firmware,
            "host": address.to_string(), "link": link, "port": port, "device": device, "through": through })
}

/// The meters on the serial lines: each port is asked who it is, at the 34401A's factory setting.
fn on_serial() -> Vec<Value> {
    crate::serial::ports()
        .into_iter()
        .filter_map(|(path, number)| {
            let identity = crate::serial::ask(&path, "*IDN?", 2500).ok().filter(|identity| identity.split(',').count() >= 3)?;
            let [maker, model, serial, firmware] = identity_parts(&identity);
            let name: String = path.rsplit('/').next().unwrap_or_default().chars().map(|character| if character.is_ascii_alphanumeric() { character } else { '-' }).collect();
            Some(json!({ "id": format!("serial-{name}"), "maker": maker, "model": model, "serial": serial, "firmware": firmware, "host": "",
                         "link": "serial", "port": number, "device": path, "alias": crate::serial::alias(&path), "through": "SERIAL" }))
        })
        .collect()
}

/// The USB devices with a USBTMC (USB Test and Measurement Class) interface, each asked who it is.
fn on_usb() -> Vec<Value> {
    let listed = crate::hardware::usb();
    usb_instruments(listed["devices"].as_array().map(Vec::as_slice).unwrap_or_default(), crate::usbtmc::node)
}

/// The list entries of the instruments among `devices`; `node` gives the file of the instrument at a port.
fn usb_instruments(devices: &[Value], node: impl Fn(&str) -> Option<PathBuf>) -> Vec<Value> {
    devices
        .iter()
        .filter(|device| device["instrument"] == true)
        .map(|device| {
            let port = device["port"].as_str().unwrap_or_default();
            let file = node(port);
            let identity = ask_usb(port, "*IDN?", &node);
            usb_entry(device, file.as_deref(), identity)
        })
        .collect()
}

/// One USB instrument of the list. With no identity it is named as the bus lists it, and `error` says why.
fn usb_entry(device: &Value, file: Option<&Path>, identity: Result<String, String>) -> Value {
    let [maker, model, serial, firmware] = identity.as_deref().map(identity_parts).unwrap_or_default();
    let listed = |read: String, name: &str| if read.is_empty() { device[name].as_str().unwrap_or_default().to_owned() } else { read };
    let mut entry = json!({ "id": format!("usb-{}", device["port"].as_str().unwrap_or_default().replace('.', "-")),
                            "maker": listed(maker, "maker"), "model": listed(model, "name"), "serial": serial, "firmware": firmware,
                            "host": "", "link": "usb", "port": 0,
                            "device": file.map(|file| file.to_string_lossy().into_owned()).unwrap_or_default(), "through": "USB" });
    if let Err(error) = identity {
        entry["error"] = json!(error);
    }
    entry
}

fn connect(address: Ipv4Addr, port: u16, milliseconds: u64) -> Result<TcpStream, String> {
    let target = SocketAddr::from((address, port));
    let stream = TcpStream::connect_timeout(&target, Duration::from_millis(milliseconds)).map_err(|error| error.to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    Ok(stream)
}

/// How long to wait for the answer of `command`, in milliseconds.
fn patience(command: &str) -> u64 {
    3000 + 250 * command.matches(';').count() as u64
}

fn ask_socket(address: Ipv4Addr, port: u16, command: &str) -> Result<String, String> {
    let mut stream = connect(address, port, 600)?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(patience(command))));
    stream.write_all(format!("{command}\n").as_bytes()).map_err(|error| error.to_string())?;
    read_answer(&mut stream)
}

/// Reads an answer up to its line end; what has come is kept when the line falls silent without one.
pub fn read_answer(line: &mut impl Read) -> Result<String, String> {
    let mut answer = Vec::new();
    let mut piece = vec![0u8; LARGEST_ANSWER];
    while !answer.ends_with(b"\n") && answer.len() < LARGEST_ANSWER {
        match line.read(&mut piece) {
            Ok(0) | Err(_) => break,
            Ok(count) => answer.extend_from_slice(&piece[..count]),
        }
    }
    let answer = String::from_utf8_lossy(&answer).trim().to_owned();
    if answer.is_empty() { Err("no answer".to_owned()) } else { Ok(answer) }
}

/// The page at `path` of the web server of `address`; empty with no answer.
fn web_page(address: Ipv4Addr, path: &str) -> String {
    let Ok(mut stream) = connect(address, 80, 1000) else { return String::new() };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    if stream.write_all(format!("GET {path} HTTP/1.0\r\nHost: {address}\r\n\r\n").as_bytes()).is_err() {
        return String::new();
    }
    let mut page = Vec::new();
    let _ = stream.take(1 << 20).read_to_end(&mut page);
    String::from_utf8_lossy(&page).into_owned()
}

/// Big-endian words, as XDR (External Data Representation) writes them.
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|value| value.to_be_bytes()).collect()
}

/// A string of XDR: its length, its bytes, filled up to a whole word.
fn text(value: &[u8]) -> Vec<u8> {
    let mut written = words(&[value.len() as u32]);
    written.extend_from_slice(value);
    written.resize(4 + value.len().div_ceil(4) * 4, 0);
    written
}

fn word(bytes: &[u8], index: usize) -> Result<u32, String> {
    let part = bytes.get(index * 4..index * 4 + 4).ok_or("a short answer")?;
    Ok(u32::from_be_bytes([part[0], part[1], part[2], part[3]]))
}

/// One remote procedure call; gives the result's bytes.
fn call(stream: &mut TcpStream, program: u32, version: u32, procedure: u32, arguments: &[u8]) -> Result<Vec<u8>, String> {
    let mut request = words(&[1, 0, 2, program, version, procedure, 0, 0, 0, 0]);
    request.extend_from_slice(arguments);
    let mut record = words(&[0x8000_0000 | request.len() as u32]);
    record.extend(request);
    stream.write_all(&record).map_err(|error| error.to_string())?;
    let mut reply = Vec::new();
    loop {
        let mut marker = [0u8; 4];
        stream.read_exact(&mut marker).map_err(|error| error.to_string())?;
        let marker = u32::from_be_bytes(marker);
        let length = (marker & 0x7FFF_FFFF) as usize;
        if reply.len() + length > LARGEST_ANSWER {
            return Err("too long an answer".to_owned());
        }
        let start = reply.len();
        reply.resize(start + length, 0);
        stream.read_exact(&mut reply[start..]).map_err(|error| error.to_string())?;
        if marker & 0x8000_0000 != 0 {
            break;
        }
    }
    reply.get(24..).map(<[u8]>::to_vec).ok_or_else(|| "a short answer".to_owned())
}

/// Asks `command` of the VXI-11 device `device` at `address`.
fn ask_bus(address: Ipv4Addr, device: &str, command: &str) -> Result<String, String> {
    let mut mapper = connect(address, PORT_MAPPER, 1000)?;
    let port = word(&call(&mut mapper, 100_000, 2, 3, &words(&[CORE_PROGRAM, 1, 6, 0]))?, 0)?;
    let mut core = connect(address, u16::try_from(port).map_err(|_| "no VXI-11 port")?, 1000)?;
    let _ = core.set_read_timeout(Some(Duration::from_millis(patience(command) + 2000)));
    let mut arguments = words(&[1, 0, 0]);
    arguments.extend(text(device.as_bytes()));
    let made = call(&mut core, CORE_PROGRAM, 1, 10, &arguments)?;
    if word(&made, 0)? != 0 {
        return Err(format!("no link: VXI-11 error {}", word(&made, 0)?));
    }
    let link = word(&made, 1)?;
    let mut arguments = words(&[link, 3000, 0, 8]);
    arguments.extend(text(format!("{command}\n").as_bytes()));
    let written = call(&mut core, CORE_PROGRAM, 1, 11, &arguments)?;
    if word(&written, 0)? != 0 {
        return Err("the instrument did not take the question".to_owned());
    }
    // a long answer comes in several reads; the reason's END bit (4) marks the last one
    let mut answer = Vec::new();
    let outcome = loop {
        let read = call(&mut core, CORE_PROGRAM, 1, 12, &words(&[link, 4096, patience(command) as u32, 0, 0, 0]))?;
        if word(&read, 0)? != 0 {
            break Err("the instrument did not answer".to_owned());
        }
        let length = word(&read, 2)? as usize;
        answer.extend_from_slice(read.get(12..12 + length).ok_or("a short answer")?);
        if word(&read, 1)? & 4 != 0 || length == 0 || answer.len() >= LARGEST_ANSWER {
            break Ok(String::from_utf8_lossy(&answer).trim().to_owned());
        }
    };
    let _ = call(&mut core, CORE_PROGRAM, 1, 23, &words(&[link]));
    outcome
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_missed_instrument_counts_up_and_then_leaves_the_list() {
        let both = super::with_missed(&[], vec![serde_json::json!({ "id": "first" }), serde_json::json!({ "id": "second" })]);
        let once = super::with_missed(&both, vec![serde_json::json!({ "id": "first" })]);
        let twice = super::with_missed(&once, vec![serde_json::json!({ "id": "first" })]);
        let back = super::with_missed(&twice, vec![serde_json::json!({ "id": "second" }), serde_json::json!({ "id": "first" })]);
        let missed = |list: &[serde_json::Value], id: &str| list.iter().find(|instrument| instrument["id"] == id).expect("listed")["missed"].as_u64();
        assert_eq!(missed(&once, "second"), Some(1));
        assert_eq!(missed(&twice, "second"), Some(2));
        assert_eq!(missed(&twice, "first"), Some(0));
        assert_eq!(missed(&back, "second"), Some(0));
        let dropped = super::with_missed(&twice, vec![serde_json::json!({ "id": "first" })]);
        assert!(dropped.iter().all(|instrument| instrument["id"] == "first"));
    }

    #[test]
    fn one_instrument_takes_turns_and_another_does_not_wait() {
        let first = super::turn_of("192.0.2.1");
        let _held = first.lock().unwrap();
        assert!(super::turn_of("192.0.2.1").try_lock().is_err());
        assert!(super::turn_of("/dev/usbtmc0").try_lock().is_ok());
    }

    #[test]
    fn only_queries_pass() {
        assert!(super::is_query("*IDN?"));
        assert!(super::is_query("MEASURE:VOLTAGE? CHANNEL1"));
        assert!(!super::is_query("*RST"));
        assert!(!super::is_query("*tst?"));
        assert!(!super::is_query(":CAL:ALL?"));
        assert!(super::is_query("CALCULATE1:FORMAT?"));
        assert!(!super::is_query("*RST;*IDN?"));
        assert!(!super::is_query("OUTPUT ON"));
    }

    #[test]
    fn a_usb_instrument_shows_its_identity_or_why_it_gave_none() {
        let device = serde_json::json!({ "port": "1-2.4", "maker": "Agilent", "name": "33220A on the bus" });
        let file = std::path::Path::new("/dev/usbtmc0");
        let known = super::usb_entry(&device, Some(file), Ok("Agilent Technologies,33220A,MY1,2.02".to_owned()));
        assert_eq!(known, serde_json::json!({ "id": "usb-1-2-4", "maker": "Agilent Technologies", "model": "33220A", "serial": "MY1", "firmware": "2.02",
                                              "host": "", "link": "usb", "port": 0, "device": "/dev/usbtmc0", "through": "USB" }));
        let silent = super::usb_entry(&device, None, Err("no answer".to_owned()));
        assert_eq!((silent["model"].as_str(), silent["device"].as_str(), silent["error"].as_str()), (Some("33220A on the bus"), Some(""), Some("no answer")));
    }

    /// A plain file standing in for an instrument file: the question is written over its start, and what follows is read
    /// as the answer.
    fn stand_in(name: &str, question: &str, answer: &str) -> std::path::PathBuf {
        let file = std::env::temp_dir().join(format!("test-equipment-host-{name}-{}", std::process::id()));
        std::fs::write(&file, format!("{}{answer}\n", "-".repeat(question.len() + 1))).expect("a file");
        file
    }

    #[test]
    fn a_usb_query_goes_to_the_file_the_port_has_now() {
        let file = stand_in("query", "*OPC?", "1");
        // the entry still names the file the scan saw, or the port as an earlier version saved it
        for saved in ["/dev/usbtmc-of-another", "1-2.4", ""] {
            std::fs::write(&file, "------1\n").expect("a file");
            let instrument = serde_json::json!({ "id": "usb-1-2-4", "link": "usb", "host": "", "device": saved });
            let answer = super::send_to(&instrument, "*OPC?", |port| (port == "1-2.4").then(|| file.clone()));
            assert_eq!(answer.as_deref(), Ok("1"), "{saved}");
            assert_eq!(std::fs::read(&file).expect("the file"), b"*OPC?\n1\n");
        }
        let unplugged = serde_json::json!({ "id": "usb-1-2-4", "link": "usb", "host": "", "device": file.to_string_lossy() });
        assert_eq!(super::send_to(&unplugged, "*OPC?", |_| None), Err(super::NO_USB_FILE.to_owned()));
        std::fs::remove_file(file).expect("removed");
    }

    #[test]
    fn a_scan_asks_each_usb_instrument_who_it_is() {
        let file = stand_in("scan", "*IDN?", "Agilent Technologies,33220A,MY1,2.02");
        let found = super::usb_instruments(&[serde_json::json!({ "port": "3-1", "instrument": true }), serde_json::json!({ "port": "3-2", "instrument": false })], |_| Some(file.clone()));
        assert_eq!(found.len(), 1);
        assert_eq!((found[0]["id"].as_str(), found[0]["model"].as_str()), (Some("usb-3-1"), Some("33220A")));
        assert!(std::fs::read(&file).expect("the file").starts_with(b"*IDN?\n"));
        std::fs::remove_file(file).expect("removed");
    }

    #[test]
    fn finds_bus_addresses() {
        let page = "<option>COM1,488</option><option>gpib7,6</option><option>gpib7,30,0</option><option>gpib7,30,1</option>";
        assert_eq!(super::bus_addresses(page), ["gpib7,6", "gpib7,30,0", "gpib7,30,1"]);
    }
}
