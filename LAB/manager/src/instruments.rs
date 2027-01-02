//! The instruments this computer reaches: on the local network by SCPI (Standard Commands for Programmable
//! Instruments) and VXI-11 (the instrument bus over the network), on the GPIB (General Purpose Interface Bus) bus of
//! an Agilent E5810 gateway or a board of this computer (gpib.rs), and on USB (Universal Serial Bus, usbtmc.rs). A scan
//! only asks; queries only (ending in `?`).

use crate::addresses::Address;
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
/// What is said in place of an answer that did not fit: a part of an answer must not pass for the whole of it.
pub const TOO_LONG: &str = "the answer is longer than 65536 bytes, so it is not shown";
/// The most scans that may miss an instrument before the list drops it.
const MOST_MISSES: u64 = 2;
/// What is wrong with a USB instrument that has no file to ask it through.
const NO_USB_FILE: &str = "no /dev/usbtmc file for it: is it still plugged in, and is the kernel module usbtmc loaded?";

/// What is said when the device at a USB port is not the one the scan listed there.
const ANOTHER_USB_DEVICE: &str = "another device is at this USB port now than the one the scan listed: scan again";

/// Why an address of this computer is not asked.
const OWN_ADDRESS: &str = "that is this computer's own address, not an instrument's";

struct State {
    scanning: bool,
    scanned: bool,
    instruments: Vec<Value>,
    /// The addresses set by hand while the scan ran: what they said then is newer than what the scan heard.
    set_while_scanning: Vec<Address>,
}

fn saved_file() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".cache/test-equipment-host/instruments.json")
}

/// The files the list lives in: the addresses set by hand, and the list kept for the host's next start. Why they are
/// handed in: a test gives its own, so the files of the person's home folder are never written by a test.
#[derive(Clone)]
struct Places {
    addresses: PathBuf,
    saved: PathBuf,
}

fn places() -> Places {
    Places { addresses: crate::addresses::file(), saved: saved_file() }
}

/// What a scan found, and what each address set by hand said to it.
type Looked = (Vec<Value>, Vec<(Address, Result<String, String>)>);

fn shared() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| {
        let saved: Option<Vec<Value>> = std::fs::read(saved_file()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Mutex::new(State { scanning: false, scanned: saved.is_some(), instruments: saved.unwrap_or_default(), set_while_scanning: Vec::new() })
    })
}

/// The model of an instrument on a bus that answered no question of who it is.
const NO_IDENTITY: &str = "NO IDENTITY";

/// `instrument` with the model that a person named for it, when it cannot say one itself.
fn named_by_hand(mut instrument: Value) -> Value {
    if !["", NO_IDENTITY].contains(&instrument["model"].as_str().unwrap_or_default()) {
        return instrument;
    }
    if let Some(model) = crate::names::by_hand(instrument["id"].as_str().unwrap_or_default()) {
        instrument["model"] = json!(model);
        instrument["named"] = json!(true);
        // its silence about itself is no fault and no absence
        if instrument["link"] == "gpib" {
            instrument["missed"] = json!(0);
            instrument.as_object_mut().expect("an instrument").remove("error");
        }
    }
    instrument
}

/// Names the model of the instrument `identifier`, which cannot say it; an empty name forgets it.
pub fn name_model(identifier: &str, model: &str) -> Result<String, String> {
    let held = listed(identifier)?;
    if held["named"] != true && !["", NO_IDENTITY].contains(&held["model"].as_str().unwrap_or_default()) {
        return Err("this one says its model itself".to_owned());
    }
    crate::names::keep(identifier, model)
}

/// The last scan's instruments, and whether a scan runs now.
pub fn state() -> Value {
    let state = shared().lock().expect("the instrument list");
    let instruments: Vec<Value> = state.instruments.iter().cloned().map(named_by_hand).collect();
    json!({ "scanning": state.scanning, "scanned": state.scanned, "instruments": instruments })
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
    start_scan(shared(), places(), look_everywhere);
}

/// Asks on every link of this computer; `addresses` are those set by hand.
fn look_everywhere(addresses: Vec<Address>) -> Looked {
    let mut found = on_network();
    let by_hand = on_addresses(addresses);
    found.extend(on_usb());
    found.extend(on_serial());
    if let Some((node, name)) = crate::puck::find() {
        found.push(json!({ "id": "puck", "maker": "3Dconnexion", "model": name.trim_start_matches("3Dconnexion "), "serial": "", "firmware": "",
                           "host": "", "link": "puck", "port": 0, "device": node.to_string_lossy(), "through": "USB" }));
    }
    (found, by_hand)
}

