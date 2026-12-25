<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { onMount } from "svelte";
  import { timeAgo } from "./time";
  import { STALE_EVENT } from "./prState";
  import GithubBuilds from "./GithubBuilds.svelte";
  import MergePanel from "./MergePanel.svelte";
  import RecipePanel from "./RecipePanel.svelte";
  import WorkspaceActions from "./WorkspaceActions.svelte";
  import { workspaces } from "./workspaces.svelte";

  type AuthState =
    | { state: "gh_missing" }
    | { state: "signed_out" }
    | { state: "signed_in"; login: string }
    | { state: "unreachable"; message: string };

  type Repo = {
    full_name: string;
    owner: string;
    name: string;
    description: string | null;
    is_private: boolean;
    is_archived: boolean;
    is_fork: boolean;
    default_branch: string | null;
    pushed_at: string | null;
    open_prs: number;
    url: string;
  };

  type PullRequest = {
    number: number;
    title: string;
    author: string;
    head_branch: string;
    base_branch: string;
    is_draft: boolean;
    from_fork: boolean;
    head_owner: string | null;
    head_sha: string;
    created_at: string;
    updated_at: string;
    url: string;
    state: "open" | "merged" | "closed";
    merged_at: string | null;
    closed_at: string | null;
    merge_commit: string | null;
  };

  const DEVICE_URL = "https://github.com/login/device";

  let auth = $state<AuthState | null>(null);
  let busy = $state("");
  let error = $state("");
  let signInCode = $state("");

  let repos = $state<Repo[]>([]);
  let reposLoading = $state(false);
  /** When the lists were last brought up to date with GitHub (0 = not yet). */
  let lastRefreshed = $state(0);
  /** The time, updated now and then so "Updated 5 minutes ago" keeps counting. */
  let clock = $state(Date.now());
  const refreshedWords = $derived(
    lastRefreshed ? `Updated ${timeAgo(new Date(lastRefreshed).toISOString(), new Date(clock))}` : "",
  );
  /** A list older than this is brought up to date when the app is brought to the front. */
  const STALE_AFTER_MS = 60_000;

  /** Coming back to the app: catch up on what changed on GitHub meanwhile. */
  function cameBack() {
    clock = Date.now();
    if (document.visibilityState !== "visible") return;
    if (auth?.state !== "signed_in" || reposLoading || !lastRefreshed) return;
    if (Date.now() - lastRefreshed > STALE_AFTER_MS) loadRepos(false);
  }

  // Auto refresh: off unless ticked. Both the tick and the interval are remembered.
  const REFRESH_EVERY = { 30: "30 seconds", 60: "1 minute", 120: "2 minutes", 300: "5 minutes", 600: "10 minutes" };
  const AUTO_STORAGE = "prtt-auto-refresh";
  const savedAuto = (() => {
    try {
      const saved = JSON.parse(localStorage.getItem(AUTO_STORAGE) ?? "{}");
      return { on: saved.on === true, seconds: saved.seconds in REFRESH_EVERY ? Number(saved.seconds) : 120 };
    } catch {
      return { on: false, seconds: 120 };
    }
  })();
  let autoRefresh = $state(savedAuto.on);
  let autoSeconds = $state(savedAuto.seconds);
  $effect(() => {
    localStorage.setItem(AUTO_STORAGE, JSON.stringify({ on: autoRefresh, seconds: autoSeconds }));
  });
  $effect(() => {
    if (!autoRefresh || auth?.state !== "signed_in") return;
    const timer = setInterval(() => {
      // Skip a turn while a refresh is still running. Only repos that changed are reloaded.
      if (!reposLoading) loadRepos(false);
    }, autoSeconds * 1000);
    return () => clearInterval(timer);
  });
  let filter = $state("");
  let onlyWithPrs = $state(true);

  let selected = $state<Repo | null>(null);

  // Every repo's pull requests are loaded once at launch and kept here, so clicking a repo
  // shows its list at once. They are loaded again only by Refresh or auto refresh.
  let prsByRepo = $state<Record<string, PullRequest[]>>({});
  let prsErrors = $state<Record<string, string>>({});
  /** What each repo looked like in the repo list when its pull requests were last loaded. */
  let loadedAs: Record<string, string> = {};
  /** Repos whose pull requests are being loaded right now. */
  let pending = $state<Record<string, true>>({});
  let loadTotal = $state(0);
  const loadLeft = $derived(Object.keys(pending).length);

  const signature = (repo: Repo) => `${repo.open_prs}|${repo.pushed_at ?? ""}`;
  const prs = $derived(selected ? (prsByRepo[selected.full_name] ?? []) : []);
  const prsLoading = $derived(
    !!selected && !(selected.full_name in prsByRepo) && selected.full_name in pending,
  );
  // A failed reload keeps showing the list from before; the error shows only without one.
  const prsError = $derived(
    selected && !(selected.full_name in prsByRepo) ? (prsErrors[selected.full_name] ?? "") : "",
  );

  // How the pull request list is ordered. The choice is remembered between restarts.
  const SORTS = {
    number_asc: "Number, oldest first",
    number_desc: "Number, newest first",
    created_desc: "Date created, newest first",
    created_asc: "Date created, oldest first",
    updated_desc: "Last updated, most recent first",
  } as const;
  type SortKey = keyof typeof SORTS;
  const SORT_STORAGE = "prtt-pr-sort";
  const savedSort = localStorage.getItem(SORT_STORAGE);
  let sortKey = $state<SortKey>(savedSort && savedSort in SORTS ? (savedSort as SortKey) : "number_asc");
  $effect(() => localStorage.setItem(SORT_STORAGE, sortKey));

  // Merged and closed pull requests are hidden once their files are gone, unless asked for.
  const SHOW_PAST_STORAGE = "prtt-show-merged";
  let showPast = $state(localStorage.getItem(SHOW_PAST_STORAGE) === "1");
  $effect(() => localStorage.setItem(SHOW_PAST_STORAGE, showPast ? "1" : "0"));

  const hasFiles = (pr: PullRequest) => !!selected && !!workspaces.get(selected.full_name, pr.number);
  const pastCount = $derived(prs.filter((pr) => pr.state !== "open").length);

  const sortedPrs = $derived.by(() => {
    // GitHub's dates are written so that plain text order is date order.
    const byText = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
    const order: Record<SortKey, (a: PullRequest, b: PullRequest) => number> = {
      number_asc: (a, b) => a.number - b.number,
      number_desc: (a, b) => b.number - a.number,
      created_desc: (a, b) => byText(b.created_at, a.created_at) || b.number - a.number,
      created_asc: (a, b) => byText(a.created_at, b.created_at) || a.number - b.number,
      updated_desc: (a, b) => byText(b.updated_at, a.updated_at) || b.number - a.number,
    };
    return [...prs].sort(order[sortKey]);
  });
  const visiblePrs = $derived(
    sortedPrs.filter((pr) => pr.state === "open" || showPast || hasFiles(pr)),
  );

  const login = $derived(auth?.state === "signed_in" ? auth.login : "");
  const visibleRepos = $derived(
    repos.filter(
      (r) =>
        (!onlyWithPrs || r.open_prs > 0) &&
        r.full_name.toLowerCase().includes(filter.trim().toLowerCase()),
    ),
  );
  const totalOpenPrs = $derived(repos.reduce((sum, r) => sum + r.open_prs, 0));

  async function checkAuth() {
    error = "";
    try {
      auth = await invoke<AuthState>("github_auth_state");
      if (auth.state === "signed_in") await loadRepos();
    } catch (e) {
      error = String(e);
    }
  }

  async function installCli() {
    busy = "Installing the GitHub CLI…";
    error = "";
    try {
      await invoke("github_install_cli");
      await checkAuth();
    } catch (e) {
      error = String(e);
    } finally {
      busy = "";
    }
  }

  async function signIn() {
    busy = "Waiting for you to approve the sign-in in your browser…";
    error = "";
    signInCode = "";
    try {
      auth = await invoke<AuthState>("github_sign_in");
      if (auth.state === "signed_in") await loadRepos();
    } catch (e) {
      error = String(e);
    } finally {
      busy = "";
      signInCode = "";
    }
  }

  /**
   * Reloads the repo list, then pull requests. With `everything` (launch and the Refresh
   * button) every repo's pull requests are loaded again. Without it (auto refresh) only the
   * open repo and repos that changed on GitHub since they were last loaded are.
   */
  async function loadRepos(everything = true) {
    reposLoading = true;
    error = "";
    try {
      repos = await invoke<Repo[]>("github_list_repos");
      if (selected) selected = repos.find((r) => r.full_name === selected?.full_name) ?? null;
      const wanted = repos.filter(
        (r) =>
          everything ||
          r.full_name === selected?.full_name ||
          loadedAs[r.full_name] !== signature(r),
      );
      // The repos most likely to be looked at come first: the open one, then those with
      // downloads or open pull requests.
      const rank = (r: Repo) =>
        r.full_name === selected?.full_name
          ? 0
          : workspaces.all.some((w) => w.repo === r.full_name)
            ? 1
            : r.open_prs > 0
              ? 2
              : 3;
      wanted.sort((a, b) => rank(a) - rank(b));
      await loadPullRequests(wanted);
      lastRefreshed = Date.now();
      clock = lastRefreshed;
    } catch (e) {
      error = String(e);
    } finally {
      reposLoading = false;
    }
  }

  /** Loads the pull requests of these repos. Answers arrive one by one as "prs-loaded". */
  async function loadPullRequests(wanted: Repo[]) {
    if (!wanted.length) return;
    for (const repo of wanted) {
      pending[repo.full_name] = true;
      loadedAs[repo.full_name] = signature(repo);
    }
    loadTotal = Object.keys(pending).length;
    try {
      await invoke("github_load_pull_requests", { repos: wanted.map((r) => r.full_name) });
    } finally {
      for (const repo of wanted) delete pending[repo.full_name];
    }
  }

  function pullRequestsLoaded(repo: string, list: PullRequest[] | null, problem: string | null) {
    delete pending[repo];
    if (list) {
      prsByRepo[repo] = list;
      delete prsErrors[repo];
      // This list is newer than the repo list's count, so the count follows it. Right after
      // a merge GitHub can still report the old count for a moment.
      const open = list.filter((pr) => pr.state === "open").length;
      repos = repos.map((r) => (r.full_name === repo ? { ...r, open_prs: open } : r));
    } else {
      prsErrors[repo] = problem ?? "Could not load its pull requests.";
      // Try again at the next refresh.
      delete loadedAs[repo];
    }
  }

  /** Shows a repo's pull requests from what is already loaded. Nothing is fetched. */
  function selectRepo(repo: Repo) {
    selected = repo;
    // Only a repo whose earlier load failed is tried again on a click.
    if (!(repo.full_name in prsByRepo) && !(repo.full_name in pending)) loadPullRequests([repo]);
  }

  /** Reloads one repo's pull requests (after a merge). */
  function reloadRepo(name: string) {
    const repo = repos.find((r) => r.full_name === name);
    if (repo) loadPullRequests([repo]);
  }

  onMount(() => {
    checkAuth();
    const stop = listen<string>("signin-code", async (event) => {
      signInCode = event.payload;
      try {
        await navigator.clipboard.writeText(event.payload);
      } catch {
        // Clipboard is a convenience; the code is shown on screen too.
      }
      openUrl(DEVICE_URL);
    });
    const stopPrs = listen<{ repo: string; prs: PullRequest[] | null; error: string | null }>(
      "prs-loaded",
      ({ payload }) => pullRequestsLoaded(payload.repo, payload.prs, payload.error),
    );
    // Something elsewhere in the app found a pull request that differs from the list.
    const stale = (event: Event) => reloadRepo((event as CustomEvent<{ repo: string }>).detail.repo);
    window.addEventListener(STALE_EVENT, stale);
    window.addEventListener("focus", cameBack);
    document.addEventListener("visibilitychange", cameBack);
    const tick = setInterval(() => (clock = Date.now()), 30_000);
    return () => {
      stop.then((off) => off());
      stopPrs.then((off) => off());
      window.removeEventListener(STALE_EVENT, stale);
      window.removeEventListener("focus", cameBack);
      document.removeEventListener("visibilitychange", cameBack);
      clearInterval(tick);
    };
  });
