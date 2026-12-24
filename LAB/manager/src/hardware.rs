//! What is plugged into this computer, as Linux lists it: USB (Universal Serial Bus) devices, Ethernet ports and
//! GPIB (General Purpose Interface Bus) boards. Read only.

use serde_json::{json, Value};
use std::fs;
use std::path::Path;

fn read(folder: &Path, name: &str) -> String {
    fs::read_to_string(folder.join(name)).unwrap_or_default().trim().to_owned()
}

/// Gives the folders of `folder`, sorted.
fn entries(folder: &str) -> Vec<std::path::PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(folder).map(|listed| listed.flatten().map(|entry| entry.path()).collect()).unwrap_or_default();
    paths.sort();
    paths
}

/// The USB devices, hubs left out; `instrument`: it has a USBTMC (USB Test and Measurement Class) interface.
pub fn usb() -> Value {
    let all = entries("/sys/bus/usb/devices");
    let devices: Vec<Value> = all
        .iter()
        .filter(|path| !read(path, "idVendor").is_empty() && read(path, "bDeviceClass") != "09")
        .map(|path| {
            let port = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            // its interfaces stand beside it as <port>:<configuration>.<number>; application class, subclass 3 is USBTMC
            let instrument = all.iter().any(|interface| {
                interface.file_name().is_some_and(|name| name.to_string_lossy().starts_with(&format!("{port}:")))
                    && read(interface, "bInterfaceClass") == "fe"
                    && read(interface, "bInterfaceSubClass") == "03"
            });
            json!({ "port": port, "vendor": read(path, "idVendor"), "product": read(path, "idProduct"),
                    "maker": read(path, "manufacturer"), "name": read(path, "product"), "instrument": instrument })
        })
        .collect();
    json!({ "devices": devices })
}

/// The network ports that are hardware (no loopback, no bridge, no container side).
pub fn ethernet() -> Value {
    let ports: Vec<Value> = entries("/sys/class/net")
        .iter()
        .filter(|path| path.join("device").exists())
        .map(|path| {
            json!({ "name": path.file_name().map(|name| name.to_string_lossy().into_owned()), "state": read(path, "operstate"),
                    "address": read(path, "address"), "megabits": read(path, "speed") })
        })
        .collect();
    json!({ "ports": ports })
}

/// The GPIB boards the linux-gpib driver gives (/dev/gpib0 …).
pub fn gpib() -> Value {
    let boards: Vec<Value> = entries("/dev")
        .iter()
        .filter_map(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()))
        .filter(|name| name.strip_prefix("gpib").is_some_and(|number| !number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit())))
        .map(|name| json!({ "board": name }))
        .collect();
    let driver = Path::new("/sys/module/gpib_common").exists();
    json!({ "driver": driver, "boards": boards })
}
