<script lang="ts">
  // Mod sets → My sets: every saved set compared with the active mods, plus the automatic
  // "Before …" snapshots Silo keeps (the newest 5). App owns the actions (createModSets).
  import Button from "../../ui/Button.svelte";
  import Badge from "../../ui/Badge.svelte";
  import MenuButton from "../../ui/MenuButton.svelte";
  import EmptyState from "../../ui/EmptyState.svelte";
  import type { MenuItem } from "../../ui/overlayTypes";
  import ServerSetDialog from "./ServerSetDialog.svelte";
  import ServerRefreshDialog from "./ServerRefreshDialog.svelte";
  import { serverHost } from "./serverSet";
  import { toast } from "../../ui";
  import { copyText, saveTextFile } from "../../api";
  import { copyOrSave } from "../../clipboard";
  import { lastCheckedText } from "../../updates/sections";
  import type { Loadout, ServerInstalledMod, ServerSetInfo } from "../../types";
  import { formatCount, plural } from "../../plural";
  import {
    addBlockedReason,
    compareSet,
    shortDate,
    sortSets,
    type ActiveSetState,
    type SetComparison,
  } from "../../modsets/modSets";
  import type { Snippet } from "svelte";

  interface Props {
    sets: Loadout[];
    active: ReadonlySet<string>;
    /** Tech names in the library, or undefined before the first scan. */
    library: ReadonlySet<string> | undefined;
    state: ActiveSetState;
    /** Why sets can't be saved, replaced or deleted now (a foreground library change), or "". */
    lockReason?: string;
    onSwitch: (set: Loadout) => void;
    /** "Add to active mods": turn on the set's mods that are off, parking nothing. */
    onAdd: (set: Loadout) => void;
    onUpdate: (set: Loadout) => void;
    onDelete: (set: Loadout) => void;
    onShare: (name: string, mods: string[]) => void;
    onSaveCurrent: () => void;
    onOpenShared: () => void;
    /** The sets linked to a dedicated server (badge, host, last read, remembered ModHub choice). */
    serverSets?: ServerSetInfo[];
    /** The library as the server set commands take it. */
    installed?: ServerInstalledMod[];
    /** A server set was created or refreshed: reload the sets and the server sets. */
    onServerSetChanged?: () => void | Promise<void>;
    /** Mods were downloaded from a server: rescan the library. */
    onImported?: () => void;
    /** Below the table (your shared links). */
    after?: Snippet;
  }

  let {
    sets,
    active,
    library,
    // Aliased: a prop named `state` would make the `$state` rune read as a store.
    state: setState,
    lockReason = "",
    onSwitch,
    onAdd,
    onUpdate,
    onDelete,
    onShare,
    onSaveCurrent,
    onOpenShared,
    serverSets = [],
    installed = [],
    onServerSetChanged = () => {},
    onImported = () => {},
    after,
  }: Props = $props();

  const serverOf = $derived(new Map(serverSets.map((s) => [s.loadoutId, s])));
  const rows = $derived(
    sortSets(sets).map((set) => {
      const cmp = compareSet(set.mods, active, library);
      return { set, cmp, missing: cmp.diff.missing.length, server: serverOf.get(set.id) };
    }),
  );

  let addOpen = $state(false);
  /** The server set whose refresh dialog is open, or null. */
  let refreshId = $state<number | null>(null);
  const refreshRow = $derived(refreshId === null ? undefined : rows.find((r) => r.set.id === refreshId));
  /** You're on this set (matching, or last applied) and your mods differ from it. */
  const refreshCanSwitch = $derived(
    !!refreshRow && setState.kind !== "none" && setState.id === refreshRow.set.id && !refreshRow.cmp.same,
  );

  async function copyServerUrl(info: ServerSetInfo) {
    const out = await copyOrSave(info.url, "server-url.txt", copyText, saveTextFile);
    if (out === "copied") toast({ message: "Copied the server address." });
    else if (out === "saved") toast({ message: "Couldn't copy, so Silo saved the server address to a file." });
  }

  const currentSet = $derived(setState.kind === "custom" ? sets.find((s) => s.id === setState.id) : undefined);
  /** Only a set you saved can take your edits; an automatic one would be pruned later, and a
   *  server set follows its server (Refresh from server), not your mods. */
  const canUpdateCurrent = $derived(currentSet?.kind === "user" && !serverOf.has(currentSet.id));

  function menuFor(set: Loadout, cmp: SetComparison, server?: ServerSetInfo): MenuItem[] {
    const lock = !!lockReason;
    const addBlocked = addBlockedReason(cmp, lockReason);
    const add: MenuItem = {
      id: "add",
      label: "Add to active mods",
      icon: "modSets",
      disabled: addBlocked !== null,
      title: addBlocked ?? undefined,
    };
    if (set.kind === "auto")
      return [
        add,
        { id: "share", label: "Share…", icon: "share" },
        { id: "delete", label: "Delete", icon: "close", danger: true, disabled: lock, separatorBefore: true },
      ];
    // A server set follows its server, so it refreshes from there instead of from your mods.
    const sourceItems: MenuItem[] = server
      ? [
          { id: "refresh", label: "Refresh from server", icon: "rescan", disabled: lock, title: lockReason || undefined },
          { id: "copy-url", label: "Copy server URL", icon: "copy" },
        ]
      : [{ id: "update", label: "Update from current mods", icon: "rescan", disabled: lock || active.size === 0 }];
    return [
      add,
      ...sourceItems,
      { id: "share", label: "Share…", icon: "share" },
      { id: "delete", label: "Delete", icon: "close", danger: true, disabled: lock, separatorBefore: true },
    ];
  }
  function onMenu(set: Loadout, id: string) {
    if (id === "add") onAdd(set);
    else if (id === "refresh") refreshId = set.id;
    else if (id === "copy-url") {
      const info = serverOf.get(set.id);
      if (info) void copyServerUrl(info);
    }
    else if (id === "update") onUpdate(set);
    else if (id === "share") onShare(set.name, set.mods);
    else if (id === "delete") onDelete(set);
  }
