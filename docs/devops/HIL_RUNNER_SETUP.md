# Self-Hosted HIL Runner Setup Guide (RTL-SDR Blog V4)

This guide sets up a dedicated Hardware-in-the-Loop (HIL) GitHub Actions runner on a **Raspberry Pi 4/5** (Debian / Raspberry Pi OS 64-bit) or **Bazzite** (Fedora Atomic / rpm-ostree) with a physically attached **RTL-SDR Blog V4** (R828D + built-in HF upconverter).

It feeds Tier 2 nightly CI ([`.github/workflows/hil-nightly.yml`](../../.github/workflows/hil-nightly.yml)).

> **Security invariant:** Never allow `pull_request` or `pull_request_target` triggers on a self-hosted HIL runner. Keep `hil-nightly.yml` strictly on `schedule` and `workflow_dispatch`.

---

## 1. Prerequisites

- Dedicated Linux host:
  - **Raspberry Pi 4 (4 GB+) or Raspberry Pi 5** running Raspberry Pi OS 64-bit / Debian Bookworm+, **or**
  - **Bazzite** (`x86_64`) desktop/mini-PC.
- **RTL-SDR Blog V4** connected directly to a **USB 2.0/3.0 port** (avoid unpowered hubs — power sag causes USB drops at `2.4 MSPS`).
- Reliable antenna or 50 Ω dummy load (a dummy load is ideal for deterministic noise-floor and RSS soak tests).
- Outbound HTTPS to `github.com` and `objects.githubusercontent.com`.

---

## 2. Create a Dedicated Unprivileged Runner User

Run the GitHub Actions runner as a non-root user with no passwordless `sudo`:

```bash
sudo useradd -m -s /bin/bash -G plugdev cq-runner
sudo passwd -l cq-runner
```

Check that the user belongs to `plugdev` (and on Fedora/Bazzite, note that `TAG+="uaccess"` handles ACLs for active sessions; `MODE:="0666"` in `60-cq-sdr.rules` also grants direct USB access to headless services).

---

## 3. Install System Packages

### Raspberry Pi OS / Debian / Ubuntu

```bash
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  build-essential pkg-config libusb-1.0-0-dev \
  curl jq usbutils git ca-certificates
```

### Bazzite (Fedora Atomic)

Bazzite has an immutable root filesystem. Prefer running the runner inside a rootless **Quadlet / Distrobox** container, or layer minimal host packages only if running directly on the host:

```bash
# Option A (recommended on Bazzite): install tools inside a dedicated distrobox
distrobox create --name cq-hil --image registry.fedoraproject.org/fedora:41
distrobox enter cq-hil -- sudo dnf install -y \
  gcc gcc-c++ make pkgconf-pkg-config libusb1-devel \
  curl jq usbutils git ca-certificates

# Option B (host layering, requires reboot):
sudo rpm-ostree install usbutils libusb1-devel
```

---

## 4. Install `udev` Rules & Blacklist Kernel DVB Drivers

Use the exact files shipped in this repository so CI matches packaged `.deb`/`.rpm` installs.

```bash
# Clone or copy the two config files from packaging/linux/
sudo cp packaging/linux/60-cq-sdr.rules /etc/udev/rules.d/60-cq-sdr.rules
sudo cp packaging/linux/cq-blacklist-rtl.conf /etc/modprobe.d/cq-blacklist-rtl.conf

# Reload udev rules and trigger USB re-enumeration
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=usb
```

If any DVB module is already loaded, unload it now (or reboot):

```bash
sudo modprobe -r dvb_usb_rtl28xxu rtl2832_sdr rtl2832 2>/dev/null || true
```

Verify the dongle is visible and not claimed by the kernel:

```bash
lsusb | grep -iE '0bda:(2832|2838)'
# Expected: Realtek Semiconductor Corp. RTL2838 DVB-T (or 2832)

lsmod | grep -E 'dvb_usb_rtl28xxu|rtl2832' || echo "OK: no DVB modules loaded"
```