</script>

<header>
  <h2>Repositories</h2>
  {#if login}
    <label class="auto hint">
      <input type="checkbox" bind:checked={autoRefresh} />
      Auto refresh every
      <select bind:value={autoSeconds} disabled={!autoRefresh}>
        {#each Object.entries(REFRESH_EVERY) as [seconds, words] (seconds)}
          <option value={Number(seconds)}>{words}</option>
        {/each}
      </select>
    </label>
    <span class="hint">Signed in as <strong>{login}</strong></span>
    {#if refreshedWords && !reposLoading}
      <span class="hint" title="Pull request lists are as GitHub had them at that time">
        {refreshedWords}
      </span>
    {/if}
    <button onclick={() => loadRepos()} disabled={reposLoading}>
      {#if reposLoading && loadLeft}
        Loading {loadTotal - loadLeft} of {loadTotal}…
      {:else}
        {reposLoading ? "Refreshing…" : "Refresh"}
      {/if}
    </button>
  {/if}
</header>

{#if error}
  <p class="error">{error}</p>
{/if}

{#if auth === null}
  <p class="hint">Checking GitHub sign-in…</p>
{:else if auth.state === "gh_missing"}
  <div class="card">
    <p>
      This app signs in through GitHub's own command-line tool, which isn't installed yet.
    </p>
    <button class="primary big" onclick={installCli} disabled={!!busy}>Install GitHub CLI</button>
    {#if busy}<p class="hint">{busy}</p>{/if}
  </div>
{:else if auth.state === "signed_out"}
  <div class="card">
    <p>Sign in to see your repos and pull requests.</p>
    <button class="primary big" onclick={signIn} disabled={!!busy}>Sign in with GitHub</button>
    {#if signInCode}
      <p>
        Enter this code on the GitHub page that just opened (it's also copied to your clipboard):
      </p>
      <p class="code">{signInCode}</p>
    {/if}
    {#if busy}<p class="hint">{busy}</p>{/if}
  </div>
{:else if auth.state === "unreachable"}
  <div class="card">
    <p>You're signed in, but GitHub couldn't be reached.</p>
    <p class="hint">{auth.message}</p>
    <button class="primary big" onclick={checkAuth}>Try again</button>
  </div>
{:else}
  <div class="columns">
    <section class="repos">
      <input type="search" placeholder="Filter repos…" bind:value={filter} />
      <label class="toggle">
        <input type="checkbox" bind:checked={onlyWithPrs} />
        Only repos with open pull requests
      </label>
      <p class="hint small">
        {visibleRepos.length} of {repos.length} repos · {totalOpenPrs} open pull requests
      </p>
      <ul>
        {#each visibleRepos as repo (repo.full_name)}
          <li>
            <button
              class="repo"
              class:active={selected?.full_name === repo.full_name}
              onclick={() => selectRepo(repo)}
            >
              <span class="repo-name">
                {repo.owner === login ? repo.name : repo.full_name}
                {#if repo.is_private}<span class="tag">Private</span>{/if}
                {#if repo.is_archived}<span class="tag">Archived</span>{/if}
              </span>
              {#if repo.open_prs > 0}<span class="count">{repo.open_prs}</span>{/if}
            </button>
          </li>
        {:else}
          <li class="hint empty">
            {#if reposLoading}
              Loading your repos…
            {:else if repos.length && onlyWithPrs && !filter}
              No repos have open pull requests right now.
            {:else}
              No repos match.
            {/if}
          </li>
        {/each}
      </ul>
    </section>

    <section class="prs">
      {#if !selected}
        <p class="hint">Pick a repo to see its open pull requests.</p>
      {:else}
        <h3>
          {selected.full_name}
          <button class="link" onclick={() => selected && openUrl(selected.url)}>
            Open on GitHub
          </button>
        </h3>
        <p class="hint">
          {selected.description ?? "No description"} · Main branch:
          <code>{selected.default_branch ?? "none yet"}</code> · Last activity
          {timeAgo(selected.pushed_at)}
        </p>
        {#if prsLoading}
          <p class="hint">Loading pull requests…</p>
        {:else if prsError}
          <p class="error">{prsError}</p>
        {:else if prs.length === 0}
          <p class="hint">No pull requests.</p>
        {:else}
          <div class="sort hint">
            <label>
              Sort by
              <select bind:value={sortKey}>
                {#each Object.entries(SORTS) as [key, name] (key)}
                  <option value={key}>{name}</option>
                {/each}
              </select>
            </label>
            {#if pastCount > 0}
              <label class="past">
                <input type="checkbox" bind:checked={showPast} />
                Show merged and closed ({pastCount})
              </label>
            {/if}
          </div>
          {#if visiblePrs.length === 0}
            <p class="hint">No open pull requests.</p>
          {/if}
          {#each visiblePrs as pr (pr.number)}
            <article>
              <div class="pr-title">
                <span class="hint number">#{pr.number}</span>
                <strong>{pr.title}</strong>
                {#if pr.state === "open" && pr.is_draft}<span class="tag">Draft</span>{/if}
                {#if pr.state === "merged"}<span class="tag merged">Merged</span>{/if}
                {#if pr.state === "closed"}<span class="tag">Closed</span>{/if}
              </div>
              <div class="branches">
                <code>{pr.from_fork && pr.head_owner ? `${pr.head_owner}:` : ""}{pr.head_branch}</code>
                <span class="hint">→</span>
                <code>{pr.base_branch}</code>
              </div>
              <div class="hint small">
                By {pr.author} · Created {timeAgo(pr.created_at)} ·
                {#if pr.state === "merged" && pr.merged_at}
                  Merged {timeAgo(pr.merged_at)}
                {:else if pr.state === "closed" && pr.closed_at}
                  Closed {timeAgo(pr.closed_at)}
                {:else}
                  Updated {timeAgo(pr.updated_at)}
                {/if}
                <button class="link" onclick={() => openUrl(pr.url)}>View on GitHub</button>
              </div>
              {#if pr.from_fork || pr.author !== login}
                <p class="warning">
                  {pr.from_fork
                    ? "This comes from someone else's copy of the repo."
                    : "This was written by someone else."}
                  Building it runs their code on your computer.
                </p>
              {/if}
              <WorkspaceActions
                repo={selected.full_name}
                number={pr.number}
                latestSha={pr.head_sha}
                finished={pr.state === "open" ? null : pr.state}
              />
              {#if workspaces.get(selected.full_name, pr.number)}
                <RecipePanel repo={selected.full_name} number={pr.number} />
                <GithubBuilds repo={selected.full_name} number={pr.number} />
              {/if}
              {#if pr.state === "open"}
                <MergePanel
                  repo={selected.full_name}
                  number={pr.number}
                  onChanged={() => reloadRepo(selected?.full_name ?? "")}
                  onMerged={() => {
                    const name = selected?.full_name ?? "";
                    reloadRepo(name);
                    // GitHub can take a few seconds to stop listing it as open.
                    setTimeout(() => reloadRepo(name), 5000);
                  }}
                />
              {/if}
            </article>
          {/each}
        {/if}
      {/if}
    </section>
  </div>
{/if}

<style>
  header {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: 12px;
  }
  header h2 {
    margin: 0 auto 0 0;
  }
  .auto {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .auto select {
    padding: 3px 6px;
    font: inherit;
    color: var(--text, inherit);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .card {
    max-width: 520px;
    padding: 16px 20px;
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  .code {
    font: 600 26px Consolas, monospace;
    letter-spacing: 3px;
    user-select: all;
  }
  .columns {
    display: grid;
    grid-template-columns: 300px 1fr;
    gap: 24px;
    min-height: 0;
    flex: 1;
  }
  .repos,
  .sort label {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .sort .past {
    gap: 5px;
  }
  .tag.merged {
    color: var(--good);
    border-color: var(--good);
  }
  .sort {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 18px;
    margin: 6px 0 2px;
  }
  .sort select {
    padding: 3px 6px;
    font: inherit;
    color: var(--text, inherit);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .prs {
    overflow: auto;
    min-height: 0;
  }
  .repos {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  input[type="search"] {
    padding: 7px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: transparent;
    color: inherit;
    font: inherit;
  }
  .toggle {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .small {
    font-size: 12px;
    margin: 0;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    overflow: auto;
  }
  .repo {
    width: 100%;
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
    text-align: left;
    padding: 8px 10px;
    border: 0;
    border-radius: 6px;
    background: transparent;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  .repo:hover {
    background: var(--hover);
  }
  .repo.active {
    background: var(--selected);
  }
  .repo-name {
    overflow-wrap: anywhere;
  }
  .count {
    min-width: 22px;
    padding: 1px 6px;
    border-radius: 10px;
    background: var(--accent);
    color: #fff;
    font-size: 12px;
    font-weight: 600;
    text-align: center;
  }
  .tag {
    margin-left: 6px;
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: 10px;
    font-size: 11px;
    font-weight: 400;
    color: var(--muted);
    white-space: nowrap;
  }
  .empty {
    padding: 10px;
  }
  h3 {
    margin: 0 0 4px;
    font-size: 16px;
    display: flex;
    align-items: baseline;
    gap: 12px;
    overflow-wrap: anywhere;
  }
  article {
    padding: 12px 14px;
    margin-top: 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .pr-title {
    display: flex;
    gap: 8px;
    align-items: baseline;
    overflow-wrap: anywhere;
  }
  .number {
    white-space: nowrap;
  }
  .branches {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  code {
    padding: 1px 6px;
    border-radius: 5px;
    background: var(--hover);
    font-family: Consolas, monospace;
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .link {
    border: 0;
    padding: 0;
    margin-left: 8px;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: 12px;
    font-weight: 400;
    cursor: pointer;
  }
  .link:hover {
    text-decoration: underline;
  }
  .warning {
    margin: 2px 0 0;
    padding: 6px 10px;
    border-radius: 6px;
    background: var(--warn-bg);
    color: var(--warn-text);
    font-size: 12px;
  }
</style>
