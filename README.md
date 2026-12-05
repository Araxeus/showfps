<div align="center">

<img src="assets/icon.png" width="96" alt="showfps icon">

# showfps

A tiny FPS counter for Windows games. It draws just the number, with no box around it.

</div>

showfps puts your game's frame rate in a corner of the screen as plain outlined digits. The digits are green at 60 FPS and above, yellow from 30 to 59, and red below 30. When the window in front isn't rendering frames, the counter hides itself.

It's a single ~230 KB exe with nothing to install. It never touches the game: no injection, no hooks, no memory reading. That keeps it out of anti-cheat's way.

## Download

Grab [`showfps.exe`](https://github.com/Araxeus/showfps/releases/latest/download/showfps.exe) from the [latest release](https://github.com/Araxeus/showfps/releases/latest) and run it. Windows asks for admin rights, which showfps needs to read the frame events. See [How it works](#how-it-works) for why.

Windows SmartScreen may warn you the first time, because the exe isn't code-signed. Every release is built by GitHub Actions and comes with a checksum and a build attestation, so you can confirm the file came from this repo:

```sh
gh attestation verify showfps.exe --repo Araxeus/showfps
```

## Using it

Start a game and the counter appears. showfps lives in the system tray. Click its gauge icon to open the menu:

| Menu item | What it does |
|---|---|
| **Show FPS** | Turns the counter on or off |
| **Size** | Slider for the text height |
| **Opacity** | Slider from 20% to 100% |
| **Position** | Picks a corner, or resets to the default spot |
| **Move overlay…** | Lets you drag the counter anywhere |
| **Exit** | Closes showfps |

The menu stays open while you change settings, so you can try a few sizes in a row. Every change also shows the counter for 2 seconds, even with no game running, so you can see where it lands.

You can change a slider by clicking or dragging it, by scrolling over it, or by highlighting it and pressing ← or →.

### Moving the counter

Choose **Move overlay…** and the counter gets a dark box with a move cursor. Drag it wherever you like. For fine tuning:

- The arrow keys nudge it 1 px. Hold Shift to nudge 10 px.
- Enter, Esc, a double-click, a right-click, or clicking another window finishes the move.

showfps saves the position relative to the nearest corner. A counter you placed in the top right stays in the top right on any monitor or resolution. Sizes scale with the monitor in the same way.

### Hotkeys

| Keys | Action |
|---|---|
| Ctrl+Shift+F10 | Show or hide the counter |
| Ctrl+Shift+F11 | Move it to the next corner |
| Ctrl+Shift+F12 | Exit |

Your settings survive restarts. They live in the registry under `HKCU\Software\showfps`.

## Good to know

- **Exclusive fullscreen.** A game in true exclusive fullscreen draws over every other window, including showfps. Borderless and windowed modes work, and so do most modern "fullscreen" games, because Windows 10 and 11 usually run them borderless behind the scenes.
- **Which game it measures.** showfps measures whichever window is in front. Some apps render from a helper process, and showfps can't match those, so for them the counter stays hidden.
- **Multiple monitors.** The counter follows the game to whichever monitor it's on.

## How it works

Every time a game finishes a frame, Windows logs a "present" event through ETW (Event Tracing for Windows). This is the same stream that [PresentMon](https://github.com/GameTechDev/PresentMon), MSI Afterburner, and similar tools read.

showfps opens a live ETW session, listens for those events, and counts them per process.

- DirectX 9 through 12 games report through the D3D9 and DXGI events.
- Vulkan and OpenGL games report through the graphics kernel's events.
- The FPS is the number of frames over the last second, timed by the events' own timestamps.

Opening a live ETW session needs admin rights. That's why showfps asks for elevation.

The overlay is a click-through, always-on-top window. It's drawn with per-pixel transparency, which is how the digits get their outline without a box behind them.

## Troubleshooting

If the counter doesn't show up in a game, run this from an admin terminal:

```sh
showfps.exe --debug
```

A console window opens. Once a second, it prints the focused process, its FPS, and how many events of each kind that process sent. If the line shows no events for your game, please open an issue and paste that output.

## Uninstalling

Delete `showfps.exe`. To also remove the saved settings, run:

```sh
reg delete HKCU\Software\showfps /f
```

## Building from source

You need Rust with the MSVC toolchain, plus the Windows SDK. The SDK provides `rc.exe`, which embeds the icon.

```sh
cargo build --release
```

The exe lands in `target\release\showfps.exe`.

The icon comes from `assets/make_icon.py`. To change it, edit the script and run it with [Pillow](https://pypi.org/project/pillow/) installed:

```sh
python assets/make_icon.py
```