---

## 5. USB Power & Thermal Stability (Raspberry Pi 4/5)

- Disable USB autosuspend for the RTL-SDR device (add to `/etc/udev/rules.d/61-cq-hil-power.rules`):

  ```udev
  ACTION=="add", SUBSYSTEM=="usb", ATTR{idVendor}=="0bda", ATTR{idProduct}=="2838", ATTR{power/control}="on"
  ACTION=="add", SUBSYSTEM=="usb", ATTR{idVendor}=="0bda", ATTR{idProduct}=="2832", ATTR{power/control}="on"
  ```

- Reload udev rules (`sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb`).
- On Raspberry Pi 4/5, verify no under-voltage throttling occurred:

  ```bash
  vcgencmd get_throttled
  # Expected: throttled=0x0
  ```

---

## 6. Install & Register the GitHub Actions Runner

1. In GitHub: **Repository → Settings → Actions → Runners → New self-hosted runner**.
2. Select Linux + architecture (`ARM64` for Raspberry Pi 4/5, `x64` for Bazzite).
3. As `cq-runner`:

```bash
sudo -u cq-runner -i
mkdir -p ~/actions-runner && cd ~/actions-runner

# Download the tarball URL shown by GitHub (replace VERSION and ARCH):
curl -fL -o actions-runner.tar.gz \
  "https://github.com/actions/runner/releases/download/v<VERSION>/actions-runner-linux-<ARCH>-<VERSION>.tar.gz"
tar xzf actions-runner.tar.gz
rm -f actions-runner.tar.gz

# Configure with the required labels expected by hil-nightly.yml:
./config.sh \
  --url https://github.com/pescrv/cq \
  --token <REGISTRATION_TOKEN> \
  --name "$(hostname)-rtlsdr-v4" \
  --labels "self-hosted,linux,hil,rtlsdr-v4" \
  --work _work \
  --unattended
```

4. Install as a hardened systemd service (from the runner directory, as root):

```bash
sudo ./svc.sh install cq-runner
sudo ./svc.sh start
sudo ./svc.sh status
```

---

## 7. Runner Hardening Checklist

- [ ] Runner executes as unprivileged user `cq-runner` (no `sudo` access).
- [ ] Only **trusted** workflows (`schedule`, `workflow_dispatch`) target `[self-hosted, linux, hil, rtlsdr-v4]`.
- [ ] Repo **Settings → Actions → General → Fork pull request workflows** set to *Require approval for first-time contributors* (or *all outside collaborators*).
- [ ] Separate runner directory from any personal files or SSH keys (`ProtectHome=read-only`, `NoNewPrivileges=true` if customizing the unit).
- [ ] Dedicated **GitHub Runner Group** restricting access to `pescrv/cq` only (never org-wide).
- [ ] Firewall blocks unnecessary inbound ports (the runner only needs outbound HTTPS 443).
- [ ] Enable unattended security upgrades (`unattended-upgrades` on Debian/Pi OS; automatic `rpm-ostree` / image updates on Bazzite).
- [ ] Optional: add a cron/systemd timer to prune old Cargo build caches if SD card / disk space drops below 20%.

---

## 8. Smoke-Test the Runner

Trigger a short manual run from GitHub Actions UI (**Actions → HIL Nightly (Blog V4) → Run workflow**):

- `soak_seconds`: `60`
- `sample_rate`: `2400000`
- `rss_limit_mb`: `128`

Confirm in the uploaded `hil-blog-v4-<run_id>` artifact:

1. `lsusb.txt` lists `0bda:2838` (or `0bda:2832`).
2. `doctor.json` succeeds without permission errors.
3. Once `soak` and `sweep` subcommands are enabled, `summary.txt` confirms peak RSS is below the cap and `dropped_blocks` is `0`.
