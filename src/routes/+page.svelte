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

  const sections = ["Projects", "Environments", "Storage", "Setup"] as const;
  type Section = (typeof sections)[number];

  const comingSoon: Record<Exclude<Section, "Setup">, string> = {
    Projects: "Your GitHub repos and their open pull requests will appear here.",
    Environments: "Dev tools this app has installed, and one-click cleanup, will appear here.",
    Storage: "GitHub artifact storage per repo, and bulk cleanup, will appear here.",
  };

  let current = $state<Section>("Setup");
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

<div class="app">
  <nav>
    <h1>PR Test Tool</h1>
    {#each sections as section}
      <button class:active={current === section} onclick={() => (current = section)}>
        {section}
      </button>
    {/each}
  </nav>

  <main>
    <h2>{current}</h2>
    {#if current === "Setup"}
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
      <button class="primary" onclick={refresh} disabled={loading}>
        {loading ? "Checking…" : "Check again"}
      </button>
    {:else}
      <p class="hint">{comingSoon[current]}</p>
    {/if}
  </main>
</div>

<style>
  :global(body) {
    margin: 0;
    font-family: "Segoe UI", system-ui, sans-serif;
    font-size: 14px;
    color: #1f2328;
    background: #ffffff;
  }
  .app {
    display: grid;
    grid-template-columns: 190px 1fr;
    height: 100vh;
  }
  nav {
    background: #f6f8fa;
    border-right: 1px solid #d1d9e0;
    padding: 16px 10px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  nav h1 {
    font-size: 16px;
    margin: 0 8px 14px;
  }
  nav button {
    text-align: left;
    border: 0;
    background: transparent;
    padding: 8px 10px;
    border-radius: 6px;
    font: inherit;
    color: inherit;
    cursor: pointer;
  }
  nav button:hover {
    background: #eaeef2;
  }
  nav button.active {
    background: #dde3ea;
    font-weight: 600;
  }
  main {
    padding: 24px 32px;
    overflow: auto;
  }
  h2 {
    margin: 0 0 6px;
    font-size: 20px;
  }
  .hint {
    color: #59636e;
  }
  .error {
    color: #b3261e;
  }
  table {
    border-collapse: collapse;
    margin: 16px 0;
    width: 100%;
    max-width: 620px;
  }
  td {
    padding: 10px 8px;
    border-bottom: 1px solid #d1d9e0;
    vertical-align: middle;
  }
  .status {
    width: 24px;
    font-size: 16px;
    color: #b3261e;
  }
  .status.ok {
    color: #1a7f37;
  }
  .version {
    text-align: right;
    font-family: Consolas, monospace;
    color: #59636e;
  }
  .primary {
    padding: 8px 16px;
    border-radius: 6px;
    border: 1px solid #1f6feb;
    background: #1f6feb;
    color: #fff;
    font: inherit;
    cursor: pointer;
  }
  .primary:disabled {
    opacity: 0.6;
    cursor: default;
  }
  @media (prefers-color-scheme: dark) {
    :global(body) {
      color: #e6edf3;
      background: #0d1117;
    }
    nav {
      background: #151b23;
      border-color: #3d444d;
    }
    nav button:hover {
      background: #212830;
    }
    nav button.active {
      background: #2a313c;
    }
    td {
      border-color: #3d444d;
    }
    .hint,
    .version {
      color: #9198a1;
    }
    .status {
      color: #f85149;
    }
    .status.ok {
      color: #3fb950;
    }
    .error {
      color: #f85149;
    }
  }
</style>
