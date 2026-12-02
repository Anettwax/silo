// The BulkBar's Turn on / Park: which of the selected mods change, and the confirmation a big
// change needs first (more than BULK_CONFIRM_OVER mods: each one is a link or a copy to make or
// remove, which takes a while on a cloud-synced folder). Pure, so the counts unit-test.
//   const c = bulkChanges(selectedMods, true, activeSet);   // the ones not on yet
//   if (!(await confirmBulkChange(c.length, true, cloudSynced, ask))) return; // asks over 25
import type { ConfirmOptions } from "../../ui/dialogs.svelte";
import { modsCount } from "../../archiveMoveLogic";

/** Bigger changes than this ask first. */
export const BULK_CONFIRM_OVER = 25;

/**
 * The mods a bulk Turn on / Park actually changes (the ones already right are left out).
 * @param mods the selected mods
 * @param on true for Turn on, false for Park
 * @param active the active set now
 */
export function bulkChanges<M extends { techName: string }>(
  mods: readonly M[],
  on: boolean,
  active: ReadonlySet<string>,
): M[] {
  return mods.filter((m) => (on ? !active.has(m.techName) : active.has(m.techName)));
}

/**
 * The confirmation for a big bulk change, or null when it's small enough to just do.
 * @param count how many mods change
 * @param on true for Turn on, false for Park
 * @param cloudSynced the mods folder is cloud-synced (each mod is a copy, not a link)
 */
export function bulkConfirm(count: number, on: boolean, cloudSynced: boolean): ConfirmOptions | null {
  if (count <= BULK_CONFIRM_OVER) return null;
  const verb = on ? "Turn on" : "Park";
  const tail = cloudSynced ? " Your mods folder is cloud-synced, so this can take a while." : "";
  return {
    title: `${verb} ${modsCount(count)}?`,
    body:
      `Each one is ${on ? (cloudSynced ? "copied into" : "linked into") : "removed from"} your mods folder. Nothing is deleted from your library.${tail} ` +
      "You can undo it right after.",
    facts: [{ label: on ? "Turn on" : "Park", value: modsCount(count) }],
    confirm: `${verb} ${modsCount(count)}`,
  };
}

/**
 * Ask before a big bulk change; a small one goes ahead without asking.
 * @param count how many mods change
 * @param on true for Turn on, false for Park
 * @param cloudSynced the mods folder is cloud-synced
 * @param ask the dialog (ui's ask)
 * @returns true to go ahead
 */
export async function confirmBulkChange(
  count: number,
  on: boolean,
  cloudSynced: boolean,
  ask: (opts: ConfirmOptions) => Promise<boolean>,
): Promise<boolean> {
  const opts = bulkConfirm(count, on, cloudSynced);
  if (!opts) return true;
  return await ask(opts);
}

/** What saving several rows one by one did. */
export interface SaveEachResult<R> {
  /** The rows that were saved, in order. */
  written: R[];
  /** The rows that weren't. */
  failed: R[];
  /** The first error, or null. */
  error: unknown;
}

/**
 * Save rows one at a time, carrying on past a failure, so the caller can show only what was
 * written (BulkBar Favorite / Hide: each mod's flags are their own row).
 * @param rows the rows to save
 * @param save saves one row; rejects when it couldn't
 */
export async function saveEach<R>(
  rows: readonly R[],
  save: (row: R) => Promise<unknown>,
): Promise<SaveEachResult<R>> {
  const written: R[] = [];
  const failed: R[] = [];
  let error: unknown = null;
  for (const r of rows) {
    try {
      await save(r);
      written.push(r);
    } catch (e) {
      failed.push(r);
      if (error === null) error = e;
    }
  }
  return { written, failed, error };
}

// ── Bulk Category… ──
//   const changes = categoryChanges(selectedMods, { category: "Tractors", subcategory: null }, overrideMap);
//   await setOverrides(overrideRows(changes, "after"));   // Undo: overrideRows(changes, "before")
//   toast(categoryToast(changes.length, target));         // Undo refuses when undoBlocked(...) > 0

/** A mod's category override (no entry: Silo's own category). */
export interface OverrideValue {
  category: string;
  subcategory: string | null;
}

/** One mod's override before and after a bulk category pick (undefined: no override). */
export interface CategoryChange {
  techName: string;
  before: OverrideValue | undefined;
  after: OverrideValue | undefined;
}

/**
 * The mods a bulk category pick changes: for a category, the ones not already in it (by the
 * category they show now, override or not); for Silo's category, the ones with an override.
 * Each mod once.
 * @param mods the selected mods, with the category they show now
 * @param target the picked category, or undefined for "Use Silo's category"
 * @param overrides the overrides now, by tech-name
 */
export function categoryChanges(
  mods: readonly { techName: string; category: string }[],
  target: OverrideValue | undefined,
  overrides: Readonly<Record<string, OverrideValue>>,
): CategoryChange[] {
  const seen = new Set<string>();
  const out: CategoryChange[] = [];
  for (const m of mods) {
    if (seen.has(m.techName)) continue;
    seen.add(m.techName);
    const before = overrides[m.techName];
    if (target ? m.category === target.category : before === undefined) continue;
    out.push({ techName: m.techName, before, after: target ? { ...target } : undefined });
  }
  return out;
}

/**
 * The `set_overrides` rows that write each change's `after` (the pick) or `before` (its Undo).
 * No override is a row with an empty category.
 */
export function overrideRows(
  changes: readonly CategoryChange[],
  side: "before" | "after",
): { techName: string; category: string; subcategory: string | null }[] {
  return changes.map((c) => {
    const v = c[side];
    return { techName: c.techName, category: v?.category ?? "", subcategory: v?.subcategory ?? null };
  });
}

function sameOverride(a: OverrideValue | undefined, b: OverrideValue | undefined): boolean {
  if (a === undefined || b === undefined) return a === b;
  return a.category === b.category && (a.subcategory ?? null) === (b.subcategory ?? null);
}

/**
 * The changes Undo can't put back: the mod's override isn't what the bulk pick wrote any more
 * (it was changed since).
 * @param overrides the overrides now, by tech-name
 */
export function undoBlocked(
  changes: readonly CategoryChange[],
  overrides: Readonly<Record<string, OverrideValue>>,
): CategoryChange[] {
  return changes.filter((c) => !sameOverride(overrides[c.techName], c.after));
}

/**
 * The toast after a bulk category pick: "Moved 14 mods to Tractors." or
 * "Put 3 mods back in Silo's category."
 * @param count how many mods changed
 * @param target the picked category, or undefined for Silo's own
 */
export function categoryToast(count: number, target: OverrideValue | undefined): string {
  const n = modsCount(count);
  return target ? `Moved ${n} to ${target.category}.` : `Put ${n} back in Silo's category.`;
}

/** Why Undo didn't run: some of the mods' categories were changed since. */
export function categoryUndoRefused(blocked: number): string {
  const n = blocked === 1 ? "1 of these mods has" : `${blocked} of these mods have`;
  return `Couldn't undo: ${n} a different category now.`;
}
