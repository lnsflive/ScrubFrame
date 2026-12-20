<script setup lang="ts">
import { Scissors, X } from "@lucide/vue";
import { Channel, invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { computed, ref, shallowRef, watch } from "vue";
import { displayTime } from "./time";

const { url, duration, time, readPlayhead, ready, visible } = defineProps<{
  url: string;
  duration: number;
  time: number;
  readPlayhead: () => number;
  ready: boolean;
  visible: boolean;
}>();
const emit = defineEmits<{
  close: [];
  preview: [time: number];
  busy: [busy: boolean];
  markers: [times: number[]];
}>();

const mode = ref<"trim" | "slice">("trim");
const editedStart = ref("00:00.000");
const editedEnd = ref<string>();
const startFrame = ref<number>();
const endFrame = ref<number>();
const startText = computed({
  get: () => editedStart.value,
  set: value => { editedStart.value = value; startFrame.value = undefined; },
});
const endText = computed({
  get: () => editedEnd.value ?? displayTime(duration, true),
  set: value => { editedEnd.value = value; endFrame.value = undefined; },
});
const manualCuts = ref<number[]>([]);
const sceneCuts = ref<number[]>([]);
const threshold = ref(0.13);
const minGap = ref(0.3);
const ignoreBefore = ref(0);
const ignoreLighting = ref(true);
const includeVideo = ref(true);
const includeAudio = ref(true);
const videoPercent = ref(100);
const audioPercent = ref(100);
const exportMode = ref<"matchSource" | "customBitrate" | "targetSize">("matchSource");
const customBitrate = computed(() => exportMode.value === "customBitrate");
const targetSize = computed(() => exportMode.value === "targetSize");
const sizeKey = "scrubframe.exportSizeLimitMb";
const sizeMb = ref<number | string>(localStorage.getItem(sizeKey) ?? "25");
const sizeValid = computed(() => Number(sizeMb.value) >= 0.01 && Number(sizeMb.value) <= 0xffffffff);
const optionsValid = computed(() => (includeVideo.value || includeAudio.value) && (!targetSize.value || sizeValid.value));
const exportOptions = computed(() => ({
  mode: exportMode.value,
  includeVideo: includeVideo.value,
  includeAudio: includeAudio.value,
  ...(customBitrate.value ? { videoPercent: videoPercent.value, audioPercent: audioPercent.value } : {}),
  ...(targetSize.value ? { sizeLimitMb: Number(sizeMb.value) } : {}),
}));
type PercentRange = { min: number; max: number };
type ExportEstimate = {
  bytes: number | null;
  videoPercent: PercentRange | null;
  audioPercent: PercentRange | null;
};
const estimate = shallowRef<ExportEstimate | null>();
const videoTarget = computed(() => estimate.value?.videoPercent);
const audioTarget = computed(() => estimate.value?.audioPercent);
const videoSlider = computed(() => targetSize.value
  ? Math.max(1, Math.round(videoTarget.value?.min ?? 100))
  : customBitrate.value ? videoPercent.value : 100);
const audioSlider = computed(() => targetSize.value
  ? Math.max(1, Math.round(audioTarget.value?.min ?? 100))
  : customBitrate.value ? audioPercent.value : 100);
const videoReadout = computed(() => targetSize.value ? formatPercentRange(videoTarget.value) : `${videoSlider.value}%`);
const audioReadout = computed(() => targetSize.value ? formatPercentRange(audioTarget.value) : `${audioSlider.value}%`);
const format = computed(() => includeVideo.value ? "MP4" : "M4A");
const estimateError = ref("");
const frameTimes = shallowRef<number[]>();
const frameReadFailed = ref(false);
let readingFrames = false;
const scanValid = computed(() =>
  threshold.value >= 0.01 && threshold.value <= 0.99 &&
  Number.isFinite(minGap.value) && minGap.value >= 0 &&
  Number.isFinite(ignoreBefore.value) && ignoreBefore.value >= 0 && ignoreBefore.value < duration,
);
const job = ref<"scan" | "export">();
const status = ref("");
const failed = ref(false);
const cuts = computed(() => [...new Set([...manualCuts.value, ...sceneCuts.value])]
  .filter(cut => cut > 0 && cut < duration)
  .sort((a, b) => a - b));

function formatPercentRange(range: PercentRange | null | undefined) {
  if (!range) return "—";
  const low = range.min < 1 ? "<1" : String(Math.round(range.min));
  const high = range.max < 1 ? "<1" : String(Math.round(range.max));
  return low === high ? `${low}%` : `${low}–${high}%`;
}

function readTime(text: string) {
  const parts = text.trim().split(":");
  const seconds = parts.pop() ?? "";
  if (parts.length > 2 || !/^(?:\d+|\d*\.\d+)$/.test(seconds) ||
    !parts.every(part => /^\d+$/.test(part))) return NaN;
  if ((parts.length && Number(seconds) >= 60) || (parts.length === 2 && Number(parts[1]) >= 60)) return NaN;
  return parts.reduce((time, part) => time * 60 + Number(part), 0) * 60 + Number(seconds);
}

const start = computed(() => startFrame.value ?? readTime(startText.value));
const end = computed(() => {
  if (endFrame.value !== undefined) return endFrame.value;
  if (editedEnd.value === undefined) return duration;
  const value = readTime(editedEnd.value);
  return Math.abs(value - duration) <= 0.0005 ? duration : value;
});
const trimValid = computed(() => start.value >= 0 && end.value <= duration && end.value > start.value);
const ranges = computed(() => {
  if (mode.value === "trim") return trimValid.value ? [{ start: start.value, end: end.value }] : [];
  if (!cuts.value.length) return [];
  const starts = [0, ...cuts.value];
  const ends = [...cuts.value, duration];
  return starts.map((start, index) => ({ start, end: ends[index] }));
});

watch(() => visible && ready, async active => {
  if (!active || readingFrames || frameTimes.value) return;
  readingFrames = true;
  frameReadFailed.value = false;
  try {
    frameTimes.value = await invoke<number[]>("frame_timestamps", { url });
  } catch {
    frameReadFailed.value = true;
  } finally {
    readingFrames = false;
  }
}, { immediate: true });

function frameIndex(frames: number[], position: number, after = false) {
  let low = 0;
  let high = frames.length;
  while (low < high) {
    const middle = Math.floor((low + high) / 2);
    if (frames[middle] < position || (after && frames[middle] === position)) low = middle + 1;
    else high = middle;
  }
  return low;
}

const rangeSummary = computed(() => {
  if (!ready) return "";
  const frames = frameTimes.value;
  if (!frames) return frameReadFailed.value ? "Frame count unavailable" : "Reading frame timestamps…";
  const selection = ranges.value;
  if (!selection.length) return "";
  const count = selection.reduce((sum, range) => {
    const start = microseconds(range.start);
    const end = start + microseconds(range.end - range.start);
    return sum + frameIndex(frames, end / 1_000_000) - frameIndex(frames, start / 1_000_000);
  }, 0);
  const seconds = selection.reduce((sum, range) => sum + range.end - range.start, 0);
  return `${count.toLocaleString()} ${count === 1 ? "frame" : "frames"} (${seconds.toLocaleString(undefined, { maximumFractionDigits: 3 })} s)`;
});

function microseconds(seconds: number) {
  return Math.round(seconds * 1_000_000);
}

function playheadTime() {
  return microseconds(readPlayhead()) / 1_000_000;
}

function playheadFrameIndex(frames: number[], position = playheadTime()) {
  // WebViews can report a completed seek one microsecond before the requested PTS.
  const lookup = (microseconds(position) + 1) / 1_000_000;
  return frameIndex(frames, lookup, true) - 1;
}

function playheadBoundary(position = playheadTime()) {
  const frames = frameTimes.value;
  return frames?.[playheadFrameIndex(frames, position)] ?? position;
}

function stepFrame(direction: number) {
  const frames = frameTimes.value;
  if (!frames?.length) return false;
  const current = playheadFrameIndex(frames);
  if (current < 0 && direction < 0) return true;
  const index = direction < 0 ? frameIndex(frames, frames[current]) - 1 : current + 1;
  emit("preview", frames[Math.max(0, Math.min(frames.length - 1, index))]);
  return true;
}

defineExpose({ stepFrame });

function setTrimPoint(edge: "start" | "end") {
  const playhead = playheadTime();
  const position = edge === "end" && playhead >= duration - 0.000001
    ? duration : playheadBoundary(playhead);
  if (edge === "start") {
    editedStart.value = displayTime(position, true);
    startFrame.value = position;
  } else {
    editedEnd.value = displayTime(position, true);
    endFrame.value = position;
  }
}

watch(sizeMb, value => {
  if (sizeValid.value) localStorage.setItem(sizeKey, String(value));
});
watch([() => visible && ready, ranges, exportOptions], ([active, selection, options], _, onCleanup) => {
  estimate.value = undefined;
  estimateError.value = "";
  if (!active || !selection.length || !optionsValid.value) return;
  let cancelled = false;
  const timeout = window.setTimeout(async () => {
    try {
      const result = await invoke<ExportEstimate>("estimate_export", { url, ranges: selection, options });
      if (!cancelled) estimate.value = result;
    } catch (error) {
      if (!cancelled) {
        estimateError.value = String(error);
        estimate.value = null;
      }
    }
  }, 120);
  onCleanup(() => {
    cancelled = true;
    window.clearTimeout(timeout);
  });
}, { immediate: true });
const estimateText = computed(() => {
  if (estimate.value === undefined) return "Estimating size…";
  const bytes = estimate.value?.bytes;
  if (bytes == null) return "Size estimate unavailable";
  const mb = bytes / 1_000_000;
  const size = mb < 0.01 ? "< 0.01 MB" : `${mb.toLocaleString(undefined, { maximumFractionDigits: mb < 1 ? 2 : 1 })} MB`;
  return `Estimated ${ranges.value.length > 1 ? "total" : "size"} · ${size}`;
});

watch(() => mode.value === "trim"
  ? [...new Set([start.value, end.value])].filter(value => Number.isFinite(value) && value >= 0 && value <= duration)
  : cuts.value, times => emit("markers", times), { immediate: true });
watch(job, value => emit("busy", !!value), { flush: "sync" });

function setStatus(message: string, error = false) {
  status.value = message;
  failed.value = error;
}

function addCut() {
  const point = playheadBoundary();
  if (point <= 0 || point >= duration || cuts.value.includes(point)) return;
  manualCuts.value.push(point);
  setStatus("");
}

function removeCut(point: number) {
  manualCuts.value = manualCuts.value.filter(cut => cut !== point);
  sceneCuts.value = sceneCuts.value.filter(cut => cut !== point);
}

function clearCuts() {
  manualCuts.value = [];
  sceneCuts.value = [];
  setStatus("");
}

async function detectScenes() {
  if (!ready || job.value || !scanValid.value) return;
  job.value = "scan";
  setStatus("Scanning for camera cuts…");
  try {
    const detected = await invoke<number[]>("detect_scenes", {
      url, threshold: threshold.value, minGap: minGap.value,
      ignoreBefore: ignoreBefore.value, ignoreLighting: ignoreLighting.value,
    });
    const points = [...new Set(detected.filter(point => point > 0 && point < duration))];
    sceneCuts.value = points;
    setStatus(points.length ? `Found ${points.length} camera ${points.length === 1 ? "cut" : "cuts"}` : "No camera cuts found");
  } catch (error) {
    setStatus(String(error), true);
  } finally {
    job.value = undefined;
  }
}

async function exportClips() {
  if (!ready || job.value || !ranges.value.length || !optionsValid.value) return;
  const selection = ranges.value;
  const options = exportOptions.value;
  job.value = "export";
  try {
    const folder = await open({ title: selection.length === 1 ? "Save clip to folder" : "Save clips to folder", directory: true });
    if (!folder) return;
    const progress = new Channel<number>();
    const total = selection.length;
    setStatus(total === 1 ? "Exporting clip…" : `Exporting clip 1 of ${total}…`);
    progress.onmessage = count => {
      if (count < total) setStatus(`Exporting clip ${count + 1} of ${total}…`);
    };
    const paths = await invoke<string[]>("export_clips", { url, folder, ranges: selection, options, progress });
    const name = paths[0]?.split(/[\\/]/).at(-1);
    setStatus(paths.length === 1 ? `Saved ${name} in ${folder}` : `Saved ${paths.length} clips in ${folder}`);
  } catch (error) {
    setStatus(String(error), true);
  } finally {
    job.value = undefined;
  }
}
</script>

<template>
  <aside class="splicer" aria-labelledby="splicer-title">
    <header class="splicer-header">
      <h2 id="splicer-title"><Scissors :size="16" /> Splicer</h2>
      <button class="button icon-button quiet" type="button" title="Close splicer" aria-label="Close splicer"
        :disabled="!!job" @click="emit('close')"><X :size="18" /></button>
    </header>

    <div class="splice-modes" aria-label="Splicer mode">
      <button v-for="choice in (['trim', 'slice'] as const)" :key="choice" type="button"
        :aria-pressed="mode === choice" :disabled="!!job"
        @click="mode = choice; setStatus('')">{{ choice === 'trim' ? 'Trim' : 'Slice' }}</button>
    </div>

    <fieldset v-if="mode === 'trim'" class="splice-settings" :disabled="!ready || !!job" aria-label="Clip range">
      <label for="trim-start">Start</label>
      <input id="trim-start" v-model="startText" type="text" spellcheck="false"
        @keydown.enter.prevent="start >= 0 && start <= duration && emit('preview', start)" />
      <button class="button" type="button" @click="setTrimPoint('start')">Set to playhead</button>
      <label for="trim-end">End</label>
      <input id="trim-end" v-model="endText" type="text" spellcheck="false"
        @keydown.enter.prevent="end >= 0 && end <= duration && emit('preview', end)" />
      <button class="button" type="button" @click="setTrimPoint('end')">Set to playhead</button>
      <p class="splice-hint">Enter seconds or a timestamp. Press Enter to preview.</p>
      <p v-if="ready && !trimValid" class="splice-error">Choose a start before the end within the video.</p>
    </fieldset>

    <fieldset v-else class="slice-settings" :disabled="!ready || !!job" aria-label="Cut points">
      <button class="button" type="button" :disabled="time <= 0 || time >= duration" @click="addCut">Add cut at playhead</button>
      <div class="scene-settings">
        <label for="cut-threshold">Cut threshold</label>
        <input id="cut-threshold" v-model.number="threshold" type="number" min="0.01" max="0.99" step="0.01"
          aria-describedby="threshold-hint" />
        <input v-model.number="threshold" class="threshold-slider" type="range" min="0.01" max="0.99" step="0.01"
          aria-label="Cut threshold slider" aria-describedby="threshold-hint" />
        <p id="threshold-hint" class="splice-hint">Lower values detect more cuts.</p>
        <label for="minimum-cut-gap">Minimum cut gap (s)</label>
        <input id="minimum-cut-gap" v-model.number="minGap" type="number" min="0" step="0.05" />
        <label for="ignore-before">Ignore cuts before (s)</label>
        <input id="ignore-before" v-model.number="ignoreBefore" type="number" min="0" :max="duration" step="any" />
        <button class="button quiet use-scan-start" type="button" @click="ignoreBefore = playheadBoundary()">
          Use playhead
        </button>
        <label class="ignore-lighting">
          <input v-model="ignoreLighting" type="checkbox" /> Filter flashes and lighting changes
        </label>
      </div>
      <button class="button" type="button" :disabled="!scanValid" @click="detectScenes">Detect camera cuts</button>
      <div class="cuts-heading">
        <span>{{ cuts.length }} {{ cuts.length === 1 ? 'cut' : 'cuts' }}</span>
        <button v-if="cuts.length" class="button quiet" type="button" @click="clearCuts">Clear cuts</button>
      </div>
      <ul v-if="cuts.length" class="cut-list">
        <li v-for="cut in cuts" :key="cut">
          <button class="button quiet cut-time" type="button" :title="'Seek to ' + displayTime(cut, true)"
            @click="emit('preview', cut)">{{ displayTime(cut, true) }}</button>
          <button class="button quiet icon-button" type="button" :aria-label="'Remove cut at ' + displayTime(cut, true)"
            @click="removeCut(cut)"><X :size="14" /></button>
        </li>
      </ul>
    </fieldset>

    <div class="splice-export">
      <p v-if="rangeSummary && includeVideo">{{ rangeSummary }}</p>
      <label class="export-mode">
        Export mode
        <select v-model="exportMode" :disabled="!!job">
          <option value="matchSource">Match source</option>
          <option value="customBitrate">Custom bitrate</option>
          <option value="targetSize">Target size</option>
        </select>
      </label>
      <div class="export-bitrates">
        <div>
          <div class="export-stream">
            <label><input v-model="includeVideo" type="checkbox" :disabled="!!job" /> Video</label>
            <span v-if="includeVideo" class="bitrate-value">{{ videoReadout }}</span>
          </div>
          <input :value="videoSlider" type="range" min="1" max="100"
            aria-label="Video bitrate" :aria-valuetext="videoReadout + ' of source'"
            :class="{ 'bitrate-unavailable': targetSize && !videoTarget }"
            :disabled="!!job || !includeVideo || !customBitrate"
            @input="videoPercent = ($event.target as HTMLInputElement).valueAsNumber" />
        </div>
        <div>
          <div class="export-stream">
            <label><input v-model="includeAudio" type="checkbox" :disabled="!!job" /> Audio</label>
            <span v-if="includeAudio" class="bitrate-value">{{ audioReadout }}</span>
          </div>
          <input :value="audioSlider" type="range" min="1" max="100"
            aria-label="Audio bitrate" :aria-valuetext="audioReadout + ' of source'"
            :class="{ 'bitrate-unavailable': targetSize && !audioTarget }"
            :disabled="!!job || !includeAudio || !customBitrate"
            @input="audioPercent = ($event.target as HTMLInputElement).valueAsNumber" />
        </div>
      </div>
      <label v-if="targetSize" class="export-limit">
        Size limit per clip
        <span>
          <input v-model="sizeMb" type="number" min="0.01" step="any" aria-label="Size limit in MB" :disabled="!!job" /> MB
        </span>
      </label>
      <p v-if="!includeVideo && !includeAudio" class="splice-error">Include video or audio.</p>
      <p v-else-if="targetSize && !sizeValid" class="splice-error">Enter a size limit of at least 0.01 MB.</p>
      <p v-else-if="estimateError && (targetSize || !includeVideo)" class="splice-error">{{ estimateError }}</p>
      <p v-else-if="ready && ranges.length">{{ estimateText }}</p>
      <button class="button save" type="button" :disabled="!ready || !!job || !ranges.length || !optionsValid" @click="exportClips">
        {{ mode === 'trim' ? `Export ${format} copy…` : ranges.length ? `Export ${ranges.length} ${format} clips…` : `Export ${format} clips…` }}
      </button>
      <p v-if="status" :class="{ 'splice-error': failed }" role="status">{{ status }}</p>
    </div>
  </aside>
</template>
