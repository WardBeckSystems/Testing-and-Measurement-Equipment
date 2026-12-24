# Testing and Measurement Equipment

The host of the XTM's `LAB MANAGER` bucket. Download at your own risk. Start with [LAB/README.md](LAB/README.md).

The `STACKS` module stays empty here: no stacks are part of this repository.

## Install

Needs [Rust](https://rustup.rs) and Docker.

```sh
git clone https://github.com/WardBeckSystems/Testing-and-Measurement-Equipment.git
cd Testing-and-Measurement-Equipment
cargo run --release --manifest-path LAB/manager/Cargo.toml
```

## Update

Stop the host (Control + C), then in the same folder:

```sh
git pull
cargo run --release --manifest-path LAB/manager/Cargo.toml
```

With a downloaded zip instead of a clone: download it again and run the same `cargo run` line.

## GPIB driver

GPIB (General Purpose Interface Bus) boards need the [linux-gpib](https://linux-gpib.sourceforge.io/) kernel driver.