/// Starts a scan of `list` in the background and gives its thread, or nothing when one runs already. `look` does the
/// asking, with the addresses set by hand; the list is kept in `places`.
fn start_scan(list: &'static Mutex<State>, places: Places, look: impl FnOnce(Vec<Address>) -> Looked + Send + 'static) -> Option<thread::JoinHandle<()>> {
    {
        let mut state = list.lock().expect("the instrument list");
        if state.scanning {
            return None;
        }
        state.scanning = true;
        state.set_while_scanning.clear();
    }
    Some(thread::spawn(move || {
        let (found, by_hand) = look(crate::addresses::read(&places.addresses));
        let mut state = list.lock().expect("the instrument list");
        // the addresses are read again: one may have been set or forgotten while the scan ran
        end_scan(&mut state, found, by_hand, &crate::addresses::read(&places.addresses));
        // a name given while the scan ran stands
        for instrument in state.instruments.iter_mut().filter(|instrument| instrument["link"] == "serial") {
            instrument["alias"] = json!(crate::serial::alias(instrument["device"].as_str().unwrap_or_default()));
        }
        save(&places.saved, &state.instruments);
    }))
}

/// Makes the list of a scan's end: `found` is what the scan found, `answers` what the addresses set by hand said to it,
/// `addresses` those the file keeps now.
fn end_scan(state: &mut State, found: Vec<Value>, mut answers: Vec<(Address, Result<String, String>)>, addresses: &[Address]) {
    let found = with_missed(&state.instruments, found);
    answers.retain(|(asked, _)| !state.set_while_scanning.contains(asked));
    let mut found = settle(found, answers, &state.instruments, addresses);
    found.sort_by_key(|instrument| instrument["id"].as_str().unwrap_or_default().to_owned());
    state.instruments = found;
    state.scanning = false;
    state.scanned = true;
}

/// The identifier of the instrument set by hand at `address`.
fn address_identifier(address: Address) -> String {
    format!("address-{}", address.to_string().replace(['.', ':'], "-"))
}

/// One instrument set by hand, from what it said to `*IDN?`. It stays in the list when it gives no answer: `error` says
/// why, `missed` counts as for a scanned one, and the identity it gave before is kept.
pub(crate) fn address_entry(address: Address, identity: Result<String, String>, earlier: Option<&Value>) -> Value {
    let said = identity.as_deref().unwrap_or_default();
    let mut listed = match address {
        Address::Network(address) => entry(said, *address.ip(), "scpi", address.port(), "", "LAN"),
        Address::Gpib(place) => {
            let [maker, model, serial, firmware] = identity_parts(said);
            // not "GPIB": the face takes that for a gateway's bus
            json!({ "maker": maker, "model": model, "serial": serial, "firmware": firmware, "host": "", "link": "gpib", "port": 0,
                    "device": place.to_string(), "through": "GPIB BOARD" })
        }
    };
    listed["id"] = json!(address_identifier(address));
    listed["manual"] = json!(true);
    listed["missed"] = json!(0);
    if let Err(error) = identity {
        for name in ["maker", "model", "serial", "firmware"] {
            listed[name] = json!(earlier.and_then(|earlier| earlier[name].as_str()).unwrap_or_default());
        }
        let missed = earlier.and_then(|earlier| earlier["missed"].as_u64()).unwrap_or(0) + 1;
        listed["missed"] = json!(missed.min(MOST_MISSES));
        listed["error"] = json!(error);
    }
    listed
}

/// Asks the instrument at `address` who it is, in its turn.
pub(crate) fn identify(address: Address) -> Result<String, String> {
    let address = match address {
        // gpib.rs keeps the turns of the bus
        Address::Gpib(place) => return crate::names::identity(|question| crate::gpib::ask(place, question, patience(question))),
        Address::Network(address) => address,
    };
    let turn = turn_of(&address.ip().to_string());
    let _turn = turn.lock().map_err(|_| "the instrument is not free")?;
    ask_socket(*address.ip(), address.port(), "*IDN?")
}

/// Tells if `address` is one of this computer itself; a place on a GPIB board never is.
fn is_own(address: Address) -> bool {
    matches!(address, Address::Network(network) if crate::addresses::is_own(*network.ip()))
}

/// What the list holds for `address`: the entry set by hand there, or else the one a scan found there.
fn earlier_at(instruments: &[Value], address: Address) -> Option<&Value> {
    let identifier = address_identifier(address);
    let by_hand = instruments.iter().find(|instrument| instrument["id"] == identifier);
    by_hand.or_else(|| instruments.iter().find(|instrument| is_at(instrument, address)))
}

/// Each address set by hand, asked side by side. One that has become this computer's own since it was set is not asked.
pub(crate) fn on_addresses(addresses: Vec<Address>) -> Vec<(Address, Result<String, String>)> {
    let workers: Vec<_> = addresses.into_iter().map(|address| (address, thread::spawn(move || if is_own(address) { Err(OWN_ADDRESS.to_owned()) } else { identify(address) }))).collect();
    workers.into_iter().map(|(address, worker)| (address, worker.join().unwrap_or_else(|_| Err("not asked".to_owned())))).collect()
}

/// Tells if `instrument` is one a scan found over SCPI at `address`.
fn is_at(instrument: &Value, address: Address) -> bool {
    let Address::Network(address) = address else { return false };
    instrument["link"] == "scpi" && instrument["host"] == address.ip().to_string() && instrument["port"] == address.port()
}

