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

  const total = $derived(
    workspaces.all.reduce((sum, w) => sum + w.size_bytes, 0) +
      workspaces.shared.reduce((sum, s) => sum + s.history_bytes + s.build_bytes, 0),
  );

  /** Every project that has a download or uses a tool this app installed. */
  const projects = $derived.by(() => {
    const names = new Set<string>();
    for (const w of workspaces.all) names.add(w.repo);
    for (const t of cleanup.tools) for (const repo of t.used_by) names.add(repo);
    for (const s of workspaces.shared) names.add(s.repo);
    return [...names].sort().map((repo) => ({
      repo,
      downloads: workspaces.all.filter((w) => w.repo === repo),
      tools: cleanup.tools.filter((t) => t.used_by.includes(repo)),
      shared: workspaces.shared.find((s) => s.repo === repo),
    }));
  });

  /** The repo whose shared files are about to be removed, and what the last removal said. */
  let confirmShared = $state("");
  let sharedBusy = $state("");
  let sharedSaid = $state<Record<string, string>>({});

  async function removeShared(repo: string) {
    sharedBusy = repo;
    try {
      sharedSaid[repo] = await workspaces.removeShared(repo);
    } catch (e) {
      sharedSaid[repo] = String(e);
    } finally {
      sharedBusy = "";
      confirmShared = "";
    }
  }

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
  {#if total}· {formatSize(total)} in total{/if}
</p>
{#if workspaces.loadError}
  <p class="error">{workspaces.loadError}</p>
{/if}
{#each projects as project (project.repo)}
  <article>
    <div class="head">
      <strong>{project.repo}</strong>
      <span class="buttons">
        {#if project.tools.length}
          <button
            disabled={blocked}
            title="Uninstall the dev tools only this repo uses. Downloads are kept."
            onclick={() => cleanup.open({ repo: project.repo, toolsOnly: true })}
          >
            Remove dev tools
          </button>
        {/if}
        <button
          disabled={blocked}
          title={builds.busy
            ? "Wait for the running build to finish"
            : "Remove this repo's downloads, shared files and the dev tools only it uses"}
          onclick={() => cleanup.open({ repo: project.repo })}
        >
          Clean up project
        </button>
      </span>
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
        Uses tools this app installed: {project.tools.map((t) => t.name).join(", ")}. They stay
        installed between pull requests until you remove them here.
      </span>
    {/if}
    {#if project.shared}
      <div class="shared">
        <span class="hint">
          Shared by its pull requests: history {formatSize(project.shared.history_bytes)} · Rust
          build output {formatSize(project.shared.build_bytes)}
        </span>
        {#if confirmShared === project.repo}
          <span class="hint">
            {project.downloads.length
              ? "The build output will be removed, so the next Rust build starts from nothing. The history stays because downloads use it."
              : "The history and build output will be removed. The next download fetches the whole repo again."}
          </span>
          <span class="buttons">
            <button
              class="danger"
              disabled={blocked || !!sharedBusy}
              onclick={() => removeShared(project.repo)}
            >
              {sharedBusy === project.repo ? "Removing…" : "Remove now"}
            </button>
            <button disabled={!!sharedBusy} onclick={() => (confirmShared = "")}>Cancel</button>
          </span>
        {:else}
          <span class="buttons">
            <button disabled={blocked} onclick={() => (confirmShared = project.repo)}>
              Remove shared files
            </button>
          </span>
        {/if}
      </div>
    {/if}
    {#if sharedSaid[project.repo]}
      <span class="hint">{sharedSaid[project.repo]}</span>
    {/if}
    {#if isOpen({ repo: project.repo }) || isOpen({ repo: project.repo, toolsOnly: true })}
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
  .head button,
  .shared button {
    padding: 4px 10px;
    font-size: 13px;
    white-space: nowrap;
  }
  .buttons {
    display: flex;
    gap: 6px;
  }
  .shared {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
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
