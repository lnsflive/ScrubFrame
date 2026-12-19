<script setup lang="ts">
import { getVersion } from "@tauri-apps/api/app";
import { Channel, invoke } from "@tauri-apps/api/core";
import { onMounted, ref, useTemplateRef } from "vue";

defineProps<{ splicerBusy: boolean }>();
const emit = defineEmits<{ available: [available: boolean] }>();
const dialog = useTemplateRef<HTMLDialogElement>("dialog");
const version = ref("");
const available = ref<string>();
const phase = ref<"checking" | "installing">();
const status = ref("");
const failed = ref(false);
let manualCheck = false;

async function checkForUpdates(explicit: boolean) {
  if (explicit) manualCheck = true;
  if (phase.value) return;
  phase.value = "checking";
  failed.value = false;
  status.value = "Checking for updates…";
  try {
    available.value = (await invoke<string | null>("check_update")) ?? undefined;
    emit("available", !!available.value);
    status.value = available.value ? `ScrubFrame ${available.value} is available.` : "ScrubFrame is up to date.";
  } catch (error) {
    failed.value = manualCheck;
    status.value = manualCheck ? String(error) : "";
  } finally {
    phase.value = undefined;
    manualCheck = false;
  }
}

async function install() {
  if (phase.value || !available.value) return;
  phase.value = "installing";
  failed.value = false;
  status.value = "Downloading update…";
  const progress = new Channel<string>();
  progress.onmessage = message => { status.value = message; };
  try {
    await invoke("install_update", { progress });
  } catch (error) {
    status.value = String(error);
    failed.value = true;
    phase.value = undefined;
  }
}

function show(check = false) {
  if (!dialog.value?.open) dialog.value?.showModal();
  if (check && phase.value !== "installing") void checkForUpdates(true);
}

function close() {
  if (phase.value !== "installing") dialog.value?.close();
}

defineExpose({ show });

onMounted(async () => {
  version.value = await getVersion().catch(() => "");
  void checkForUpdates(false);
});
</script>

<template>
  <dialog ref="dialog" class="about-dialog" aria-labelledby="about-title"
    @cancel="phase === 'installing' && $event.preventDefault()">
    <h2 id="about-title">About ScrubFrame</h2>
    <p v-if="version">Version {{ version }}</p>
    <p v-if="status" role="status" :class="{ 'splice-error': failed }">{{ status }}</p>
    <p v-if="available && splicerBusy">Finish the current splicer operation before installing.</p>
    <div class="about-actions">
      <button class="button quiet" type="button" :disabled="phase === 'installing'" @click="close">Close</button>
      <button v-if="available" class="button save" type="button" :disabled="!!phase || splicerBusy" @click="install">
        Install and restart
      </button>
      <button v-else class="button" type="button" :disabled="!!phase" @click="checkForUpdates(true)">Check for updates</button>
    </div>
  </dialog>
</template>
