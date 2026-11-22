# The omnibot Pi

Ansible for the Raspberry Pi 3 that runs the bots' access point, `omnibot-cmd` and `omnibot-web` (docs/ARCHITECTURE.md §3.1–3.2, §4, §7).

**Users and bots are on different networks**, and nothing crosses between them:

| | the bots' network | the users' network |
|---|---|---|
| What | the Pi's own access point (`wlan0`) | a separate router; the Pi is on it by Ethernet (`eth0`) |
| Who | the bots and the Pi | phones and the Pi |
| Wi-Fi | `omnibot-link`, WPA2-PSK, a passphrase only the bots and the vault know | `jv_testing`, WPA3-SAE (the router's; turn on client isolation) |
| The Pi there | `10.42.1.1`: `omnibot-cmd` | its reserved address on the router: `omnibot-web`, SSH |

| Role | What it does |
|---|---|
| `pi_base` | Checks for 64-bit Raspberry Pi OS with glibc ≥ 2.34, installs hostapd, dnsmasq and nftables, sets SSH to key-only (only if your key is already on the Pi), keeps Avahi off the bots' network |
| `omnibot_ap` | The bots' access point (client isolation, DHCP, no DNS), checks on the users' side, no IP forwarding, and the firewall for both networks |
| `omnibot` | Builds both services on this machine for the Pi. Installs them as users `botcmd` and `botweb`, writes the keys and configs, hardens the systemd units, and checks the result, including that each service listens only on its own network |
| `beszel_agent` | Optional: an agent for the roclink hub's Beszel. The hub connects to it, so omnibot runs the same without the hub; skipped with a warning when the hub's key (`rocbotnet/infra/roclink-hubhost/beszel-hub.pub`) isn't there |

## What you need

- **A Raspberry Pi 3** with **64-bit Raspberry Pi OS Lite** (Bookworm or later) and your SSH key installed.
- **A router for the users**, with the Pi plugged into one of its LAN ports. Ideally one that's only for users, not the network you manage things from. On the router:
  - **reserve an address for the Pi** in its DHCP settings: the web app listens on that address, and it goes on the sign;
  - WPA3 (or WPA2) and client/AP isolation, so phones can't reach each other. The Pi, on a LAN port, stays reachable.
- **On this machine:**
  - Ansible;
  - Rust with the `aarch64-unknown-linux-gnu` target (`rustup target add aarch64-unknown-linux-gnu`);
  - a C cross-compiler for roclink's C files: Arch `aarch64-linux-gnu-gcc`, Debian/Ubuntu `gcc-aarch64-linux-gnu`;
  - rocbotnet checked out next to omnibot-rocmaker, on a branch with roclink 0.4.

  **Without a Rust toolchain** (an old macOS or Xcode): build in Docker instead. `webapp/docker/build.sh` builds both services for the Pi, then run the playbook with `-e omnibot_build=false`. `webapp/docker/build.sh cargo test` (or any command) runs in the same container, and so does `hash-password`.

  **On macOS** there's no `aarch64-linux-gnu-gcc`: install zig and cargo-zigbuild (`brew install zig && cargo install cargo-zigbuild`), build with `cargo zigbuild --release --target aarch64-unknown-linux-gnu -p omnibot-cmd -p omnibot-web` in `webapp/`, and run the playbook with `-e omnibot_build=false`.

The services need no OpenSSL: roclink's AES comes from Rust, so the binaries depend only on glibc.

The Pi's built-in radio runs the bots' network as WPA2, which is all it can do as an access point. That's enough: only the bots know the passphrase, and roclink protects the traffic anyway. For WPA3 there, plug in a USB adapter with an mt76 driver (MT7612U, MT7921AU), set `omnibot_ap_mac` to its MAC and `omnibot_ap_security: wpa3`.

## First time

1. **Inventory:** set the Pi's address (the reserved one) and your SSH user and key in `inventory.ini`.
2. **Keys:** make the network master key once, and keep it offline:
   ```
   python3 ../../rocbotnet/protocol/roclink-rfc/tools/provision.py --new --net 4F --format vault 1 2 3
   ```
   It prints the master key once, to the terminal; store it offline. Then it prints a `vault_bot_keys:` block, ready to paste into the vault below. For the firmware, run the same command with `--master <the master key>` instead of `--new` and `--format secrets`, and paste its output into `firmware/include/secrets.h`.
3. **Operator password:**
   ```
   cd ../webapp && cargo run --release -p omnibot-web -- hash-password
   ```
4. **Vault:**
   ```
   cp group_vars/all/vault.example.yml group_vars/all/vault.yml
   # fill in vault_ap_passphrase (the bots' network), vault_operator_password_hash, vault_bot_keys
   openssl rand -base64 24 > .vault-pass && chmod 600 .vault-pass
   ansible-vault encrypt group_vars/all/vault.yml
   ```
   `.vault-pass` is never committed: copy it between machines by hand.
5. **The networks**, in `group_vars/all/main.yml`. The defaults are `wlan0` for the bots and `eth0` for the users. The web app listens on the address `eth0` has when the playbook runs (`omnibot_web_address`). Optionally, limit SSH from the users' side to your own machine with `omnibot_admin_sources` (the playbook refuses a list that leaves out the machine it runs from).
6. **Run it:**
   ```
   ansible-playbook site.yml -K
   ```

## Afterwards

```
ansible-playbook site.yml -K --tags omnibot   # rebuild and redeploy the services
ansible-playbook site.yml -K --tags ap        # the bots' AP, DHCP and the firewall
ansible-playbook site.yml -K --tags beszel    # the Beszel agent
```

**Rolling back.** Each `--tags omnibot` deploy first keeps what's installed on the Pi (in `/var/backups/omnibot`, the newest 5): both binaries, with the web pages built in, their configs and their systemd units. To put the previous version back and restart both services:
```
ansible-playbook rollback.yml -K                          # the newest kept version that differs from what's running
ansible-playbook rollback.yml -K -e omnibot_restore=list  # what's kept
ansible-playbook rollback.yml -K -e omnibot_restore=3     # a particular one
```
or on the Pi, `sudo omnibot-rollback list` / `sudo omnibot-rollback restore [N]`. A rollback keeps what it replaces, so it can be undone the same way. The next deploy installs the current code again.

- **Users:** join the router's Wi-Fi, then open `http://<the Pi's address>/`, or `http://<the Pi's hostname>.local/`. A sign with two QR codes helps:
  - the router's `WIFI:T:SAE;S:<name>;P:<passphrase>;;`, to join (some iPhones want `T:WPA` even for WPA3);
  - `http://<the Pi's address>/`, to open the app.

  They pick a bot and tap **Request**; you allow or deny it on the operator page, or tick a bot's **open** box to let anyone drive it without asking (that resets to closed when `omnibot-web` restarts).
- **The bots:** in the firmware's `secrets.h`, set `WIFI_SSID "omnibot-link"` and `WIFI_PASSWORD` to `vault_ap_passphrase`, and keep `GATEWAY_IP 10, 42, 1, 1` (the default). Never put that passphrase on a sign. With a bot's Wi-Fi MAC in `omnibot_bots`, it gets a fixed address and only the listed MACs can reach omnibot-cmd's port.
- **Operator page:** it listens on the Pi's localhost only, so tunnel to it:
  ```
  ssh -L 8081:127.0.0.1:8081 botmaker@<pi>
  ```
  then open `http://127.0.0.1:8081/`.
- **Logs:** `journalctl -u omnibot-cmd -u omnibot-web -f`. **The AP:** `sudo omnibot-ap-check`.
- **Monitoring (optional):** the playbook installs a Beszel agent for the roclink hub. In Beszel (`https://192.168.8.134:8443/`), **Add System**: host `<the Pi's address>`, port `45876`. The agent only listens; with the hub off or gone it waits, and no omnibot service depends on it. It runs at low priority, capped at 20% CPU and 64 MB. Set `omnibot_beszel: false` to remove it.

## What the firewall allows

| From the bots' network (`wlan0`) | |
|---|---|
| DHCP (UDP 67) | everyone |
| UDP 3335, omnibot-cmd | the bots (only the listed MACs, when MACs are set) |
| ping | everyone |
| anything else (DNS, HTTP, SSH, …) | dropped |

| From the users' network (`eth0`) | |
|---|---|
| TCP 80, omnibot-web | everyone |
| SSH (key only) | everyone, or only `omnibot_admin_sources` when set |
| TCP 45876, the Beszel agent | the roclink hub (`omnibot_beszel_hub`) only, when `omnibot_beszel` is on |
| DHCP replies, mDNS, ping, ICMPv6 | everyone |
| any other TCP | reset at once, so phones' apps fail fast instead of hanging |
| anything else, including UDP 3335 | dropped |

Nothing is forwarded between the networks, or anywhere else. The operator page can't be reached from either one.
