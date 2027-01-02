//! The network scanner: which addresses of a range answer, and which of their TCP (Transmission Control Protocol)
//! ports are open.
//!
//! It only opens a connection and closes it: it sends no data. It scans local networks only: the private ranges, and the
//! networks that a port of this computer is in. Why the second: a local network can use addresses that are not private.
//! Any other address belongs to somebody else, and is refused.

use crate::addresses::is_own;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// The most addresses of one scan. Why: Linux keeps only some thousand neighbours of a port, and a scan must not push
/// out the ones that the computer works with.
const MOST_ADDRESSES: usize = 4096;
/// The most connections that one scan tries: about ten minutes when nothing answers.
const MOST_TRIES: usize = 300_000;
/// How many connections are tried at once.
const AT_ONCE: usize = 128;
/// How long a device has to answer, in milliseconds.
const PATIENCE: u64 = 300;

/// A network that a port of this computer is in.
#[derive(Debug, Clone, PartialEq)]
struct Attached {
    port: String,
    address: Ipv4Addr,
    prefix: u32,
}

impl Attached {
    fn holds(&self, address: Ipv4Addr) -> bool {
        let shift = 32 - self.prefix.clamp(1, 32);
        u32::from(self.address) >> shift == u32::from(address) >> shift
    }
}

/// What a scan knows of one device. `hardware` is its MAC (Media Access Control) address, when it is on a network of
/// this computer.
#[derive(Debug, Default, Clone, PartialEq)]
struct Device {
    hardware: String,
    ports: BTreeSet<u16>,
    own: bool,
}

/// One scan: what was asked, how far it is, and what it found.
#[derive(Default)]
struct Scan {
    addresses: String,
    ports: String,
    total: usize,
    tried: AtomicUsize,
    running: AtomicBool,
    stopped: AtomicBool,
    devices: Mutex<BTreeMap<Ipv4Addr, Device>>,
}

fn shared() -> &'static Mutex<Arc<Scan>> {
    static LAST: OnceLock<Mutex<Arc<Scan>>> = OnceLock::new();
    LAST.get_or_init(Mutex::default)
}

/// The networks of this computer's hardware ports, from the lines of `ip -4 -o address`.
fn attached_in(listed: &str) -> Vec<Attached> {
    listed
        .lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let (address, prefix) = words.get(3)?.split_once('/')?;
            Some(Attached { port: (*words.get(1)?).to_owned(), address: address.parse().ok()?, prefix: prefix.parse().ok()? })
        })
        .collect()
}

fn attached() -> Vec<Attached> {
    let listed = Command::new("ip").args(["-4", "-o", "address", "show", "scope", "global"]).output();
    let listed = listed.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default();
    attached_in(&listed).into_iter().filter(|network| std::path::Path::new("/sys/class/net").join(&network.port).join("device").exists()).collect()
}

/// The addresses that `text` names: `10.0.0.5`, `10.0.0.1-50`, `10.0.0.1-10.0.1.20` and `10.0.0.0/24`, with commas between.
fn parse_addresses(text: &str) -> Result<Vec<Ipv4Addr>, String> {
    let mut found = BTreeSet::new();
    for part in text.split([',', ' ', '\n']).map(str::trim).filter(|part| !part.is_empty()) {
        let (first, last) = range_of(part).ok_or_else(|| format!("{part}: write 192.168.1.20, 192.168.1.1-50 or 192.168.1.0/24"))?;
        if last < first {
            return Err(format!("{part}: the last address is before the first"));
        }
        if (last - first) as usize >= MOST_ADDRESSES {
            return Err(format!("{part}: at most {MOST_ADDRESSES} addresses in one scan"));
        }
        found.extend((first..=last).map(Ipv4Addr::from));
    }
    match found.len() {
        0 => Err("write the addresses to scan".to_owned()),
        count if count > MOST_ADDRESSES => Err(format!("at most {MOST_ADDRESSES} addresses in one scan")),
        _ => Ok(found.into_iter().collect()),
    }
}

