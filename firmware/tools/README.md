# Firmware tools: signing and over-the-air push

A new board gets the **staging** build over USB once. It tests the motors, then waits on the bots' Wi-Fi for its bot firmware (`bot1`, `bot2`, `bot3`). These tools build that firmware, sign it and push it to the board through the Pi, from any machine that can SSH to the Pi.

| Tool | What it does |
|---|---|
| [`ota_push.py`](ota_push.py) | Checks this machine's setup, lists staging boards, and builds, signs and pushes a bot build to a staging board. |
| [`ota_sign.py`](ota_sign.py) | Makes the update key pair, signs images, and checks signatures. `ota_push.py` and the build call it; you need it by hand only for `keygen`. |
| [`sign_firmware.py`](sign_firmware.py) | PlatformIO post-build step (in `platformio.ini`): writes `firmware.signed.bin` next to `firmware.bin` for the bot and staging builds. |

## Setting up a machine to build and push

Run all commands from `firmware/`. When everything is in place, `tools/ota_push.py --check` reports `ready to build and push`. It prints a fix for each item that fails, so the quickest way through this list is to run it and follow it.

1. **Both repositories, side by side.** The bot builds link to roclink in `rocbotnet` by a relative path:
   ```
   some-folder/
     omnibot-rocmaker/
     rocbotnet/
   ```
2. **PlatformIO Core** (`pio`): the [CLI installer](https://platformio.org/install/cli), or the VS Code extension. The first build downloads the ESP32 toolchain. PlatformIO's own Python has the `cryptography` package that signing needs, and the tools use it automatically.
3. **`ssh` and `curl`.**
4. **Three secret files.** They're not in git and never should be. Copy them from the machine that has them over a channel you trust, such as `scp` on your own network:

   | File | Where it goes | What it holds |
   |---|---|---|
   | `secrets.h` | `firmware/include/secrets.h` | the bots' Wi-Fi passphrase and every bot's roclink chain key |
   | `ota_signing_key.pem` | `~/.config/omnibot/ota_signing_key.pem` (or anywhere, with `OMNIBOT_OTA_KEY=/path`), then `chmod 600` | the private update key: whoever holds it can load firmware onto any staging board |
   | the Pi's SSH key | as named in [`pi/inventory.ini`](../../pi/inventory.ini) (`~/.ssh/id_ed25519_botmaker`), or pass `--identity` | access to the Pi |

   `--check` also confirms that the signing key matches the public key the staging boards trust ([`include/ota_public_key.h`](../include/ota_public_key.h), which is in git).
5. **A network route to the Pi.** The address is in `pi/inventory.ini` (`ansible_host`). That's the users' side of the Pi, so be on the same LAN or VPN. Your machine never needs to reach the bots' Wi-Fi itself.

## Pushing firmware: `ota_push.py`

```
tools/ota_push.py --check              is this machine ready?
tools/ota_push.py --list               the staging boards the Pi has leased an address to
tools/ota_push.py bot1                 build bot1, sign it, push it to the one staging board
tools/ota_push.py bot2 --ip 10.42.1.135    choose the board when there are several
tools/ota_push.py bot1 --no-build      push the image already built
```

| Option | Meaning |
|---|---|
| `ENV` | the PlatformIO environment to push: `bot1`, `bot2`, `bot3`, or `staging` (a newer staging build) |
| `--ip ADDR` | the staging board's address on the bots' network; required when the Pi knows more than one |
| `--pi USER@HOST` | the Pi, instead of the first host in `pi/inventory.ini` |
| `--identity FILE` | SSH key for the Pi, instead of `ansible_ssh_private_key_file` in `pi/inventory.ini` |
| `--no-build` | skip `pio run`; push `.pio/build/ENV/firmware.signed.bin` as it is |
| `--list` | print the staging boards (`ip  hostname  mac`) and stop |
| `--check` | check the setup above and stop; exit status 1 if anything is missing |

What a push does, step by step:

1. **Reads the Pi's DHCP leases** over SSH (`/var/lib/misc/dnsmasq.leases`) and finds the boards whose hostname starts with `omnibot-staging-`.
2. **Builds the environment** with `pio run -e ENV`. The post-build step signs it and writes `firmware.signed.bin`.
3. **Checks the signature itself** with `ota_sign.py verify`. It never sends an image that fails.
4. **Opens an SSH tunnel through the Pi to the board's port 80.** The Pi makes that connection, so its firewall needs no extra rule, and the image is never stored on the Pi. The tunnel encrypts the image as far as the Pi; from there it crosses the bots' Wi-Fi.
5. **Asks the board for `GET /`**, which must answer `omnibot-staging`. The script prints the board's status: host, MAC, key and motor test result.
6. **Uploads the image** to `POST /update?size=N`. The board hashes it as it arrives, checks the signature, and only then switches its boot partition and reboots. A refusal (`BAD SIGNATURE`, wrong size, upload error) leaves it running staging.

A board that took bot firmware has no update endpoint. Putting it back to staging means USB: `pio run -e staging -t upload`.

### When a push fails

| Message | Meaning |
|---|---|
| `no staging board in the Pi's DHCP leases` | The board isn't on the bots' Wi-Fi. Watch its console (`pio device monitor -e staging`) or its LED: a medium blink means it's still joining. |
| `isn't answering ... may still be joining Wi-Fi` | Its lease outlived a dropped connection. Wait for `ready for an update` on its console and run the push again. |
| `several staging boards` | Leases can be stale. Pick the board with `--ip`; the board's console prints its address. |
| `FAILED: BAD SIGNATURE` | The image isn't signed with the key this board trusts. Check with `--check` (it compares the keys). |
| `cannot read ... dnsmasq.leases` | SSH to the Pi failed: route, key or user. `--check` says which. |
| `no ... firmware.signed.bin` | The build ran without a signing key. Install the key and build again. |

## The update key: `ota_sign.py`

The key is ECDSA P-256. A signed image is `firmware.bin` followed by a 512-byte block, which holds the DER signature over the firmware's SHA-256, zero-padded.

```
~/.platformio/penv/bin/python tools/ota_sign.py keygen                 once: new key pair
~/.platformio/penv/bin/python tools/ota_sign.py pubkey                 rewrite include/ota_public_key.h from the key
~/.platformio/penv/bin/python tools/ota_sign.py sign IN.bin OUT.bin     sign by hand (the build does it)
~/.platformio/penv/bin/python tools/ota_sign.py verify OUT.bin          check a signed image
```

All four take `--key FILE`, defaulting to `$OMNIBOT_OTA_KEY` or `~/.config/omnibot/ota_signing_key.pem`.

- **Make the key once,** on one machine, and copy it to others. `keygen` refuses to overwrite an existing key.
- **A new key** rewrites `ota_public_key.h`. Every staging board then needs reflashing over USB to trust it, and images signed with the old key are refused.
- **Keep a backup** of the private key offline. Never put it on the Pi or in git.

The staging firmware checks signatures itself instead of using the ESP32 core's `Update.installSignature()`. In arduino-esp32 3.3.7, the version this project pins, that check is silently skipped (fixed upstream in 3.3.8). See [ARCHITECTURE.md §6](../../docs/ARCHITECTURE.md).
