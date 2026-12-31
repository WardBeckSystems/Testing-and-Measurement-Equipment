# Testing and Measurement Equipment

The host of the XTM's `LAB MANAGER` bucket. Download at your own risk. Start with [LAB/README.md](LAB/README.md).

The `STACKS` module stays empty here: no stacks are part of this repository.

## Manual

**What it is for.** This program finds the instruments of your test bench and gives their readings to the XTM: multimeters,
oscilloscopes, power supplies and others.

**How it works.** The lab host runs on your computer and answers only there, at `127.0.0.1`, port 8791. It searches the
local network, a GPIB (General Purpose Interface Bus) gateway, USB and serial ports. It sends only questions to the
instruments, so it does not change a setting. The face is LAB MANAGER in the footer group LAB TEST BENCH of the XTM.

### How to see your first instrument

1. Install the host (see [Install](#install)).
2. Switch the instrument on and connect it to the network or to USB.
3. Open the XTM on the same computer, then LAB TEST BENCH, LAB MANAGER.
4. Push SCAN.
5. Click the name of the instrument.

The instrument has its own bucket. The page of its kind, such as MULTIMETER, shows its readings.

### How to add an instrument that SCAN does not find

1. Read the address on the instrument.
2. Type it in the address field, for example `10.0.0.5:5025` or `gpib:0:22`.
3. Push ADD.

The instrument stays in the list. When it does not answer, its line gives the reason.

### How to ask an instrument a question

1. Open the bucket of the instrument.
2. Type the question at QUERY, with `?` at the end.
3. Push ASK.

The answer shows under the field.

### When it does not work

| What you see | Cause | What to do |
|---|---|---|
| LAB MANAGER shows NO LAB HOST ON THIS COMPUTER. | The host is not installed or does not run. | Run `bash install.sh`. |
| LAB MANAGER shows UPDATE THE HOST. | The host is older than the XTM. | Do the steps of [Update](#update). |
| A USB instrument is in the list with an error. | Your user cannot open its file. | Run `bash install.sh` again, then connect the instrument again. |
| A GPIB instrument gives an error of the library. | The driver or the board is not set up. | Set the board in `/etc/gpib.conf`: see [GPIB driver](#gpib-driver). |

[LAB/README.md](LAB/README.md) has the settings of serial meters, the addresses and the programming interface.

## Install

Debian and Ubuntu. Needs [Rust](https://rustup.rs).

```sh
git clone https://github.com/WardBeckSystems/Testing-and-Measurement-Equipment.git
cd Testing-and-Measurement-Equipment
bash install.sh
```

One installer: the host (a user service), Docker if it is missing, and the GPIB (General Purpose Interface Bus) driver.
`--dry-run` shows the list first; `--no-gpib` leaves the driver out.

## Update

```sh
bash install.sh
```

A clone pulls the newest version first. With a downloaded zip: download it again, then run it.

## GPIB driver

[linux-gpib](https://linux-gpib.sourceforge.io/), installed by `install.sh`. Set your board in `/etc/gpib.conf`. Run the
installer again after a kernel update.