/// The first and the last address of one part, as numbers.
fn range_of(part: &str) -> Option<(u32, u32)> {
    if let Some((network, prefix)) = part.split_once('/') {
        let network = u32::from(network.parse::<Ipv4Addr>().ok()?);
        let prefix: u32 = prefix.parse().ok().filter(|prefix| (1..=32).contains(prefix))?;
        let others = u32::MAX.checked_shr(prefix).unwrap_or(0);
        let (first, last) = (network & !others, network | others);
        // the first address names the network and the last one is for all its devices
        return Some(if prefix >= 31 { (first, last) } else { (first + 1, last - 1) });
    }
    let Some((first, last)) = part.split_once('-') else {
        let one = u32::from(part.parse::<Ipv4Addr>().ok()?);
        return Some((one, one));
    };
    let first: Ipv4Addr = first.parse().ok()?;
    let last = match last.parse::<u8>() {
        Ok(number) => {
            let [one, two, three, _] = first.octets();
            Ipv4Addr::new(one, two, three, number)
        }
        Err(_) => last.parse().ok()?,
    };
    Some((u32::from(first), u32::from(last)))
}

/// The ports that `text` names: `80` and `5000-5010`, with commas between.
fn parse_ports(text: &str) -> Result<Vec<u16>, String> {
    let mut found = BTreeSet::new();
    for part in text.split([',', ' ', '\n']).map(str::trim).filter(|part| !part.is_empty()) {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        match (first.parse::<u16>(), last.parse::<u16>()) {
            (Ok(first), Ok(last)) if first > 0 && first <= last => found.extend(first..=last),
            _ => return Err(format!("{part}: write a port from 1 to 65535, or 5000-5010")),
        }
    }
    if found.is_empty() { Err("write the ports to scan".to_owned()) } else { Ok(found.into_iter().collect()) }
}

/// Tells if `address` is on a local network.
fn is_local(address: Ipv4Addr, networks: &[Attached]) -> bool {
    address.is_private() || address.is_link_local() || networks.iter().any(|network| network.holds(address))
}

/// The hardware address of a neighbour in the lines of /proc/net/arp (Address Resolution Protocol). The flag 0x0 is a
/// neighbour that did not answer.
fn hardware_in(table: &str, address: Ipv4Addr) -> Option<String> {
    table.lines().skip(1).find_map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let known = words.first()?.parse::<Ipv4Addr>().ok()? == address && *words.get(2)? != "0x0";
        known.then(|| words.get(3).map(|hardware| (*hardware).to_owned())).flatten()
    })
}

#[derive(PartialEq)]
enum Answer {
    Open,
    Closed,
    Nothing,
}

fn try_port(address: Ipv4Addr, port: u16) -> Answer {
    match TcpStream::connect_timeout(&SocketAddr::from((address, port)), Duration::from_millis(PATIENCE)) {
        Ok(_) => Answer::Open,
        Err(error) if error.kind() == ErrorKind::ConnectionRefused => Answer::Closed,
        Err(_) => Answer::Nothing,
    }
}

/// Does `work` for each number below `count`, some at once, until the scan is stopped.
fn share_out(scan: &Scan, count: usize, work: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        for _ in 0..AT_ONCE.min(count) {
            scope.spawn(|| {
                while !scan.stopped.load(Ordering::Relaxed) {
                    let place = next.fetch_add(1, Ordering::Relaxed);
                    if place >= count {
                        break;
                    }
                    work(place);
                }
            });
        }
    });
}

