<script setup lang="ts">
import {
  Aperture, Clipboard, Expand, FolderOpen, Pause, Play, ScanLine,
  Volume2, VolumeX,
} from "@lucide/vue";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { computed, onMounted, onUnmounted, ref, useTemplateRef } from "vue";

const video = useTemplateRef<HTMLVideoElement>("video");
const stage = useTemplateRef<HTMLElement>("stage");
const clip = ref<{ url: string; name: string; id: number }>();
const folder = ref<string>();
const duration = ref(0);
const time = ref(0);
const hasFrame = ref(false);
const playing = ref(false);
const scrubbing = ref(false);
const seeking = ref(false);
const dragOver = ref(false);
const busy = ref(false);
const muted = ref(false);
const volume = ref(1);
const problem = ref("");
const notice = ref<{ kind: "error" | "success"; text: string }>();

const progress = computed(() => duration.value > 0 ? time.value / duration.value * 100 : 0);
const canCapture = computed(() =>
  hasFrame.value && !scrubbing.value && !seeking.value && !busy.value,
);
const videoExtensions = ["mp4", "m4v", "webm", "mov", "mkv", "avi", "ogv"];
let openId = 0;
let scheduledSeek = 0;
let seekTarget: number | undefined;
let resumeAfterScrub = false;
const cleanups: (() => void)[] = [];

function filename(path: string) {
  return path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
}

function displayTime(seconds: number, precision: boolean) {
  const milliseconds = Math.round(Math.max(0, seconds) * 1000);
  const hours = Math.floor(milliseconds / 3_600_000);
  const minutes = Math.floor(milliseconds / 60_000) % 60;
  const remainder = Math.floor(milliseconds / 1000) % 60;
  const clock = [minutes, remainder].map(part => String(part).padStart(2, "0")).join(":");
  const fraction = precision ? `.${String(milliseconds % 1000).padStart(3, "0")}` : "";
  return `${hours ? `${hours}:` : ""}${clock}${fraction}`;
}

function report(error: unknown) {
  notice.value = {
    kind: "error",
    text: error instanceof Error ? error.message : String(error),
  };
}

function resetSeek() {
  cancelAnimationFrame(scheduledSeek);
  scheduledSeek = 0;
  seekTarget = undefined;
  seeking.value = false;
  scrubbing.value = false;
  resumeAfterScrub = false;
}

async function openVideo(path: string) {
  const id = ++openId;
  try {
    const opened = await invoke<{ url: string; name: string }>("open_video", { path });
    if (id !== openId) {
      await invoke("close_video", { url: opened.url });
      return;
    }
    const previous = clip.value;
    video.value?.pause();
    resetSeek();
    duration.value = 0;
    time.value = 0;
    playing.value = false;
    hasFrame.value = false;
    problem.value = "";
    notice.value = undefined;
    clip.value = { ...opened, id };
    if (previous) await invoke("close_video", { url: previous.url });
  } catch (error) {
    if (id === openId) report(error);
  }
}

async function pickVideo() {
  try {
    const path = await open({ title: "Open video", filters: [{ name: "Video", extensions: videoExtensions }] });
    if (path) await openVideo(path);
  } catch (error) {
    report(error);
  }
}

async function takeOpenedVideo() {
  try {
    const path = await invoke<string | null>("take_opened_video");
    if (path) await openVideo(path);
  } catch (error) {
    report(error);
  }
}

async function pickFolder() {
  const path = await open({ title: "Choose a stills folder", directory: true });
  if (!path) return undefined;
  await invoke("set_stills_folder", { folder: path });
  folder.value = path;
  return path;
}

async function changeFolder() {
  if (busy.value) return;
  busy.value = true;
  try {
    if (await pickFolder()) notice.value = undefined;
  } catch (error) {
    report(error);
  } finally {
    busy.value = false;
  }
}

