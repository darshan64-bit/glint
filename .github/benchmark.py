#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 darshan64-bit
# SPDX-License-Identifier: MIT

"""Compares two versions of Glint, and readsb if it is there, on artificial signals. The result is a page in Markdown.

    .github/benchmark.py NEW TRAFFIC VERSUS OLD [READSB]

NEW and OLD are two programs `glint`, TRAFFIC and VERSUS the examples of the new version. It fails if the new version finds
fewer messages than the old one, or messages that nobody has sent. How quick a program is depends on the computer: such
numbers only say something compared with each other.
"""
import os
import re
import resource
import subprocess
import sys

new, traffic, versus, old, readsb = (sys.argv[1:] + [None])[:5]
STEPS = ["levels=6,7,8,9,10,12,16", "busy=2000 levels=8,12", "busy=6000 levels=8,12", "gusts=10 levels=9,12,16", "levels=20 frames=100 silence=60"]
SECONDS = 10
problems = []


def cost(command):
    """What the command prints, and its computing time in seconds, the best of three."""
    best = None
    for _ in range(3):
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        out = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=False).stdout
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        time = after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime
        best = time if best is None else min(best, time)
    return out, best


def table(head, rows):
    print("| " + " | ".join(head) + " |")
    print("|" + "---|" + "---:|" * (len(head) - 1))
    for row in rows:
        print("| " + " | ".join(str(cell) for cell in row) + " |")
    print()


print("## Messages received\n")
print("Percent of what was sent, by strength of the pulses above the noise. Weak signals decide how far a station hears.\n")
opponents = [("before", ["other=" + old])] + ([("readsb", ["readsb=" + readsb])] if readsb else [])
for step in STEPS:
    results = {}
    for name, choice in opponents:
        text = subprocess.run([versus, *step.split(), *choice], stdout=subprocess.PIPE, text=True, check=True).stdout
        for line in text.splitlines():
            found = re.fullmatch(r"\s*([\d.]+) \|\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s+(\d+)\s+(\d+) \|\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s+(\d+)\s*", line)
            if found:
                level, *ours, _, invented, a, b, c, theirs = found.groups()
                results.setdefault(level, {"Glint": (ours, int(invented))})[name] = ([a, b, c], int(theirs))
    print(f"`{step}`\n")
    names = ["Glint"] + [name for name, _ in opponents]
    table(["Strength"] + [f"{name}: DF 17 / DF 11 / parity" for name in names] + ["Never sent"],
          [[f"{level} dB"] + [" / ".join(result[name][0]) for name in names] + [" / ".join(str(result[name][1]) for name in names)] for level, result in results.items()])
    if len(results) != len(re.search(r"levels=(\S+)", step)[1].split(",")):
        problems.append(f"{step}: no result")
    for level, result in results.items():
        (ours, invented), (before, invented_before) = result["Glint"], result["before"]
        # Half of the messages are DF 17, and four of ten carry their address in the parity.
        share = lambda values: 0.5 * float(values[0]) + 0.1 * float(values[1]) + 0.4 * float(values[2])
        if share(ours) < 0.98 * share(before) - 1.0:
            problems.append(f"{step}, {level} dB: only {share(ours):.1f} % instead of {share(before):.1f} %")
        if invented > invented_before + 1:
            problems.append(f"{step}, {level} dB: {invented} messages were never sent")

print("## Heavy traffic\n")
print(f"{SECONDS} seconds with so many aircraft: messages, and computing time in percent of one core.\n")
rows = []
for aircraft in (50, 100, 300, 600, 1000):
    with open("air.iq", "wb") as file:
        subprocess.run([traffic, f"seconds={SECONDS}", f"aircraft={aircraft}"], stdout=file, check=True)
    row, counts = [aircraft], []
    programs = [[new, "--iq-file", "air.iq", "--raw"], [old, "--iq-file", "air.iq", "--raw"]]
    if readsb:
        programs.append([readsb, "--device-type", "ifile", "--ifile", "air.iq", "--iformat", "UC8", "--no-interactive", "--raw"])
    for command in programs:
        out, time = cost(command)
        counts.append(sum(line.startswith(b"*") for line in out.splitlines()))
        row += [f"{counts[-1]:,}", f"{100 * time / SECONDS:.2f} %"]
    rows.append(row)
    if counts[0] < 0.99 * counts[1]:
        problems.append(f"{aircraft} aircraft: only {counts[0]} messages instead of {counts[1]}")
os.remove("air.iq")
table(["Aircraft", "Glint", "", "before", ""] + (["readsb", ""] if readsb else []), rows)

print("## Result\n")
print("\n".join(f"* {problem}" for problem in problems) if problems else "Nothing got worse.")
sys.exit(bool(problems))
