<p align="center">
  <a href="app-icon.svg"><img src="src-tauri/icons/128x128@2x.png" width="128" alt="ScrubFrame icon showing a gold play triangle inside four frame corners"></a>
</p>

<h1 align="center">ScrubFrame</h1>

<p align="center">A desktop video player for scrubbing clips and saving stills.</p>

<p align="center"><a href="#run-locally">Run locally</a> · <a href="#shortcuts">Shortcuts</a></p>

## Index

- [Screenshot](#screenshot)
- [Overview](#overview)
- [Features](#features)
- [Tools and environment](#tools-and-environment)
- [Process](#process)
- [Run locally](#run-locally)
- [Verification](#verification)

## Screenshot

<table>
  <tr>
    <td><a href="docs/screenshots/scrubframe-save-frame.png"><img src="docs/readme/screenshots/scrubframe-save-frame.png" width="640" alt="ScrubFrame paused on frame 148 of a timecode test clip with a saved PNG confirmation"></a></td>
  </tr>
</table>

ScrubFrame on Linux after saving a still from a synthetic timecode clip. Click the screenshot to see it at full size.

## Overview

ScrubFrame is a desktop player for reviewing local video and pulling stills. Open a file from your file manager, drag it into ScrubFrame, or click **Open video**. The file picker can open network shares that your operating system has mounted.

## Features

- Drag the timeline to scrub. Releasing the timeline restores the previous playback state.
- Copy the displayed frame to the clipboard or save it as a PNG at the video's display resolution.
- Choose a stills folder on the first save. ScrubFrame remembers it across restarts. Click the folder in the bottom bar to change it.
- After installing a desktop bundle, use your operating system's **Open with** settings to select ScrubFrame as the default for the video file types you use.

### Shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl/⌘ + O | Open a video |
| Space | Play or pause |
| Left or Right | Seek by 0.1 seconds |
| Shift + Left or Right | Seek by 5 seconds |
| C | Copy the displayed frame |
| S | Save the displayed frame |
| F | Toggle fullscreen |

## Tools and environment

| Purpose | Tools |
| --- | --- |
| Desktop window, file dialogs, and clipboard | Tauri and Rust |
| Interface and frontend build | Vue, TypeScript, Vite, and Lucide icons |
| Playback and frame capture | HTML video and Canvas in the system WebView |
| Video delivery | Axum and Tower HTTP byte ranges on a loopback port |
| Development | Node.js, pnpm, and Rust |

## Process

Tauri receives paths from desktop file associations and drag-and-drop events. ScrubFrame gives the WebView a temporary loopback URL for the selected file. Byte-range requests let the timeline seek without reading the entire file into memory or starting a separate service.

Vue keeps the latest scrub position while the WebView finishes a seek. When you copy or save, Canvas captures the decoded frame already on screen. Rust writes the PNG or sends it to the system clipboard. Playback and still capture use the system WebView's media support.

## Run locally

Install Node.js, pnpm, Rust, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform. Start the desktop app in development mode.

```sh
pnpm install --frozen-lockfile
pnpm tauri dev
```

To package the app, run the build command on Windows, macOS, or Linux. Tauri writes that platform's desktop bundles under `src-tauri/target/release/bundle/`.

```sh
pnpm tauri build
```

## Verification

Run `pnpm build` to type-check the Vue frontend and write the Vite production bundle to `dist/`.

The Linux desktop build was tested with local H.264 clips with and without audio. Checks covered opening a file through the installed launcher, drag-and-drop, timeline seeking, clipboard capture, PNG export, and saving to the remembered folder after restarting. A silent clip with a burned-in clock and frame counter verified seeking after playback ended.

Codec support depends on the system WebView. One synthetic clip with a single keyframe stalled on a seek during the Linux test. Windows, macOS, and seeking over SMB remain unverified. The arrow keys seek by time.