</script>

<div class="my-sets">
  <div class="toolbar">
    <Button
      variant="primary"
      icon="modSets"
      disabled={active.size === 0 || !!lockReason}
      title={lockReason || (active.size === 0 ? "Turn on some mods first" : undefined)}
      onclick={onSaveCurrent}>Save current mods as a set</Button
    >
    <Button icon="share" disabled={active.size === 0} onclick={() => onShare("My mods", [...active])}
      >Share my active mods</Button
    >
    <Button icon="link" onclick={onOpenShared}>Open a shared set</Button>
    <Button icon="cloud" onclick={() => (addOpen = true)}>Add from server</Button>
  </div>

  <!-- Always in the page, so the change is announced when the banner's text appears. -->
  <div role="status" class="custom-region">
    {#if setState.kind === "custom" && currentSet}
      <div class="custom">
        <span
          >Your active mods have {formatCount(setState.changes)}
          {plural(setState.changes, { one: "change", other: "changes" })} since <strong>{setState.name}</strong>.</span
        >
        {#if canUpdateCurrent}
          <Button size="sm" disabled={!!lockReason} title={lockReason || undefined} onclick={() => onUpdate(currentSet)}
            >Update the set</Button
          >
        {/if}
        <Button
          size="sm"
          variant={canUpdateCurrent ? "ghost" : "secondary"}
          disabled={!!lockReason}
          title={lockReason || undefined}
          onclick={onSaveCurrent}>Save as new</Button
        >
      </div>
    {/if}
  </div>

  {#if rows.length === 0}
    <EmptyState
      icon="modSets"
      title="No mod sets yet"
      body="Turn on the mods you want, then save them as a set. Switching between sets later shows what changes and can be undone."
      level={3}
    />
  {:else}
    <table class="sets">
      <caption class="sr-only">Your mod sets</caption>
      <thead>
        <tr>
          <th scope="col">Name</th>
          <th scope="col" class="num">Mods</th>
          <th scope="col">Compared with your active mods</th>
          <th scope="col"><span class="sr-only">Actions</span></th>
        </tr>
      </thead>
      <tbody>
        {#each rows as { set, cmp, missing, server } (set.id)}
          {@const isActive = setState.kind === "set" && setState.id === set.id}
          <tr class:active={isActive} class:auto={set.kind === "auto"}>
            <th scope="row" class="name">
              <span class="title">{set.name}</span>
              {#if isActive}<Badge tone="success" icon="ok">Active</Badge>{/if}
              {#if server}<Badge tone="info" icon="cloud">Server</Badge>{/if}
              {#if set.kind === "auto"}
                <span class="meta">Automatic{set.createdAt ? ` · ${shortDate(set.createdAt)}` : ""}</span>
              {:else if server}
                <span class="meta">{serverHost(server.url)} · checked {lastCheckedText(server.fetchedAt, Date.now())}</span>
              {/if}
            </th>
            <td class="num tnum">{formatCount(set.mods.length)}</td>
            <td>
              <span class="cmp tnum" class:same={cmp.same} aria-hidden="true">{cmp.text}</span>
              <span class="sr-only">{cmp.label}</span>
              {#if missing > 0}
                <span class="meta">{formatCount(missing)} not in your library</span>
              {/if}
            </td>
            <td class="actions">
              {#if !cmp.same}
                <Button size="sm" onclick={() => onSwitch(set)}
                  >{set.kind === "auto" ? "Switch back" : "Switch to this set"}</Button
                >
              {/if}
              <MenuButton
                label={`More for ${set.name}`}
                icon="more"
                iconOnly
                variant="ghost"
                size="sm"
                items={menuFor(set, cmp, server)}
                onselect={(id) => onMenu(set, id)}
              />
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
    <p class="hint">
      Before each switch Silo saves your mods as an automatic set, so you can switch back. It keeps the newest 5.
    </p>
  {/if}

  {@render after?.()}
</div>

{#if addOpen}
  <ServerSetDialog
    bind:open={addOpen}
    {installed}
    {sets}
    {lockReason}
    oncreated={() => onServerSetChanged()}
    onimported={onImported}
  />
{/if}

{#if refreshRow?.server}
  <ServerRefreshDialog
    bind:open={() => refreshId !== null, (v) => { if (!v) refreshId = null; }}
    set={refreshRow.set}
    info={refreshRow.server}
    {installed}
    {lockReason}
    canSwitch={refreshCanSwitch}
    onchanged={() => onServerSetChanged()}
    onimported={onImported}
    onswitch={() => {
      const target = sets.find((l) => l.id === refreshRow?.set.id);
      if (target) onSwitch(target);
    }}
  />
{/if}

<style>
  .my-sets {
    max-width: 64rem;
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .toolbar {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .custom {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2) var(--sp-3);
    padding: var(--sp-3) var(--sp-4);
    border: 1px solid var(--border);
    border-left: 3px solid var(--accent, var(--primary));
    border-radius: var(--radius);
    background: var(--surface-raised);
    font-size: var(--fs-sm);
  }
  .custom-region:empty {
    display: none;
  }
  .custom span {
    flex: 1 1 20rem;
  }
  .sets {
    width: 100%;
    border-collapse: collapse;
    background: var(--surface-raised);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    overflow: hidden;
    font-size: var(--fs-sm);
  }
  th,
  td {
    text-align: left;
    padding: var(--sp-2) var(--sp-3);
    border-bottom: 1px solid var(--border);
    vertical-align: middle;
  }
  thead th {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-muted);
  }
  tbody tr:last-child th,
  tbody tr:last-child td {
    border-bottom: none;
  }
  tr.active {
    background: color-mix(in srgb, var(--primary) 8%, transparent);
  }
  .name {
    font-weight: 600;
  }
  .name .title {
    margin-right: var(--sp-2);
  }
  tr.auto .name {
    font-weight: 500;
  }
  .meta {
    display: block;
    font-weight: 400;
    font-size: var(--fs-xs);
    color: var(--text-muted);
    margin-top: 2px;
  }
  .num {
    text-align: right;
    width: 5rem;
  }
  .cmp.same {
    color: var(--text-muted);
  }
  .actions {
    text-align: right;
    white-space: nowrap;
    width: 1%;
  }
  .actions :global(> *) {
    vertical-align: middle;
  }
  .hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-muted);
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
    border: 0;
  }
</style>
