<script lang="ts">
  import { onMount } from "svelte";
  import { builds } from "$lib/buildStore.svelte";
  import { cleanup } from "$lib/cleanupStore.svelte";
  import Environments from "$lib/Environments.svelte";
  import Projects from "$lib/Projects.svelte";
  import Recipes from "$lib/Recipes.svelte";
  import { recipes } from "$lib/recipeStore.svelte";
  import Setup from "$lib/Setup.svelte";
  import { workspaces } from "$lib/workspaces.svelte";

  const sections = ["Projects", "Environments", "Recipes", "Storage", "Setup"] as const;
  type Section = (typeof sections)[number];

  const comingSoon: Partial<Record<Section, string>> = {
    Storage: "GitHub artifact storage per repo, and bulk cleanup, will appear here.",
  };

  let current = $state<Section>("Projects");

  onMount(() => {
    recipes.load();
    const stopBuilds = builds.start_listening();
    const stopWorkspaces = workspaces.start();
    const stopCleanup = cleanup.start();
    return () => {
      stopCleanup();
      stopBuilds();
      stopWorkspaces();
    };
  });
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
    <!-- Projects stays loaded so switching sections doesn't refetch everything. -->
    <div class="page" hidden={current !== "Projects"}><Projects /></div>
    {#if current === "Setup"}
      <div class="page"><Setup /></div>
    {:else if current === "Environments"}
      <div class="page"><Environments /></div>
    {:else if current === "Recipes"}
      <div class="page"><Recipes /></div>
    {:else if current !== "Projects"}
      <div class="page">
        <h2>{current}</h2>
        <p class="hint">{comingSoon[current]}</p>
      </div>
    {/if}
  </main>
</div>

<style>
  :global(:root) {
    --text: #1f2328;
    --bg: #ffffff;
    --panel: #f6f8fa;
    --border: #d1d9e0;
    --hover: #eaeef2;
    --selected: #dde3ea;
    --muted: #59636e;
    --accent: #1f6feb;
    --accent-text: #0969da;
    --good: #1a7f37;
    --bad: #b3261e;
    --warn-bg: #fff8c5;
    --warn-text: #6f4e00;
  }
  @media (prefers-color-scheme: dark) {
    :global(:root) {
      --text: #e6edf3;
      --bg: #0d1117;
      --panel: #151b23;
      --border: #3d444d;
      --hover: #212830;
      --selected: #2a313c;
      --muted: #9198a1;
      --accent: #1f6feb;
      --accent-text: #4493f8;
      --good: #3fb950;
      --bad: #f85149;
      --warn-bg: #3a2d00;
      --warn-text: #e3b341;
    }
  }
  :global(body) {
    margin: 0;
    font-family: "Segoe UI", system-ui, sans-serif;
    font-size: 14px;
    color: var(--text);
    background: var(--bg);
  }
  :global(h2) {
    margin: 0 0 6px;
    font-size: 20px;
  }
  :global(.hint) {
    color: var(--muted);
  }
  :global(.error) {
    color: var(--bad);
    white-space: pre-wrap;
  }
  :global(button) {
    padding: 6px 12px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--panel);
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  :global(button.primary) {
    border-color: var(--accent);
    background: var(--accent);
    color: #fff;
  }
  :global(button.big) {
    padding: 8px 16px;
  }
  :global(button:disabled) {
    opacity: 0.6;
    cursor: default;
  }
  .app {
    display: grid;
    grid-template-columns: 170px 1fr;
    height: 100vh;
  }
  nav {
    background: var(--panel);
    border-right: 1px solid var(--border);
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
  }
  nav button:hover {
    background: var(--hover);
  }
  nav button.active {
    background: var(--selected);
    font-weight: 600;
  }
  main {
    min-height: 0;
    overflow: hidden;
  }
  .page {
    box-sizing: border-box;
    height: 100%;
    padding: 20px 28px;
    overflow: auto;
    display: flex;
    flex-direction: column;
  }
  .page[hidden] {
    display: none;
  }
</style>
