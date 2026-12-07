<script lang="ts">
  // Mod sets → My sets → "Add from server": type a GIANTS dedicated server's address, preview what
  // its active mods are against your library, then save them as a mod set linked to the server and
  // (optionally) download the ones you lack. The preview changes nothing. Mods the server doesn't
  // take from ModHub download by default; ModHub ones only when you tick the second box.
  //   <ServerSetDialog bind:open {installed} {sets} {lockReason} oncreated={reload} onimported={rescan} />
  import Dialog from "../../ui/Dialog.svelte";
  import Button from "../../ui/Button.svelte";
  import TextField from "../../ui/TextField.svelte";
  import Checkbox from "../../ui/Checkbox.svelte";
  import Badge from "../../ui/Badge.svelte";
  import ProgressBar from "../../ui/ProgressBar.svelte";
  import VirtualList from "../library/VirtualList.svelte";
  import { onServerSetProgress, serverSetCreate, serverSetDownload, serverSetPreview } from "../../api";
  import { errorCode } from "../../errors";
  import { inlineError } from "../../state/notify.svelte";
  import { blocked, tryStart } from "../../state/ops.svelte";
  import { displayVersion } from "../../format";
  import { loadoutNameCheck } from "../../loadoutSafety";
  import { formatCount, plural } from "../../plural";
  import type { CollectionProgress, Loadout, ServerInstalledMod, ServerPreview, ServerRow, ServerSetReport } from "../../types";
  import { downloadNames, modsText, reportText, rowStatusText, serverCounts } from "./serverSet";
  import type { UnlistenFn } from "@tauri-apps/api/event";
  import { onDestroy } from "svelte";

  interface Props {
    open?: boolean;
    /** The library, for how each server mod stands. */
    installed: ServerInstalledMod[];
    /** Every saved set (a new set can't take an existing name). */
    sets: Loadout[];
    /** Why sets can't be saved now (a library change runs), or "". */
    lockReason?: string;
    /** The set was saved: reload the sets. */
    oncreated: (id: number) => void | Promise<void>;
    /** Mods were downloaded: rescan the library. */
    onimported: () => void;
  }

  let { open = $bindable(false), installed, sets, lockReason = "", oncreated, onimported }: Props = $props();

  const uid = $props.id();
  let url = $state("");
  let previewing = $state(false);
  let preview = $state<ServerPreview | null>(null);
  let name = $state("");
  let dlNonModhub = $state(true);
  let dlModhub = $state(false);
  let error = $state("");
  /** The page changed after the preview: it must be previewed again. */
  let changed = $state(false);
  let creating = $state(false);
  let downloading = $state(false);
  let progress = $state<CollectionProgress | null>(null);
  /** The saved set's id, once Create succeeded. */
  let createdId = $state<number | null>(null);
  let report = $state<ServerSetReport | null>(null);
  let unlisten: UnlistenFn | undefined;
  /** Bumped per preview, so a slow one that was replaced is dropped. */
  let seq = 0;

  const busy = $derived(previewing || creating || downloading);
  const counts = $derived(preview ? serverCounts(preview.rows) : null);
  const names = $derived(preview ? downloadNames(preview.rows, { nonModhub: dlNonModhub, modhub: dlModhub }) : []);
  const nameCheck = $derived(
    loadoutNameCheck(
      name,
      sets.filter((s) => s.kind === "user").map((s) => s.name),
    ),
  );
  const nameError = $derived(nameCheck === null ? "" : "error" in nameCheck ? nameCheck.error : "That name is taken. Pick another.");
  const labelOf = (t: string) => preview?.rows.find((r) => r.techName === t)?.name ?? t;

  async function runPreview() {
    if (busy || createdId !== null) return;
    const u = url.trim();
    if (!u) return;
    const my = ++seq;
    previewing = true;
    error = "";
    changed = false;
    try {
      const p = await serverSetPreview(u, installed);
      if (my !== seq) return;
      preview = p;
      name = p.defaultName;
      const c = serverCounts(p.rows);
      dlNonModhub = c.needNonModhub > 0;
      dlModhub = false;
    } catch (e) {
      if (my === seq) {
        preview = null;
        error = inlineError(e, "Reading the server");
      }
    } finally {
      if (my === seq) previewing = false;
    }
  }

  /** Download `names` from the saved set. Its own errors stay inline; the set is already saved. */
  async function runDownload(id: number, p: ServerPreview) {
    if (names.length === 0) return;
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
      unlisten = await onServerSetProgress((pr) => {
        progress = pr;
        op.progress(pr.done, pr.total, pr.current);
      });
      report = await serverSetDownload(id, names, dlModhub, installed, p.fingerprint);
      done = true;
    } catch (e) {
      changed = errorCode(e) === "CHANGED_SINCE_PREVIEW";
      error = inlineError(e, "Downloading the server's mods");
    } finally {
      downloading = false;
      progress = null;
      unlisten?.();
      unlisten = undefined;
      op.end();
    }
    // After the op ends: the rescan it triggers skips while a library write is running.
    if (done) onimported();
  }

  async function create() {
    if (!preview || busy || createdId !== null) return;
    if (lockReason) {
      error = lockReason;
      return;
    }
    if (nameError) return;
    const p = preview;
    creating = true;
    error = "";
    changed = false;
    let id: number;
    try {
      id = await serverSetCreate(p.url, name.trim(), p.fingerprint);
    } catch (e) {
      changed = errorCode(e) === "CHANGED_SINCE_PREVIEW";
      error = inlineError(e, "Saving the set");
      creating = false;
      return;
    }
    createdId = id;
    creating = false;
    await oncreated(id);
    await runDownload(id, p);
  }

  onDestroy(() => unlisten?.());

  const failed = $derived(report?.rows.filter((r) => r.status === "failed") ?? []);