function syncPlayback(event: Event) {
  const element = event.currentTarget;
  if (!(element instanceof HTMLVideoElement) || element !== video.value) return;
  duration.value = Number.isFinite(element.duration) ? element.duration : 0;
  playing.value = !element.paused && !element.ended;
  hasFrame.value = element.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA && element.videoWidth > 0;
  if (!scrubbing.value && !seeking.value) time.value = element.currentTime;
}

async function play(element: HTMLVideoElement) {
  try {
    await element.play();
  } catch (error) {
    if (element !== video.value) return;
    if (error instanceof DOMException && ["AbortError", "NotAllowedError"].includes(error.name)) return;
    if (!problem.value) report(error);
  }
}

function videoReady(event: Event) {
  const element = event.currentTarget;
  if (!(element instanceof HTMLVideoElement) || element !== video.value) return;
  element.volume = volume.value;
  element.muted = muted.value;
  syncPlayback(event);
  if (element.videoWidth) {
    void play(element);
  } else {
    problem.value = "This file has no playable video track.";
  }
}

function playbackError(event: Event) {
  if (event.currentTarget !== video.value) return;
  resetSeek();
  hasFrame.value = false;
  playing.value = false;
  problem.value = "This video couldn’t be loaded. The file may be unavailable or use a codec this system can’t play.";
}

function togglePlayback() {
  const element = video.value;
  if (!element || !hasFrame.value) return;
  if (element.paused) void play(element);
  else element.pause();
}

function changeVolume(event: Event) {
  if (!(event.currentTarget instanceof HTMLInputElement)) return;
  volume.value = event.currentTarget.valueAsNumber;
  muted.value = false;
  if (video.value) {
    video.value.volume = volume.value;
    video.value.muted = false;
  }
}

function toggleMute() {
  if (volume.value === 0) volume.value = 1;
  else muted.value = !muted.value;
  if (video.value) {
    video.value.volume = volume.value;
    video.value.muted = muted.value;
  }
}

async function toggleFullscreen() {
  try {
    if (document.fullscreenElement) await document.exitFullscreen();
    else await stage.value?.requestFullscreen();
  } catch (error) {
    report(error);
  }
}

function beginScrub() {
  const element = video.value;
  if (!element || scrubbing.value) return;
  scrubbing.value = true;
  resumeAfterScrub = !element.paused;
  element.pause();
}

function settleSeek() {
  const element = video.value;
  if (!element || element.seeking || seekTarget !== undefined) return;
  seeking.value = false;
  if (scrubbing.value) return;
  time.value = element.currentTime;
  if (resumeAfterScrub) {
    resumeAfterScrub = false;
    void play(element);
  }
}

function flushSeek() {
  scheduledSeek = 0;
  const element = video.value;
  if (!element || element.seeking) return;
  const target = seekTarget;
  seekTarget = undefined;
  if (target !== undefined && Math.abs(element.currentTime - target) > 0.0005) {
    element.currentTime = target;
  }
  settleSeek();
}

function queueSeek(seconds: number) {
  if (!video.value || duration.value <= 0) return;
  time.value = Math.max(0, Math.min(seconds, duration.value));
  seekTarget = time.value;
  seeking.value = true;
  if (!scheduledSeek) scheduledSeek = requestAnimationFrame(flushSeek);
}

function seekFinished(event: Event) {
  if (event.currentTarget !== video.value) return;
  syncPlayback(event);
  if (!scheduledSeek) flushSeek();
}

function endScrub() {
  if (!scrubbing.value) return;
  scrubbing.value = false;
  settleSeek();
}

function scrub(event: Event) {
  if (event.currentTarget instanceof HTMLInputElement) queueSeek(event.currentTarget.valueAsNumber);
}

async function framePng(element: HTMLVideoElement) {
  const canvas = document.createElement("canvas");
  canvas.width = element.videoWidth;
  canvas.height = element.videoHeight;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("Could not create a canvas for the still.");
  context.drawImage(element, 0, 0);
  const png = await new Promise<Blob>((resolve, reject) => {
    canvas.toBlob(
      (blob) => blob ? resolve(blob) : reject(new Error("Could not encode the still.")),
      "image/png",
    );
  });
  return new Uint8Array(await png.arrayBuffer());
}

