<p align="center">
  <a href="app-icon.svg"><img src="src-tauri/icons/128x128@2x.png" width="128" alt="ScrubFrame icon showing a gold play triangle inside four frame corners"></a>
</p>

<h1 align="center">ScrubFrame</h1>

<p align="center">A desktop video player for scrubbing, saving stills, and exporting clips.</p>

<p align="center"><a href="#run-locally">Run locally</a> · <a href="#shortcuts">Shortcuts</a></p>

## Index

- [Splicer screenshots](#splicer-screenshots)
- [Overview](#overview)
- [Features](#features)
- [Trim and slice videos](#trim-and-slice-videos)
- [Updates](#updates)
- [Tools and environment](#tools-and-environment)
- [Process](#process)
- [Run locally](#run-locally)
- [Verification](#verification)

## Splicer screenshots

<a href="docs/screenshots/scrubframe-scene-slicing.png"><img src="docs/readme/screenshots/scrubframe-scene-slicing.png" width="960" alt="Four ScrubFrame previews of the coast, forest, mountain, and surf with three detected cuts on the timeline"></a>

Four scene previews from one clip. ScrubFrame detected three scene changes and marked them on the timeline.

<a href="docs/screenshots/scrubframe-trim-range.png"><img src="docs/readme/screenshots/scrubframe-trim-range.png" width="960" alt="ScrubFrame Trim panel with start and end times and two markers on the timeline"></a>

Set the start and end of a trim range in the Splicer.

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
| Left or Right | Seek by 0.1 seconds, or step one frame in the Splicer |
| Shift + Left or Right | Seek by 5 seconds |
| C | Copy the displayed frame |
| S | Save the displayed frame |
| F | Toggle fullscreen |

## Trim and slice videos

Open a video and choose **Splicer** from the playback controls or **Video** menu.

- **Trim** exports one range. Scrub to each endpoint and use **Set to playhead**, or enter seconds or a timestamp like `01:42.500`.
- **Slice** splits the whole video at the marked points, including the first and last sections. Use **Add cut at playhead** for manual cuts, or **Detect camera cuts** to find hard cuts between shots. Select a cut time to preview it, or remove cuts before exporting the batch.
- With the Splicer open, **Left** and **Right** step one frame once the frame timestamps are ready. The playhead buttons use the current time while timestamps load and snap to frame boundaries when available. The panel shows the selected frame count and duration.
- Lower **Cut threshold** to pick up subtler edits. **Minimum cut gap** keeps the stronger candidate when cuts are close together. **Ignore cuts before** excludes an intro without trimming the file. **Filter flashes and lighting changes** checks whether nearby frames still share the same outlines. Turn it off when it filters out a cut you want.
- Choose a destination folder when exporting. ScrubFrame creates H.264 MP4 copies with AAC audio where present. It adds a suffix if the filename is already taken and leaves the source file intact.
- **Match source** targets the original video and audio bitrates. Select **Custom bitrate** to unlock the sliders and set each percentage independently. In any mode, uncheck **Audio** for a silent MP4 or **Video** for an audio-only M4A.
- Select **Target size** for an upload budget, such as 25 MB. The locked sliders show the planned bitrates. If clips need different bitrates, their readouts show the range and the sliders sit at the lowest planned values. The size estimate shows the batch total, and ScrubFrame checks each finished clip against the limit before saving it.

For a file with multiple video tracks, opening the splicer prepares a preview of the default video track, or the first track if the file has no default. Scene detection and export use that preview's track.

Install [FFmpeg](https://ffmpeg.org/download.html) with `ffprobe` and the `libx264` encoder. ScrubFrame looks for both programs on your PATH and also checks Homebrew and MacPorts locations on macOS. On Windows, add the FFmpeg `bin` folder to PATH and restart ScrubFrame.

## Updates

Signed releases check for updates at startup. Open **Help → Check for Updates…** to check manually or **Help → About ScrubFrame** to see the installed version. When a new version is available, choose **Install and restart**. Linux package installers can ask for administrator privileges.

For release maintainers, generate a ScrubFrame [Tauri signing key pair](https://v2.tauri.app/plugin/updater/#signing-updates). Set the GitHub repository variable `SCRUBFRAME_UPDATER_PUBLIC_KEY` and secret `TAURI_SIGNING_PRIVATE_KEY`, and add the `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` secret if the key is password-protected. Match the version in `package.json`, `src-tauri/Cargo.toml`, and `src-tauri/tauri.conf.json` to the release tag. The tagged release workflow builds signed installers, then attaches a single `latest.json` to the draft GitHub release after all targets finish. Publish the draft once all targets finish. Install the first signed release manually on existing installations to enable in-app updates.

## Tools and environment

| Purpose | Tools |
| --- | --- |
| Desktop window, file dialogs, and clipboard | Tauri and Rust |
| Interface and frontend build | Vue, TypeScript, Vite, and Lucide icons |
| Playback and frame capture | HTML video and Canvas in the system WebView |
| Clip encoding and scene detection | FFmpeg |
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

Codec support depends on the system WebView. One synthetic clip with a single keyframe stalled on a seek during the Linux test. Windows, macOS, and seeking over SMB remain unverified.