/// Scans `addresses` for `ports`. The first port goes to each address, and tells which devices are there; an address of
/// this computer's own networks with no neighbour is asked nothing more. The other ports go to all devices in turn, so
/// that no device gets them all at once.
fn run(scan: &Scan, addresses: &[Ipv4Addr], ports: &[u16], networks: &[Attached], own: impl Fn(Ipv4Addr) -> bool + Sync) {
    let note = |address: Ipv4Addr, port: u16| -> Answer {
        let answer = try_port(address, port);
        scan.tried.fetch_add(1, Ordering::Relaxed);
        if answer != Answer::Nothing {
            let mut devices = scan.devices.lock().expect("the devices");
            let device = devices.entry(address).or_default();
            if answer == Answer::Open {
                device.ports.insert(port);
            }
        }
        answer
    };
    let (Some((first, rest)), skipped) = (ports.split_first(), ports.len().saturating_sub(1)) else { return };
    let waiting: Mutex<Vec<Ipv4Addr>> = Mutex::default();
    share_out(scan, addresses.len(), |place| {
        let address = addresses[place];
        if own(address) {
            scan.devices.lock().expect("the devices").insert(address, Device { own: true, ..Device::default() });
            scan.tried.fetch_add(1 + skipped, Ordering::Relaxed);
            return;
        }
        let answered = note(address, *first) != Answer::Nothing;
        let neighbour = networks.iter().any(|network| network.holds(address));
        let hardware = hardware_in(&std::fs::read_to_string("/proc/net/arp").unwrap_or_default(), address);
        if neighbour && !answered && hardware.is_none() {
            scan.tried.fetch_add(skipped, Ordering::Relaxed);
            return;
        }
        if let Some(hardware) = hardware {
            scan.devices.lock().expect("the devices").entry(address).or_default().hardware = hardware;
        }
        waiting.lock().expect("the waiting addresses").push(address);
    });
    let mut waiting = waiting.into_inner().expect("the waiting addresses");
    waiting.sort_unstable();
    share_out(scan, waiting.len() * rest.len(), |place| {
        note(waiting[place % waiting.len()], rest[place / waiting.len()]);
    });
}

/// Starts a scan of `asked`: `{"addresses": "10.0.0.0/24", "ports": "22,80,5000-5010"}`.
pub fn start(asked: &str) -> Result<(), String> {
    let asked: Value = serde_json::from_str(asked).map_err(|_| "the request is not JSON (JavaScript Object Notation)".to_owned())?;
    let text = |name: &str| asked[name].as_str().unwrap_or_default().trim().to_owned();
    let (addresses, ports, networks) = (parse_addresses(&text("addresses"))?, parse_ports(&text("ports"))?, attached());
    if let Some(far) = addresses.iter().find(|address| !is_local(**address, &networks)) {
        return Err(format!("{far} is not on a local network of this computer"));
    }
    let total = addresses.len() * ports.len();
    if total > MOST_TRIES {
        return Err(format!("{} addresses with {} ports is too much for one scan: at most {MOST_TRIES} together", addresses.len(), ports.len()));
    }
    let mut last = shared().lock().expect("the last scan");
    if last.running.load(Ordering::SeqCst) {
        return Err("a scan runs: stop it first".to_owned());
    }
    let scan = Arc::new(Scan { addresses: text("addresses"), ports: text("ports"), total, running: AtomicBool::new(true), ..Scan::default() });
    *last = scan.clone();
    thread::spawn(move || {
        /// Ends the scan also when its thread stops by a panic.
        struct Ends(Arc<Scan>);
        impl Drop for Ends {
            fn drop(&mut self) {
                self.0.running.store(false, Ordering::SeqCst);
            }
        }
        let ends = Ends(scan);
        run(&ends.0, &addresses, &ports, &networks, is_own);
    });
    Ok(())
}

pub fn stop() {
    shared().lock().expect("the last scan").stopped.store(true, Ordering::SeqCst);
}