async function capture(action: "copy" | "save") {
  const element = video.value;
  const current = clip.value;
  if (!current || !element || !canCapture.value || element.seeking) return;
  const timestamp = displayTime(element.currentTime, true).replaceAll(":", "-");
  const clipName = Array.from(current.name.replace(/\.[^.]+$/, "")).slice(0, 45).join("");
  busy.value = true;
  notice.value = undefined;
  try {
    const png = await framePng(element);
    if (action === "copy") {
      await invoke("copy_still", png);
      notice.value = { kind: "success", text: "Frame copied to clipboard" };
      return;
    }
    if (!folder.value && !await pickFolder()) return;
    const path = await invoke<string>("save_still", png, {
      headers: { "x-still-name": encodeURIComponent(`${clipName}-${timestamp}`) },
    });
    notice.value = { kind: "success", text: `Saved ${filename(path)}` };
  } catch (error) {
    report(error);
  } finally {
    busy.value = false;
  }
}

function onKey(event: KeyboardEvent) {
  if (event.defaultPrevented || event.altKey || event.isComposing) return;
  const target = event.target;
  if (target instanceof HTMLElement && (
    target.isContentEditable || target.matches("textarea, select, input:not([type=range])")
  )) return;
  const command = event.ctrlKey || event.metaKey;
  const key = event.key.toLowerCase();
  if (command && key === "o" && !event.repeat) {
    event.preventDefault();
    void pickVideo();
  } else if ((key === "s" || key === "c") && !event.repeat) {
    event.preventDefault();
    void capture(key === "s" ? "save" : "copy");
  } else if (!command && key === " " && !(target instanceof HTMLButtonElement)) {
    event.preventDefault();
    if (!event.repeat) togglePlayback();
  } else if (!command && (key === "arrowleft" || key === "arrowright")) {
    if (target instanceof HTMLInputElement && target.dataset.volume !== undefined) return;
    event.preventDefault();
    const step = event.shiftKey ? 5 : 0.1;
    if (video.value && !video.value.paused) video.value.pause();
    queueSeek(time.value + (key === "arrowleft" ? -step : step));
  } else if (!command && key === "f" && !event.repeat && clip.value) {
    void toggleFullscreen();
  }
}

onMounted(async () => {
  window.addEventListener("keydown", onKey);
  window.addEventListener("pointerup", endScrub);
  window.addEventListener("pointercancel", endScrub);
  window.addEventListener("blur", endScrub);
  try {
    cleanups.push(await listen("open-video", takeOpenedVideo));
    cleanups.push(await getCurrentWebview().onDragDropEvent(({ payload }) => {
      dragOver.value = payload.type === "enter" || payload.type === "over";
      if (payload.type !== "drop") return;
      const path = payload.paths.find(item => videoExtensions.includes(item.split(".").at(-1)?.toLowerCase() ?? ""))
        ?? payload.paths[0];
      if (path) void openVideo(path);
    }));
    void takeOpenedVideo();
    folder.value = (await invoke<string | null>("stills_folder")) ?? undefined;
  } catch (error) {
    report(error);
  }
});

onUnmounted(() => {
  for (const cleanup of cleanups) cleanup();
  window.removeEventListener("keydown", onKey);
  window.removeEventListener("pointerup", endScrub);
  window.removeEventListener("pointercancel", endScrub);
  window.removeEventListener("blur", endScrub);
  resetSeek();
});
</script>

