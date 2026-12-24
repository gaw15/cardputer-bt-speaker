# Cardputer Zero Bluetooth Speaker

Turn an **M5Stack Cardputer Zero** into a Bluetooth speaker with a simple **ON/OFF** UI.

![Cardputer Zero Bluetooth Speaker screenshot](screenshot.png)

## Overview

This project is a Rust + SDL2 application for **Cardputer Zero** (Linux / Raspberry Pi CM0, Debian/arm64).  
It provides a small 320x170 interface with two main buttons:

- **ON** — enables Bluetooth speaker mode (A2DP sink)
- **OFF** — stops speaker mode and restores previous Bluetooth settings

It also includes volume controls (`VOL-` / `VOL+`, `-` / `+` keys).

## Features

- Simple fullscreen-friendly UI for Cardputer Zero (320x170)
- **ON/OFF** speaker mode toggle
- Volume control (5% step, up to 150%)
- Bluetooth agent handling for pairing (uses `bt-agent` when available, fallback to `bluetoothctl`)
- PipeWire: routing left to WirePlumber; PulseAudio: `module-loopback` for `bluez_source` inputs
- BlueALSA fallback (`bluealsa -p a2dp-sink` + `bluealsa-aplay`)
- Restores saved Bluetooth state on OFF/exit (powered/discoverable/pairable/alias)
- Disconnects connected devices on OFF to actually stop playback
- ES8389 DAC boost on ON and restore on OFF (Cardputer Zero audio codec)

## Hardware / Target

- **Device:** M5Stack Cardputer Zero
- **OS:** Linux (Debian/arm64 image)
- **Audio:** ES8389 codec + built-in speaker
- **Bluetooth:** onboard Bluetooth adapter (BlueZ)

## Project Structure

```text
.
├── Cargo.toml
├── src/
│   ├── main.rs        # app entry, signal handling
│   ├── backend.rs     # Bluetooth/audio control logic
│   └── ui.rs          # SDL2 UI
├── app-builder.json   # AppStore metadata (version, store listing)
├── packaging/
│   ├── build-docker.sh  # arm64 build + .deb in Docker
│   ├── build-deb.sh     # .deb packaging (run on Linux)
│   ├── cardputer-bt-speaker-wrapper   # APPLaunch launcher script
│   ├── cardputer-bt-speaker.desktop   # APPLaunch entry template
│   └── icon.png         # 256x256 store/launcher icon
├── screenshots/main.png # 320x170 store screenshot
└── .github/workflows/release.yml      # CI: build .deb on native arm64
```

## Requirements

### Runtime (Cardputer Zero)

```bash
sudo apt update
sudo apt install -y bluez bluez-tools libsdl2-2.0-0 libsdl2-ttf-2.0-0 fonts-dejavu-core
# Optional (if using BlueALSA instead of PipeWire A2DP sink):
# sudo apt install -y bluez-alsa-utils
```

### Build

- Rust stable
- `pkg-config`
- SDL2 dev packages (`libsdl2-dev`, `libsdl2-ttf-dev`)

## Build

### Native build (on device / Linux)

```bash
cargo build --release
```

### Docker cross-build (from Windows/Linux host with Docker)

```bash
docker run --rm --platform linux/arm64 \
  -v "$PWD:/work" -w /work rust:1-bookworm bash -c \
  "apt-get update && apt-get install -y --no-install-recommends pkg-config libsdl2-dev libsdl2-ttf-dev && cargo build --release"
```

The binary will be at `target/release/cardputer-bt-speaker`.

## Install (Cardputer Zero)

From the Cardputer Zero AppStore, or manually from a built package:

```bash
sudo apt install ./cardputer-bt-speaker_1.0.0-1_arm64.deb
```

The package installs the binary to `/usr/bin/cardputer-bt-speaker` and an APPLaunch entry
(`/usr/share/APPLaunch/applications/cardputer-bt-speaker.desktop`) that starts it fullscreen via
`/usr/share/APPLaunch/bin/cardputer-bt-speaker`.

## Usage

Run manually:

```bash
BT_SPEAKER_FULLSCREEN=1 SDL_VIDEODRIVER=kmsdrm cardputer-bt-speaker
```

Controls:

- **ON / OFF** — enable/disable Bluetooth speaker mode
- **VOL- / VOL+** — change volume
- **+ / -** — change volume
- **Tab / Arrow keys** — move focus
- **Enter / Space** — press focused button
- **Esc / Q** — exit (cleanup is performed)

## How It Works

When **ON** is pressed, the app:

1. Saves current Bluetooth state (`bluetoothctl show`) and ES8389 levels to `~/.local/state/bt-speaker/bluetooth_state.json`
2. Powers on Bluetooth and unblocks rfkill
3. Sets temporary alias (`CardputerZero-Speaker`)
4. Enables pairing/discoverability and starts an agent
5. Routes audio:
   - PipeWire: WirePlumber links Bluetooth input to the default sink by itself
   - PulseAudio: monitors for `bluez_source` and loads `module-loopback`
   - BlueALSA: starts `bluealsa -p a2dp-sink` and `bluealsa-aplay`
6. Boosts ES8389 DAC output for better speaker volume

When **OFF** is pressed, the app:

1. Stops loopback/modules and audio helper processes it started
2. Stops Bluetooth agent
3. Disconnects connected Bluetooth devices
4. Restores ES8389 DAC levels
5. Restores saved Bluetooth settings

## Notes / Troubleshooting

- **Security:** while speaker mode is ON, the device is discoverable and accepts pairing from **any** nearby device without confirmation (Just Works / auto-accept). Turn it OFF when not in use.
- **Crash recovery:** if the app was killed while ON, the saved state file is kept. The next start shows a hint; press **OFF** (or ON, then OFF) to restore the original settings.
- **rfkill:** `rfkill unblock` needs root or rfkill permissions; if Bluetooth is soft-blocked, unblock it once manually.

- **No pairing code shown:** normal for `NoInputNoOutput` pairing (Just Works).
- **No sound:** check `pactl list sinks short`, `pactl list sources short`, and `~/.local/state/bt-speaker/bt-speaker.log`.
- **Stuttering audio:** on BCM4343A2-based setups, BT/Wi-Fi coexistence can cause drops; forcing SBC codec in WirePlumber may help.
- **bluealsa conflict:** do not run `bluealsa` system service and PipeWire A2DP sink simultaneously.
- The Windows build in `dist/windows-gui/` is useful for UI preview; actual Bluetooth speaker mode is intended for Linux/Cardputer Zero.

## Building the package and publishing to the AppStore

1. Bump `version` in both `app-builder.json` and `Cargo.toml` for every release
   (the store only accepts a version newer than the published one).
2. Build the `.deb` (Maintainer defaults to the author; override with `PKG_MAINTAINER`):
   - locally with Docker: `packaging/build-docker.sh`
   - or on GitHub: run the **Build .deb** workflow (or push a `v*` tag) and download the artifact.
   The result is `dist/cardputer-bt-speaker_<version>-1_arm64.deb`.
3. Publish with [AppBuilder](https://github.com/CardputerZero/AppBuilder):
   ```bash
   ./czdev login
   ./czdev publish --deb dist/cardputer-bt-speaker_1.0.0-1_arm64.deb
   ```
   or upload the `.deb` at https://dev.cardputer.cc.
4. The first release is reviewed by hand: post a short video of the app running on a real
   device in the metadata PR that `czdev publish` opens.

## License

MIT, see [LICENSE](LICENSE).