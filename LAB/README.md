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
| `GET /api/lab/network` | the networks of this computer, and the last network scan: its progress, and the devices with their open ports |
| `POST /api/lab/network/scan` (the header; body `{"addresses": "192.168.1.0/24", "ports": "22,80,5000-5010"}`) and `/stop` | scans a range of a local network; at most 4096 addresses, and 300000 connections |

The instrument containers answer `/health` only: no instrument is driven yet.

## Instruments

`SCAN` in `LAB MANAGER` searches the local network (port 5025, 5555, VXI-11), an Agilent E5810 LAN/GPIB gateway and USB.
Each instrument gets its own bucket. A reading only asks (a question ending in `?`). A setting goes through
`POST /api/lab/instruments/<id>/set` (header `X-Lab-Manager: 1`): `{"control","key"}`, `{"control","value"}` or
`{"control","steps"}`. What is sent is only ever a message of `commands/panel-settings.json`, with at most one number in
it, inside its limits; the answer is what the instrument then says of the setting. `GET …/<id>/controls` lists what an
instrument takes: 54641D, N9340B, 34401A, 4263A, 33220A and 33210A have a table, every other model takes nothing. A
setting goes before any reading that waits, and the readings go on after it.

A snapshot (`GET` and `POST /api/lab/instruments/<id>/snapshot`) only reads: it leaves out the groups that clear what
they report (`*ESR?`, the error queue, the event registers) and those that trigger a measurement. When 15 groups in a row
fail it gives up and says why in `stopped`.

A snapshot is whole or steady. The whole one (`POST .../snapshot`) asks every group, and marks with `"changes": true`
each value whose asking changes what the instrument does: a group that sets something before it asks (which waveform,
which measurement source), `READ?`, and `MEASure` on an oscilloscope or an analyzer. The steady one (`POST
.../snapshot/steady`) asks only the other groups; the marked values stay from the last whole snapshot, each with
`"held": true`. A face asks the steady one by itself and the whole one only when a person presses.

A model is found as its maker writes it: `DSO-X 2002A` has the command file of the folder `DSOX2002A`, and `DSA815` that
of `DSA815-TG`. For the models with no command file in those repositories, [commands](commands) holds query tables of
this repository, built into the program: the Keysight InfiniiVision 3000 X-Series (and the digital channels of its MSO
models), the Rigol DL3000 loads, the Keysight E4980A, the Keysight EXG and MXG X-Series signal generators and the Rohde &
Schwarz UPV. They were written from the manuals and were not tried on an instrument. The 33521A and 33522A take the
command file of the 33521B and 33522B.

An instrument seldom names itself as its folder does. `manager/src/names.rs` takes `MODEL 2400`, `HP8560A`, `E36312A` and
`8960 Series 10 E5515C` to the folders `2400`, `8560A`, `E36300 Series` and `E5515C`. One that does not know `*IDN?` is asked
`ID?`, `IDN?` and `ID`. One that cannot say its model at all (the HP 8903) is named by a person: `POST .../<id>/model`.

Most command files hold the questions of their family, also for a model that speaks another language. A table in
[commands](commands) with `"instead": true` takes the place of the installed file for those: the HP 8560, 8566, 8568 and
8590 analyzers, the HP 3458A, 603xA, 8720, 8753, 3235 and 8903, the Keithley 2600B, the E5270B, the N6700 and the Tektronix
oscilloscopes. `"headed": true` takes the name of the question off each answer. They were not tried on an instrument.

These have no remote control at all, and no host can read them: the E3610A, E3615A, E3620A and E3630A supplies.

[simulator](simulator) holds one pretended instrument for each bucket of the bench (identity and answers, by hand from
the manuals). `cargo test` runs each through the host: identity, a whole snapshot, a steady snapshot, and that the
steady one sends no command and starts no measurement. With `LAB_RECORD_SNAPSHOTS=<folder>` it writes each snapshot as
a file, which the console's screen check reads (`Lab-Bench/fixtures` of the XTM (Ward-Beck XTM console)).

`NAB` groups (queries chained in one message, `GRAB` the biggest) come from the public repositories
[APK.plugin.instruments.VISA](https://github.com/LikeDotAudio/APK.plugin.instruments.VISA), which `install.sh` fetches into
`~/.config/test-equipment-host/visa`, each family at the commit [visa-commands.pinned](visa-commands.pinned) names. Self-test and calibration commands are never sent.

An instrument a scan does not find (another network, another port) is set by its address: `POST
/api/lab/instruments/address` with `192.168.1.20` or `192.168.1.20:5025` as the body (port 5025 when none is named;
local network addresses only, not this computer's own; a kept one that later becomes this computer's own is not asked). It stays in the list, with the reason in `error` while it does not answer, until
`POST /api/lab/instruments/<id>/forget`. The addresses are kept in `~/.config/test-equipment-host/addresses`. Both
requests carry the header `X-Lab-Manager: 1`.

The limits of an address set by hand: a written IPv4 (Internet Protocol version 4) address of a private or link-local
network, never a host name; any port from 1 to 65535; at most 32 addresses. So a page that may use the API can have
the host ask `*IDN?` and one-line queries at any address and port of your local networks, and nowhere else.

An instrument on a GPIB (General Purpose Interface Bus) board of this computer is set the same way, with
`gpib:<board>:<primary address>` as the body (`gpib:0:22`); a scan does not search the board's bus. `install.sh` installs
the linux-gpib library; the board is set in `/etc/gpib.conf`. Without the library, or without the board's `/dev/gpibN`
file, the entry's `error` says which is missing. The kernel makes those files when its GPIB module loads, so a board
that is not set up shows as the library's error instead.

USB instruments (USBTMC, USB Test and Measurement Class): `SCAN` asks each one `*IDN?` through its `/dev/usbtmcN` file,
and its bucket takes the same queries. One that does not answer is listed with the reason in `error`. `install.sh` adds
[a udev rule](70-test-equipment-usbtmc.rules) so you may open these files without root. An installation
from before that rule needs `install.sh` run twice: the first run is still the old script, which only fetches the new one.

What that rule gives: the person at the computer, and the group `plugdev`, may open a USB instrument's file. A program
of theirs that opens the file itself can send it any command; the queries-only guard is the host's, for what comes
through the API.

An answer of a USB instrument ends at its line end, or where the Linux driver says the instrument ended its message, so
an answer with no line end (a block of data) is not waited on for the driver's five seconds. A question goes only to the
device the scan listed at that USB port (maker, product and serial number as the bus gives them): after one instrument is
changed for another at the same port, the entry's query says to scan again.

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
