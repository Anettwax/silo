<script lang="ts">
  // Mod sets → a server set's "Refresh from server": re-reads the server's mods page and lists what
  // changed since the set was saved (mods added, removed, or at another version). Reading changes
  // nothing; "Update the set" saves the new list. Afterwards it offers to download the mods you
  // lack (the same two boxes as Add from server), and, when you're on this set, to switch to it.
  //   <ServerRefreshDialog bind:open {set} {info} {installed} {canSwitch} onchanged={reload}
  //     onimported={rescan} onswitch={() => switchTo(set)} />
  import Dialog from "../../ui/Dialog.svelte";
  import Button from "../../ui/Button.svelte";
  import Checkbox from "../../ui/Checkbox.svelte";
  import Badge from "../../ui/Badge.svelte";
  import ProgressBar from "../../ui/ProgressBar.svelte";
  import VirtualList from "../library/VirtualList.svelte";
  import {
    onServerSetProgress,
    serverSetApplyRefresh,
    serverSetDownload,
    serverSetRefresh,
  } from "../../api";
  import { errorCode } from "../../errors";
  import { inlineError } from "../../state/notify.svelte";
  import { blocked, tryStart } from "../../state/ops.svelte";
  import { toast } from "../../ui";
  import { displayVersion } from "../../format";
  import { formatCount, plural } from "../../plural";
  import type { CollectionProgress, Loadout, ServerInstalledMod, ServerRefresh, ServerSetInfo, ServerSetReport } from "../../types";
  import { changeText, downloadNames, reportText, serverCounts, serverHost, summariseDiff } from "./serverSet";
  import type { UnlistenFn } from "@tauri-apps/api/event";
  import { onDestroy, onMount } from "svelte";

  interface Props {
    open?: boolean;
    set: Pick<Loadout, "id" | "name">;
    /** The set's server and its remembered ModHub choice. */
    info: ServerSetInfo;
    /** The library, for how each server mod stands. */
    installed: ServerInstalledMod[];
    /** Why sets can't be saved now (a library change runs), or "". */
    lockReason?: string;
    /** You're on this set and your active mods differ from it: offer to switch to it. */
    canSwitch: boolean;
    /** The set was updated: reload the sets and server sets. */
    onchanged: () => void | Promise<void>;
    /** Mods were downloaded: rescan the library. */
    onimported: () => void;
    /** Switch to the set (the usual confirmation). The dialog closes right after. */
    onswitch: () => void;
  }

  let {
    open = $bindable(false),
    set,
    info,
    installed,
    lockReason = "",
    canSwitch,
    onchanged,
    onimported,
    onswitch,
  }: Props = $props();

  type Entry = { key: string; kind: "added" | "removed" | "changed"; name: string; detail: string };

  let loading = $state(true);
  let refresh = $state<ServerRefresh | null>(null);
  let error = $state("");
  let applying = $state(false);
  /** The set now holds the page's list. */
  let applied = $state(false);
  let dlNonModhub = $state(true);
  let dlModhub = $state(false);
  let downloading = $state(false);
  let progress = $state<CollectionProgress | null>(null);
  let report = $state<ServerSetReport | null>(null);
  let unlisten: UnlistenFn | undefined;

  const busy = $derived(loading || applying || downloading);
  const summary = $derived(refresh ? summariseDiff(refresh.diff) : null);
  const counts = $derived(refresh ? serverCounts(refresh.rows) : null);
  const names = $derived(refresh ? downloadNames(refresh.rows, { nonModhub: dlNonModhub, modhub: dlModhub }) : []);
  const needAny = $derived(counts ? counts.needNonModhub + counts.needModhub > 0 : false);
  const entries = $derived.by<Entry[]>(() => {
    if (!refresh) return [];
    const d = refresh.diff;
    return [
      ...d.added.map((m) => ({
        key: `a:${m.techName}`,
        kind: "added" as const,
        name: m.name,
        detail: displayVersion(m.version),
      })),
      ...d.removed.map((m) => ({
        key: `r:${m.techName}`,
        kind: "removed" as const,
        name: m.name,
        detail: displayVersion(m.version),
      })),
      ...d.changed.map((c) => ({
        key: `c:${c.techName}`,
        kind: "changed" as const,
        name: c.to.name,
        detail: changeText(c),
      })),
    ];
  });
  const labelOf = (t: string) => refresh?.rows.find((r) => r.techName === t)?.name ?? t;
  const failed = $derived(report?.rows.filter((r) => r.status === "failed") ?? []);
  const confirmText = $derived(summary?.empty ? (needAny ? "Continue" : "Done") : "Update the set");

  async function load() {
    loading = true;
    error = "";
    try {
      const r = await serverSetRefresh(set.id, installed);
      refresh = r;
      const c = serverCounts(r.rows);
      dlNonModhub = c.needNonModhub > 0;
      dlModhub = r.includeModhub;
    } catch (e) {
      refresh = null;
      error = inlineError(e, "Reading the server");
    } finally {
      loading = false;
    }
  }

  onMount(() => void load());
  onDestroy(() => unlisten?.());

  async function apply() {
    if (!refresh || busy || applied) return;
    if (lockReason) {
      error = lockReason;
      return;
    }
    applying = true;
    error = "";
    try {
      await serverSetApplyRefresh(set.id, refresh.fingerprint);
    } catch (e) {
      error = inlineError(e, "Updating the set");
      applying = false;
      return;
    }
    applied = true;
    applying = false;
    await onchanged();
    // Nothing more to offer: say so and close.
    if (!needAny && !canSwitch) {
      toast({ message: summary?.empty ? `${set.name} is up to date.` : `Updated ${set.name}.` });
      open = false;
    }
  }

  async function download() {
    if (!refresh || busy || names.length === 0) return;
    const fingerprint = refresh.fingerprint;
    // It downloads mods into the library: a library write, one at a time.
    const op = tryStart("Downloading a server's mods", { exclusive: "library-write", progress: true });
    if (!op) {
      error = `${blocked("library-write").reason} Try again when it's done.`;
      return;
    }
    downloading = true;
    error = "";
    progress = null;
    let done = false;
    try {
      unlisten = await onServerSetProgress((p) => {
        progress = p;
        op.progress(p.done, p.total, p.current);
      });
      report = await serverSetDownload(set.id, names, dlModhub, installed, fingerprint);
      done = true;
    } catch (e) {
      error =
        errorCode(e) === "CHANGED_SINCE_PREVIEW"
          ? "The server's list changed while you were looking. Close this and refresh again."
          : inlineError(e, "Downloading the server's mods");
    } finally {
      downloading = false;
      progress = null;
      unlisten?.();
      unlisten = undefined;
      op.end();
    }
    // After the op ends: the rescan it triggers skips while a library write is running.
    if (done) {
      onimported();
      await onchanged(); // the ModHub choice is remembered with the download
    }
  }

  function switchNow() {
    // First: the parent resolves the set while this dialog is still its refresh target.
    onswitch();
    open = false;
  }
