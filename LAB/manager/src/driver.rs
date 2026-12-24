//! What one instrument offers, as data: its controls and its readings, each with its SCPI (Standard Commands for
//! Programmable Instruments) text. One file for each instrument in `drivers/`; `instrument.rs` serves it.

/// One control. `command` is what is written, `{value}` replaced by the value asked for.
pub struct Control {
    pub id: &'static str,
    pub label: &'static str,
    pub command: &'static str,
    pub kind: Kind,
}

/// The values a control takes: nothing else is ever written to the instrument.
pub enum Kind {
    /// One of these words, each as (the face's name, what is written).
    Choice(&'static [(&'static str, &'static str)]),
    /// A number in this range, in `unit`.
    Number { minimum: f64, maximum: f64, unit: &'static str },
    /// A button: it has no value.
    Action,
}

/// One value read from the instrument.
pub struct Reading {
    pub id: &'static str,
    pub label: &'static str,
    pub query: &'static str,
    pub unit: &'static str,
}

/// One instrument: `model` names the command set its texts were written for.
pub struct Driver {
    /// The bench's bucket id (XTM (Ward-Beck XTM console) src/app/bench-buckets.ts).
    pub id: &'static str,
    pub model: &'static str,
    pub controls: &'static [Control],
    pub readings: &'static [Reading],
}
