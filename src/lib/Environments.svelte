<script lang="ts">
  import WorkspaceActions from "./WorkspaceActions.svelte";
  import { formatSize, workspaces } from "./workspaces.svelte";

  const total = $derived(workspaces.all.reduce((sum, w) => sum + w.size_bytes, 0));
</script>

<h2>Environments</h2>
<h3>Downloaded pull requests</h3>
<p class="hint">
  Kept in <code>{workspaces.root}</code>
  {#if workspaces.all.length}· {formatSize(total)} in total{/if}
</p>
{#if workspaces.loadError}
  <p class="error">{workspaces.loadError}</p>
{/if}
{#each workspaces.all as ws (ws.repo + "#" + ws.number)}
  <article>
    <div>
      <strong>{ws.repo}</strong> <span class="hint">#{ws.number}</span>
      <code>{ws.branch}</code>
    </div>
    <WorkspaceActions repo={ws.repo} number={ws.number} />
  </article>
{:else}
  <p class="hint">Nothing downloaded. Use Download on a pull request in Projects.</p>
{/each}

<h3>Installed dev tools</h3>
<p class="hint">Dev tools this app has installed, and one-click cleanup, will appear here.</p>

<style>
  h3 {
    margin: 18px 0 4px;
    font-size: 15px;
  }
  article {
    max-width: 760px;
    padding: 12px 14px;
    margin-top: 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  code {
    padding: 1px 6px;
    border-radius: 5px;
    background: var(--hover);
    font-family: Consolas, monospace;
    font-size: 13px;
    overflow-wrap: anywhere;
  }
</style>
