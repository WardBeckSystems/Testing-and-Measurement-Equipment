#!/usr/bin/env bash
# Made by Anthony Kuzub — MIT Licence.
# Installs or updates the Testing and Measurement Equipment host and the GPIB (General Purpose Interface Bus) driver.
#
#   bash install.sh             the host and the GPIB driver; run it again to update both
#   bash install.sh --no-gpib   the host only
#   bash install.sh --dry-run   says what it would do, changes nothing
#   bash install.sh --yes       asks no question
set -euo pipefail
# Why the braces: the update pulls a newer copy of this file while it runs; bash reads the whole block first.
{
folder="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

gpib=yes dry_run=no yes=no
for option in "$@"; do
  case "$option" in
    --no-gpib) gpib=no ;;
    --dry-run) dry_run=yes ;;
    --yes) yes=yes ;;
    *) echo "unknown option: $option (--no-gpib, --dry-run, --yes)"; exit 2 ;;
  esac
done

# The linux-gpib release, and the fingerprint of its archive
gpib_version=4.3.7
gpib_fingerprint=b3ff812606865c85b58b012a4218a6fe3b82d177c8c0abc795cb22db41f3ad68
gpib_address="https://sourceforge.net/projects/linux-gpib/files/linux-gpib%20for%203.x.x%20and%202.6.x%20kernels/$gpib_version/linux-gpib-$gpib_version.tar.gz/download"

command -v apt-get >/dev/null || { echo "This installer knows Debian and Ubuntu (apt-get) only. See LAB/README.md."; exit 1; }
command -v cargo >/dev/null || { echo "Rust is missing: install it from https://rustup.rs, then run this again."; exit 1; }

packages=(build-essential curl git)
command -v docker >/dev/null || packages+=(docker.io docker-compose-v2)
# A kernel that carries its own GPIB modules (6.13 and later, when configured) needs only the library
kernel_modules=no
if [ "$gpib" = yes ]; then
  packages+=(flex bison autoconf automake libtool)
  if ! modinfo gpib_common >/dev/null 2>&1 || [ -e "/lib/modules/$(uname -r)/gpib" ]; then
    kernel_modules=yes
    packages+=("linux-headers-$(uname -r)")
  fi
fi
missing=()
for package in "${packages[@]}"; do
  dpkg -s "$package" >/dev/null 2>&1 || missing+=("$package")
done

echo "This will:"
[ ${#missing[@]} -eq 0 ] || echo "  • install the packages (sudo): ${missing[*]}"
echo "  • fetch the instrument command files, at their pinned commits, into ~/.config/test-equipment-host/visa"
echo "  • build the host in $folder and start it at every login (user service test-equipment-host)"
if [ "$gpib" = yes ]; then
  if [ "$kernel_modules" = yes ]; then echo "  • build linux-gpib $gpib_version kernel modules and install them (sudo)"; fi
  echo "  • build the linux-gpib $gpib_version library and install it (sudo), and add you to the group gpib"
fi
[ "$dry_run" = no ] || exit 0
if [ "$yes" = no ]; then
  read -rp "Go on? [Y/n] " answer
  case "$answer" in n*|N*) echo "Stopped: nothing changed."; exit 0 ;; esac
fi

[ ${#missing[@]} -eq 0 ] || sudo apt-get install -y "${missing[@]}"

# A clone updates itself; a downloaded archive is updated by downloading it again
if [ -d "$folder/.git" ]; then git -C "$folder" pull --ff-only || echo "• not updated from GitHub: building what is here"; fi

cargo build --release --locked --manifest-path "$folder/LAB/manager/Cargo.toml"
service_folder="$HOME/.config/systemd/user"
mkdir -p "$service_folder"
cat > "$service_folder/test-equipment-host.service" <<SERVICE
[Unit]
Description=Testing and Measurement Equipment host

[Service]
ExecStart="$folder/LAB/manager/target/release/test-equipment-host"
Restart=on-failure

[Install]
WantedBy=default.target
SERVICE
systemctl --user daemon-reload
systemctl --user enable test-equipment-host.service
systemctl --user restart test-equipment-host.service

# The command files of each family of instrument, at the commits LAB/visa-commands.pinned names.
# The list is read after the update above, so a newer pin takes effect in this same run.
commands="$HOME/.config/test-equipment-host/visa"
mkdir -p "$commands"
while read -r family commit; do
  case "$family" in ''|'#'*) continue ;; esac
  clone="$commands/$family"
  address="https://github.com/LikeDotAudio/APK.plugin.instruments.VISA.$family.git"
  if [ -d "$clone/.git" ] && [ "$(git -C "$clone" rev-parse HEAD 2>/dev/null)" = "$commit" ]; then continue; fi
  if ! { git init --quiet "$clone" && git -C "$clone" fetch --quiet --depth 1 "$address" "$commit" && git -C "$clone" checkout --quiet --detach "$commit"; }; then
    echo "• $family commands not fetched at their pinned commit"
  fi
done < "$folder/LAB/visa-commands.pinned"

if [ "$gpib" = yes ]; then
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  curl -fL -o "$work/linux-gpib.tar.gz" "$gpib_address"
  echo "$gpib_fingerprint  $work/linux-gpib.tar.gz" | sha256sum --check --quiet
  tar -xzf "$work/linux-gpib.tar.gz" -C "$work"
  source_folder="$work/linux-gpib-$gpib_version"
  for part in kernel user; do tar -xzf "$source_folder/linux-gpib-$part-$gpib_version.tar.gz" -C "$source_folder"; done
  if [ "$kernel_modules" = yes ]; then
    make -C "$source_folder/linux-gpib-kernel-$gpib_version" -j"$(nproc)"
    sudo make -C "$source_folder/linux-gpib-kernel-$gpib_version" install
    sudo depmod -a
  fi
  (cd "$source_folder/linux-gpib-user-$gpib_version" && ./configure --sysconfdir=/etc && make -j"$(nproc)" && sudo make install)
  sudo ldconfig
  getent group gpib >/dev/null || sudo groupadd --system gpib
  sudo usermod -aG gpib "$USER"
  echo "✔ GPIB driver installed. Set your board in /etc/gpib.conf, then: sudo gpib_config"
  if command -v mokutil >/dev/null && mokutil --sb-state 2>/dev/null | grep -q enabled; then
    echo "• Secure Boot is on: the kernel refuses unsigned modules until you sign them or turn it off."
  fi
  echo "• Log out and in once, so the group gpib takes effect."
fi
echo "✔ Host running: http://127.0.0.1:8791/api/lab"
exit
}
