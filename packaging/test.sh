#!/bin/bash
# SPDX-FileCopyrightText: 2026 darshan64-bit
# SPDX-License-Identifier: MIT

# Installs the package on a computer that is thrown away afterwards, and checks that everything works. A program that
# creates artificial aircraft takes the place of the stick.   packaging/test.sh PACKAGE TRAFFIC [OLDER-PACKAGE]
# GitHub does this. Do not run it on a computer that you use.
set -euo pipefail
package=$(realpath "$1")
traffic=$(realpath "$2")
older=${3:+$(realpath "$3")}
files=$(realpath "$(dirname "$0")/../.github/compatibility.py")

check() { # DESCRIPTION COMMAND...
    if "${@:2}"; then echo "PASS $1"; else echo "FAIL $1"; systemctl status glint --no-pager -l || true; exit 1; fi
}
active() { [ "$(systemctl is-active "$1")" = active ]; }
stopped() { ! active "$1"; }
within() { # SECONDS COMMAND...
    for _ in $(seq "$1"); do if "${@:2}"; then return 0; fi; sleep 1; done; return 1
}
all_aircraft() { python3 "$files" files /run/readsb >/dev/null 2>&1; }

sudo install -m 755 "$traffic" /usr/local/bin/traffic
printf '#!/bin/sh\necho "Tuner gain set to 40.20 dB." >&2\nexec traffic steady=1 seconds=3600\n' | sudo tee /usr/local/bin/rtl_sdr >/dev/null
# Without a fixed gain, the samples come over a connection.
sudo tee /usr/local/bin/rtl_tcp >/dev/null <<'END'
#!/usr/bin/python3
import signal, socket, subprocess, sys
# The real one does not end either when it is asked to. It finishes with its client and waits for the next one.
signal.signal(signal.SIGTERM, signal.SIG_IGN)
server = socket.create_server(("127.0.0.1", int(sys.argv[sys.argv.index("-p") + 1])))
client = server.accept()[0]
client.sendall(b"RTL0\0\0\0\x05\0\0\0\x1d")
subprocess.run(["traffic", "steady=1", "seconds=3600"], stdout=client)
END
sudo chmod 755 /usr/local/bin/rtl_sdr /usr/local/bin/rtl_tcp

if [ -n "$older" ]; then
    echo "== an upgrade from the version before"
    sudo apt-get install -yq "$older" | tail -2
    before=$(glint --version)
    sudo sed -i 's/^DECODER_OPTIONS=.*/DECODER_OPTIONS="--lat 51.5 --lon -0.12"/' /etc/default/glint
    sudo systemctl restart glint
    check "$before works" within 40 all_aircraft
    settings=$(md5sum < /etc/default/glint)
    # Right after a release, both have the same number. Without --reinstall, nothing would happen then.
    sudo apt-get install -yq --reinstall "$package" | tail -2
    echo "$before became $(glint --version)"
    check "the new program is there" cmp /usr/bin/glint <(dpkg-deb --fsys-tarfile "$package" | tar -xO ./usr/bin/glint)
    check "the settings are kept" [ "$settings" = "$(md5sum < /etc/default/glint)" ]
    check "it runs again without being asked" within 10 active glint
    sudo rm -f /run/readsb/aircraft.json
    check "all aircraft are in the files again" within 40 all_aircraft
    sudo apt-get purge -yq glint | tail -1
fi

