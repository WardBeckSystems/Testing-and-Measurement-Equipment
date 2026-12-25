# LAB: the test bench's host

`manager/` (Rust, `test-equipment-host`) runs the bench's containers and lists the computer's USB, Ethernet and GPIB
(General Purpose Interface Bus). The face is the `LAB MANAGER` bucket of the XTM, `LAB TEST BENCH` group.

```sh
cargo run --release --manifest-path LAB/manager/Cargo.toml    # http://127.0.0.1:8791/api/lab
```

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

`NAB` groups (queries chained in one message, `GRAB` the biggest) come from the public repositories
[APK.plugin.instruments.VISA](https://github.com/LikeDotAudio/APK.plugin.instruments.VISA), which `install.sh` fetches into
`~/.config/test-equipment-host/visa`, each family at the commit [visa-commands.pinned](visa-commands.pinned) names. Self-test and calibration commands are never sent.

Serial meters (34401A, 9600 7E2 XON/XOFF): `SCAN` sends `SYST:REM`, `*IDN?`, `SYST:LOC` to every USB serial port. Name an
adapter in `~/.config/test-equipment-host/aliases.ini`, the format of APK.plugin.protocol.SERIAL_COM.
