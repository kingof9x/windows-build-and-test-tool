// Checks with GitHub what state one pull request is in right now, so the app doesn't act
// on a list that has gone out of date.
import { invoke } from "@tauri-apps/api/core";

export type LiveState = "open" | "merged" | "closed";

/** Sent on `window` when a pull request turned out to differ from the list on screen. */
export const STALE_EVENT = "prtt-pr-list-stale";

/**
 * The pull request's state on GitHub right now. If it is no longer open, the Repositories
 * screen is told to reload that repo. Returns null when GitHub can't be asked, so being
 * offline never blocks working on something already downloaded.
 */
export async function liveState(repo: string, number: number): Promise<LiveState | null> {
  try {
    const pr = await invoke<{ state: LiveState }>("github_pull_request", { repo, number });
    if (pr.state !== "open") {
      window.dispatchEvent(new CustomEvent(STALE_EVENT, { detail: { repo } }));
    }
    return pr.state;
  } catch {
    return null;
  }
}

/** A sentence for a pull request that turned out not to be open any more. */
export function finishedWords(state: LiveState): string {
  return state === "merged"
    ? "This pull request has been merged on GitHub since the list was loaded."
    : "This pull request has been closed on GitHub since the list was loaded.";
}
