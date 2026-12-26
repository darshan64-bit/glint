# SPDX-FileCopyrightText: 2026 darshan64-bit
# SPDX-License-Identifier: MIT

"""Checks what other programs make of the artificial aircraft in examples/traffic.rs. See workflows/compatibility.yml."""
import glob
import json
import os
import subprocess
import sys
import time


def files(folder):
    """The files are complete and contain all aircraft."""
    aircraft = json.load(open(f"{folder}/aircraft.json"))["aircraft"]
    names = {plane.get("flight", "").strip() for plane in aircraft}
    print(len(aircraft), "aircraft, callsigns:", sorted(names))
    assert len(aircraft) == 12 and "GLINT3" in names
    assert sum("lat" in plane for plane in aircraft) == 11
    for name in ("receiver", "stats", "status"):
        print(name, sorted(json.load(open(f"{folder}/{name}.json"))))


def look(url, picture, rows_of_the_list, expected):
    """A map with a list of aircraft."""
    from selenium import webdriver

    options = webdriver.ChromeOptions()
    for option in ("--headless=new", "--no-sandbox", "--window-size=1400,900"):
        options.add_argument(option)
    options.set_capability("goog:loggingPrefs", {"browser": "ALL"})
    browser = webdriver.Chrome(options=options)
    browser.get(url)
    rows, start = [], time.time()
    while time.time() - start < 90 and len(rows) < expected:
        time.sleep(3)
        rows = browser.execute_script(f"return [...document.querySelectorAll('{rows_of_the_list}')].filter(r => r.offsetParent && r.innerText.trim()).map(r => r.innerText.replace(/\\s+/g, ' ').trim())")
    # The map takes longer than the list.
    time.sleep(12)
    browser.save_screenshot(picture)
    print(url, "shows", len(rows), "aircraft after", round(time.time() - start), "s")
    for row in rows:
        print("  ", row)
    for entry in browser.get_log("browser"):
        print("   console:", entry["level"], entry["message"][:200])
    browser.quit()
    assert len(rows) == expected, "aircraft are missing"
    assert any("GLINT3" in row for row in rows)


def piaware(program):
    """The part of FlightAware's piaware that reads from the decoder. It says what it would report, and nothing is sent."""
    start = [program, "--net-bo-ipaddr", "127.0.0.1", "--net-bo-port", "30005", "--lat", "51.5", "--lon", "-0.12", "--stdout"]
    try:
        text = subprocess.run(start, stdout=subprocess.PIPE, timeout=75, check=False).stdout
    except subprocess.TimeoutExpired as over:
        text = over.stdout or b""
    seen = {}
    for line in text.decode().splitlines():
        parts = line.split("\t")
        report = dict(zip(parts[::2], parts[1::2]))
        if "hexid" in report:
            seen.setdefault(report["hexid"], {}).update(report)
    print(len(text.splitlines()), "reports about", len(seen), "aircraft")
    for address, report in sorted(seen.items()):
        print("  ", address, {name: value for name, value in report.items() if name not in ("_v", "clock", "hexid")})
    assert len(seen) == 12, "aircraft are missing"
    assert sum("position" in report for report in seen.values()) == 11, "positions are missing"
    assert any("GLINT3" in report.get("ident", "") for report in seen.values()), "callsigns are missing"


def graphs(folder):
    """The database behind the graphs contains numbers."""
    missing = []
    for file in sorted(glob.glob(f"{folder}/**/*.rrd", recursive=True)):
        if "1090" not in file:
            continue
        last = subprocess.run(["rrdtool", "lastupdate", file], capture_output=True, text=True, check=True).stdout.split("\n")[-2]
        print(os.path.relpath(file, folder), last.split(": ")[1])
        if "U" in last.split(": ")[1].split():
            missing.append(file)
    print("without a number:", missing)


command, *rest = sys.argv[1:]
if command == "map":
    look(*rest, "#planesTable tbody tr", 12)
elif command == "mysky":
    # Its list contains the aircraft whose place is known.
    look(*rest, ".row", 11)
else:
    {"files": files, "graphs": graphs, "piaware": piaware}[command](*rest)
