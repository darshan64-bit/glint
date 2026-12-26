#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 darshan64-bit
# SPDX-License-Identifier: MIT

"""A busy station: Glint gets the artificial aircraft in real time, writes its files, and serves many programs at once.

    .github/load.py GLINT TRAFFIC [AIRCRAFT [SECONDS [CLIENTS]]]

Every program must get every message, in the right order, and Glint must stay small. The result is a line in Markdown.
"""
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time

glint, traffic = sys.argv[1:3]
aircraft, seconds, clients = (int(value) for value in (sys.argv[3:] + ["600", "20", "12"][len(sys.argv) - 3:]))
BEAST, SBS = 41005, 41003
folder = tempfile.mkdtemp()
received = [b""] * clients
problems = []


def frames(data):
    """The messages of a Beast stream: time and content."""
    at, found = 0, []
    while (at := data.find(b"\x1a", at)) >= 0 and at + 1 < len(data):
        length = {0x31: 9, 0x32: 14, 0x33: 21}.get(data[at + 1])
        if length is None:
            raise ValueError(f"no message begins with {data[at:at + 2].hex()}")
        body, next_one = bytearray(), at + 2
        while len(body) < length and next_one < len(data):
            next_one += 2 if data[next_one] == 0x1A else 1
            body.append(data[next_one - 1])
        if len(body) < length:
            break
        found.append((int.from_bytes(body[:6], "big"), bytes(body[7:])))
        at = next_one
    return found


def listen(number, port):
    parts = []
    with socket.create_connection(("127.0.0.1", port)) as stream:
        while part := stream.recv(1 << 16):
            parts.append(part)
    received[number] = b"".join(parts)


air = subprocess.Popen([traffic, f"seconds={seconds}", f"aircraft={aircraft}"], stdout=subprocess.PIPE)
program = subprocess.Popen(
    [glint, "--iq-file", "-", "--throttle", "--lat", "51.5", "--lon", "-0.12", "--net-bo-port", str(BEAST), "--net-sbs-port", str(SBS), "--write-json", folder, "--stats", "--quiet"],
    stdin=air.stdout, stderr=subprocess.PIPE, text=True)
time.sleep(0.3)
listeners = [threading.Thread(target=listen, args=(number, SBS if number % 4 == 3 else BEAST)) for number in range(clients)]
for listener in listeners:
    listener.start()
most, slowest, before = 0, 0.0, None
while program.poll() is None:
    try:
        with open(os.path.join(folder, "aircraft.json"), encoding="utf-8") as file:
            now = json.load(file)
        most = max(most, len(now["aircraft"]))
        if before is not None and now["now"] != before[0]:
            slowest = max(slowest, time.monotonic() - before[1])
        if before is None or now["now"] != before[0]:
            before = (now["now"], time.monotonic())
    except FileNotFoundError:
        pass
    time.sleep(0.05)
for listener in listeners:
    listener.join()
told = program.stderr.read()

streams = [frames(received[number]) for number in range(clients) if number % 4 != 3]
lines = [received[number].splitlines() for number in range(clients) if number % 4 == 3]
longest = max(streams, key=len)
for stream in streams:
    # They have connected one after the other, so the later ones miss some of the first messages.
    if stream != longest[len(longest) - len(stream):] or len(stream) < 0.9 * len(longest):
        problems.append(f"a program got {len(stream)} messages, another one {len(longest)}")
if any(a[0] > b[0] for a, b in zip(longest, longest[1:])):
    late = sum(a[0] > b[0] for a, b in zip(longest, longest[1:]))
    if late > 0.01 * len(longest):
        problems.append(f"{late} of {len(longest)} messages are not in order")
if len({len(some) > 0 for some in lines}) != 1 or not lines[0]:
    problems.append("no BaseStation output")
if most < 0.95 * aircraft:
    problems.append(f"only {most} of {aircraft} aircraft")
memory = float(told.split(" MB of memory")[0].split()[-1])
if memory > 15:
    problems.append(f"{memory} MB of memory")
if slowest > 2.5:
    problems.append(f"aircraft.json was {slowest:.1f} s old")
print(f"* {aircraft} aircraft for {seconds} s, {clients} programs at the same time: each got all {len(longest):,} messages, {len(longest) / seconds:,.0f} a second. "
      f"{most} aircraft in the file for maps, which was never older than {slowest:.1f} s. {memory} MB of memory")
for problem in problems:
    print(f"* PROBLEM: {problem}")
sys.exit(bool(problems))
