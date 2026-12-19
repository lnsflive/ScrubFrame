<script setup lang="ts">
import { Scissors, X } from "@lucide/vue";
import { Channel, invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { computed, ref, watch } from "vue";
import { displayTime } from "./time";

const { url, duration, time, readPlayhead, ready } = defineProps<{
  url: string;
  duration: number;
  time: number;
  readPlayhead: () => number;
  ready: boolean;
}>();
const emit = defineEmits<{
  close: [];
  preview: [time: number];
  busy: [busy: boolean];
  markers: [times: number[]];
}>();

const mode = ref<"trim" | "slice">("trim");
const startText = ref("00:00.000");
const editedEnd = ref<string>();
const endText = computed({
  get: () => editedEnd.value ?? displayTime(duration, true),
  set: value => { editedEnd.value = value; },
});
const manualCuts = ref<number[]>([]);
const sceneCuts = ref<number[]>([]);
const sensitivity = ref(60);
const job = ref<"scan" | "export">();
const status = ref("");
const failed = ref(false);
const cuts = computed(() => [...new Set([...manualCuts.value, ...sceneCuts.value])]
  .filter(cut => cut > 0 && cut < duration)
  .sort((a, b) => a - b));

function readTime(text: string) {
  const parts = text.trim().split(":");
  const seconds = parts.pop() ?? "";
  if (parts.length > 2 || !/^(?:\d+|\d*\.\d+)$/.test(seconds) ||
    !parts.every(part => /^\d+$/.test(part))) return NaN;
  if ((parts.length && Number(seconds) >= 60) || (parts.length === 2 && Number(parts[1]) >= 60)) return NaN;
  return parts.reduce((time, part) => time * 60 + Number(part), 0) * 60 + Number(seconds);
}

const start = computed(() => readTime(startText.value));
const end = computed(() => {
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

watch(() => mode.value === "trim"
  ? [...new Set([start.value, end.value])].filter(value => Number.isFinite(value) && value >= 0 && value <= duration)
  : cuts.value, times => emit("markers", times), { immediate: true });
watch(job, value => emit("busy", !!value), { flush: "sync" });

function setStatus(message: string, error = false) {
  status.value = message;
  failed.value = error;
}

function addCut() {
  const point = Math.round(readPlayhead() * 1_000) / 1_000;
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
  if (!ready || job.value) return;
  job.value = "scan";
  setStatus("Scanning for scene changes…");
  try {
    const detected = await invoke<number[]>("detect_scenes", { url, threshold: (100 - sensitivity.value) / 100 });
    const points = [...new Set(detected.filter(point => point > 0 && point < duration))];
    sceneCuts.value = points;
    setStatus(points.length ? `Found ${points.length} scene ${points.length === 1 ? "change" : "changes"}` : "No scene changes found");
  } catch (error) {
    setStatus(String(error), true);
  } finally {
    job.value = undefined;
  }
}

async function exportClips() {
  if (!ready || job.value || !ranges.value.length) return;
  const selection = ranges.value;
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
    const paths = await invoke<string[]>("export_clips", { url, folder, ranges: selection, progress });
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
      <button class="button" type="button" @click="startText = displayTime(readPlayhead(), true)">Set to playhead</button>
      <label for="trim-end">End</label>
      <input id="trim-end" v-model="endText" type="text" spellcheck="false"
        @keydown.enter.prevent="end >= 0 && end <= duration && emit('preview', end)" />
      <button class="button" type="button" @click="endText = displayTime(readPlayhead(), true)">Set to playhead</button>
      <p class="splice-hint">Enter seconds or a timestamp. Press Enter to preview.</p>
      <p v-if="ready && !trimValid" class="splice-error">Choose a start before the end within the video.</p>
    </fieldset>

    <fieldset v-else class="slice-settings" :disabled="!ready || !!job" aria-label="Cut points">
      <button class="button" type="button" :disabled="time <= 0 || time >= duration" @click="addCut">Add cut at playhead</button>
      <div class="sensitivity">
        <label for="sensitivity">Scene sensitivity <output>{{ sensitivity }}%</output></label>
        <input id="sensitivity" v-model.number="sensitivity" type="range" min="5" max="95" />
      </div>
      <button class="button" type="button" @click="detectScenes">Detect scene changes</button>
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
      <button class="button save" type="button" :disabled="!ready || !!job || !ranges.length" @click="exportClips">
        {{ mode === 'trim' ? 'Export MP4 copy…' : ranges.length ? `Export ${ranges.length} MP4 clips…` : 'Export MP4 clips…' }}
      </button>
      <p v-if="status" :class="{ 'splice-error': failed }" role="status">{{ status }}</p>
    </div>
  </aside>
</template>
