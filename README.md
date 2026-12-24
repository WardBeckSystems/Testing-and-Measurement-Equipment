# Testing and Measurement Equipment

The host of the XTM's `LAB MANAGER` bucket. Download at your own risk. Start with [LAB/README.md](LAB/README.md).

The `STACKS` module stays empty here: no stacks are part of this repository.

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