/// The networks of this computer, and the last scan.
pub fn state() -> Value {
    let scan = shared().lock().expect("the last scan").clone();
    let running = scan.running.load(Ordering::SeqCst);
    let devices: Vec<Value> = scan.devices.lock().expect("the devices").iter()
        .map(|(address, device)| json!({ "address": address.to_string(), "hardware": device.hardware, "ports": device.ports, "own": device.own }))
        .collect();
    let networks: Vec<Value> = attached().iter().map(|network| json!({ "port": network.port, "address": network.address.to_string(), "prefix": network.prefix })).collect();
    json!({ "networks": networks, "scanning": running, "stopped": scan.stopped.load(Ordering::SeqCst), "addresses": scan.addresses, "ports": scan.ports,
            "tried": scan.tried.load(Ordering::Relaxed), "total": scan.total, "devices": devices })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn address(text: &str) -> Ipv4Addr {
        text.parse().expect("an address")
    }

    #[test]
    fn a_range_is_read_in_each_form() {
        let count = |text: &str| parse_addresses(text).map(|found| found.len());
        assert_eq!(parse_addresses("10.0.0.5"), Ok(vec![address("10.0.0.5")]));
        assert_eq!(parse_addresses("10.0.0.9-10, 10.0.0.9"), Ok(vec![address("10.0.0.9"), address("10.0.0.10")]));
        assert_eq!(parse_addresses("10.0.0.255-10.0.1.1").map(|found| found[2]), Ok(address("10.0.1.1")));
        assert_eq!((count("10.0.0.77/24"), count("10.0.0.0/31"), count("10.0.0.1/32"), count("10.0.0.0/20")), (Ok(254), Ok(2), Ok(1), Ok(4094)));
        for wrong in ["", "scope.local", "10.0.0.9-1", "10.0.0.0/0", "10.0.0.0/33", "10.0.0.0/16", "0.0.0.0-255.255.255.255", "10.0.0.1-300", "10.0.0.0/21, 10.1.0.0/20"] {
            assert!(parse_addresses(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn ports_are_read_as_numbers_and_ranges() {
        assert_eq!(parse_ports("80, 22 5000-5002,80"), Ok(vec![22, 80, 5000, 5001, 5002]));
        assert_eq!(parse_ports("1-65535").map(|found| found.len()), Ok(65535));
        for wrong in ["", "0", "70000", "9-1", "web"] {
            assert!(parse_ports(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn only_a_local_network_is_scanned() {
        let networks = attached_in("2: enp1s0    inet 44.44.44.175/16 brd 44.44.255.255 scope global enp1s0\n3: odd line");
        assert_eq!(networks, [Attached { port: "enp1s0".to_owned(), address: address("44.44.44.175"), prefix: 16 }]);
        for near in ["44.44.1.2", "10.0.0.5", "192.168.1.1", "172.16.0.1", "169.254.1.1"] {
            assert!(is_local(address(near), &networks), "{near}");
        }
        for far in ["44.45.1.2", "8.8.8.8", "127.0.0.1", "172.32.0.1"] {
            assert!(!is_local(address(far), &networks), "{far}");
        }
        assert!(start(r#"{"addresses":"8.8.8.8","ports":"80"}"#).is_err_and(|error| error.contains("not on a local network")));
        assert!(start(r#"{"addresses":"10.0.0.0/22","ports":"1-65535"}"#).is_err_and(|error| error.contains("too much")));
        assert!(start("10.0.0.1").is_err());
    }

    #[test]
    fn a_neighbour_that_answered_has_a_hardware_address() {
        let table = "IP address HW type Flags HW address Mask Device\n10.0.0.5 0x1 0x2 aa:bb:cc:dd:ee:ff * eth0\n10.0.0.6 0x1 0x0 00:00:00:00:00:00 * eth0\n";
        assert_eq!(hardware_in(table, address("10.0.0.5")).as_deref(), Some("aa:bb:cc:dd:ee:ff"));
        assert_eq!(hardware_in(table, address("10.0.0.6")), None);
        assert_eq!(hardware_in(table, address("10.0.0.50")), None);
    }

    /// The loopback stands in for a network: each of its addresses is this computer, and a closed port refuses at once.
    #[test]
    fn a_scan_finds_the_open_ports_of_each_address() {
        let first = TcpListener::bind("127.0.0.2:0").expect("a free port");
        let second = TcpListener::bind("127.0.0.3:0").expect("a free port");
        let ports = [first.local_addr().unwrap().port(), second.local_addr().unwrap().port()];
        let (scan, addresses) = (Scan::default(), [address("127.0.0.2"), address("127.0.0.3"), address("127.0.0.4"), address("127.0.0.5")]);
        run(&scan, &addresses, &ports, &[], |one| one == address("127.0.0.5"));
        let devices = scan.devices.lock().unwrap();
        assert!(devices[&addresses[0]].ports.contains(&ports[0]) && devices[&addresses[1]].ports.contains(&ports[1]));
        assert!(devices[&addresses[2]].ports.is_empty(), "a device with no open port is listed");
        assert!(devices[&addresses[3]].own, "this computer is listed, and its ports are not tried");
        assert_eq!(scan.tried.load(Ordering::Relaxed), 8);
    }

    #[test]
    fn a_stopped_scan_tries_nothing_more() {
        let scan = Scan { stopped: AtomicBool::new(true), ..Scan::default() };
        run(&scan, &[address("127.0.0.2")], &[1, 2, 3], &[], |_| false);
        assert_eq!(scan.tried.load(Ordering::Relaxed), 0);
    }
}
