<script lang="ts">
  import { onMount } from "svelte";
  import CleanupPanel from "./CleanupPanel.svelte";
  import WorkspaceActions from "./WorkspaceActions.svelte";
  import { cleanup, scopeKey, type Scope } from "./cleanupStore.svelte";
  import { builds } from "./buildStore.svelte";
  import { timeAgo } from "./time";
  import { formatSize, workspaces } from "./workspaces.svelte";

  // Refresh whenever this screen is opened: a build may have installed something.
  onMount(() => {
    cleanup.load();
  });

  const total = $derived(workspaces.all.reduce((sum, w) => sum + w.size_bytes, 0));

  /** Every project that has a download or uses a tool this app installed. */
  const projects = $derived.by(() => {
    const names = new Set<string>();
    for (const w of workspaces.all) names.add(w.repo);
    for (const t of cleanup.tools) for (const repo of t.used_by) names.add(repo);
    return [...names].sort().map((repo) => ({
      repo,
      downloads: workspaces.all.filter((w) => w.repo === repo),
      tools: cleanup.tools.filter((t) => t.used_by.includes(repo)),
    }));
  });

  const isOpen = (scope: Scope) => cleanup.session?.key === scopeKey(scope);
  const blocked = $derived(builds.busy || !!cleanup.session?.running);

  /** A finished cleanup whose project or tool is no longer listed: its report still needs showing. */
  const orphan = $derived.by(() => {
    const scope = cleanup.session?.scope;
    if (!scope) return null;
    if ("repo" in scope) return projects.some((p) => p.repo === scope.repo) ? null : scope.repo;
    const tool = cleanup.tools.find((t) => t.winget_id === scope.tool);
    return tool ? null : (cleanup.session?.preview?.tools[0]?.name ?? scope.tool);
  });
</script>

<h2>Environments</h2>
{#if orphan}
  <article>
    <strong>{orphan}</strong>
    <CleanupPanel />
  </article>
{/if}
<h3>Repositories on this computer</h3>
<p class="hint">
  Downloads are kept in <code>{workspaces.root}</code>
  {#if workspaces.all.length}· {formatSize(total)} in total{/if}
</p>
{#if workspaces.loadError}
  <p class="error">{workspaces.loadError}</p>
{/if}
{#each projects as project (project.repo)}
  <article>
    <div class="head">
      <strong>{project.repo}</strong>
      <button
        disabled={blocked}
        title={builds.busy ? "Wait for the running build to finish" : ""}
        onclick={() => cleanup.open({ repo: project.repo })}
      >
        Clean up project
      </button>
    </div>
    {#each project.downloads as ws (ws.number)}
      <div class="download">
        <span>#{ws.number} <code>{ws.branch}</code></span>
        <WorkspaceActions repo={ws.repo} number={ws.number} />
      </div>
    {:else}
      <span class="hint">No downloads left.</span>
    {/each}
    {#if project.tools.length}
      <span class="hint">
        Uses tools this app installed: {project.tools.map((t) => t.name).join(", ")}
      </span>
    {/if}
    {#if isOpen({ repo: project.repo })}
      <CleanupPanel />
    {/if}
  </article>
{:else}
  <p class="hint">Nothing downloaded. Use Download on a pull request in Repositories.</p>
{/each}

<h3>Dev tools this app installed</h3>
<p class="hint">Only tools this app installed are listed. Anything you already had is never shown or removed.</p>
{#if cleanup.loadError}
  <p class="error">{cleanup.loadError}</p>
{/if}
{#each cleanup.tools as tool (tool.winget_id)}
  <article>
    <div class="head">
      <span>
        <strong>{tool.name}</strong>
        <code>{tool.winget_id}</code>
      </span>
      <button disabled={blocked} onclick={() => cleanup.open({ tool: tool.winget_id })}>
        Remove
      </button>
    </div>
    <span class="hint">
      Installed {timeAgo(new Date(tool.installed_at * 1000).toISOString())} ·
      {tool.used_by.length ? `used by ${tool.used_by.join(", ")}` : "not used by any project"}
    </span>
    {#if isOpen({ tool: tool.winget_id })}
      <CleanupPanel />
    {/if}
  </article>
{:else}
  <p class="hint">This app hasn't installed any dev tools.</p>
{/each}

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
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .head button {
    padding: 4px 10px;
    font-size: 13px;
    white-space: nowrap;
  }
  .download {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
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
