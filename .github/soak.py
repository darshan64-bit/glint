#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 darshan64-bit
# SPDX-License-Identifier: MIT

"""Many days in a few hours: Glint gets the same five minutes of artificial traffic again and again, as fast as it can.

    .github/soak.py GLINT TRAFFIC [DAYS [AIRCRAFT]]

Meanwhile other programs come and go, fall asleep, and send rubbish. Glint must stay as small as it was, and every hour
must bring as many messages as the one before. The result is a line in Markdown.
"""
import contextlib
import json
import mmap
import os
import random
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time

glint, traffic = sys.argv[1:3]
days, aircraft = (float(value) for value in (sys.argv[3:] + ["1", "60"][len(sys.argv) - 3:]))
MINUTES, RATE = 5, 2 * 2_400_000
BEAST, RAW, SBS, INPUT = 42005, 42002, 42003, 42004
folder = tempfile.mkdtemp(dir="/dev/shm")
recording = os.path.join(folder, "recording.iq")
visits = {"visitors": 0, "sleepers": 0, "babblers": 0}
over = threading.Event()


def visitor(chance):
    """Takes a look, and leaves in the middle of a message."""
    with socket.create_connection(("127.0.0.1", chance.choice([BEAST, RAW, SBS])), 5) as stream:
        for _ in range(chance.randrange(4)):
            stream.recv(chance.randrange(1, 5000))
    over.wait(0.05)


def sleeper(_):
    """Never reads anything, until Glint has had enough of it."""
    with socket.create_connection(("127.0.0.1", BEAST), 5) as stream:
        while not over.wait(1):
            stream.send(b"x")


def babbler(chance):
    """Sends what looks a little like messages."""
    with socket.create_connection(("127.0.0.1", INPUT), 5) as stream:
        for _ in range(100):
            kind, length = chance.choice([(b"1", 9), (b"2", 14), (b"3", 21), (b"4", 21), (b"\x1a", 3), (b"", 300)])
            stream.send(b"\x1a" + kind + chance.randbytes(chance.choice([length, length, chance.randrange(40)])))
            over.wait(0.02)


def again_and_again(name, visit, seed):
    chance = random.Random(seed)
    while not over.is_set():
        try:
            visit(chance)
        except OSError:
            pass
        visits[name] += 1


def feed(pipe, rounds):
    with open(recording, "rb") as file:
        data = memoryview(mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ))
    with contextlib.suppress(BrokenPipeError), pipe:
        for _ in range(rounds):
            for start in range(0, len(data), 1 << 20):
                part = data[start:start + (1 << 20)]
                while part:
                    part = part[os.write(pipe.fileno(), part):]


def memory(process):
    with open(f"/proc/{process.pid}/status", encoding="ascii") as file:
        return int(re.search(r"VmRSS:\s+(\d+)", file.read())[1]) / 1024


def look(name):
    with open(os.path.join(folder, name), encoding="utf-8") as file:
        return json.load(file)


with open(recording, "wb") as file:
    subprocess.run([traffic, f"seconds={60 * MINUTES}", f"aircraft={aircraft:.0f}"], stdout=file, check=True)
assert os.path.getsize(recording) == 60 * MINUTES * RATE
log = open(os.path.join(folder, "log"), "w+", encoding="utf-8")
program = subprocess.Popen(
    [glint, "--iq-file", "-", "--lat", "51.5", "--lon", "-0.12", "--net-bo-port", str(BEAST), "--net-ro-port", str(RAW), "--net-sbs-port", str(SBS),
     "--net-bi-port", str(INPUT), "--write-json", folder, "--quiet"],
    stdin=subprocess.PIPE, stderr=log)
began = time.monotonic()
feeder = threading.Thread(target=feed, args=(program.stdin, round(days * 24 * 60 / MINUTES)), daemon=True)
feeder.start()
for index, (name, visit) in enumerate([("visitors", visitor)] * 3 + [("sleepers", sleeper)] * 2 + [("babblers", babbler)] * 2):
    threading.Thread(target=again_and_again, args=(name, visit, index), daemon=True).start()

# One look for every hour of samples: time, messages, aircraft, memory.
looks = []
moved = (0, began)
while program.poll() is None:
    time.sleep(0.05)
    if time.monotonic() > moved[1] + 60:
        print(f"PROBLEM: it stands still since {moved[0] / 3600:.2f} hours of samples", flush=True)
        program.kill()
    try:
        total, listed = look("stats.json")["total"], look("aircraft.json")
    except (FileNotFoundError, json.JSONDecodeError):
        # The second one must not happen: whoever reads a file sees it complete.
        assert not looks, "a file was gone or not complete"
        continue
    hour = (total["end"] - total["start"]) / 3600
    if hour * 3600 != moved[0]:
        moved = (hour * 3600, time.monotonic())
    if hour >= len(looks) + 1:
        try:
            looks.append((hour, sum(total["local"]["accepted"]), len(listed["aircraft"]), memory(program)))
        except (AttributeError, FileNotFoundError, TypeError):
            break
        if len(looks) % 24 == 0 or len(looks) < 4:
            print(f"{len(looks)} hours: {looks[-1]}, {(time.monotonic() - began) / 60:.0f} minutes, {visits}", file=sys.stderr, flush=True)
over.set()
feeder.join()
program.wait(60)
spent = time.monotonic() - began
log.seek(0)
problems = [] if program.returncode == 0 else [f"Glint ended with {program.returncode}: {log.read()[-2000:]}"]
if len(looks) < days * 24 - 2:
    problems.append(f"only {len(looks)} hours were seen")
if len(looks) >= 4:
    rates = [(b[1] - a[1]) / (b[0] - a[0]) for a, b in zip(looks[1:], looks[2:])]
    usual = sorted(rates)[len(rates) // 2]
    strange = [f"hour {index + 3}: {rate:.0f}" for index, rate in enumerate(rates) if abs(rate / usual - 1) > 0.01]
    if strange:
        problems.append(f"usually {usual:.0f} messages an hour, but {', '.join(strange[:10])}")
    seen = [count for _, _, count, _ in looks[1:]]
    if min(seen) < 0.9 * aircraft or max(seen) > 1.1 * aircraft + 2:
        problems.append(f"between {min(seen)} and {max(seen)} aircraft instead of {aircraft:.0f}")
    first, last = looks[1][3], looks[-1][3]
    if last > first + 1:
        problems.append(f"the memory grew from {first:.1f} to {last:.1f} MB")
    print(f"* {looks[-1][0] / 24:.1f} days of samples in {spent / 3600:.1f} hours, {aircraft:.0f} aircraft: {looks[-1][1]:,} messages, in every hour the same number up to "
          f"{100 * max(abs(rate / usual - 1) for rate in rates):.2f} %. Memory {first:.1f} MB after two hours and {last:.1f} MB at the end. Meanwhile {visits['visitors']:,} programs "
          f"came and left, {visits['sleepers']:,} did not read, and {visits['babblers']:,} sent rubbish.")
for problem in problems:
    print("PROBLEM:", problem)
sys.exit(bool(problems))
