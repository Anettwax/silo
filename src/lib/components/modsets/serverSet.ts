// Pure helpers for server mod sets (a dedicated server's mods page kept as a mod set): the
// preview's counts, which mods a download takes under the two checkboxes, the host a set shows,
// and how a refresh's diff reads.
//   const c = serverCounts(preview.rows);
//   downloadNames(preview.rows, { nonModhub: true, modhub: false });   // ["FS25_BankCredit_Mimi", …]
import type { ModEntry, ServerChange, ServerDiff, ServerInstalledMod, ServerRow, ServerSetReport } from "../../types";
import { displayVersion } from "../../format";
import { formatCount, plural } from "../../plural";

/** "1 mod" / "324 mods". */
export const modsText = (n: number) => `${formatCount(n)} ${plural(n, { one: "mod", other: "mods" })}`;

export interface ServerCounts {
  total: number;
  /** A local copy at the server's version. */
  have: number;
  outdated: number;
  missing: number;
  /** Rows the server lists as non-ModHub (private mods Silo can fetch from the server). */
  nonModhub: number;
  modhub: number;
  /** Non-ModHub rows that are missing or outdated: what the first checkbox downloads. */
  needNonModhub: number;
  /** ModHub rows that are missing or outdated: what the second checkbox adds. */
  needModhub: number;
}

/** Count a preview's (or refresh's) rows. */
export function serverCounts(rows: readonly ServerRow[]): ServerCounts {
  const c: ServerCounts = {
    total: rows.length,
    have: 0,
    outdated: 0,
    missing: 0,
    nonModhub: 0,
    modhub: 0,
    needNonModhub: 0,
    needModhub: 0,
  };
  for (const r of rows) {
    if (r.status === "present") c.have++;
    else if (r.status === "outdated") c.outdated++;
    else c.missing++;
    if (r.modhub) c.modhub++;
    else c.nonModhub++;
    if (r.status !== "present") {
      if (r.modhub) c.needModhub++;
      else c.needNonModhub++;
    }
  }
  return c;
}

/** The two download checkboxes. */
export interface DownloadChoice {
  /** "Download N non-ModHub mods". */
  nonModhub: boolean;
  /** "Also download M ModHub mods from the server". */
  modhub: boolean;
}

/**
 * The tech names a download takes: each missing or outdated row of a kind whose box is ticked.
 * A mod you already have at the server's version is never fetched again.
 */
export function downloadNames(rows: readonly ServerRow[], choice: DownloadChoice): string[] {
  return rows
    .filter((r) => r.status !== "present" && (r.modhub ? choice.modhub : choice.nonModhub))
    .map((r) => r.techName);
}

/** The host (and port) of a server's address: "192.0.2.10:8370". The text itself if it isn't a URL. */
export function serverHost(url: string): string {
  try {
    const u = new URL(url.includes("://") ? url : `http://${url}`);
    return u.host || url;
  } catch {
    return url;
  }
}

/** A row's status as the list says it. */
export function rowStatusText(r: Pick<ServerRow, "status" | "localVersion">): string {
  if (r.status === "present") return "Have it";
  if (r.status === "missing") return "Missing";
  return r.localVersion ? `Outdated (yours ${displayVersion(r.localVersion)})` : "Outdated";
}

/** The library as the server set commands take it. `path` lets an outdated copy be replaced. */
export function installedFor(mods: readonly ModEntry[]): ServerInstalledMod[] {
  return mods.map((m) => ({
    techName: m.techName,
    version: m.version,
    path: m.path,
    size: m.size,
    mtimeMs: m.mtimeMs,
  }));
}

/** How one changed mod reads: "1.0.0.1 → 1.0.0.2", or a re-upload at the same version. */
export function changeText(c: ServerChange): string {
  const from = displayVersion(c.from.version);
  const to = displayVersion(c.to.version);
  if (from !== to) return `${from || "no version"} → ${to || "no version"}`;
  return `re-uploaded at ${to || "the same version"} (${c.from.sizeLabel} → ${c.to.sizeLabel})`;
}

export interface DiffSummary {
  added: number;
  removed: number;
  changed: number;
  empty: boolean;
  /** "No changes", or "2 added, 1 removed, 3 changed". */
  text: string;
}

/** The refresh's diff in one line. */
export function summariseDiff(diff: ServerDiff): DiffSummary {
  const added = diff.added.length;
  const removed = diff.removed.length;
  const changed = diff.changed.length;
  const parts = [
    added > 0 ? `${formatCount(added)} added` : "",
    removed > 0 ? `${formatCount(removed)} removed` : "",
    changed > 0 ? `${formatCount(changed)} changed` : "",
  ].filter(Boolean);
  const empty = parts.length === 0;
  return { added, removed, changed, empty, text: empty ? "No changes" : parts.join(", ") };
}

/** The download's result in one line: "Downloaded 10 mods, updated 2; 1 failed." */
export function reportText(r: ServerSetReport): string {
  const parts = [
    r.installed > 0 ? `downloaded ${modsText(r.installed)}` : "",
    r.updated > 0 ? `updated ${formatCount(r.updated)}` : "",
    r.present > 0 ? `${formatCount(r.present)} already up to date` : "",
    r.skipped > 0 ? `${formatCount(r.skipped)} skipped` : "",
  ].filter(Boolean);
  const head = parts.length ? parts.join(", ") : "nothing to download";
  const text = head.charAt(0).toUpperCase() + head.slice(1);
  return r.failed > 0 ? `${text}; ${formatCount(r.failed)} failed.` : `${text}.`;
}
