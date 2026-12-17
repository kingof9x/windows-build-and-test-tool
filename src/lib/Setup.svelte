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
  .version {
    text-align: right;
    font-family: Consolas, monospace;
    color: var(--muted);
  }
</style>
