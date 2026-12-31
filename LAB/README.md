# LAB: the test bench's host

`manager/` (Rust, `test-equipment-host`) runs the bench's containers and lists the computer's USB, Ethernet and GPIB
(General Purpose Interface Bus). The face is the `LAB MANAGER` bucket of the XTM, `LAB TEST BENCH` group.

```sh
cargo run --release --manifest-path LAB/manager/Cargo.toml    # http://127.0.0.1:8791/api/lab
```

In a clone that sits inside another Rust workspace, run cargo from outside it (`cd /` first, with the full path to
`Cargo.toml`): cargo takes `[patch]` settings from the folders above and rewrites `Cargo.lock`. `install.sh` does this.

| Address | Does |
|---|---|
| `GET /api/lab` | docker, and each instrument's container state |
| `POST /api/lab/modules/<id or all>/start` and `/stop` (header `X-Lab-Manager: 1`) | runs or stops it |
| `GET /api/lab/stacks`; `POST /api/lab/stacks/<name>/start` and `/stop` | the stacks of a `PODS/` folder beside `LAB/` (none in this repository); they may want settings, a broker or the host network: what docker says shows on the face |
| `GET /api/lab/usb`, `/api/lab/ethernet`, `/api/lab/gpib` | what is plugged in |

The instrument containers answer `/health` only: no instrument is driven yet.

## Instruments

`SCAN` in `LAB MANAGER` searches the local network (port 5025, 5555, VXI-11), an Agilent E5810 LAN/GPIB gateway and USB.
Each instrument gets its own bucket. Queries only (ending in `?`): nothing changes a setting.

A snapshot (`GET` and `POST /api/lab/instruments/<id>/snapshot`) only reads: it leaves out the groups that clear what
they report (`*ESR?`, the error queue, the event registers) and those that trigger a measurement. When 15 groups in a row
fail it gives up and says why in `stopped`.

`NAB` groups (queries chained in one message, `GRAB` the biggest) come from the public repositories
[APK.plugin.instruments.VISA](https://github.com/LikeDotAudio/APK.plugin.instruments.VISA), which `install.sh` fetches into
`~/.config/test-equipment-host/visa`, each family at the commit [visa-commands.pinned](visa-commands.pinned) names. Self-test and calibration commands are never sent.

An instrument a scan does not find (another network, another port) is set by its address: `POST
/api/lab/instruments/address` with `192.168.1.20` or `192.168.1.20:5025` as the body (port 5025 when none is named;
local network addresses only, not this computer's own; a kept one that later becomes this computer's own is not asked). It stays in the list, with the reason in `error` while it does not answer, until
`POST /api/lab/instruments/<id>/forget`. The addresses are kept in `~/.config/test-equipment-host/addresses`. Both
requests carry the header `X-Lab-Manager: 1`.

An instrument on a GPIB (General Purpose Interface Bus) board of this computer is set the same way, with
`gpib:<board>:<primary address>` as the body (`gpib:0:22`); a scan does not search the board's bus. `install.sh` installs
the linux-gpib library; the board is set in `/etc/gpib.conf`. Without the library, or without the board's `/dev/gpibN`
file, the entry's `error` says which is missing. The kernel makes those files when its GPIB module loads, so a board
that is not set up shows as the library's error instead.

USB instruments (USBTMC, USB Test and Measurement Class): `SCAN` asks each one `*IDN?` through its `/dev/usbtmcN` file,
and its bucket takes the same queries. One that does not answer is listed with the reason in `error`. `install.sh` adds
[a udev rule](70-test-equipment-usbtmc.rules) so you may open these files without root. An installation
from before that rule needs `install.sh` run twice: the first run is still the old script, which only fetches the new one.

Serial meters (34401A): `SCAN` sends `SYST:REM`, `*IDN?`, `SYST:LOC` to every USB serial port. Name a meter in its bucket
(or `POST /api/lab/instruments/<id>/alias`, the name as the body). The name is kept in
`~/.config/test-equipment-host/aliases.ini`, the format of APK.plugin.protocol.SERIAL_COM, where a port set otherwise than
the factory's 9600 7E2 XON/XOFF names its own line:

```ini
[port:usb:067b:23a3:SERIALNUMBER]
alias = TOP RIGHT
baud = 19200
data_bits = 8
# parity: N, E or O
parity = N
stop_bits = 1
# flow_control: NONE, XON/XOFF or RTS/CTS
flow_control = NONE
```

A section is titled with the adapter's serial number as above, or `[port:byid:<name in /dev/serial/by-id>]`. Comments go
on their own lines. `install.sh` adds [a udev rule](70-test-equipment-serial.rules) so ModemManager leaves these adapters
alone.

## Checks

None of them needs an instrument, a board or root:

- `cargo test --locked --manifest-path LAB/manager/Cargo.toml`: the host. The GPIB requests go to a stand-in for the
  linux-gpib library (`manager/stand-in/gpib.c`), which the test compiles with `cc`.
- `bash LAB/test-install.sh`: `install.sh` into a scratch root, with stand-ins for `sudo`, `udevadm`, `systemctl` and the
  downloads.
- `python3 LAB/check-dependencies.py`: the licence of each crate, and the advisories the public OSV (Open Source
  Vulnerabilities) database has for its version.
