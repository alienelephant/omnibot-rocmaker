#!/usr/bin/env python3
"""Pushes a signed firmware image to a staging board over the bots' Wi-Fi.

  tools/ota_push.py --check              is this machine set up to build and push?
  tools/ota_push.py --list               the staging boards the Pi knows
  tools/ota_push.py bot1                 build bot1, find the staging board, update it
  tools/ota_push.py bot2 --ip 10.42.1.135

See tools/README.md for setting up a new machine.

This machine can't reach the bots' network, so the push goes through the Pi:
an SSH tunnel to the board's port 80 (the Pi opens that connection, so its
firewall needs no new rule, and nothing is copied to the Pi). Staging boards
are found in the Pi's DHCP leases by their hostname, omnibot-staging-XXXXXX.
The Pi's address, user and SSH key come from ../pi/inventory.ini.

The board checks the image's signature itself (tools/ota_sign.py makes the key,
the bot builds sign their images); this script checks it too, first.
"""
import argparse
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time

FIRMWARE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
INVENTORY = os.path.join(FIRMWARE, "..", "pi", "inventory.ini")
ROCLINK = os.path.join(FIRMWARE, "..", "..", "rocbotnet", "protocol", "roclink-rfc")
SECRETS = os.path.join(FIRMWARE, "include", "secrets.h")
PUBKEY = os.path.join(FIRMWARE, "include", "ota_public_key.h")
SIGN_TOOL = os.path.join(FIRMWARE, "tools", "ota_sign.py")
LEASES = "/var/lib/misc/dnsmasq.leases"


def pio():
    found = shutil.which("pio") or shutil.which("platformio")
    if found:
        return found
    for p in ("~/.platformio/penv/bin/pio", "~/.platformio/penv/Scripts/pio.exe"):
        if os.path.exists(os.path.expanduser(p)):
            return os.path.expanduser(p)
    return None


def pio_python():
    """PlatformIO's own Python: it has `cryptography` (esptool needs it)."""
    p = pio()
    if p:
        d = os.path.dirname(os.path.realpath(p))
        for name in ("python", "python3", "python.exe"):
            if os.path.exists(os.path.join(d, name)):
                return os.path.join(d, name)
    return sys.executable


def signing_key():
    return os.environ.get("OMNIBOT_OTA_KEY", os.path.expanduser("~/.config/omnibot/ota_signing_key.pem"))


def inventory():
    """(user@host, key file or None) of the first host in pi/inventory.ini."""
    host = user = key = None
    section = ""
    with open(INVENTORY) as f:
        for raw in f:
            line = raw.split("#", 1)[0].strip()
            if not line:
                continue
            if line.startswith("["):
                section = line.strip("[]")
            elif section.endswith(":vars"):
                k, _, v = line.partition("=")
                if k.strip() == "ansible_user":
                    user = v.strip()
                elif k.strip() == "ansible_ssh_private_key_file":
                    key = v.strip()
            elif host is None:
                m = re.search(r"ansible_host=(\S+)", line)
                host = m.group(1) if m else line.split()[0]
    if not host:
        sys.exit(f"no host in {INVENTORY}: pass --pi user@host")
    return (f"{user}@{host}" if user else host), (os.path.expanduser(key) if key else None)


def ssh_base(pi, key):
    cmd = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8"]
    if key:
        cmd += ["-i", key]
    return cmd + [pi]


def staging_boards(pi, key):
    """[(ip, hostname, mac)] from the Pi's DHCP leases."""
    out = subprocess.run(ssh_base(pi, key) + ["cat", LEASES], capture_output=True, text=True)
    if out.returncode != 0:
        sys.exit(f"cannot read {LEASES} on {pi}: {out.stderr.strip()}")
    boards = []
    for line in out.stdout.splitlines():
        f = line.split()
        if len(f) >= 4 and f[3].startswith("omnibot-staging-"):
            boards.append((f[2], f[3], f[1]))
    return boards


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def online():
    """Can this machine reach the internet? IP addresses, so no DNS lookup can stall it."""
    for ip in ("1.1.1.1", "8.8.8.8"):
        try:
            socket.create_connection((ip, 443), timeout=1.5).close()
            return True
        except OSError:
            pass
    return False


# Loaded by PlatformIO's Python in an offline build (see offline_build_env).
NO_DNS = '''\
import ipaddress, socket
_getaddrinfo = socket.getaddrinfo
def _no_dns(host, *args, **kwargs):
    name = host.decode() if isinstance(host, bytes) else host
    if name and name != "localhost":
        try:
            ipaddress.ip_address(name.split("%")[0])
        except ValueError:
            raise socket.gaierror(socket.EAI_NONAME, "offline build: no DNS lookups")
    return _getaddrinfo(host, *args, **kwargs)
socket.getaddrinfo = _no_dns
'''