/// The list of a scan with the addresses set by hand in it, each once: `answers` is what they said during the scan,
/// `before` the list as it stands, `addresses` those the file keeps now.
fn settle(mut found: Vec<Value>, answers: Vec<(Address, Result<String, String>)>, before: &[Value], addresses: &[Address]) -> Vec<Value> {
    found.retain(|instrument| instrument["manual"] != true && !addresses.iter().any(|address| is_at(instrument, *address)));
    for address in addresses {
        let earlier = earlier_at(before, *address);
        match answers.iter().find(|(asked, _)| asked == address) {
            Some((_, identity)) => found.push(address_entry(*address, identity.clone(), earlier)),
            // set while the scan ran
            None => found.extend(earlier.cloned()),
        }
    }
    found
}

/// Sets an instrument's address by hand (`<host>[:port]` or `gpib:<board>:<primary address>`), asks it who it is, and gives its entry in the list.
pub fn set_address(text: &str) -> Result<Value, String> {
    set_address_in(shared(), &places(), text, identify)
}

/// Sets the address `text` in `list`, kept in `places`; `identify` asks the instrument there who it is.
fn set_address_in(list: &Mutex<State>, places: &Places, text: &str, identify: impl FnOnce(Address) -> Result<String, String>) -> Result<Value, String> {
    let address = crate::addresses::parse(text)?;
    if is_own(address) {
        return Err(OWN_ADDRESS.to_owned());
    }
    let identity = identify(address);
    let mut state = list.lock().expect("the instrument list");
    let listed = keep_address(&mut state, &places.addresses, address, identity)?;
    save(&places.saved, &state.instruments);
    Ok(listed)
}

/// Keeps `address` in `file`, and lists what it said in place of what was listed there.
fn keep_address(state: &mut State, file: &Path, address: Address, identity: Result<String, String>) -> Result<Value, String> {
    crate::addresses::set(file, address, true)?;
    let listed = address_entry(address, identity, earlier_at(&state.instruments, address));
    state.instruments.retain(|instrument| instrument["id"] != listed["id"] && !is_at(instrument, address));
    state.instruments.push(listed.clone());
    state.instruments.sort_by_key(|instrument| instrument["id"].as_str().unwrap_or_default().to_owned());
    if state.scanning {
        state.set_while_scanning.push(address);
    }
    Ok(listed)
}

/// Forgets the address of the instrument `identifier`, which was set by hand, and takes it from the list.
pub fn forget(identifier: &str) -> Result<(), String> {
    forget_in(shared(), &places(), identifier)
}

/// Forgets the address of the instrument `identifier` of `list`, kept in `places`.
fn forget_in(list: &Mutex<State>, places: &Places, identifier: &str) -> Result<(), String> {
    let mut state = list.lock().expect("the instrument list");
    drop_address(&mut state, &places.addresses, identifier)?;
    save(&places.saved, &state.instruments);
    Ok(())
}

/// Takes the address of the instrument `identifier` out of `file`, and the instrument from the list.
fn drop_address(state: &mut State, file: &Path, identifier: &str) -> Result<(), String> {
    let address = crate::addresses::read(file).into_iter().find(|address| address_identifier(*address) == identifier);
    crate::addresses::set(file, address.ok_or("no address was set by hand for this one")?, false)?;
    state.instruments.retain(|instrument| instrument["id"] != identifier);
    Ok(())
}

/// Keeps the list in `file` for the host's next start.
fn save(file: &Path, instruments: &[Value]) {
    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(file, serde_json::to_vec(instruments).unwrap_or_default());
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
    save(&saved_file(), &state.instruments);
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
    let model = model(identifier).unwrap_or_default();
    if !is_query(command) && !crate::own_tables::holds(&model, command) {
        return Err("queries only: one command that has a ? and no ;".to_owned());
    }
    Ok(crate::own_tables::without_heads(&model, send(identifier, command)?))
}

/// Puts `instrument` in the list, in place of one of the same identifier: for the tests that pretend an instrument.
#[cfg(test)]
pub(crate) fn list_for_test(instrument: Value) {
    let mut state = shared().lock().expect("the instrument list");
    state.instruments.retain(|held| held["id"] != instrument["id"]);
    state.instruments.push(instrument);
}

fn listed(identifier: &str) -> Result<Value, String> {
    let state = shared().lock().expect("the instrument list");
    state.instruments.iter().find(|instrument| instrument["id"] == identifier).cloned().map(named_by_hand).ok_or_else(|| "no such instrument: scan again".to_owned())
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
    Ok(crate::own_tables::without_heads(&model(identifier)?, answers.join(";")))
}

/// The settings that wait or are under way, counted for each line. While a line has one, no reading starts on it: a setting
/// goes before any reading (the user, 2027-01-02), and the readings go on after it.
static SETTINGS: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

/// The line an instrument shares with those that must wait for it: a bus with all on it, else its own.
fn line_name(instrument: &Value) -> String {
    let link = instrument["link"].as_str().unwrap_or_default();
    match link {
        "vxi11" | "gpib" => link.to_owned(),
        _ => instrument["id"].as_str().unwrap_or_default().to_owned(),
    }
}

