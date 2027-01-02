# Security

## Reporting a security problem

Please do not write about a security problem in a public issue. Others could use it before it is fixed. Use the
private form instead: [report a security problem](https://github.com/darshan64-bit/glint/security/advisories/new).

Please tell what the problem is, what someone could do with it, and how to see it. Please do not include the place
of your antenna.

This is a hobby project. I read every report and reply as soon as I can, but I cannot promise a date. Only the
newest version gets fixes.

## What to know before you use it

* **Glint is made for your own network.** Everybody who can reach the computer can connect to its ports, without a
  password, and read what your antenna hears. To keep these ports for programs on the same computer, add
  `--net-bind-address 127.0.0.1` to `NET_OPTIONS` in `/etc/default/glint`. Never open them to the internet.
* **The ports 30004 and 30104 take messages, which then appear on your map.** Since version 0.3.0 they are open only to
  programs on the same computer. `--net-bi-port 0.0.0.0:30004` opens one to your network: do that only if you trust
  every device there. In older versions they are always open to your network.
  The same holds for the ports that take text, `--net-ri-port` and `--net-sbs-in-port`.
* **The port for HTTP** (`--net-http-port`) has no password either, and no encryption. It is open only to programs on the
  same computer, unless you write an address in front of it. Nobody can change anything through it.
* **The place of your antenna** is in `/etc/default/glint` and in `receiver.json`, which maps read.
  `--json-location-accuracy 1` rounds it to about a kilometre there, and `0` leaves it out. The outline of your range in
  `outline.json` lies around your antenna, so it also shows roughly where that is. With `0` Glint does not write it.
* **The service has few rights.** It runs as a user of its own that exists only while it runs, can change nothing
  on the computer except its files in `/run/readsb`, and can use nothing but the stick and the network.
