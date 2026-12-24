//! The bench's instruments, one file each.

pub mod scope;
pub mod spectrum;
pub mod multimeter;
pub mod function;
pub mod signal;
pub mod supply;
pub mod load;
pub mod impedance;
pub mod logic;
pub mod counter;
pub mod audio;
pub mod network;

use crate::driver::Driver;

/// Every instrument, in the bench's order.
pub const DRIVERS: [&Driver; 12] = [
    &scope::DRIVER,
    &spectrum::DRIVER,
    &multimeter::DRIVER,
    &function::DRIVER,
    &signal::DRIVER,
    &supply::DRIVER,
    &load::DRIVER,
    &impedance::DRIVER,
    &logic::DRIVER,
    &counter::DRIVER,
    &audio::DRIVER,
    &network::DRIVER,
];