/// Holds the readings of its line back for as long as it lives, also when its thread stops by a panic.
struct Setting(String);

impl Setting {
    fn begin(instrument: &Value) -> Setting {
        let line = line_name(instrument);
        *SETTINGS.lock().expect("the settings").entry(line.clone()).or_default() += 1;
        Setting(line)
    }
}

impl Drop for Setting {
    fn drop(&mut self) {
        let mut settings = SETTINGS.lock().expect("the settings");
        let left = settings.get(&self.0).map_or(0, |count| count.saturating_sub(1));
        if left == 0 {
            settings.remove(&self.0);
        } else {
            settings.insert(self.0.clone(), left);
        }
    }
}

/// Waits until no setting waits or is under way on the line of `instrument`.
fn let_settings_pass(instrument: &Value) {
    let line = line_name(instrument);
    while SETTINGS.lock().expect("the settings").contains_key(&line) {
        thread::sleep(Duration::from_millis(5));
    }
}

/// Sets on the instrument `identifier` what `request` names (settings.rs), before any reading that waits, and gives what
/// the instrument then answers of it. The last snapshot shows it too.
pub fn set(identifier: &str, request: &Value) -> Result<Vec<Value>, String> {
    let instrument = listed(identifier)?;
    let _setting = Setting::begin(&instrument);
    let mut ask = |command: &str| send_to(&instrument, command, crate::usbtmc::node, crate::usbtmc::plugged);
    let readings = crate::settings::apply(instrument["model"].as_str().unwrap_or_default(), request, &mut ask)?;
    crate::snapshot::correct(identifier, &readings);
    Ok(readings)
}

fn send(identifier: &str, command: &str) -> Result<String, String> {
    let instrument = listed(identifier)?;
    let_settings_pass(&instrument);
    send_to(&instrument, command, crate::usbtmc::node, crate::usbtmc::plugged)
}

