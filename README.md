# BT Speaker for Cardputer Zero

**English** | [Русский](README.ru.md)

[![Build .deb](https://github.com/gaw15/cardputer-bt-speaker/actions/workflows/release.yml/badge.svg)](https://github.com/gaw15/cardputer-bt-speaker/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Turns an **M5Stack Cardputer Zero** into a Bluetooth speaker. Press **ON**, connect your phone or
PC to `CardputerZero-Speaker`, and its sound plays through the Cardputer. Press **OFF** and your
previous Bluetooth and audio settings come back.

![BT Speaker main screen](screenshots/main.png)

## What it does

A Cardputer Zero runs Linux and has both Bluetooth and a speaker, but using it as a wireless speaker
normally means typing a series of `bluetoothctl` and audio commands. This app does that with one button.

- **One-button speaker mode**: the device becomes visible and accepts audio over Bluetooth (A2DP).
- **Volume control** in 5% steps, up to 150% with PipeWire or PulseAudio.
- **Puts things back**: Bluetooth name, visibility, power state and DAC levels are saved on ON and restored on OFF or exit.
- **Crash recovery**: if the app is killed or the battery dies, the saved settings can be restored at the next start.
- **Works with** PipeWire, PulseAudio or BlueALSA.

Written in Rust, with an SDL2 interface made for the 320x170 screen.

> **Status:** version 1.0.0, not in the Cardputer Zero AppStore yet.

## Install

1. Open the latest successful [Build .deb run](https://github.com/gaw15/cardputer-bt-speaker/actions/workflows/release.yml)
   and download the `deb` artifact (GitHub sign-in required). Unzip it.
2. Copy the `.deb` to the Cardputer Zero and install it there:

   ```bash
   sudo apt install ./cardputer-bt-speaker_1.0.0-1_arm64.deb
   ```

3. Start **BT Speaker** from the launcher.

## Use

1. Press **ON** and wait for "Bluetooth speaker mode enabled".
2. On your phone or PC, open Bluetooth settings and connect to **CardputerZero-Speaker**. No PIN is needed.
3. Play something.
4. Press **OFF** when you are done.

| Key | Action |
|---|---|
| Tab / arrows | Move between buttons |
| Enter / Space | Press the selected button |
| `+` / `-` | Volume up / down |
| Esc / Q | Exit and restore settings |

> **Security:** while the mode is ON, any nearby device can pair without confirmation. Turn it OFF when you are not using it.

## How it works

```mermaid
flowchart LR
    A[Phone or PC] -- Bluetooth A2DP --> B[BlueZ]
    B --> C[PipeWire, PulseAudio<br>or BlueALSA]
    C --> D[ES8389 codec]
    D --> E[Speaker]
    F[BT Speaker app] -. controls .-> B
    F -. controls .-> C
    F -. controls .-> D
```

The app does not process sound itself. It configures the standard Linux Bluetooth and audio services.

**ON**

1. Saves the current Bluetooth state to `~/.local/state/bt-speaker/bluetooth_state.json`.
2. Turns Bluetooth on, renames the device to `CardputerZero-Speaker`, makes it visible and pairable.
3. Starts a pairing agent (`bt-agent`, or `bluetoothctl` if it is missing).
4. Sets up the audio path:
   - **PipeWire**: nothing to do, WirePlumber connects the Bluetooth stream to the speaker.
   - **PulseAudio**: loads `module-loopback` for each Bluetooth source.
   - **BlueALSA** (when neither is running): starts `bluealsa` and `bluealsa-aplay`.
5. Saves the ES8389 DAC levels, then raises them to 100%.

**OFF** stops everything the app started, disconnects connected devices, and restores the saved settings.

## Troubleshooting

- **No sound**: check `pactl list sinks short` and the log at `~/.local/state/bt-speaker/bt-speaker.log`.
- **Bluetooth does not turn on**: it may be blocked, and unblocking can need root. Run `sudo rfkill unblock bluetooth`.
- **Sound stutters**: Bluetooth and Wi-Fi may be interfering. Try turning Wi-Fi off.
- **BlueALSA conflict**: do not run the `bluealsa` system service together with PipeWire.
- **App was killed while ON**: start it again and press **OFF** to restore your settings.

## Build from source

On Debian (arm64), with stable Rust installed:

```bash
sudo apt install pkg-config libsdl2-dev libsdl2-ttf-dev
cargo build --release
```

To build the `.deb` on another computer with Docker, run `packaging/build-docker.sh`.
GitHub Actions also builds it on every push to `main`.

| Path | Contents |
|---|---|
| `src/main.rs` | Startup and signal handling |
| `src/backend.rs` | Bluetooth and audio control |
| `src/ui.rs` | SDL2 interface |
| `packaging/` | `.deb` scripts, launcher entry, icon |
| `app-builder.json` | AppStore listing |

<details>
<summary>Releasing a new version (maintainers)</summary>

1. Raise `version` in both `app-builder.json` and `Cargo.toml`.
2. Push a `v*` tag. GitHub Actions builds the `.deb` and attaches it to the release.
3. Publish with [AppBuilder](https://github.com/CardputerZero/AppBuilder): `./czdev publish --deb <file>.deb`,
   or upload the file at [dev.cardputer.cc](https://dev.cardputer.cc).
4. For the first release, post a short video of the app on a real device in the pull request that opens.

</details>

## License

[MIT](LICENSE) © Oleksandr Havrylov