def offline_build_env(tmp):
    """An environment for `pio run` with no internet, only the bots' network.

    The ESP32 platform checks for the internet three times a build, by host
    name; with no internet each DNS lookup can stall for tens of seconds, so
    the build looks hung. The build needs no DNS when offline, so a
    sitecustomize.py makes every host-name lookup in PlatformIO's Python fail
    at once: the checks answer "no internet" in milliseconds and the build
    goes on with what's installed. (The SSH tunnel to the Pi is another
    process: untouched.)
    """
    with open(os.path.join(tmp, "sitecustomize.py"), "w") as f:
        f.write(NO_DNS)
    env = dict(os.environ)
    env["PYTHONPATH"] = os.pathsep.join(p for p in (tmp, env.get("PYTHONPATH")) if p)
    return env


def curl(args, timeout):
    r = subprocess.run(["curl", "-sS", "--max-time", str(timeout), "-w", "\n%{http_code}"] + args,
                       capture_output=True, text=True)
    body, _, code = r.stdout.rpartition("\n")
    return (int(code) if code.isdigit() else 0), body.strip() or r.stderr.strip()


def check(pi, key):
    """Everything a push needs on this machine; True if all of it is there."""
    ok = True

    def item(good, what, fix=""):
        nonlocal ok
        ok = ok and good
        print(f"  {'ok  ' if good else 'FAIL'}  {what}" + ("" if good or not fix else f"\n           -> {fix}"))

    print("build:")
    p = pio()
    item(p is not None, f"PlatformIO ({p or 'pio not found'})",
         "install PlatformIO Core (https://platformio.org/install/cli) or the VS Code extension")
    py = pio_python()
    has_crypto = subprocess.run([py, "-c", "import cryptography"], capture_output=True).returncode == 0
    item(has_crypto, f"the cryptography package for signing ({py})", f"{py} -m pip install cryptography")
    item(os.path.isdir(ROCLINK), f"rocbotnet next to this repository ({os.path.normpath(ROCLINK)})",
         "git clone rocbotnet into the same parent folder as omnibot-rocmaker (the bot builds link to it)")
    item(os.path.exists(SECRETS), f"Wi-Fi and bot keys ({SECRETS})",
         "copy it from the machine that has it (it's git-ignored: never commit it), "
         "or fill in include/secrets.h.example from provision.py")
    item(os.path.exists(PUBKEY), f"the update key's public half ({PUBKEY})", "it's in git: pull")

    print("signing:")
    k = signing_key()
    item(os.path.exists(k), f"the update signing key ({k})",
         "copy ota_signing_key.pem from the machine that made it (scp, then chmod 600), or set "
         "OMNIBOT_OTA_KEY. A NEW key (ota_sign.py keygen) means reflashing every staging board over USB")
    if os.path.exists(k) and os.path.exists(PUBKEY) and has_crypto:
        # The key must match the public key the staging boards were built with.
        mine = subprocess.run([py, "-c", (
            "import sys; from cryptography.hazmat.primitives import serialization as s; "
            "k = s.load_pem_private_key(open(sys.argv[1], 'rb').read(), None); "
            "print(k.public_key().public_bytes(s.Encoding.DER, s.PublicFormat.SubjectPublicKeyInfo).hex())"),
            k], capture_output=True, text=True).stdout.strip()
        header = "".join(re.findall(r"0x([0-9a-f]{2})", open(PUBKEY).read()))
        item(mine == header, "the signing key matches include/ota_public_key.h",
             "this isn't the key the staging builds trust: use the right key file")
    if os.path.exists(k) and os.name == "posix":
        mode = os.stat(k).st_mode & 0o077
        item(mode == 0, "the signing key is private (mode 600)", f"chmod 600 {k}")

    print("push:")
    for tool in ("ssh", "curl"):
        item(shutil.which(tool) is not None, tool, f"install {tool}")
    item(key is None or os.path.exists(key), f"SSH key for the Pi ({key or 'ssh default'})",
         "copy it, or pass --identity, or change ansible_ssh_private_key_file in pi/inventory.ini")
    r = subprocess.run(ssh_base(pi, key) + ["test", "-r", LEASES], capture_output=True, text=True)
    item(r.returncode == 0, f"SSH to the Pi ({pi}) and its DHCP leases",
         r.stderr.strip() or f"{LEASES} not readable on the Pi")
    print("ready to build and push" if ok else "not ready: fix the FAIL items above")
    return ok


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("env", nargs="?", help="the PlatformIO build to push: bot1, bot2, bot3 (or staging)")
    ap.add_argument("--ip", help="the staging board's address (else: the only one in the Pi's leases)")
    ap.add_argument("--pi", help="user@host of the Pi (else: from pi/inventory.ini)")
    ap.add_argument("--identity", help="SSH key for the Pi (else: from pi/inventory.ini)")
    ap.add_argument("--no-build", action="store_true", help="push the image already built")
    ap.add_argument("--list", action="store_true", help="list the staging boards and stop")
    ap.add_argument("--check", action="store_true", help="check this machine's setup and stop")
    a = ap.parse_args()

    pi, key = inventory() if not a.pi else (a.pi, None)
    key = os.path.expanduser(a.identity) if a.identity else key

    if a.check:
        sys.exit(0 if check(pi, key) else 1)
    if not a.env and not a.list:
        ap.error("which build? e.g. tools/ota_push.py bot1 (or --list, --check)")
    if not a.list and not pio():
        sys.exit("PlatformIO not found: run tools/ota_push.py --check")

    boards = staging_boards(pi, key)
    if a.list:
        for ip, name, mac in boards:
            print(f"{ip}\t{name}\t{mac}")
        if not boards:
            print("no staging board in the Pi's DHCP leases")
        return

    if not a.no_build:
        with tempfile.TemporaryDirectory() as tmp:
            env = None
            if not online():
                print("no internet: building offline (no DNS lookups, so PlatformIO's internet checks can't stall)")
                env = offline_build_env(tmp)
            if subprocess.run([pio(), "run", "-d", FIRMWARE, "-e", a.env], env=env).returncode != 0:
                sys.exit("build failed")
    build = os.path.join(FIRMWARE, ".pio", "build", a.env)
    image = os.path.join(build, "firmware.signed.bin")
    plain = os.path.join(build, "firmware.bin")
    if not os.path.exists(image):
        sys.exit(f"no {image}: no signing key at {signing_key()}? (tools/ota_push.py --check)")
    if os.path.getmtime(image) < os.path.getmtime(plain):
        sys.exit(f"{image} is older than firmware.bin: rebuild")
    if subprocess.run([pio_python(), SIGN_TOOL, "verify", image]).returncode != 0:
        sys.exit("not pushing an image that fails its own signature check")

    if a.ip:
        ip = a.ip
    elif len(boards) == 1:
        ip = boards[0][0]
        print(f"staging board: {boards[0][1]} at {ip}")
    elif not boards:
        sys.exit("no staging board in the Pi's DHCP leases: is it powered and on the bots' Wi-Fi?")
    else:
        lines = "\n".join(f"  {ip}  {name}  {mac}" for ip, name, mac in boards)
        sys.exit(f"several staging boards (leases can be stale); pick one with --ip:\n{lines}")

    port = free_port()
    tunnel = subprocess.Popen(ssh_base(pi, key)[:-1] + ["-N", "-o", "ExitOnForwardFailure=yes",
                                                        "-L", f"127.0.0.1:{port}:{ip}:80", pi])
    try:
        url = f"http://127.0.0.1:{port}"
        for _ in range(50):  # until the tunnel listens
            if tunnel.poll() is not None:
                sys.exit("the SSH tunnel to the Pi failed")
            try:
                socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
                break
            except OSError:
                time.sleep(0.2)
        code, body = curl([url + "/"], 10)
        if code == 0:
            sys.exit(f"{ip} isn't answering: its DHCP lease can outlive a dropped connection, so it may still "
                     "be joining Wi-Fi (its console says 'ready for an update' when it isn't). Try again shortly.")
        if code != 200 or not body.startswith("omnibot-staging"):
            sys.exit(f"{ip} isn't answering as a staging board (HTTP {code}): {body[:200]}")
        print(body.split("\n\n")[0])

        size = os.path.getsize(image)
        print(f"pushing {a.env} ({size} bytes) to {ip}...")
        code, body = curl(["-F", f"firmware=@{image};type=application/octet-stream",
                           f"{url}/update?size={size}"], 180)
        print(body)
        if code != 200:
            sys.exit(f"update failed (HTTP {code}): the board is still running staging")
        print(f"done: {ip} is rebooting into {a.env}")
    finally:
        tunnel.terminate()
        tunnel.wait()


if __name__ == "__main__":
    main()
