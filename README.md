# PadLights

PadLights copies the game's light-bar colour (police lights, wanted level, and
other light effects) to the RGB lights of a connected controller. It works with
the same game build and engine as the original GameSir-only mod. It is a
separate mod from the older GameSir-only mod (`GameSirLights.dll`).

## Install

**Put only `PadLights.dll` in the `mods` folder of your port.**

1. Open your port folder (the folder that has the port's `.exe`, for example
   `tequila-0.4.0`, `vodka-0.7.0` or `water-0.1.0`).
2. Open the `mods` folder inside it. Create the folder if it is not there. This
   is the folder the port's Mods section reads.
3. Copy `PadLights.dll` into that `mods` folder.
4. If `GameSirLights.dll` is already in that `mods` folder, delete it or rename
   it to `GameSirLights.dll.bak`. If both load at the same time they will fight
   over the lights.
5. Start the game from the port as usual.

Do not put `README.md`, `PadLights.ini.example`, `SHA256.txt` or the `source`
folder in `mods`. Only `PadLights.dll` goes there. (`PadLights.ini` is optional
and only needed if you want to change settings or add another controller.)

`PadLights.log` appears in the `mods` folder after you play. It shows the game
image, the controller that was found, and the colours sent.

## Supported controllers (built in, auto-detected)

The mod looks for a supported controller when the game starts and keeps
looking while you play. If the controller is unplugged, it reconnects to it (or
to any other supported controller) when it comes back. Any one connected
supported pad works; no setup is needed.

| Controller | Connection | USB IDs (GameSir vendor `3537`) |
| --- | --- | --- |
| GameSir Super Nova | wired / 2.4 GHz dongle | `100E`, `103E` |
| GameSir Tarantula Pro | 2.4 GHz dongle | `103E` |
| GameSir Cyclone 2 | wired / 2.4 GHz | `0575`, `100B`, `1053`, `101D`, `102A` |
| GameSir G7 Pro 8K PC | wired / 2.4 GHz | `10C7`, `10C8`, `10C5`, `10C6`, `1032`, `1033`, `10B7`, `10B9`, `1034`, `1035`, `0913`, `0914` |
| GameSir Nova 2 Lite | wired / 2.4 GHz dongle | `100F`, `1098` |

Notes:
- Close GameSir Connect (or the GameSir Nexus app) while playing. The app can
  take the lights back.
- These GameSir lights are set live; the mod does not save a profile to the
  pad. Changing the lights in the GameSir app later still works.
- Not supported: GameSir Kaleid, G7 Pro (Xbox), G7 SE, T4 Kaleid and other
  Xbox GIP models. Their light commands only work through the Xbox controller
  driver, not through a normal HID report. T4 Cyclone / older models have no
  public light protocol.
- Sony DualShock 4, DualSense and DualSense Edge are already driven by the
  engine itself (light bar, triggers, rumble), so this mod does not touch them.

Only the GameSir Super Nova has been tested on a real pad (wired `100E`). The
other models use their published light commands and were not tested by the
author.

## Vibration

The mod only does lights. Vibration is the game's normal XInput rumble and
works on any XInput pad without this mod.

## Settings (`PadLights.ini`)

Optional. Put `PadLights.ini` next to `PadLights.dll` (see
`PadLights.ini.example`).

```ini
[settings]
device=auto        ; or pin one pad: device=3537:100E
colour=FF0000      ; fixed colour (RRGGBB), leave out to follow the game
```

You can also test without the game with the environment variable
`PAD_LIGHTS_TEST_COLOR=RRGGBB` (the old name `GAMESIR_LIGHTS_TEST_COLOR` still
works).

## Add another controller

Any pad whose lights can be set with a simple HID output report can be added in
`PadLights.ini` without a new build. You need a USB capture of the vendor app
changing the colour. Put the packets into `init=` and `update=` lines:

```ini
[pad.mycontroller]
name=My Controller
vid=1234
pid=5678
usage_page=FF00
gap_ms=30
update=02 05 {r} {g} {b} 00
```

Placeholders: `{r} {g} {b}` = red, green, blue 0-255; `{h}` = hue 0-255;
`{s} {v}` = saturation and value 0-100. Every other token is one hex byte.
Write the full packet as captured, including the first report-ID byte (`00`
for pads without report IDs). Put several `init=` or `update=` lines to send
several packets. `usage_page` and `length` are optional.

## Safety

- No network code. It only imports Windows system DLLs (kernel32, hid,
  setupapi, ntdll).
- It writes one file: `PadLights.log` next to the DLL.
- It only opens controllers that match its supported list (or your `[pad.*]`
  entries). Other HID devices are only probed without write access.
- In the game process it reads the game's light effect list and hooks one
  function pointer, the same as the original GameSir-only mod. The game hook
  addresses are for game build 1.0.2.1.
- No personal data is stored in the DLL.

## Limitations

- The game hook is tied to game build 1.0.2.1. On other game builds it may not
  find the light effects.
- "All LED controllers" cannot be done blindly: most brands (Razer, PowerA,
  PDP, Turtle Beach, Flydigi, 8BitDo and others) do not document their light
  commands, and sending unknown packets to a pad can do the wrong thing. Use
  the `[pad.*]` config for those if you have a capture of their packets.
- Bluetooth connections are not supported for the GameSir pads (the light
  command interface is only on the USB / 2.4 GHz dongle connection).

## Build from source

```
cargo build --release
```

Source is in `source/`. It is one Rust file with no third-party crates.
Protocol details came from public reverse-engineering projects
(gamesir-linux-tools, cyclone2-linux, GameGent, OpenRGB, and the Super Nova
captures used for the original mod).