/// Sends `command` over the link of `instrument`; `node` gives the file of the instrument at a USB port, and `plugged`
/// which device is at that port now.
fn send_to(instrument: &Value, command: &str, node: impl Fn(&str) -> Option<PathBuf>, plugged: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    if instrument["link"] == "serial" {
        let text = |name: &str| instrument[name].as_str().unwrap_or_default().to_owned();
        return crate::serial::ask(&text("device"), command, SERIAL_PATIENCE + patience(command));
    }
    if instrument["link"] == "usb" {
        let port = usb_port(instrument["id"].as_str().unwrap_or_default()).ok_or(NO_USB_FILE)?;
        // asked only of the device the scan listed: no question goes to another one under its name
        if !is_same_device(instrument["usb"].as_str(), plugged(&port).as_deref()) {
            return Err(ANOTHER_USB_DEVICE.to_owned());
        }
        return ask_usb(&port, command, node);
    }
    if instrument["link"] == "gpib" {
        return crate::gpib::ask(crate::gpib::Address::parse(instrument["device"].as_str().unwrap_or_default())?, command, patience(command));
    }
    let address: Ipv4Addr = instrument["host"].as_str().unwrap_or_default().parse().map_err(|_| "this one takes no queries")?;
    // an address set by hand may have become this computer's own since
    if instrument["manual"] == true && crate::addresses::is_own(address) {
        return Err(OWN_ADDRESS.to_owned());
    }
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

/// Tells if the device `now` at a USB port is the one the scan `listed` there (maker, product and serial number, as the
/// bus gives them). An entry of an earlier version lists none, and an unplugged port has none now: neither is refused
/// here, and an unplugged one finds no file to ask.
fn is_same_device(listed: Option<&str>, now: Option<&str>) -> bool {
    match (listed, now) {
        (Some(listed), Some(now)) => listed.is_empty() || listed == now,
        _ => true,
    }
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
            let identity = crate::names::identity(|question| ask_bus(address, &device, question)).unwrap_or_else(|_| format!(",{NO_IDENTITY},,"));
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
            let identity = crate::serial::ask(&path, "*IDN?", SERIAL_PATIENCE + 2500).ok().filter(|identity| identity.split(',').count() >= 3)?;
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
    usb_instruments(listed["devices"].as_array().map(Vec::as_slice).unwrap_or_default(), crate::usbtmc::node, crate::usbtmc::plugged)
}

/// The list entries of the instruments among `devices`; `node` gives the file of the instrument at a port, and `plugged`
/// which device is at that port.
fn usb_instruments(devices: &[Value], node: impl Fn(&str) -> Option<PathBuf>, plugged: impl Fn(&str) -> Option<String>) -> Vec<Value> {
    devices
        .iter()
        .filter(|device| device["instrument"] == true)
        .map(|device| {
            let port = device["port"].as_str().unwrap_or_default();
            let file = node(port);
            let identity = ask_usb(port, "*IDN?", &node);
            let mut entry = usb_entry(device, file.as_deref(), identity);
            // kept so that a later question is asked only of this same device (is_same_device)
            if let Some(device) = plugged(port) {
                entry["usb"] = json!(device);
            }
            entry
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

/// How much longer than the others an instrument on a serial line is waited for, in milliseconds: a 34401A on 100 power
/// line cycles finishes a reading before its answer (3.3 seconds, measured on 2027-01-02).
const SERIAL_PATIENCE: u64 = 3000;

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
    read_answer_until(line, |_| false)
}

/// Reads an answer up to its line end, or to where `ended` says, after a read, that the link itself marked the end of the
/// instrument's message; what has come is kept when the line falls silent without either.
pub fn read_answer_until<Line: Read>(line: &mut Line, ended: impl Fn(&Line) -> bool) -> Result<String, String> {
    let mut answer = Vec::new();
    let mut piece = vec![0u8; LARGEST_ANSWER];
    while !answer.ends_with(b"\n") && answer.len() < LARGEST_ANSWER {
        match line.read(&mut piece) {
            Ok(0) | Err(_) => break,
            Ok(count) => answer.extend_from_slice(&piece[..count]),
        }
        if ended(line) {
            break;
        }
    }
    if answer.len() >= LARGEST_ANSWER && !answer.ends_with(b"\n") {
        return Err(TOO_LONG.to_owned());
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
            return Err(TOO_LONG.to_owned());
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
        if word(&read, 1)? & 4 != 0 || length == 0 {
            break Ok(String::from_utf8_lossy(&answer).trim().to_owned());
        }
        if answer.len() >= LARGEST_ANSWER {
            break Err(TOO_LONG.to_owned());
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
    fn an_answer_that_does_not_fit_is_refused_and_a_whole_one_is_given() {
        let endless = vec![b'1'; super::LARGEST_ANSWER + 1];
        assert_eq!(super::read_answer(&mut endless.as_slice()), Err(super::TOO_LONG.to_owned()));
        assert_eq!(super::read_answer(&mut b"12.5\n".as_slice()), Ok("12.5".to_owned()));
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

    /// A simulated network instrument on the loopback: it keeps each line it is sent, and answers `*IDN?` unless silent.
    fn simulated(silent: bool) -> (crate::addresses::Address, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let address: std::net::SocketAddrV4 = listener.local_addr().expect("an address").to_string().parse().expect("IPv4");
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = heard.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut lines = std::io::BufReader::new(stream);
                let mut line = String::new();
                // until the host hangs up: a silent instrument holds the line open
                while lines.read_line(&mut line).is_ok_and(|count| count > 0) {
                    kept.lock().unwrap().push(line.clone());
                    if !silent && line == "*IDN?\n" {
                        let _ = lines.get_mut().write_all(b"Keysight Technologies,34465A,MY2,A.03\n");
                    }
                    line.clear();
                }
            }
        });
        (crate::addresses::Address::Network(address), heard)
    }

    #[test]
    fn a_simulated_instrument_gives_its_identity_and_takes_only_queries() {
        let (address, heard) = simulated(false);
        let listed = super::address_entry(address, super::identify(address), None);
        assert_eq!((listed["maker"].as_str(), listed["model"].as_str(), listed["serial"].as_str()), (Some("Keysight Technologies"), Some("34465A"), Some("MY2")));
        assert_eq!((listed["missed"].as_u64(), listed.get("error")), (Some(0), None));
        let identifier = listed["id"].as_str().unwrap().to_owned();
        super::shared().lock().unwrap().instruments.push(listed.clone());
        // the loopback is this computer's own, so as an address set by hand it is asked nothing
        assert_eq!(super::query(&identifier, "*IDN?"), Err(super::OWN_ADDRESS.to_owned()));
        // then as a scanned one
        super::shared().lock().unwrap().instruments.iter_mut().filter(|held| held["id"] == listed["id"]).for_each(|held| held["manual"] = false.into());
        assert_eq!(super::query(&identifier, "*IDN?").as_deref(), Ok("Keysight Technologies,34465A,MY2,A.03"));
        for refused in ["OUTPUT ON", "*RST", "*RST;*IDN?", "*TST?", "*IDN?\nOUTPUT ON"] {
            assert!(super::query(&identifier, refused).is_err(), "{refused}");
        }
        assert_eq!(*heard.lock().unwrap(), ["*IDN?\n", "*IDN?\n"]);
    }

    #[test]
    fn a_silent_instrument_stays_listed_with_its_error_and_its_name() {
        let (address, heard) = simulated(true);
        let earlier = serde_json::json!({ "maker": "Keysight Technologies", "model": "34465A", "missed": 0 });
        let once = super::address_entry(address, super::identify(address), Some(&earlier));
        assert_eq!((once["model"].as_str(), once["error"].as_str(), once["missed"].as_u64()), (Some("34465A"), Some("no answer"), Some(1)));
        assert_eq!(*heard.lock().unwrap(), ["*IDN?\n"]);
        let often = super::address_entry(address, Err("no answer".to_owned()), Some(&serde_json::json!({ "missed": 2 })));
        assert_eq!(often["missed"].as_u64(), Some(2));
    }

    #[test]
    fn an_address_set_by_hand_is_listed_once_and_leaves_when_forgotten() {
        let address = crate::addresses::parse("10.0.0.5:5025").unwrap();
        let scanned = super::entry("Maker,Model,1,2", "10.0.0.5".parse().unwrap(), "scpi", 5025, "", "LAN");
        let answers = vec![(address, Ok("Maker,Model,1,2".to_owned()))];
        let listed = super::settle(vec![scanned.clone()], answers.clone(), &[], &[address]);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], "address-10-0-0-5-5025");
        // set while the scan ran, and not asked by it
        assert_eq!(super::settle(Vec::new(), Vec::new(), &listed, &[address]), listed);
        // forgotten while the scan ran
        assert!(super::settle(listed.clone(), answers, &listed, &[]).is_empty());
    }

    #[test]
    fn an_instrument_on_a_board_shows_its_identity_or_why_it_gave_none() {
        let address = crate::addresses::parse("gpib:0:22").unwrap();
        let known = super::address_entry(address, Ok("HEWLETT-PACKARD,3235A,0,1".to_owned()), None);
        assert_eq!((known["id"].as_str(), known["link"].as_str(), known["device"].as_str(), known["model"].as_str()), (Some("address-gpib-0-22"), Some("gpib"), Some("gpib:0:22"), Some("3235A")));
        let lost = super::address_entry(address, Err("/dev/gpib0 is not there".to_owned()), Some(&known));
        assert_eq!((lost["model"].as_str(), lost["error"].as_str(), lost["missed"].as_u64()), (Some("3235A"), Some("/dev/gpib0 is not there"), Some(1)));
    }

    #[test]
    fn a_query_to_an_instrument_on_a_board_goes_to_the_board() {
        // only with no file for board 15, so that nothing is ever sent to a real bus
        if std::path::Path::new("/dev/gpib15").exists() {
            return;
        }
        let address = crate::addresses::parse("gpib:15:22").unwrap();
        let listed = super::address_entry(address, Err("not asked".to_owned()), None);
        super::shared().lock().unwrap().instruments.push(listed);
        let error = super::query("address-gpib-15-22", "*IDN?").expect_err("no board 15");
        // the library's error and the board's both name the installer
        assert!(error.contains("install.sh"), "{error}");
    }

    #[test]
    fn a_kept_address_that_is_now_this_computers_own_is_not_asked() {
        let (address, heard) = simulated(false);
        assert_eq!(super::on_addresses(vec![address]), [(address, Err(super::OWN_ADDRESS.to_owned()))]);
        assert!(heard.lock().unwrap().is_empty());
    }

    fn held(instruments: Vec<serde_json::Value>, scanning: bool) -> super::State {
        super::State { scanning, scanned: false, instruments, set_while_scanning: Vec::new() }
    }

    /// A file of addresses of its own for the test `name`, in a folder to remove afterwards.
    fn scratch_file(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let folder = std::env::temp_dir().join(format!("test-equipment-host-{name}-{}", std::process::id()));
        let file = folder.join("addresses");
        (folder, file)
    }

    #[test]
    fn an_address_is_kept_with_the_identity_a_scan_read_there_and_then_forgotten() {
        let (folder, file) = scratch_file("keep");
        let address = crate::addresses::parse("10.0.0.5:5025").unwrap();
        let scanned = super::entry("Maker,Model,1,2", "10.0.0.5".parse().unwrap(), "scpi", 5025, "", "LAN");
        let mut state = held(vec![scanned], false);
        let listed = super::keep_address(&mut state, &file, address, Err("no answer".to_owned())).expect("kept");
        assert_eq!((listed["model"].as_str(), listed["error"].as_str()), (Some("Model"), Some("no answer")));
        assert_eq!(state.instruments, [listed]);
        assert_eq!(crate::addresses::read(&file), [address]);
        super::drop_address(&mut state, &file, "address-10-0-0-5-5025").expect("forgotten");
        assert!(state.instruments.is_empty() && crate::addresses::read(&file).is_empty());
        assert!(super::drop_address(&mut state, &file, "address-10-0-0-5-5025").is_err());
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn a_scan_does_not_overwrite_an_answer_given_while_it_ran() {
        let (folder, file) = scratch_file("during");
        let address = crate::addresses::parse("10.0.0.5:5025").unwrap();
        let old = vec![(address, Err("no answer".to_owned()))];
        let mut state = held(Vec::new(), true);
        let listed = super::keep_address(&mut state, &file, address, Ok("Maker,Model,1,2".to_owned())).expect("kept");
        super::end_scan(&mut state, Vec::new(), old.clone(), &[address]);
        assert_eq!(state.instruments, [listed]);
        assert!(!state.scanning && state.scanned);
        // a scan that was not overtaken is heard
        state.set_while_scanning.clear();
        super::end_scan(&mut state, Vec::new(), old, &[address]);
        assert_eq!((state.instruments[0]["error"].as_str(), state.instruments[0]["missed"].as_u64()), (Some("no answer"), Some(1)));
        std::fs::remove_dir_all(folder).expect("removed");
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
            let answer = super::send_to(&instrument, "*OPC?", |port| (port == "1-2.4").then(|| file.clone()), |_| None);
            assert_eq!(answer.as_deref(), Ok("1"), "{saved}");
            assert_eq!(std::fs::read(&file).expect("the file"), b"*OPC?\n1\n");
        }
        let unplugged = serde_json::json!({ "id": "usb-1-2-4", "link": "usb", "host": "", "device": file.to_string_lossy() });
        assert_eq!(super::send_to(&unplugged, "*OPC?", |_| None, |_| None), Err(super::NO_USB_FILE.to_owned()));
        std::fs::remove_file(file).expect("removed");
    }

    #[test]
    fn a_usb_query_is_not_sent_to_another_device_at_the_same_port() {
        let file = stand_in("swapped", "*OPC?", "1");
        let untouched = std::fs::read(&file).expect("the file");
        let instrument = serde_json::json!({ "id": "usb-1-2-4", "link": "usb", "host": "", "usb": "0957:1507:MY1" });
        let swapped = super::send_to(&instrument, "*OPC?", |_| Some(file.clone()), |_| Some("0957:1507:MY2".to_owned()));
        assert_eq!(swapped, Err(super::ANOTHER_USB_DEVICE.to_owned()));
        // nothing was written to the other device
        assert_eq!(std::fs::read(&file).expect("the file"), untouched);
        let same = super::send_to(&instrument, "*OPC?", |_| Some(file.clone()), |_| Some("0957:1507:MY1".to_owned()));
        assert_eq!(same.as_deref(), Ok("1"));
        // an entry kept by an earlier version lists no device, and is asked as before
        assert!(super::is_same_device(None, Some("0957:1507:MY2")) && super::is_same_device(Some(""), Some("0957:1507:MY2")));
        assert!(super::is_same_device(Some("0957:1507:MY1"), None));
        std::fs::remove_file(file).expect("removed");
    }

    /// Hands out one piece a read, and counts the reads.
    struct Pieces(Vec<&'static [u8]>, usize);

    impl std::io::Read for Pieces {
        fn read(&mut self, piece: &mut [u8]) -> std::io::Result<usize> {
            let next = self.0.remove(0);
            self.1 += 1;
            piece[..next.len()].copy_from_slice(next);
            Ok(next.len())
        }
    }

    #[test]
    fn an_answer_ends_where_the_link_says_the_message_ended() {
        let pieces = || Pieces(vec![b"#15", b"12345", b"\n", b"not to be read"], 0);
        // the link marks the end after the second read: the answer has no line end, and no third read is made
        let mut marked = pieces();
        assert_eq!(super::read_answer_until(&mut marked, |line| line.1 == 2).as_deref(), Ok("#1512345"));
        assert_eq!(marked.1, 2);
        // a link that marks nothing is read to the line end
        let mut plain = pieces();
        assert_eq!(super::read_answer(&mut plain).as_deref(), Ok("#1512345"));
        assert_eq!(plain.1, 3);
    }

    /// A list of its own, and files of its own in a folder to remove afterwards: nothing of the home folder is used.
    fn own_list(name: &str) -> (&'static super::Mutex<super::State>, super::Places, std::path::PathBuf) {
        let folder = std::env::temp_dir().join(format!("test-equipment-host-{name}-{}", std::process::id()));
        let places = super::Places { addresses: folder.join("settings/addresses"), saved: folder.join("kept/instruments.json") };
        (Box::leak(Box::new(std::sync::Mutex::new(held(Vec::new(), false)))), places, folder)
    }

    fn saved(places: &super::Places) -> Vec<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(&places.saved).expect("the kept list")).expect("a list")
    }

    #[test]
    fn an_address_is_set_and_forgotten_whole_in_files_of_its_own() {
        let (list, places, folder) = own_list("set-whole");
        // set aside for documentation, so not private: refused before anything is asked or written
        assert!(super::set_address_in(list, &places, "192.0.2.1", |_| panic!("not to be asked")).is_err());
        assert!(!folder.exists());
        let address = crate::addresses::parse("169.254.201.77:5555").unwrap();
        if super::is_own(address) {
            return;
        }
        let listed = super::set_address_in(list, &places, " 169.254.201.77:5555\n", |asked| {
            assert_eq!(asked, address);
            Ok("Maker,Model,1,2".to_owned())
        })
        .expect("set");
        assert_eq!((listed["id"].as_str(), listed["model"].as_str(), listed["manual"].as_bool()), (Some("address-169-254-201-77-5555"), Some("Model"), Some(true)));
        assert_eq!(crate::addresses::read(&places.addresses), [address]);
        assert_eq!(saved(&places), [listed.clone()]);
        assert_eq!(list.lock().unwrap().instruments, [listed.clone()]);
        // set again while it is silent: listed once, with the reason and the name it gave before
        let silent = super::set_address_in(list, &places, "169.254.201.77:5555", |_| Err("no answer".to_owned())).expect("set");
        assert_eq!((silent["model"].as_str(), silent["error"].as_str()), (Some("Model"), Some("no answer")));
        assert_eq!(saved(&places), [silent]);
        super::forget_in(list, &places, "address-169-254-201-77-5555").expect("forgotten");
        assert!(list.lock().unwrap().instruments.is_empty() && saved(&places).is_empty() && crate::addresses::read(&places.addresses).is_empty());
        assert!(super::forget_in(list, &places, "address-169-254-201-77-5555").is_err());
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn a_whole_scan_runs_one_at_a_time_and_keeps_its_list() {
        let (list, places, folder) = own_list("scan-whole");
        let kept = crate::addresses::parse("10.0.0.5:5025").unwrap();
        crate::addresses::set(&places.addresses, kept, true).expect("written");
        let (started, has_started) = std::sync::mpsc::channel();
        let (finish, may_finish) = std::sync::mpsc::channel::<()>();
        let scanned = super::entry("Maker,Scanned,1,2", "10.0.0.9".parse().unwrap(), "scpi", 5025, "", "LAN");
        let found = scanned.clone();
        let running = super::start_scan(list, places.clone(), move |addresses| {
            started.send(addresses.clone()).expect("the test waits");
            may_finish.recv().expect("the test lets it finish");
            (vec![found], addresses.into_iter().map(|address| (address, Err("no answer".to_owned()))).collect())
        })
        .expect("no scan ran");
        // the scan is given the addresses set by hand
        assert_eq!(has_started.recv().expect("started"), [kept]);
        assert!(list.lock().unwrap().scanning);
        // a second scan does not start while the first runs
        assert!(super::start_scan(list, places.clone(), |_| panic!("a second scan ran")).is_none());
        // an address set while the scan runs: what it says now stands over what the scan did not ask
        let during = crate::addresses::parse("10.0.0.6:5025").unwrap();
        let by_hand = if super::is_own(during) { None } else { Some(super::set_address_in(list, &places, "10.0.0.6", |_| Ok("Maker,ByHand,3,4".to_owned())).expect("set")) };
        finish.send(()).expect("the scan waits");
        running.join().expect("the scan ended");
        let state = list.lock().unwrap();
        assert!(!state.scanning && state.scanned);
        let models: Vec<&str> = state.instruments.iter().map(|instrument| instrument["model"].as_str().unwrap_or_default()).collect();
        assert_eq!(models, if by_hand.is_some() { vec!["Scanned", "", "ByHand"] } else { vec!["Scanned", ""] });
        assert_eq!(state.instruments[0], { let mut first = scanned; first["missed"] = 0.into(); first });
        assert_eq!((state.instruments[1]["id"].as_str(), state.instruments[1]["error"].as_str()), (Some("address-10-0-0-5-5025"), Some("no answer")));
        // the list is kept for the next start as it stands
        assert_eq!(saved(&places), state.instruments);
        drop(state);
        // and the next scan starts
        let next = super::start_scan(list, places.clone(), |_| (Vec::new(), Vec::new())).expect("the first scan ended");
        next.join().expect("the scan ended");
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn two_questions_to_one_usb_port_take_turns() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (asking, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        // the file is looked up inside the turn; it is not there, so no device is opened
        let node = |_: &str| {
            most.fetch_max(asking.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(50));
            asking.fetch_sub(1, Ordering::SeqCst);
            None
        };
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| assert_eq!(super::ask_usb("9-9", "*OPC?", node), Err(super::NO_USB_FILE.to_owned())));
            }
        });
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_scan_asks_each_usb_instrument_who_it_is() {
        let file = stand_in("scan", "*IDN?", "Agilent Technologies,33220A,MY1,2.02");
        let found = super::usb_instruments(&[serde_json::json!({ "port": "3-1", "instrument": true }), serde_json::json!({ "port": "3-2", "instrument": false })], |_| Some(file.clone()), |port| Some(format!("0957:1507:at {port}")));
        assert_eq!(found.len(), 1);
        // which device it is, so that a later question is asked only of the same one
        assert_eq!(found[0]["usb"], "0957:1507:at 3-1");
        assert_eq!((found[0]["id"].as_str(), found[0]["model"].as_str()), (Some("usb-3-1"), Some("33220A")));
        assert!(std::fs::read(&file).expect("the file").starts_with(b"*IDN?\n"));
        std::fs::remove_file(file).expect("removed");
    }

    #[test]
    fn a_reading_waits_for_the_settings_of_its_line_only() {
        use serde_json::json;
        let (meter, scope, bus_neighbour) = (json!({ "id": "meter", "link": "serial" }), json!({ "id": "scope", "link": "vxi11" }), json!({ "id": "other", "link": "vxi11" }));
        let (first, second) = (super::Setting::begin(&scope), super::Setting::begin(&scope));
        super::let_settings_pass(&meter);
        let waiting = std::thread::spawn(move || super::let_settings_pass(&bus_neighbour));
        drop(first);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!waiting.is_finished());
        drop(second);
        waiting.join().expect("the reading goes on");
    }

    #[test]
    fn finds_bus_addresses() {
        let page = "<option>COM1,488</option><option>gpib7,6</option><option>gpib7,30,0</option><option>gpib7,30,1</option>";
        assert_eq!(super::bus_addresses(page), ["gpib7,6", "gpib7,30,0", "gpib7,30,1"]);
    }
}