<template>
  <main class="app">
    <header class="topbar">
      <div class="brand"><ScanLine :size="21" /> <span>ScrubFrame</span></div>
      <div v-if="clip" class="clip-name" :title="clip.name">{{ clip.name }}</div>
      <button class="button open-button" type="button" title="Open video (Ctrl/⌘+O)" @click="pickVideo">
        <FolderOpen :size="17" /> Open video
      </button>
    </header>

    <section ref="stage" class="stage" aria-label="Video player" :class="{ 'drag-over': dragOver }">
      <video
        v-if="clip"
        :key="clip.id"
        ref="video"
        :src="clip.url"
        crossorigin="anonymous"
        playsinline
        preload="auto"
        aria-label="Video"
        @loadeddata="videoReady"
        @durationchange="syncPlayback"
        @timeupdate="syncPlayback"
        @playing="syncPlayback"
        @pause="syncPlayback"
        @ended="syncPlayback"
        @seeked="seekFinished"
        @error="playbackError"
        @click="togglePlayback"
        @dblclick="toggleFullscreen"
      ></video>
      <div v-if="dragOver || !clip || problem || !hasFrame" class="stage-message" :class="{ overlay: clip }">
        <Aperture :size="34" :stroke-width="1.4" />
        <template v-if="dragOver">
          <h1>Drop to open video</h1>
        </template>
        <template v-else-if="problem">
          <h1>Couldn’t play video</h1>
          <p role="alert">{{ problem }}</p>
          <button class="button" type="button" @click="pickVideo">Open another video</button>
        </template>
        <template v-else-if="clip">
          <h1>Loading video…</h1>
        </template>
        <template v-else>
          <h1>Drop a video here</h1>
          <button class="button" type="button" @click="pickVideo">Browse files</button>
        </template>
      </div>
    </section>

    <section class="transport" aria-label="Playback controls">
      <div class="timeline">
        <span class="time">{{ displayTime(time, true) }}</span>
        <input
          class="seek" type="range" min="0" :max="duration || 1" step="any" :value="time"
          aria-label="Scrub video" :aria-valuetext="displayTime(time, true)"
          :style="{ '--progress': progress + '%' }" :disabled="!duration || !!problem"
          @input="scrub" @pointerdown="beginScrub"
        />
        <span class="time duration">{{ displayTime(duration, false) }}</span>
      </div>
      <div class="controls">
        <div class="playback">
          <button class="button icon-button play" type="button" :aria-label="playing ? 'Pause' : 'Play'"
            :title="playing ? 'Pause (Space)' : 'Play (Space)'" :disabled="!hasFrame" @click="togglePlayback">
            <Pause v-if="playing" :size="18" /><Play v-else :size="18" />
          </button>
          <button class="button icon-button quiet" type="button"
            :aria-label="muted || volume === 0 ? 'Unmute' : 'Mute'" :disabled="!hasFrame" @click="toggleMute">
            <VolumeX v-if="muted || volume === 0" :size="18" /><Volume2 v-else :size="18" />
          </button>
          <input class="volume" type="range" min="0" max="1" step="0.05" aria-label="Volume" data-volume
            :value="muted ? 0 : volume" :disabled="!hasFrame" @input="changeVolume" />
          <button class="button icon-button quiet" type="button" aria-label="Fullscreen" title="Fullscreen (F)"
            :disabled="!hasFrame" @click="toggleFullscreen"><Expand :size="17" /></button>
        </div>
        <div class="frame-actions">
          <button class="button" type="button" :disabled="!canCapture" @click="capture('copy')">
            <Clipboard :size="16" /> Copy frame <kbd>C</kbd>
          </button>
          <button class="button save" type="button" :disabled="!canCapture" @click="capture('save')">
            <Aperture :size="17" /> Save frame <kbd>S</kbd>
          </button>
        </div>
      </div>
    </section>
    <footer class="footer">
      <button class="folder" type="button" :title="folder ?? 'Choose a stills folder'" :disabled="busy" @click="changeFolder">
        <FolderOpen :size="15" />
        <span>{{ folder ? folder : "Choose stills folder" }}</span>
      </button>
      <span class="notice" :class="notice?.kind" :title="notice?.text" role="status">{{ notice?.text }}</span>
    </footer>
  </main>
</template>
