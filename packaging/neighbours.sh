#!/bin/bash
# SPDX-FileCopyrightText: 2026 darshan64-bit
# SPDX-License-Identifier: MIT

# Installs Glint on a computer that has the real readsb and dump1090-fa, and checks that it does not harm them: it waits,
# takes over when it is told to, and gives the place back.   packaging/neighbours.sh PACKAGE TRAFFIC
# GitHub does this. Do not run it on a computer that you use.
set -euo pipefail
package=$(realpath "$1")
traffic=$(realpath "$2")
files=$(realpath "$(dirname "$0")/../.github/compatibility.py")

check() { # DESCRIPTION COMMAND...
    if "${@:2}"; then echo "PASS $1"; else echo "FAIL $1"; systemctl status glint readsb dump1090-fa --no-pager -l || true; exit 1; fi
}
state() { systemctl is-active "$1" || true; }
active() { [ "$(state "$1")" = active ]; }
stopped() { case "$(state "$1")" in inactive | failed) return 0;; esac; return 1; }
within() { # SECONDS COMMAND...
    for _ in $(seq "$1"); do if "${@:2}"; then return 0; fi; sleep 1; done; return 1
}
all_aircraft() { python3 "$files" files /run/readsb >/dev/null 2>&1; }
fresh() { [ -n "$(find "$1" -newermt '-5 seconds' 2>/dev/null)" ]; }
untouched() { sudo cmp /etc/default/readsb /tmp/readsb.before && sudo cmp /etc/default/dump1090-fa /tmp/dump1090-fa.before; }

# Takes the place of the stick, only for Glint.
sudo install -m 755 "$traffic" /usr/local/bin/traffic
printf '#!/bin/sh\necho "Tuner gain set to 40.20 dB." >&2\nexec traffic steady=1 seconds=3600\n' | sudo tee /usr/local/bin/rtl_sdr >/dev/null
sudo chmod 755 /usr/local/bin/rtl_sdr

readsb --version
dpkg-query -W -f '${Package} ${Version}\n' dump1090-fa
sudo readsb-set-location 51.5 -0.12 >/dev/null
sudo readsb-gain 40 >/dev/null
enabled=$(systemctl is-enabled readsb dump1090-fa || true)
sudo cp /etc/default/readsb /tmp/readsb.before
sudo cp /etc/default/dump1090-fa /tmp/dump1090-fa.before

echo "== Glint comes"
sudo apt-get install -yq "$package" | tail -5
check "Glint waits" stopped glint
check "their settings are untouched" untouched
check "they still start with the computer" [ "$enabled" = "$(systemctl is-enabled readsb dump1090-fa || true)" ]
grep -E '^[A-Z]+_OPTIONS=' /etc/default/glint
check "Glint has the place of the antenna" grep -q -- '--lat 51.5' /etc/default/glint
check "and the amplification" grep -q -- '--gain 40' /etc/default/glint

# There is no stick here. So from now on, the others work without one.
sudo sed -i 's/^RECEIVER_OPTIONS=.*/RECEIVER_OPTIONS="--net-only"/' /etc/default/readsb
sudo sed -i 's/^RECEIVER=.*/RECEIVER=none/' /etc/default/dump1090-fa
sudo systemctl stop dump1090-fa
sudo systemctl restart readsb
check "readsb runs" within 10 active readsb
check "readsb writes its files" within 20 fresh /run/readsb/aircraft.json

echo "== from readsb to Glint and back"
sudo systemctl enable --now glint
check "Glint takes over" within 10 active glint
check "readsb is stopped" within 10 stopped readsb
check "all aircraft are in the files" within 40 all_aircraft
sudo systemctl disable --now glint
sudo systemctl start readsb
check "readsb runs again" within 10 active readsb
check "readsb writes its files again" within 20 fresh /run/readsb/aircraft.json
check "Glint is stopped" stopped glint

echo "== from dump1090-fa to Glint and back"
sudo systemctl stop readsb
sudo systemctl start dump1090-fa
check "dump1090-fa runs" within 10 active dump1090-fa
check "dump1090-fa writes its files" within 20 fresh /run/dump1090-fa/aircraft.json
sudo systemctl enable --now glint
check "Glint takes over" within 10 active glint
check "dump1090-fa is stopped" within 10 stopped dump1090-fa
check "all aircraft are in the files" within 40 all_aircraft
sudo systemctl disable --now glint
sudo systemctl start dump1090-fa
check "dump1090-fa runs again" within 10 active dump1090-fa
check "dump1090-fa writes its files again" within 20 fresh /run/dump1090-fa/aircraft.json
check "Glint is stopped" stopped glint

echo "== Glint goes"
sudo systemctl stop dump1090-fa
sudo systemctl start readsb
sudo apt-get purge -yq glint | tail -2
check "readsb does not notice" active readsb
check "it still writes its files" within 10 fresh /run/readsb/aircraft.json
check "they still start with the computer" [ "$enabled" = "$(systemctl is-enabled readsb dump1090-fa || true)" ]
echo "everything works"