</script>

<Dialog bind:open title="Refresh {set.name}" size="lg" dismissible={!busy} description="From {serverHost(info.url)}">
  <div class="body">
    {#if loading}
      <p class="muted" role="status">Reading the server…</p>
    {/if}

    {#if error}<p class="err" role="status">{error}</p>{/if}

    {#if refresh && summary && counts}
      <p class="summary" role="status"><strong>{summary.text}</strong>{summary.empty ? " since the set was saved." : "."}</p>

      {#if entries.length > 0}
        <div class="list" style:height="{Math.min(entries.length, 6) * 44 + 2}px">
          <VirtualList
            items={entries}
            getKey={(e: Entry) => e.key}
            rowHeight={44}
            label="Changes on the server"
            itemLabel={(e: Entry) => `${e.kind}: ${e.name}, ${e.detail}`}
          >
            {#snippet row(e: Entry)}
              <div class="srow">
                <Badge tone={e.kind === "added" ? "success" : e.kind === "removed" ? "danger" : "info"}>
                  {e.kind === "added" ? "Added" : e.kind === "removed" ? "Removed" : "Changed"}
                </Badge>
                <span class="mn">{e.name}</span>
                <span class="rt tnum">{e.detail}</span>
              </div>
            {/snippet}
          </VirtualList>
        </div>
      {/if}

      {#if applied}
        <p class="verdict good" role="status">{set.name} now matches the server.</p>
        {#if needAny}
          <div class="opts">
            <Checkbox bind:checked={dlNonModhub} disabled={busy || counts.needNonModhub === 0 || !!report}>
              Download {formatCount(counts.needNonModhub)} non-ModHub {plural(counts.needNonModhub, { one: "mod", other: "mods" })}
            </Checkbox>
            <Checkbox bind:checked={dlModhub} disabled={busy || counts.needModhub === 0 || !!report}>
              Also download {formatCount(counts.needModhub)} ModHub {plural(counts.needModhub, { one: "mod", other: "mods" })} from the server
            </Checkbox>
            <p class="hint">
              Missing mods go into your mods folder. An outdated one replaces yours, and your old file goes to backups.
            </p>
          </div>
        {/if}
        {#if downloading}
          <ProgressBar
            value={progress?.done}
            max={progress?.total ?? 1}
            label={progress
              ? `Downloading ${formatCount(progress.done)} of ${formatCount(progress.total)}${progress.current ? `: ${labelOf(progress.current)}` : ""}`
              : "Downloading…"}
          />
        {/if}
        {#if report}<p class="verdict good" role="status">{reportText(report)}</p>{/if}
        {#each failed as r (r.techName)}
          <div class="mod"><span class="mn">{labelOf(r.techName)}</span><span class="rt err">{r.detail ?? "Couldn't download"}</span></div>
        {/each}
      {/if}
    {/if}
  </div>

  {#snippet footer()}
    {#if !applied}
      <Button variant="ghost" disabled={busy} onclick={() => (open = false)}>Cancel</Button>
      {#if refresh}
        <Button
          variant="primary"
          loading={applying}
          disabled={busy || !!lockReason}
          title={lockReason || undefined}
          onclick={apply}>{confirmText}</Button
        >
      {/if}
    {:else}
      <Button variant="ghost" disabled={downloading} onclick={() => (open = false)}>Close</Button>
      {#if canSwitch && !downloading}
        <Button variant={needAny && !report ? "secondary" : "primary"} onclick={switchNow}>Switch to {set.name}</Button>
      {/if}
      {#if needAny && !report}
        <Button
          variant="primary"
          icon="download"
          loading={downloading}
          disabled={busy || names.length === 0}
          onclick={download}>{names.length > 0 ? `Download ${formatCount(names.length)} ${plural(names.length, { one: "mod", other: "mods" })}` : "Download"}</Button
        >
      {/if}
    {/if}
  {/snippet}
</Dialog>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .muted,
  .hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-muted);
  }
  .summary {
    margin: 0;
    font-size: var(--fs-sm);
  }
  .list {
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    background: var(--surface);
  }
  .srow {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    height: 100%;
    padding: 0 var(--sp-3);
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-sm);
  }
  .mn {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rt {
    flex: 0 1 auto;
    color: var(--text-muted);
    font-size: var(--fs-xs);
  }
  .opts {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    margin-top: var(--sp-2);
  }
  .mod {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding: 4px 0;
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-sm);
  }
  .verdict {
    margin: var(--sp-2) 0 0;
    font-size: var(--fs-sm);
    font-weight: 600;
  }
  .verdict.good {
    color: var(--primary-text);
  }
  .err {
    margin: 0;
    font-size: var(--fs-sm);
    color: var(--danger);
  }
</style>
