<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { onMount } from "svelte";

  type ToolStatus = {
    id: string;
    name: string;
    purpose: string;
    installed: boolean;
    version: string | null;
  };

  let tools = $state<ToolStatus[]>([]);
  let loading = $state(true);
  let error = $state("");

  async function refresh() {
    loading = true;
    error = "";
    try {
      tools = await invoke<ToolStatus[]>("check_tools");
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  onMount(refresh);

  // The activity log: what the app did over the last few days.
  let activity = $state<string | null>(null);
  let activityNote = $state("");

  async function loadActivity() {
    return invoke<string>("activity_log");
  }
  async function showActivity() {
    activityNote = "";
    try {
      activity = activity === null ? await loadActivity() : null;
    } catch (e) {
      activityNote = String(e);
    }
  }
  async function copyActivity() {
    try {
      const text = await loadActivity();
      await navigator.clipboard.writeText(text);
      activityNote = text.trim() ? "Copied." : "Nothing has been logged yet.";
    } catch (e) {
      activityNote = `Could not copy: ${e}`;
    }
  }
  async function openActivityFolder() {
    try {
      await invoke("activity_open_folder");
    } catch (e) {
      activityNote = String(e);
    }
  }
</script>

<h2>Setup</h2>
<p class="hint">Programs this app relies on, checked on this computer.</p>
{#if error}
  <p class="error">Could not check tools: {error}</p>
{/if}
<table>
  <tbody>
    {#each tools as tool (tool.id)}
      <tr>
        <td class="status" class:ok={tool.installed}>{tool.installed ? "✓" : "✗"}</td>
        <td><strong>{tool.name}</strong><br /><span class="hint">{tool.purpose}</span></td>
        <td class="version">{tool.installed ? tool.version : "Not installed"}</td>
      </tr>
    {/each}
  </tbody>
</table>
<button class="primary big" onclick={refresh} disabled={loading}>
  {loading ? "Checking…" : "Check again"}
</button>

<h3>Activity log</h3>
<p class="hint">
  Everything this app did in the last 3 days, with times: downloads, each build step, installs,
  uninstalls, cleanups and errors. If something odd happened, copy it and hand it over.
</p>
<div class="row">
  <button onclick={copyActivity}>Copy the last 3 days</button>
  <button onclick={showActivity}>{activity === null ? "Show" : "Hide"}</button>
  <button onclick={openActivityFolder}>Open log folder</button>
  {#if activityNote}<span class="hint">{activityNote}</span>{/if}
</div>
{#if activity !== null}
  <pre class="activity">{activity.trim() || "Nothing has been logged yet."}</pre>
{/if}

<style>
  table {
    border-collapse: collapse;
    margin: 16px 0;
    width: 100%;
    max-width: 620px;
  }
  td {
    padding: 10px 8px;
    border-bottom: 1px solid var(--border);
    vertical-align: middle;
  }
  .status {
    width: 24px;
    font-size: 16px;
    color: var(--bad);
  }
  .status.ok {
    color: var(--good);
  }
  h3 {
    margin: 26px 0 4px;
    font-size: 15px;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
  }
  .activity {
    max-width: 900px;
    max-height: 420px;
    overflow: auto;
    margin-top: 10px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
    font-family: Consolas, monospace;
    font-size: 12px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
  }
  .version {
    text-align: right;
    font-family: Consolas, monospace;
    color: var(--muted);
  }
</style>