</script>

<Dialog bind:open title="Add from server" size="lg" dismissible={!busy}>
  <div class="form">
    <label class="field" for="{uid}-url">Server address</label>
    <div class="row">
      <TextField
        id="{uid}-url"
        placeholder="192.0.2.10:8370, or the server's mods page"
        bind:value={url}
        disabled={createdId !== null}
        data-autofocus
        onkeydown={(e: KeyboardEvent) => {
          if (e.key === "Enter") void runPreview();
        }}
      />
      <Button
        variant="primary"
        loading={previewing}
        disabled={!url.trim() || busy || createdId !== null}
        onclick={runPreview}>Preview</Button
      >
    </div>
    <p class="hint">
      Silo reads the server's mods page and shows what's on it. Nothing is saved or downloaded until you create the set.
    </p>

    {#if error}
      <p class="err" role="status">{error}</p>
      {#if changed && createdId === null}<div><Button size="sm" onclick={runPreview}>Preview again</Button></div>{/if}
    {/if}

    {#if preview && counts}
      <p class="counts tnum" role="status">
        <strong>{modsText(counts.total)}</strong> on {preview.origin}: {formatCount(counts.have)} you have,
        {formatCount(counts.outdated)} outdated, {formatCount(counts.missing)} missing.
        {formatCount(counts.nonModhub)} {plural(counts.nonModhub, { one: "isn't", other: "aren't" })} from ModHub.
      </p>

      <div class="list">
        <VirtualList
          items={preview.rows}
          getKey={(r: ServerRow) => r.techName}
          rowHeight={44}
          label="Mods on the server"
          itemLabel={(r: ServerRow) => `${r.name}, ${rowStatusText(r)}${r.modhub ? ", ModHub" : ""}`}
        >
          {#snippet row(r: ServerRow)}
            <div class="srow">
              <span class="mn">
                <span class="title">{r.name}</span>
                <span class="sub">{r.fileName}</span>
              </span>
              <span class="ver tnum">{displayVersion(r.version)}</span>
              {#if r.modhub}<Badge tone="neutral">ModHub</Badge>{/if}
              <Badge tone={r.status === "present" ? "success" : r.status === "outdated" ? "warn" : "info"}>
                {rowStatusText(r)}
              </Badge>
            </div>
          {/snippet}
        </VirtualList>
      </div>

      <div class="opts">
        <Checkbox bind:checked={dlNonModhub} disabled={busy || createdId !== null || counts.needNonModhub === 0}>
          Download {formatCount(counts.needNonModhub)} non-ModHub {plural(counts.needNonModhub, { one: "mod", other: "mods" })}
        </Checkbox>
        <Checkbox bind:checked={dlModhub} disabled={busy || createdId !== null || counts.needModhub === 0}>
          Also download {formatCount(counts.needModhub)} ModHub {plural(counts.needModhub, { one: "mod", other: "mods" })} from the server
        </Checkbox>
        <p class="hint">
          Missing mods go into your mods folder. An outdated one replaces yours, and your old file goes to backups.
        </p>
      </div>

      <label class="field" for="{uid}-name">Set name</label>
      <TextField
        id="{uid}-name"
        bind:value={name}
        disabled={busy || createdId !== null}
        invalid={!!nameError}
        aria-describedby={nameError ? `${uid}-name-err` : undefined}
      />
      {#if nameError}<p class="err" id="{uid}-name-err">{nameError}</p>{/if}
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

    {#if createdId !== null && !downloading}
      <p class="verdict good" role="status">
        Saved {name.trim() || preview?.defaultName} as a set.{report ? ` ${reportText(report)}` : ""}
      </p>
    {/if}
    {#each failed as r (r.techName)}
      <div class="mod"><span class="mn">{labelOf(r.techName)}</span><span class="rt err">{r.detail ?? "Couldn't download"}</span></div>
    {/each}
  </div>

  {#snippet footer()}
    {#if createdId !== null}
      {#if !report && names.length > 0 && !downloading && preview}
        <Button icon="download" onclick={() => runDownload(createdId!, preview!)}>Download again</Button>
      {/if}
      <Button variant="primary" disabled={downloading} onclick={() => (open = false)}>Close</Button>
    {:else}
      <Button variant="ghost" disabled={busy} onclick={() => (open = false)}>Cancel</Button>
      <Button
        variant="primary"
        icon={names.length > 0 ? "download" : undefined}
        loading={creating}
        disabled={!preview || busy || !!nameError || !!lockReason}
        title={lockReason || undefined}
        onclick={create}
        >{names.length > 0 ? `Create set and download ${modsText(names.length)}` : "Create set"}</Button
      >
    {/if}
  {/snippet}
</Dialog>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .field {
    font-weight: 600;
    font-size: var(--fs-sm);
    margin-top: var(--sp-2);
  }
  .row {
    display: flex;
    gap: var(--sp-2);
    align-items: center;
  }
  .hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-muted);
  }
  .counts {
    margin: var(--sp-2) 0 0;
    font-size: var(--fs-sm);
  }
  .list {
    height: min(22rem, 40vh);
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
    display: flex;
    flex-direction: column;
  }
  .title,
  .sub {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub {
    font-size: var(--fs-xs);
    color: var(--text-muted);
  }
  .ver {
    flex: 0 0 auto;
    font-size: var(--fs-xs);
    color: var(--text-muted);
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
  .rt {
    flex: 0 1 auto;
    font-size: var(--fs-xs);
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
