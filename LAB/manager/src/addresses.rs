//! The instruments a person names by address, for those a scan does not find, one a line in the file `addresses` of the
//! host's settings folder: `<host>[:port]` of SCPI (Standard Commands for Programmable Instruments) over TCP (Transmission
//! Control Protocol), on a local network only, or `gpib:<board>:<primary address>` on a GPIB (General Purpose Interface
//! Bus) board of this computer.

use crate::gpib;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::path::{Path, PathBuf};

/// The port of an address that names none.
const SCPI_PORT: u16 = 5025;
/// The most addresses the file keeps: each is asked again at every scan.
const MOST_ADDRESSES: usize = 32;

/// Where an instrument set by hand is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Address {
    Network(SocketAddrV4),
    Gpib(gpib::Address),
}

impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Address::Network(address) => address.fmt(formatter),
            Address::Gpib(address) => address.fmt(formatter),
        }
    }
}

/// The address `text` names.
pub fn parse(text: &str) -> Result<Address, String> {
    if text.trim().starts_with("gpib:") {
        gpib::Address::parse(text).map(Address::Gpib)
    } else {
        parse_network(text).map(Address::Network)
    }
}

/// An IPv4 (Internet Protocol version 4) address of a local network, and a port.
fn parse_network(text: &str) -> Result<SocketAddrV4, String> {
    let (host, port) = match text.trim().split_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok().filter(|port| *port > 0)),
        None => (text.trim(), Some(SCPI_PORT)),
    };
    let host: Ipv4Addr = host.parse().map_err(|_| "write the address as 192.168.1.20 or 192.168.1.20:5025".to_owned())?;
    let port = port.ok_or("the port is a number from 1 to 65535")?;
    if !(host.is_private() || host.is_link_local()) {
        return Err("only an instrument on a local network".to_owned());
    }
    Ok(SocketAddrV4::new(host, port))
}

/// Tells if `host` is an address of this computer itself: only such an address can be bound. Why: a private address can
/// be this computer's own, where services that only the local network should reach also listen.
pub fn is_own(host: Ipv4Addr) -> bool {
    UdpSocket::bind((host, 0)).is_ok()
}

pub fn file() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/test-equipment-host/addresses")
}

/// The addresses `file` keeps; a line that is none is passed over.
pub fn read(file: &Path) -> Vec<Address> {
    std::fs::read_to_string(file).unwrap_or_default().lines().filter_map(|line| parse(line).ok()).collect()
}

/// Keeps `address` in `file` (`keep`), or takes it out.
pub fn set(file: &Path, address: Address, keep: bool) -> Result<(), String> {
    let mut addresses = read(file);
    addresses.retain(|kept| *kept != address);
    if keep {
        if addresses.len() >= MOST_ADDRESSES {
            return Err(format!("at most {MOST_ADDRESSES} addresses: forget one first"));
        }
        addresses.push(address);
    }
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    let text: String = addresses.iter().map(|address| format!("{address}\n")).collect();
    std::fs::write(file, text).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    fn network(text: &str) -> super::Address {
        super::Address::Network(text.parse().unwrap())
    }

    #[test]
    fn an_address_of_the_local_network_is_taken() {
        assert_eq!(super::parse(" 192.168.1.20\n"), Ok(network("192.168.1.20:5025")));
        assert_eq!(super::parse("10.0.0.5:5555"), Ok(network("10.0.0.5:5555")));
        assert_eq!(super::parse("169.254.3.4"), Ok(network("169.254.3.4:5025")));
        assert_eq!(super::parse("gpib:0:22").map(|address| address.to_string()), Ok("gpib:0:22".to_owned()));
        for wrong in ["8.8.8.8", "127.0.0.1:22", "scope.local", "192.168.1.20:0", "192.168.1.20:70000", "192.168.1.20 5025", ""] {
            assert!(super::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn this_computers_own_address_is_known() {
        assert!(super::is_own("127.0.0.1".parse().unwrap()));
        // set aside for documentation (TEST-NET-1): no computer has it
        assert!(!super::is_own("192.0.2.1".parse().unwrap()));
    }

    #[test]
    fn the_file_keeps_each_address_once_and_forgets_it() {
        let folder = std::env::temp_dir().join(format!("test-equipment-host-addresses-{}", std::process::id()));
        let file = folder.join("addresses");
        let (first, second) = (network("10.0.0.5:5025"), super::parse("gpib:0:22").unwrap());
        for address in [first, second, first] {
            super::set(&file, address, true).expect("written");
        }
        assert_eq!(super::read(&file), [second, first]);
        super::set(&file, second, false).expect("written");
        assert_eq!(super::read(&file), [first]);
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn the_file_takes_no_more_than_the_most_addresses() {
        let folder = std::env::temp_dir().join(format!("test-equipment-host-most-addresses-{}", std::process::id()));
        let file = folder.join("addresses");
        let address = |last: usize| network(&format!("10.0.0.{last}:5025"));
        for last in 1..=super::MOST_ADDRESSES {
            super::set(&file, address(last), true).expect("written");
        }
        assert!(super::set(&file, address(super::MOST_ADDRESSES + 1), true).is_err());
        super::set(&file, address(1), true).expect("one already kept is set again");
        assert_eq!(super::read(&file).len(), super::MOST_ADDRESSES);
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
