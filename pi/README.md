# The omnibot Pi

Ansible for the Raspberry Pi 3 that runs the bots' access point, `omnibot-cmd` and `omnibot-web` (docs/ARCHITECTURE.md §3.1–3.2, §4, §7).

| Role | What it does |
|---|---|
| `pi_base` | Checks for 64-bit Raspberry Pi OS with glibc ≥ 2.34, installs hostapd, dnsmasq and nftables, sets SSH to key-only (only if your key is already on the Pi), keeps Avahi off the AP |
| `omnibot_ap` | The access point on a USB adapter: WPA3-SAE with client isolation, DHCP, DNS that answers every name with the Pi, and a firewall that lets the AP reach only the app, DNS, DHCP and omnibot-cmd |
| `omnibot` | Builds both services on this machine for the Pi. Installs them as users `botcmd` and `botweb`, writes the keys and configs, hardens the systemd units, and checks the result |

## What you need

- **A Raspberry Pi 3** with **64-bit Raspberry Pi OS Lite** (Bookworm or later), your SSH key installed, and a network you manage it from: Ethernet, or its built-in Wi-Fi as a client.
- **A USB Wi-Fi adapter with an mt76 driver** (MT7612U, MT7921AU) for the access point. The Pi's built-in radio (brcmfmac) can't run WPA3 as an access point, and the playbook refuses to try.
- **On this machine:**
  - Ansible;
  - Rust with the `aarch64-unknown-linux-gnu` target (`rustup target add aarch64-unknown-linux-gnu`);
  - a C cross-compiler for roclink's C files: Arch `aarch64-linux-gnu-gcc`, Debian/Ubuntu `gcc-aarch64-linux-gnu`;
  - rocbotnet checked out next to omnibot-rocmaker, on a branch with roclink 0.4.

  **On macOS** there's no `aarch64-linux-gnu-gcc`: install zig and cargo-zigbuild (`brew install zig && cargo install cargo-zigbuild`), build with `cargo zigbuild --release --target aarch64-unknown-linux-gnu -p omnibot-cmd -p omnibot-web` in `webapp/`, and run the playbook with `-e omnibot_build=false`.

The services need no OpenSSL: roclink's AES comes from Rust, so the binaries depend only on glibc.

## First time

1. **Inventory:** set the Pi's address and your SSH user and key in `inventory.ini`.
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
   # fill in vault_ap_passphrase, vault_operator_password_hash, vault_bot_keys
   openssl rand -base64 24 > .vault-pass && chmod 600 .vault-pass
   ansible-vault encrypt group_vars/all/vault.yml
   ```
   `.vault-pass` is never committed: copy it between machines by hand.
5. **The adapter:** plug it in and find its name with `iw dev` on the Pi (usually `wlan1`). Set `omnibot_ap_iface`, or better, `omnibot_ap_mac` (the adapter's MAC), in `group_vars/all/main.yml`. With the MAC set, the adapter is always named `omniap`, whatever order the devices appear in at boot.
6. **Run it:**
   ```
   ansible-playbook site.yml
   ```

## Afterwards

```
ansible-playbook site.yml --tags omnibot   # rebuild and redeploy the services
ansible-playbook site.yml --tags ap        # the AP, DNS/DHCP and firewall
```

- **Phones:** join the Wi-Fi, then open `http://10.42.1.1/`. Any name works, because DNS answers everything with the Pi. A sign with two QR codes helps:
  - `WIFI:T:SAE;S:omnibot;P:<passphrase>;;`, to join. Some iPhones want `T:WPA` even for WPA3.
  - `http://drive.bot/`, to open the app.
- **Operator page:** it listens on the Pi's localhost only, so tunnel to it:
  ```
  ssh -L 8081:127.0.0.1:8081 botmaker@<pi>
  ```
  then open `http://127.0.0.1:8081/`.
- **Logs:** `journalctl -u omnibot-cmd -u omnibot-web -f`.
- **The bots:** set `GATEWAY_IP 10, 42, 1, 1` (the default) and the AP's Wi-Fi name and passphrase in the firmware's `secrets.h`. With a bot's Wi-Fi MAC in `omnibot_bots`, it gets a fixed address and only the listed MACs can reach omnibot-cmd's port.

## What the firewall allows on the AP

| From the AP | |
|---|---|
| DHCP (UDP 67), DNS (53) | everyone |
| TCP 80, omnibot-web | everyone |
| UDP 3335, omnibot-cmd | the bots (only the listed MACs, when MACs are set) |
| ping | everyone |
| any other TCP | reset at once, so phones' apps fail fast instead of hanging |
| anything else, and all forwarding | dropped |

SSH and the operator page can't be reached from the AP.