echo "== a new station"
sudo apt-get install -yq "$package" | tail -4
check "it starts by itself" within 10 active glint
sudo sed -i 's/^DECODER_OPTIONS=.*/DECODER_OPTIONS="--lat 51.5 --lon -0.12"/' /etc/default/glint
sudo systemctl restart glint
check "all aircraft are in the files" within 40 all_aircraft
# The ports that take messages are for this computer only, the others for everybody.
listens() { ss -Hltn "sport = :$1" | awk '{print $4}' | sort | xargs; }
ss -Hltn
check "port 30004 is closed for others" [ "$(listens 30004)" = "127.0.0.1:30004 [::1]:30004" ]
check "port 30104 is closed for others" [ "$(listens 30104)" = "127.0.0.1:30104 [::1]:30104" ]
check "port 30005 is open" [ "$(listens 30005)" = "*:30005" ]
sudo sed -i 's/^NET_OPTIONS=.*/NET_OPTIONS="--net --net-bi-port 0.0.0.0:30004,30104 --net-beast-reduce-out-port 127.0.0.1:30006 --net-http-port 30080 --write-prom \/run\/readsb\/glint.prom"/' /etc/default/glint
sudo systemctl restart glint
check "all aircraft are in the files with other ports" within 40 all_aircraft
check "port 30004 is open when asked for" [ "$(listens 30004)" = "0.0.0.0:30004" ]
check "port 30104 is still closed for others" [ "$(listens 30104)" = "127.0.0.1:30104 [::1]:30104" ]
check "port 30006 sends" [ "$(timeout 5 cat < /dev/tcp/127.0.0.1/30006 | head -c 200 | wc -c)" = 200 ]
check "port 30080 is closed for others" [ "$(listens 30080)" = "127.0.0.1:30080 [::1]:30080" ]
answers() { curl -fs "http://localhost:30080/$1" | grep -q "$2"; }
check "it answers over HTTP" answers "aircraft.json?callsign=GLINT3" '"flight":"GLINT3'
check "the range has an outline" within 20 grep -q '^\[5[0-9]\.' /run/readsb/outline.json
check "the numbers for Prometheus are there" within 20 grep -q '^glint_aircraft_with_position 1[01]$' /run/readsb/glint.prom
driver=$(pgrep -f /usr/local/bin/rtl_tcp)
sudo sed -i 's/--gain auto/--gain 40/' /etc/default/glint
sudo systemctl stop glint
check "it has stopped properly" [ "$(systemctl show -p Result --value glint)" = success ]
check "the driver is gone" [ ! -e "/proc/$driver" ]
sudo systemctl start glint
check "the same with a fixed gain" within 40 all_aircraft
python3 "$files" files /run/readsb
sleep 35
check "it is alive after more than 30 seconds" active glint
check "without a restart" [ "$(systemctl show -p NRestarts --value glint)" = 0 ]
check "it does not run as root" [ "$(ps -o user= -p "$(systemctl show -p MainPID --value glint)")" != root ]
systemd-analyze security glint --no-pager | tail -1
ps -o rss=,comm= -p "$(systemctl show -p MainPID --value glint)"

echo "== the same package once more, as an update"
sudo apt-get install -yq --reinstall "$package" | tail -2
check "it still runs" within 10 active glint
check "the settings are kept" grep -q 51.5 /etc/default/glint

echo "== remove everything"
sudo apt-get purge -yq glint | tail -2
check "the settings are gone" [ ! -e /etc/default/glint ]
check "the service is gone" [ -z "$(systemctl list-unit-files --no-legend 'glint*')" ]
check "the files are gone" [ ! -e /run/readsb ]

echo "== a station that has readsb"
printf 'RECEIVER_OPTIONS="--device 0 --device-type rtlsdr --gain 40 --ppm 0"\nDECODER_OPTIONS="--lat 51.5 --lon -0.12 --max-range 450 --write-json-every 1"\nNET_OPTIONS="--net --net-ri-port 30001 --net-bo-port 30005"\nJSON_OPTIONS="--json-location-accuracy 2 --range-outline-hours 24"\nOTHER=1\n' | sudo tee /etc/default/readsb >/dev/null
printf '[Service]\nExecStart=/bin/sleep infinity\nRuntimeDirectory=readsb\n' | sudo tee /etc/systemd/system/readsb.service >/dev/null
sudo systemctl daemon-reload
sudo systemctl start readsb
sudo apt-get install -yq "$package" | tail -5
check "readsb goes on" active readsb
check "Glint waits" stopped glint
sudo cat /etc/default/glint
check "it has the settings" grep -q -- '--lat 51.5' /etc/default/glint
sudo systemctl enable --now glint
check "Glint takes over" within 10 active glint
check "readsb is stopped" stopped readsb
check "all aircraft are in the files" within 40 all_aircraft
sudo systemctl disable --now glint
sudo systemctl start readsb
check "and back" active readsb
check "Glint is stopped" stopped glint
sudo apt-get purge -yq glint | tail -1
echo "everything works"
