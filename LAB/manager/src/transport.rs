//! The link to one instrument, from its address: `tcp:<host>[:port]` (Ethernet), `usb:/dev/usbtmcN` (USB (Universal
//! Serial Bus)) or `gpib:<board>:<address>` (GPIB (General Purpose Interface Bus)).

/// A link that SCPI (Standard Commands for Programmable Instruments) text goes over.
pub trait Link: Send {
    /// Writes one command.
    fn write(&mut self, command: &str) -> Result<(), String>;
    /// Writes one query and gives its answer, with no line end.
    fn query(&mut self, command: &str) -> Result<String, String>;
}

/// Opens the link `address` names.
pub fn open(address: &str) -> Result<Box<dyn Link>, String> {
    Err(format!("no transport for {address} yet"))
}
