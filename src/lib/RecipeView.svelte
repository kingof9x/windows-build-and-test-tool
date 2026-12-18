<script lang="ts">
  // Shows one recipe in plain language, with edit-as-text and delete.
  import type { Snippet } from "svelte";
  import { recipes, type Recipe } from "./recipeStore.svelte";

  let { recipe, extraActions }: { recipe: Recipe; extraActions?: Snippet } = $props();

  let mode = $state<"view" | "edit" | "confirm-delete">("view");
  let draft = $state("");
  let error = $state("");
  let saving = $state(false);

  function startEdit() {
    draft = JSON.stringify(recipe, null, 2);
    error = "";
    mode = "edit";
  }

  async function save() {
    saving = true;
    error = "";
    try {
      await recipes.save(draft);
      mode = "view";
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
  }

  async function remove() {
    error = "";
    try {
      await recipes.remove(recipe.id);
    } catch (e) {
      error = String(e);
      mode = "view";
    }
  }

  const toolName = (id: string) => recipe.tools.find((t) => t.id === id)?.name ?? id;
</script>

{#snippet commands(label: string, list: string[])}
  {#if list.length}
    <div class="steps">
      <span class="hint">{label}</span>
      {#each list as command}<code>{command}</code>{/each}
    </div>
  {/if}
{/snippet}

<div class="recipe">
  {#if mode === "edit"}
    <p class="hint">
      This is the recipe exactly as the app stores it. It is checked when you save, and nothing
      is saved if something doesn't make sense.
    </p>
    <textarea bind:value={draft} spellcheck="false"></textarea>
    {#if error}<p class="error">{error}</p>{/if}
    <div class="row">
      <button class="primary" onclick={save} disabled={saving}>
        {saving ? "Saving…" : "Save"}
      </button>
      <button onclick={() => (mode = "view")} disabled={saving}>Cancel</button>
    </div>
  {:else}
    {#if recipe.summary}<p>{recipe.summary}</p>{/if}

    <h4>Tools to install</h4>
    {#each recipe.tools as tool (tool.id)}
      <div class="item">
        <strong>{tool.name}</strong>
        {#if tool.winget_id}
          <span class="tag">winget: {tool.winget_id}</span>
        {:else}
          <span class="tag warn">Manual install</span>
        {/if}
        <div class="hint">{tool.purpose}</div>
        {#if !tool.winget_id && tool.manual_install}
          <div class="hint">How to install: {tool.manual_install}</div>
        {/if}
        {#each Object.entries(tool.env ?? {}) as [name, value] (name)}
          <div class="hint">Sets <code>{name}</code> to <code>{value}</code> for builds</div>
        {/each}
        {#if tool.setup_hint}
          <div class="hint">One-time setup: {tool.setup_hint}</div>
        {/if}
        {@render commands("After installing", tool.after_install)}
        {@render commands("Before uninstalling", tool.before_uninstall)}
        {#if tool.leftovers.length}
          <div class="steps">
            <span class="hint">Leaves behind</span>
            {#each tool.leftovers as folder}<code>{folder}</code>{/each}
          </div>
        {/if}
      </div>
    {:else}
      <p class="hint">Nothing extra needs installing.</p>
    {/each}

    <h4>What can be built</h4>
    {#each recipe.targets as target (target.id)}
      <div class="item">
        <strong>{target.name}</strong>
        <span class="tag">{target.default ? "Built by default" : "Optional"}</span>
        {#if target.working_dir !== "."}<span class="tag">in {target.working_dir}</span>{/if}
        <div class="hint">{target.description}</div>
        {#if target.tools.length}
          <div class="hint">Needs: {target.tools.map(toolName).join(", ")}</div>
        {/if}
        {@render commands("Set up", target.setup)}
        {@render commands("Build", target.build)}
        {@render commands("Test", target.test)}
        {@render commands("Run", target.run ? [target.run] : [])}
        {#if target.url}
          <div class="hint">Then opens <code>{target.url}</code> in your browser.</div>
        {/if}
        {#if target.run_note}<div class="hint">{target.run_note}</div>{/if}
      </div>
    {/each}

    {#if recipe.notes}
      <h4>Notes</h4>
      <p class="hint">{recipe.notes}</p>
    {/if}

    <h4>Reused for repos that contain</h4>
    <p class="hint">
      {#if recipe.match.all_files.length || recipe.match.any_files.length}
        {#each recipe.match.all_files as file}<code>{file}</code>{" "}{/each}
        {#if recipe.match.any_files.length}
          and one of {#each recipe.match.any_files as file}<code>{file}</code>{" "}{/each}
        {/if}
      {:else}
        Nothing. This recipe is only used for {recipe.created_from ?? "the repo it was written for"}.
      {/if}
    </p>

    {#if error}<p class="error">{error}</p>{/if}
    <div class="row">
      {#if mode === "confirm-delete"}
        <span>Delete this recipe?</span>
        <button class="danger" onclick={remove}>Delete</button>
        <button onclick={() => (mode = "view")}>Cancel</button>
      {:else}
        {@render extraActions?.()}
        <button onclick={startEdit}>Edit as text</button>
        <button onclick={() => (mode = "confirm-delete")}>Delete recipe</button>
        <span class="hint small">
          {recipe.source === "edited" ? "Edited by you" : "Written by Claude"}
          {#if recipe.created_from}for {recipe.created_from}{/if}
        </span>
      {/if}
    </div>
  {/if}
</div>

<style>
  .recipe {
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: 13px;
  }
  p {
    margin: 0;
  }
  h4 {
    margin: 10px 0 0;
    font-size: 13px;
  }
  .item {
    padding: 8px 10px;
    border-left: 3px solid var(--border);
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .item > strong {
    display: inline;
  }
  .steps {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: baseline;
  }
  code {
    padding: 1px 6px;
    border-radius: 5px;
    background: var(--hover);
    font-family: Consolas, monospace;
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  .tag {
    align-self: flex-start;
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: 10px;
    font-size: 11px;
    color: var(--muted);
  }
  .tag.warn {
    border-color: var(--warn-text);
    color: var(--warn-text);
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
    margin-top: 8px;
  }
  .row button {
    padding: 4px 10px;
    font-size: 13px;
  }
  .small {
    font-size: 12px;
  }
  .danger {
    border-color: var(--bad);
    background: var(--bad);
    color: #fff;
  }
  textarea {
    min-height: 320px;
    padding: 8px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--panel);
    color: inherit;
    font: 12px Consolas, monospace;
    resize: vertical;
  }
</style>
