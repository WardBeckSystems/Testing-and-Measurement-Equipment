#!/usr/bin/env bash
# Made by Anthony Kuzub — MIT Licence.
# Runs install.sh into a scratch root and checks what it did. Nothing of this computer is changed.
#
#   bash LAB/test-install.sh
#
# How: the installer runs with a PATH that holds only stand-ins and the plain file tools linked below. Each stand-in
# (sudo, udevadm, systemctl, cargo, git, curl, make …) writes down how it was called; `sudo install` and `cmp` work on the
# scratch root in place of `/`. No real sudo, package manager, service manager or network tool can be found.
set -euo pipefail
repository="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
root="$scratch/root" tools="$scratch/tools" record="$scratch/record"
# a space in the path, as in a real one
folder="$scratch/the clone"
mkdir -p "$root/etc/udev/rules.d" "$tools" "$scratch/home" "$scratch/temporary" "$folder"
cp -r "$repository/install.sh" "$folder/"
mkdir "$folder/LAB"
cp "$repository"/LAB/*.rules "$repository/LAB/fetch-commands.sh" "$repository/LAB/visa-commands.pinned" "$folder/LAB/"

for tool in bash cat chmod cp dirname grep gzip mkdir mktemp nproc rm tar; do ln -s "$(command -v "$tool")" "$tools/$tool"; done
real_compare="$(command -v cmp)" real_install="$(command -v install)" real_checksum="$(command -v sha256sum)"

# stand_in <name> <body>: a program that writes down its call, then does <body>
stand_in() {
  printf '#!%s\nprintf "%%s\\n" "%s $*" >> "%s"\n%s\n' "$(command -v bash)" "$1" "$record" "$2" > "$tools/$1"
  chmod +x "$tools/$1"
}
for name in apt-get docker udevadm systemctl make ldconfig depmod groupadd usermod; do stand_in "$name" 'exit 0'; done
stand_in dpkg 'exit 0'
# a kernel release that no computer has: this computer's own /lib/modules/<release>/gpib folder must not decide the test
stand_in uname 'echo 0.0.0-test-install'
stand_in modinfo 'exit 1'
stand_in getent 'exit 2'
stand_in cargo 'while [ $# -gt 0 ]; do [ "$1" = --manifest-path ] && manifest="$2"; shift; done
mkdir -p "$(dirname "$manifest")/target/release"; echo host > "$(dirname "$manifest")/target/release/test-equipment-host"'
stand_in git 'if [ "$1" = init ]; then mkdir -p "$3/.git"; fi'
stand_in curl "[ \"\$1 \$2\" = '-fL -o' ] && cp '$scratch/linux-gpib.tar.gz' \"\$3\""
stand_in cmp "exec '$real_compare' \"\$1\" \"\$2\" \"\${3/#\\/etc\\//$root/etc/}\""
stand_in sudo "if [ \"\$1\" = install ]; then case \"\$5\" in /etc/*) exec '$real_install' \"\$2\" \"\$3\" \"\$4\" '$root'\"\$5\" ;; *) echo 'an install outside /etc'; exit 1 ;; esac; fi
exec \"\$@\""
ln -s "$real_checksum" "$tools/sha256sum"

# an archive built as the linux-gpib release is: two archives in one folder
version="$(grep -oP '^gpib_version=\K.*' "$folder/install.sh")"
packed="$scratch/packed/linux-gpib-$version"
for part in kernel user; do
  mkdir -p "$packed/linux-gpib-$part-$version"
  printf '#!/usr/bin/env bash\nprintf "configure %%s\\n" "$*" >> "%s"\n' "$record" > "$packed/linux-gpib-$part-$version/configure"
  chmod +x "$packed/linux-gpib-$part-$version/configure"
  tar -czf "$packed/linux-gpib-$part-$version.tar.gz" -C "$packed" "linux-gpib-$part-$version"
  rm -r "${packed:?}/linux-gpib-$part-$version"
done
tar -czf "$scratch/linux-gpib.tar.gz" -C "$scratch/packed" "linux-gpib-$version"

failed=0
fail() { echo "✘ $*"; failed=1; }
expect() { local what="$1"; shift; if "$@"; then echo "✔ $what"; else fail "$what"; fi; }
installer() {
  : > "$record"
  result=0
  env -i PATH="$tools" HOME="$scratch/home" USER=somebody TMPDIR="$scratch/temporary" "$tools/bash" "$folder/install.sh" "$@" > "$scratch/said" 2>&1 < "${input:-/dev/null}" || result=$?
}
called() { grep -qF -- "$1" "$record"; }
ran() { grep -q -- "^$1 " "$record"; }
not() { ! "$@"; }
# every file below the root and the home with its content
picture() { (cd "$scratch" && find root home -type f -exec "$real_checksum" {} + | sort); }
line_of() { grep -nF -m1 -- "$1" "$record" | cut -d: -f1; }
before() { [ "$(line_of "$1")" -lt "$(line_of "$2")" ]; }
rules="$root/etc/udev/rules.d"
same_rules() { for rule in serial usbtmc; do "$real_compare" -s "$folder/LAB/70-test-equipment-$rule.rules" "$rules/70-test-equipment-$rule.rules" || return 1; done; }
readable_rules() { [ "$(stat -c %a "$rules"/*.rules | sort -u)" = 644 ]; }

empty="$(picture)"
unchanged() { [ "$result" = 0 ] && [ "$(picture)" = "$empty" ] && not called sudo && not called systemctl && not called cargo; }
installer --dry-run
expect "--dry-run changes nothing" unchanged
expect "--dry-run names both rules" grep -q 'serial.rules 70-test-equipment-usbtmc.rules' "$scratch/said"
echo n > "$scratch/no"
input="$scratch/no" installer
expect "the answer n changes nothing" unchanged
installer --wrong
expect "an unknown option stops it" [ "$result" = 2 ]

installer --yes --no-gpib
expect "it ends well with no GPIB" [ "$result" = 0 ]
expect "both udev rules are installed whole" same_rules
expect "the rules are readable by all, writable by root only" readable_rules
expect "udev reads the rules, then is triggered" before 'udevadm control --reload' 'udevadm trigger'
# the kernel lists a usbtmc file under the subsystem usbmisc, not usb: the rule and the trigger must both say so
expect "the trigger reaches the USB instruments' files" called '--subsystem-match=usbmisc'
expect "the rule matches the subsystem and the name of those files" grep -q '^ACTION!="remove", SUBSYSTEM=="usbmisc", KERNEL=="usbtmc\[0-9\]\*", ' "$rules/70-test-equipment-usbtmc.rules"
expect "the trigger reaches the serial adapters" called '--subsystem-match=usb --subsystem-match=tty'
service="$scratch/home/.config/systemd/user/test-equipment-host.service"
expect "the service starts the host that was built" grep -qF "ExecStart=\"$folder/LAB/manager/target/release/test-equipment-host\"" "$service"
expect "the host that was built is there" [ -f "$folder/LAB/manager/target/release/test-equipment-host" ]
expect "the service is loaded, then restarted" before 'systemctl --user daemon-reload' 'systemctl --user restart test-equipment-host.service'
expect "the service is enabled" called 'systemctl --user enable test-equipment-host.service'
while read -r family commit; do
  case "$family" in ''|'#'*) continue ;; esac
  expect "the $family command files are asked at their pin" called "VISA.$family.git $commit"
done < "$folder/LAB/visa-commands.pinned"
expect "no GPIB driver with --no-gpib" not ran curl

installer --yes --no-gpib
expect "a second run leaves udev alone" not called udevadm
echo '# an older rule' > "$rules/70-test-equipment-usbtmc.rules"
installer --yes --no-gpib
expect "a changed rule is installed again" same_rules
expect "only the changed rule is installed again" not called 'install -m 0644 '"$folder"'/LAB/70-test-equipment-serial.rules'

installer --yes
expect "a GPIB archive with another fingerprint stops it" [ "$result" != 0 ]
expect "nothing of that archive is built" not ran make
rm "$tools/sha256sum"
stand_in sha256sum 'exit 0'
installer --yes
expect "it ends well with GPIB" [ "$result" = 0 ]
expect "the kernel modules are installed" called "linux-gpib-kernel-$version install"
expect "the library is configured for /etc, then installed" before 'configure --sysconfdir=/etc' 'sudo make install'
expect "the group gpib is made and the person joins it" before 'sudo groupadd --system gpib' 'sudo usermod -aG gpib somebody'
expect "no scratch folder is left behind" [ -z "$(ls -A "$scratch/temporary")" ]
stand_in modinfo 'exit 0'
installer --yes
expect "a kernel with its own GPIB modules gets the library only" not called 'linux-gpib-kernel'

[ "$failed" = 0 ] || { echo "The last run said:"; cat "$scratch/said"; exit 1; }
echo "The installer is right."
