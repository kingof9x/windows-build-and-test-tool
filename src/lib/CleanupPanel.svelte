<script lang="ts">
  // Shows exactly what a cleanup will remove and keep, then runs it.
  import { cleanup } from "./cleanupStore.svelte";
  import { formatSize } from "./workspaces.svelte";

  const s = $derived(cleanup.session);
  const removable = $derived(s?.preview?.tools.filter((t) => t.remove) ?? []);
  const kept = $derived(s?.preview?.tools.filter((t) => !t.remove) ?? []);
  const nothing = $derived(
    !!s?.preview &&
      s.preview.downloads.length === 0 &&
      removable.length === 0 &&
      !s.preview.shared_bytes,
  );
  const toolsOnly = $derived(!!s && "repo" in s.scope && !!s.scope.toolsOnly);
</script>

{#if s}
  <div class="panel">
    {#if s.error}
      <p class="error">{s.error}</p>
    {/if}
    {#if !s.preview}
      {#if !s.error}<p class="hint">Working out what would be removed…</p>{/if}
    {:else if s.report}
      <strong>{s.report.all_ok ? "Cleanup finished" : "Cleanup finished with problems"}</strong>
      <ul class="report">
        {#each s.report.lines as line}
          <li class:bad={!line.ok}>{line.ok ? "✓" : "✗"} {line.text}</li>
        {/each}
        {#if s.report.lines.length === 0}<li>There was nothing to remove.</li>{/if}
      </ul>
    {:else}
      {#if s.preview.downloads.length || removable.length || s.preview.shared_bytes}
        <strong>Will be removed</strong>
        <ul>
          {#each s.preview.downloads as d}
            <li>
              Download of pull request #{d.number}
              <span class="hint">({formatSize(d.size_bytes)})</span>
            </li>
          {/each}
          {#if s.preview.shared_bytes}
            <li>
              History and build output its pull requests share
              <span class="hint">({formatSize(s.preview.shared_bytes)})</span>
            </li>
          {/if}
          {#each removable as tool (tool.winget_id)}
            <li>
              <label>
                <input type="checkbox" bind:checked={s.tools[tool.winget_id]} disabled={s.running} />
                Uninstall <b>{tool.name}</b>
              </label>
              <div class="hint">{tool.reason}</div>
              {#each tool.leftovers as l (l.path)}
                <label class="leftover">
                  <input
                    type="checkbox"
                    bind:checked={s.leftovers[l.path]}
                    disabled={s.running || !s.tools[tool.winget_id]}
                  />
                  Also delete <code>{l.path}</code>
                  <span class="hint">
                    ({formatSize(l.size_bytes)}){l.existed_before
                      ? " · was here before this app installed the tool"
                      : ""}
                  </span>
                </label>
              {/each}
            </li>
          {/each}
        </ul>
      {/if}
      {#if kept.length}
        <strong>Will be kept</strong>
        <ul>
          {#each kept as tool (tool.winget_id)}
            <li><b>{tool.name}</b> <span class="hint">{tool.reason}</span></li>
          {/each}
        </ul>
      {/if}
      {#if nothing && !kept.length}
        <p class="hint">Nothing to remove.</p>
      {/if}
      <p class="hint">
        Tools you already had before using this app are never removed.
        {#if toolsOnly}Downloads and shared files of this repo are kept.{/if}
      </p>
    {/if}

    {#if s.log.length && (s.running || s.report)}
      <pre>{s.log.join("\n")}</pre>
    {/if}

    <div class="buttons">
      {#if s.running}
        <span class="hint">Cleaning up… Windows may ask for permission to uninstall.</span>
      {:else if s.report || !s.preview}
        <button onclick={() => cleanup.close()}>Close</button>
      {:else}
        <button class="danger" disabled={nothing} onclick={() => cleanup.run()}>
          {toolsOnly ? "Remove ticked tools now" : "Clean up now"}
        </button>
        <button onclick={() => cleanup.close()}>Cancel</button>
      {/if}
    </div>
  </div>
{/if}

<style>
  .panel {
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--hover);
    font-size: 13px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  ul {
    margin: 0;
    padding-left: 18px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  ul.report {
    list-style: none;
    padding-left: 0;
  }
  li.bad {
    color: var(--bad);
  }
  label {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .leftover {
    margin: 4px 0 0 22px;
  }
  code {
    font-family: Consolas, monospace;
    overflow-wrap: anywhere;
  }
  pre {
    margin: 0;
    max-height: 180px;
    overflow: auto;
    padding: 8px;
    border-radius: 6px;
    background: var(--bg);
    border: 1px solid var(--border);
    font-family: Consolas, monospace;
    font-size: 12px;
    white-space: pre-wrap;
  }
  .buttons {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .buttons button {
    padding: 4px 10px;
    font-size: 13px;
  }
  .danger {
    border-color: var(--bad);
    background: var(--bad);
    color: #fff;
  }
  p {
    margin: 0;
  }
</style>
