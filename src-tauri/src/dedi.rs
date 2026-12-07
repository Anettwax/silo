//! Read a GIANTS Dedicated Server's mods page (`mods.html`) as a list of the server's mods, and
//! fetch from that server.
//!
//! Parsing is pure logic ([`parse_mods_page`]); [`fetch_page`] and [`download_to_part`] are the
//! only I/O, under `net`'s server policy (see `net::server_url_allowed`): the server the user
//! named, `/mods.html` and `/mods/<name>.zip` only, no redirects. A response body never leaves
//! this module as text: the webview gets only parsed [`ServerMod`]s. The page is HTML, not XML (`<img>` tags are never closed), so it goes through an html5ever parser
//! (`scraper`) and CSS selectors, never string scraping.
//!
//! Page shape (GIANTS DS 10.0.0.0, fetched with `?lang=en`): one `div.container-row.grid-row`
//! per mod. Its direct children are the Name, Version, Author, Filename and Size cells, then a
//! `col-no-padding` cell holding the Issues, ModHub and Active cells. Each of the first five
//! cells carries the full value in its `title` attribute; the visible text is truncated
//! (`1.1.0...`, `Achimobil, ...`) and the Version cell may also hold an "update available"
//! icon, so values are read from `title`, not from the text. A download link
//! `href="mods/<file>.zip"` closes the row. The header, totals and an empty trailing row use the
//! same classes but have no download link.
//!
//! Column labels and the Yes/No values are localized, so cells are read by position and the
//! caller always requests `?lang=en`; any other value in the ModHub or Active cell is an error
//! rather than a guess.

use crate::paths::safe_file_name;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use url::Url;

/// Most bytes of a mods page Silo reads (the real page is ~1.2 MB).
const MAX_PAGE_BYTES: u64 = crate::net::STRING_LIMIT;

/// One mod row on a server's mods page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMod {
    /// The zip's name, e.g. `FS25_Foo.zip`. Always passes `paths::safe_file_name`.
    pub file_name: String,
    /// The file stem, e.g. `FS25_Foo`: the mod's technical name.
    pub tech_name: String,
    pub name: String,
    pub version: String,
    pub author: String,
    /// The page's rounded size label, e.g. `11.65 MB`. Not exact; a change signal only.
    pub size_label: String,
    /// `true` when the server lists the mod as a ModHub mod.
    pub modhub: bool,
    /// `true` when the mod is active on the server.
    pub active: bool,
}

/// Canonical form of a server address: `http(s)://host:port/mods.html?lang=en`.
///
/// Accepts a bare `host:port` (taken as `http`), `http(s)://host:port/`, or any
/// `.../mods.html?...`. Any query is replaced with `lang=en`. Rejects other schemes, an empty
/// host, userinfo, and any path other than empty, `/` or `/mods.html`.
pub fn normalize_server_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("enter the server address, for example 192.0.2.10:8080".into());
    }
    // A bare `host:port` has no scheme and would parse with `host` as the scheme.
    let with_scheme = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("http://{raw}")
    };
    // `http:///x` would otherwise parse with `x` as the host (the url crate skips extra slashes).
    if with_scheme
        .split_once("://")
        .is_some_and(|(_, rest)| rest.starts_with(['/', '\\', '?', '#']))
    {
        return Err("the server address has no host".into());
    }
    let url = Url::parse(&with_scheme).map_err(|e| format!("not a valid server address: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!(
            "only http:// and https:// server addresses are supported, not {}://",
            url.scheme()
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("a server address can't contain a username or password".into());
    }
    let host = match url.host_str() {
        Some(h) if !h.is_empty() => h,
        _ => return Err("the server address has no host".into()),
    };
    if !matches!(url.path(), "" | "/" | "/mods.html") {
        return Err("the server address must be the server's root or its mods.html page".into());
    }
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("{}://{host}{port}/mods.html?lang=en", url.scheme()))
}

fn selector(css: &str) -> Result<Selector, String> {
    Selector::parse(css).map_err(|e| format!("internal selector {css:?} failed to parse: {e}"))
}

fn text_of(el: ElementRef) -> String {
    el.text().collect::<String>().trim().to_string()
}

/// The element children of `el`, in document order.
fn child_elements(el: ElementRef) -> Vec<ElementRef> {
    el.children().filter_map(ElementRef::wrap).collect()
}

fn title_of(el: ElementRef) -> Option<String> {
    el.value().attr("title").map(|t| t.trim().to_string())
}

/// A ModHub / Active cell's value. Anything but the English Yes/No is an error: guessing would
/// flip every mod's flag on a localized page.
fn yes_no(cell: ElementRef, what: &str) -> Result<bool, String> {
    match text_of(cell).as_str() {
        "Yes" => Ok(true),
        "No" => Ok(false),
        // The cell's text is not echoed: only parsed rows of a fetched page reach the webview.
        _ => Err(format!(
            "the server page's {what} column is not Yes or No (is the page in English?)"
        )),
    }
}

/// Parse the mods table of a GIANTS Dedicated Server page.
///
/// A row counts only when its download link is exactly `mods/<name>.zip`, `<name>.zip` passes
/// `paths::safe_file_name`, and it equals the Filename cell. Other rows (header, totals, trailing
/// empty row) and rows that fail those checks are skipped, as is a repeated file name. A page that
/// isn't a GIANTS Dedicated Server page, or has no usable mod row, is an error.
pub fn parse_mods_page(html: &str) -> Result<Vec<ServerMod>, String> {
    let doc = Html::parse_document(html);

    let title = doc
        .select(&selector("title")?)
        .next()
        .map(text_of)
        .unwrap_or_default();
    if !title.contains("Dedicated Server") {
        return Err("this isn't a GIANTS Dedicated Server mods page".into());
    }

    let row_sel = selector("div.container-row.grid-row")?;
    let link_sel = selector("a[href]")?;
    let value_sel = selector("div.col-lg-12")?;
    let mut mods = Vec::new();
    let mut seen = HashSet::new();
    for row in doc.select(&row_sel) {
        // The download link is what makes a row a mod; the header, totals and trailing rows have
        // none. Both copies of the link (mobile and desktop layout) must agree.
        let mut hrefs = row
            .select(&link_sel)
            .filter_map(|a| a.value().attr("href"))
            .filter(|h| h.starts_with("mods/"));
        let Some(href) = hrefs.next() else { continue };
        if hrefs.any(|other| other != href) {
            continue;
        }
        let Some(file_name) = href.strip_prefix("mods/") else {
            continue;
        };
        let Some(tech_name) = file_name.strip_suffix(".zip") else {
            continue;
        };
        if safe_file_name(file_name).is_err() {
            continue;
        }

        let cells = child_elements(row);
        if cells.len() < 6 {
            continue;
        }
        let (Some(name), Some(version), Some(author), Some(filename), Some(size_label)) = (
            title_of(cells[0]),
            title_of(cells[1]),
            title_of(cells[2]),
            title_of(cells[3]),
            title_of(cells[4]),
        ) else {
            continue;
        };
        if filename != file_name {
            continue;
        }
        // Issues, ModHub, Active: the sixth cell's element children, by position.
        let flags = child_elements(cells[5]);
        if flags.len() < 3 {
            continue;
        }
        let (Some(hub), Some(act)) = (
            flags[1].select(&value_sel).next(),
            flags[2].select(&value_sel).next(),
        ) else {
            continue;
        };
        let modhub = yes_no(hub, "ModHub")?;
        let active = yes_no(act, "Active")?;

        if !seen.insert(file_name.to_string()) {
            continue;
        }
        mods.push(ServerMod {
            file_name: file_name.to_string(),
            tech_name: tech_name.to_string(),
            name: if name.is_empty() {
                tech_name.to_string()
            } else {
                name
            },
            version,
            author,
            size_label,
            modhub,
            active,
        });
    }

    if mods.is_empty() {
        return Err("no mods found on the server's mods page".into());
    }
    Ok(mods)
}

/// The server a server set belongs to: the scheme, host and port the user entered. The one origin
/// `net`'s server policy lets Silo talk to for that set. Built only from [`normalize_server_url`]'s
/// output, so a stored or webview-supplied address is re-validated, never trusted as is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerOrigin {
    /// `http(s)://host[:port]/`, with no other path.
    root: Url,
}

impl ServerOrigin {
    /// The origin of `raw` (anything [`normalize_server_url`] accepts).
    pub fn parse(raw: &str) -> Result<ServerOrigin, String> {
        let canonical = normalize_server_url(raw)?;
        let mut root =
            Url::parse(&canonical).map_err(|e| format!("not a valid server address: {e}"))?;
        root.set_path("/");
        root.set_query(None);
        Ok(ServerOrigin { root })
    }

    /// The mods page's canonical URL: `http(s)://host:port/mods.html?lang=en`.
    pub fn page_url(&self) -> Url {
        let mut u = self.root.clone();
        u.set_path("/mods.html");
        u.set_query(Some("lang=en"));
        u
    }

    /// The URL of a mod zip on the server, `mods/<file_name>`. `file_name` must be a plain
    /// `<name>.zip`; whether the server policy fetches it is `net::server_url_allowed`'s call.
    pub fn zip_url(&self, file_name: &str) -> Result<Url, String> {
        safe_file_name(file_name)?;
        if !file_name.ends_with(".zip") {
            return Err(format!("{file_name:?} isn't a .zip file name"));
        }
        let url = self
            .root
            .join(&format!("mods/{file_name}"))
            .map_err(|e| format!("not a valid file name {file_name:?}: {e}"))?;
        crate::net::server_url_allowed(&self.root, &url)?;
        Ok(url)
    }

    /// The server's host, without scheme or port.
    pub fn host(&self) -> String {
        self.root.host_str().unwrap_or_default().to_string()
    }

    /// The server's scheme, host and port as one string (`http://host:port`, no slash).
    pub fn display(&self) -> String {
        self.root.as_str().trim_end_matches('/').to_string()
    }
}

/// Fetch and parse a server's mods page. Reads at most 10 MB, follows no redirect, and hands
/// back only the parsed rows: neither the page nor an error ever carries the response body.
pub fn fetch_page(origin: &ServerOrigin) -> Result<Vec<ServerMod>, String> {
    fetch_page_via(crate::net::server_page(), origin)
}

fn fetch_page_via(
    agent: &crate::net::GuardedAgent,
    origin: &ServerOrigin,
) -> Result<Vec<ServerMod>, String> {
    use crate::net::RespExt;
    let resp = crate::net::get_server(agent, &origin.root, &origin.page_url())
        .map_err(|e| e.to_string())?;
    let declared = resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| n > MAX_PAGE_BYTES) {
        return Err("The server's mods page is over 10 MB, so Silo stopped reading it.".into());
    }
    let html = resp
        .into_string()
        .map_err(|e| format!("couldn't read the server's mods page: {e}"))?;
    parse_mods_page(&html)
}

/// Download the server's `file_name` (`mods/<file_name>`) into the claim's part file.
///
/// The server must send `Content-Length` (it always does; a zip without one is refused). The
/// zip is capped at `update::MAX_BYTES`, must start with `PK` and open as a zip with a
/// `modDesc.xml` at its root, and the bytes written must equal `Content-Length`. On any failure
/// dropping the claim removes the part. `on_progress(done, total)` as in
/// `siloapi::download_to_part`.
pub fn download_to_part(
    origin: &ServerOrigin,
    file_name: &str,
    claim: &crate::PartClaim,
    on_progress: &dyn Fn(u64, Option<u64>),
) -> Result<(), String> {
    download_to_part_via(
        crate::net::server_download(),
        origin,
        file_name,
        claim,
        on_progress,
    )
}

fn download_to_part_via(
    agent: &crate::net::GuardedAgent,
    origin: &ServerOrigin,
    file_name: &str,
    claim: &crate::PartClaim,
    on_progress: &dyn Fn(u64, Option<u64>),
) -> Result<(), String> {
    use crate::net::RespExt;
    const CAP: u64 = crate::update::MAX_BYTES;
    let url = origin.zip_url(file_name)?;
    let resp = crate::net::get_server(agent, &origin.root, &url).map_err(|e| e.to_string())?;
    let expected = resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .ok_or_else(|| {
            "The server didn't say how big the file is, so Silo refused it.".to_string()
        })?;
    if expected > CAP {
        return Err("This download is over 4 GB, so Silo refused it.".to_string());
    }
    let done = crate::siloapi::stream_zip_to_part(resp, claim, CAP, on_progress)?.done;
    check_whole(done, expected)?;
    crate::siloapi::check_mod_zip(claim.path())?;
    on_progress(done, Some(expected));
    Ok(())
}

/// The bytes written are the bytes the server said it would send.
fn check_whole(done: u64, expected: u64) -> Result<(), String> {
    if done == expected {
        Ok(())
    } else {
        Err(format!(
            "The download was cut off or the wrong size ({done} of {expected} bytes), so Silo refused it."
        ))
    }
}

/// What changed between two reads of a server's mods page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerDiff {
    /// On the new page only.
    pub added: Vec<ServerMod>,
    /// On the old page only.
    pub removed: Vec<ServerMod>,
    /// On both, at another version or (same version) another size label.
    pub changed: Vec<ServerChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerChange {
    pub tech_name: String,
    pub from: ServerMod,
    pub to: ServerMod,
}

/// Compare two reads of a server's mods page, matching mods by `tech_name` without regard to
/// case. A mod is "changed" when its version differs, or when the version is the same but the
/// page's size label differs (the server's copy was re-uploaded). Each list is ordered by
/// lowercased `tech_name`, so the same two pages always give the same diff. Mods that differ
/// only in name, author, ModHub or active flag are not changes: they don't alter the files.
pub fn diff(old: &[ServerMod], new: &[ServerMod]) -> ServerDiff {
    let key = |m: &ServerMod| m.tech_name.to_lowercase();
    let old_by: HashMap<String, &ServerMod> = old.iter().map(|m| (key(m), m)).collect();
    let new_by: HashMap<String, &ServerMod> = new.iter().map(|m| (key(m), m)).collect();
    let mut keys: Vec<&String> = old_by.keys().chain(new_by.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut out = ServerDiff {
        added: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
    };
    for k in keys {
        match (old_by.get(k), new_by.get(k)) {
            (None, Some(n)) => out.added.push((*n).clone()),
            (Some(o), None) => out.removed.push((*o).clone()),
            (Some(o), Some(n)) if o.version != n.version || o.size_label != n.size_label => {
                out.changed.push(ServerChange {
                    tech_name: n.tech_name.clone(),
                    from: (*o).clone(),
                    to: (*n).clone(),
                })
            }
            _ => {}
        }
    }
    out
}

/// How a server mod stands against the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalState {
    /// A local copy at the server's version.
    Present,
    /// A local copy, but at another version (or with none declared).
    Outdated,
    /// No local copy.
    Missing,
}

/// One server mod's standing against the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerModStatus {
    pub tech_name: String,
    pub status: LocalState,
    pub modhub: bool,
    /// Silo may download it: it isn't a ModHub mod, or the caller opted in to ModHub mods.
    pub downloadable: bool,
    /// The version of the local copy (the matching one when several), if it declares one.
    pub local_version: Option<String>,
}

/// Compare each server mod with the installed library, one entry per server mod, in the
/// server's order. Mods match by `tech_name` without regard to case. With several local copies
/// of a mod, `Present` wins if any is at the server's version.
pub(crate) fn local_status(
    server_mods: &[ServerMod],
    installed: &[crate::LocalMod],
    include_modhub: bool,
) -> Vec<ServerModStatus> {
    let mut by_name: HashMap<String, Vec<&crate::LocalMod>> = HashMap::new();
    for l in installed {
        by_name
            .entry(l.tech_name.to_lowercase())
            .or_default()
            .push(l);
    }
    server_mods
        .iter()
        .map(|m| {
            let copies = by_name.get(&m.tech_name.to_lowercase());
            let same = copies.and_then(|c| {
                c.iter()
                    .find(|l| l.version.as_deref() == Some(m.version.as_str()))
            });
            let (status, local_version) = match (same, copies.and_then(|c| c.first())) {
                (Some(l), _) => (LocalState::Present, l.version.clone()),
                (None, Some(l)) => (LocalState::Outdated, l.version.clone()),
                (None, None) => (LocalState::Missing, None),
            };
            ServerModStatus {
                tech_name: m.tech_name.clone(),
                status,
                modhub: m.modhub,
                downloadable: !m.modhub || include_modhub,
                local_version,
            }
        })
        .collect()
}

// ---- the server-set commands' logic ----
//
// `lib.rs` holds the thin `#[tauri::command]` wrappers. Everything here takes paths and closures
// instead of an `AppHandle`, so a test can run it against a loopback server and a temp folder.
// A server set is its active mods: the rows the commands return, the saved mods and the snapshot
// are the page's active rows; the fingerprint covers every row the page parsed to.

/// Fetches and parses a server's mods page (`fetch_page` in production).
pub(crate) type FetchPage<'a> = &'a dyn Fn(&ServerOrigin) -> Result<Vec<ServerMod>, String>;

/// Downloads one of the server's zips into a claimed part (`download_to_part` in production).
pub(crate) type DownloadZip<'a> = &'a dyn Fn(
    &ServerOrigin,
    &str,
    &crate::PartClaim,
    &dyn Fn(u64, Option<u64>),
) -> Result<(), String>;

const SERVER_LIST_CHANGED: &str =
    "The server's list changed since you previewed it. Preview it again before continuing.";
const NOT_A_SERVER_SET: &str = "That mod set isn't a server set.";

/// SHA-256 (hex) of the parsed list as JSON, in page order. The commands that change anything
/// refuse when a fresh read of the page doesn't hash to what the preview showed.
pub(crate) fn fingerprint(mods: &[ServerMod]) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let json = serde_json::to_vec(mods).map_err(|e| e.to_string())?;
    Ok(Sha256::digest(&json)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Read the page and refuse it unless it hashes to `expected`.
fn fetch_checked(
    origin: &ServerOrigin,
    fetch: FetchPage,
    expected: &str,
) -> Result<Vec<ServerMod>, String> {
    let mods = fetch(origin)?;
    if fingerprint(&mods)? != expected {
        return Err(SERVER_LIST_CHANGED.into());
    }
    Ok(mods)
}

fn active_only(mods: Vec<ServerMod>) -> Vec<ServerMod> {
    mods.into_iter().filter(|m| m.active).collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A server mod with how it stands against the library (the row the UI lists).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerRow {
    #[serde(flatten)]
    pub server_mod: ServerMod,
    pub status: LocalState,
    /// Silo may download it under the `include_modhub` the row was computed with.
    pub downloadable: bool,
    pub local_version: Option<String>,
}

fn rows_for(
    mods: Vec<ServerMod>,
    installed: &[crate::LocalMod],
    include_modhub: bool,
) -> Vec<ServerRow> {
    let statuses = local_status(&mods, installed, include_modhub);
    mods.into_iter()
        .zip(statuses)
        .map(|(server_mod, s)| ServerRow {
            server_mod,
            status: s.status,
            downloadable: s.downloadable,
            local_version: s.local_version,
        })
        .collect()
}

/// What `server_set_preview` returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerPreview {
    /// The page's canonical address, as saved with the set.
    pub url: String,
    /// `http(s)://host:port`.
    pub origin: String,
    /// A name for the new set: the server's host.
    pub default_name: String,
    pub fingerprint: String,
    /// The server's active mods, in the page's order. ModHub rows are `downloadable: false`.
    pub rows: Vec<ServerRow>,
}

pub(crate) fn preview(
    url: &str,
    installed: &[crate::LocalMod],
    fetch: FetchPage,
) -> Result<ServerPreview, String> {
    let origin = ServerOrigin::parse(url)?;
    let mods = fetch(&origin)?;
    Ok(ServerPreview {
        url: origin.page_url().to_string(),
        origin: origin.display(),
        default_name: origin.host(),
        fingerprint: fingerprint(&mods)?,
        rows: rows_for(active_only(mods), installed, false),
    })
}

/// Save the server's active mods as a new mod set linked to `url`. Returns the loadout id.
pub(crate) fn create(
    db_path: &Path,
    url: &str,
    name: &str,
    expected: &str,
    fetch: FetchPage,
) -> Result<i64, String> {
    let origin = ServerOrigin::parse(url)?;
    let mods = active_only(fetch_checked(&origin, fetch, expected)?);
    let name = match name.trim() {
        "" => origin.host(),
        n => n.to_string(),
    };
    let names: Vec<String> = mods.iter().map(|m| m.tech_name.clone()).collect();
    let mut conn = crate::db::open(db_path)?;
    crate::db::create_server_set(
        &mut conn,
        &name,
        &names,
        origin.page_url().as_str(),
        now_ms(),
        false,
        &mods,
    )
}

/// What `server_set_refresh` returns. Nothing is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerRefresh {
    /// The set's saved list against the page now.
    pub diff: ServerDiff,
    /// The server's active mods now, with the set's saved `include_modhub`.
    pub rows: Vec<ServerRow>,
    pub include_modhub: bool,
    pub fingerprint: String,
}

fn stored_set(
    conn: &rusqlite::Connection,
    loadout_id: i64,
) -> Result<(crate::db::ServerSet, ServerOrigin), String> {
    let set = crate::db::get_server_set(conn, loadout_id)?.ok_or(NOT_A_SERVER_SET)?;
    // Re-validated, never trusted as stored.
    let origin = ServerOrigin::parse(&set.info.url)?;
    Ok((set, origin))
}

pub(crate) fn refresh(
    db_path: &Path,
    loadout_id: i64,
    installed: &[crate::LocalMod],
    fetch: FetchPage,
) -> Result<ServerRefresh, String> {
    let conn = crate::db::open(db_path)?;
    let (set, origin) = stored_set(&conn, loadout_id)?;
    let mods = fetch(&origin)?;
    let fp = fingerprint(&mods)?;
    let active = active_only(mods);
    Ok(ServerRefresh {
        diff: diff(&set.snapshot, &active),
        rows: rows_for(active, installed, set.info.include_modhub),
        include_modhub: set.info.include_modhub,
        fingerprint: fp,
    })
}

/// Make the set the page's active mods as of the previewed read: its mods, snapshot and read
/// time change in one transaction.
pub(crate) fn apply_refresh(
    db_path: &Path,
    loadout_id: i64,
    expected: &str,
    fetch: FetchPage,
) -> Result<(), String> {
    let mut conn = crate::db::open(db_path)?;
    let (_, origin) = stored_set(&conn, loadout_id)?;
    let mods = active_only(fetch_checked(&origin, fetch, expected)?);
    let names: Vec<String> = mods.iter().map(|m| m.tech_name.clone()).collect();
    crate::db::apply_server_set_refresh(&mut conn, loadout_id, &names, now_ms(), &mods)
}

/// What `server_set_download` returns. `rows` use `ApplyRow`'s shape; `status` is
/// `installed` / `updated` / `present` / `skipped` / `failed`.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerSetReport {
    pub installed: usize,
    pub updated: usize,
    pub present: usize,
    pub skipped: usize,
    pub failed: usize,
    pub rows: Vec<crate::ApplyRow>,
}

pub(crate) struct DownloadReq<'a> {
    pub db: &'a Path,
    pub loadout_id: i64,
    pub tech_names: &'a [String],
    pub include_modhub: bool,
    pub installed: &'a [crate::LocalMod],
    pub fingerprint: &'a str,
    /// Where a mod the library doesn't have yet is placed.
    pub root: &'a Path,
}

/// What `download` needs from the app, so a test can stand in for each.
pub(crate) struct DownloadIo<'a> {
    pub fetch: FetchPage<'a>,
    pub download: DownloadZip<'a>,
    /// The library write lock; the guard is held until placing is done.
    pub lock: &'a dyn Fn() -> Result<Box<dyn std::any::Any>, String>,
    /// Asked again under the lock for each new mod's destination (`install_recheck`).
    pub check_new: &'a dyn Fn(&Path) -> Result<(), String>,
    /// For a file about to be replaced: refuses anything but a mod zip in the library, and gives
    /// the current layout (`update_recheck`). Asked before the download and again under the lock.
    pub check_swap: &'a dyn Fn(&Path) -> Result<crate::organize::Layout, String>,
    pub progress: &'a dyn Fn(crate::ApplyProgress),
}

/// A finished replacement download waiting for the library lock.
struct PendingSwap {
    row: usize,
    part: crate::PartClaim,
    dest: PathBuf,
}

fn skipped_row(tech_name: &str, filename: Option<&str>, detail: &str) -> crate::ApplyRow {
    crate::ApplyRow {
        tech_name: tech_name.to_string(),
        filename: filename.map(str::to_string),
        status: "skipped".into(),
        verdict: None,
        detail: Some(detail.into()),
    }
}

/// Download the requested mods of a server set: a missing one is placed (never over a file), an
/// outdated one replaces the installed copy through `update::swap` (the old file goes to
/// `backups/`). Two phases as in `collection_apply`: each download into its own part without the
/// library lock, then placing under it.
///
/// Only a tech_name that is on the fetched page, active there and downloadable under
/// `include_modhub` is downloaded; any other gets a `skipped` row and no request is made for it.
pub(crate) fn download(req: &DownloadReq, io: &DownloadIo) -> Result<ServerSetReport, String> {
    let conn = crate::db::open(req.db)?;
    let (_, origin) = stored_set(&conn, req.loadout_id)?;
    let mods = fetch_checked(&origin, io.fetch, req.fingerprint)?;
    crate::db::set_server_set_include_modhub(&conn, req.loadout_id, req.include_modhub)?;
    let by_name: HashMap<&str, &ServerMod> =
        mods.iter().map(|m| (m.tech_name.as_str(), m)).collect();
    let statuses: HashMap<String, ServerModStatus> =
        local_status(&mods, req.installed, req.include_modhub)
            .into_iter()
            .map(|s| (s.tech_name.clone(), s))
            .collect();

    let mut seen = HashSet::new();
    let wanted: Vec<&String> = req.tech_names.iter().filter(|n| seen.insert(*n)).collect();
    let total = wanted.len();
    let mut rows: Vec<crate::ApplyRow> = Vec::with_capacity(total);
    let mut pending: Vec<crate::PendingPlace> = Vec::new();
    let mut swaps: Vec<PendingSwap> = Vec::new();

    for (i, name) in wanted.into_iter().enumerate() {
        (io.progress)(crate::ApplyProgress {
            done: i,
            total,
            current: name.clone(),
        });
        let (Some(m), Some(st)) = (by_name.get(name.as_str()), statuses.get(name.as_str())) else {
            rows.push(skipped_row(name, None, "Not on the server's mod list."));
            continue;
        };
        if !m.active {
            rows.push(skipped_row(name, None, "Not active on the server."));
            continue;
        }
        if !st.downloadable {
            rows.push(crate::gated_row(name));
            continue;
        }
        match st.status {
            LocalState::Present => rows.push(crate::present_row(name, &m.file_name)),
            LocalState::Missing => queue_new(req, io, &origin, m, &mut rows, &mut pending),
            LocalState::Outdated => queue_swap(req, io, &origin, m, &mut rows, &mut swaps),
        }
    }

    // Phase 2, under the lock. Dropping a pending part (any early return) removes its file.
    if !pending.is_empty() || !swaps.is_empty() {
        let lock = (io.lock)();
        let locked = lock.as_ref().map(|_| ()).map_err(String::clone);
        crate::place_pending(&mut rows, pending, locked.clone(), |d| (io.check_new)(d));
        for s in swaps {
            let name = rows[s.row].tech_name.clone();
            rows[s.row] = match locked.clone().and_then(|()| swap_in(req.db, io, &s)) {
                Ok(detail) => crate::ApplyRow {
                    tech_name: name,
                    filename: s.dest.file_name().map(|n| n.to_string_lossy().into_owned()),
                    status: "updated".into(),
                    verdict: None,
                    detail: Some(detail),
                },
                Err(e) => crate::fail_row(&name, e),
            };
        }
        drop(lock);
    }
    (io.progress)(crate::ApplyProgress {
        done: total,
        total,
        current: String::new(),
    });

    let count = |s: &str| rows.iter().filter(|r| r.status == s).count();
    Ok(ServerSetReport {
        installed: count("installed"),
        updated: count("updated"),
        present: count("present"),
        skipped: count("skipped"),
        failed: count("failed"),
        rows,
    })
}

/// Download a mod the library lacks into a part beside where it will go.
fn queue_new(
    req: &DownloadReq,
    io: &DownloadIo,
    origin: &ServerOrigin,
    m: &ServerMod,
    rows: &mut Vec<crate::ApplyRow>,
    pending: &mut Vec<crate::PendingPlace>,
) {
    let name = &m.tech_name;
    if let Err(e) = safe_file_name(&m.file_name) {
        rows.push(crate::fail_row(name, e));
        return;
    }
    let dest = req.root.join(&m.file_name);
    if crate::path_taken(&dest) {
        rows.push(crate::present_row(name, &m.file_name));
        return;
    }
    let part = match crate::claim_part(&dest, Some(req.db)) {
        Ok(p) => p,
        Err(crate::ClaimError::Journal(e)) => {
            rows.push(crate::fail_row(name, e));
            return;
        }
        Err(crate::ClaimError::Busy(_)) => {
            rows.push(skipped_row(
                name,
                Some(&m.file_name),
                "Already downloading elsewhere in Silo.",
            ));
            return;
        }
    };
    match (io.download)(origin, &m.file_name, &part, &|_, _| {}) {
        Ok(()) => {
            pending.push(crate::PendingPlace {
                row: rows.len(),
                part,
                dest,
                // The server publishes no hash to check against.
                verdict: "unverified".into(),
            });
            rows.push(crate::ApplyRow {
                tech_name: name.clone(),
                filename: Some(m.file_name.clone()),
                status: "installed".into(),
                verdict: None,
                detail: None,
            });
        }
        Err(e) => rows.push(crate::fail_row(name, e)),
    }
}

/// Download the server's version of a mod the library has at another version, into a part
/// beside the installed file (the file the webview's installed row names).
fn queue_swap(
    req: &DownloadReq,
    io: &DownloadIo,
    origin: &ServerOrigin,
    m: &ServerMod,
    rows: &mut Vec<crate::ApplyRow>,
    swaps: &mut Vec<PendingSwap>,
) {
    let name = &m.tech_name;
    let installed = req
        .installed
        .iter()
        .find(|l| l.tech_name.eq_ignore_ascii_case(name));
    let Some(path) = installed.and_then(|l| l.path.as_deref()) else {
        rows.push(crate::fail_row(
            name,
            "Silo doesn't know where the installed copy is. Rescan and try again.".into(),
        ));
        return;
    };
    let dest = PathBuf::from(path);
    let checked = crate::paths::no_traversal(&dest)
        .and_then(|()| {
            // The new file takes the installed one's place under its own name, so the server's
            // file must be the same file name.
            let have = dest.file_name().map(|n| n.to_string_lossy().into_owned());
            match have {
                Some(h) if h.eq_ignore_ascii_case(&m.file_name) => Ok(()),
                _ => Err(format!(
                    "The installed copy isn't named {}, so Silo won't replace it with the \
                     server's file.",
                    m.file_name
                )),
            }
        })
        .and_then(|()| (io.check_swap)(&dest));
    if let Err(e) = checked {
        rows.push(crate::fail_row(name, e));
        return;
    }
    let part = match crate::claim_part_at(
        &dest,
        &crate::update::part_path(&dest),
        crate::update::PART_SUFFIX,
        Some(req.db),
    ) {
        Ok(p) => p,
        Err(crate::ClaimError::Journal(e)) => {
            rows.push(crate::fail_row(name, e));
            return;
        }
        Err(crate::ClaimError::Busy(_)) => {
            rows.push(skipped_row(
                name,
                Some(&m.file_name),
                "Already downloading elsewhere in Silo.",
            ));
            return;
        }
    };
    match (io.download)(origin, &m.file_name, &part, &|_, _| {}) {
        Ok(()) => {
            swaps.push(PendingSwap {
                row: rows.len(),
                part,
                dest,
            });
            rows.push(crate::ApplyRow {
                tech_name: name.clone(),
                filename: Some(m.file_name.clone()),
                status: "updated".into(),
                verdict: None,
                detail: None,
            });
        }
        Err(e) => rows.push(crate::fail_row(name, e)),
    }
}

/// Replace the installed file with the downloaded part, under the library lock. Returns what to
/// tell the user about where the previous version went.
fn swap_in(db_path: &Path, io: &DownloadIo, s: &PendingSwap) -> Result<String, String> {
    let layout = (io.check_swap)(&s.dest)?;
    crate::github::verify_update_identity(s.part.path(), &s.dest)?;
    let journal_conn = crate::db::open(db_path)?;
    let journal = crate::scratch::DbJournal(&journal_conn);
    let mut policy = crate::organize::LinkPolicy::new(&layout).with_journal(&journal);
    let done = crate::update::swap(&s.dest, s.part.path(), &layout.mods, &mut policy)?;
    if let Some(flat) = &done.relinked {
        if let (Ok(conn), Some(name)) = (crate::db::open(db_path), flat.file_name()) {
            let key = crate::modsroot::canonical_key(&layout.mods);
            crate::organize::note_zip_projection(
                &conn,
                &key,
                &name.to_string_lossy(),
                flat,
                &s.dest,
            );
        }
    }
    for p in &done.problems {
        log::warn!("{p}");
    }
    Ok(match (&done.backup, done.problems.first()) {
        (Some(b), None) => format!("The previous version is kept at {}.", b.display()),
        (_, Some(p)) => p.clone(),
        (None, None) => "The previous version was not moved to backups.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sm(tech: &str, version: &str, size: &str, modhub: bool) -> ServerMod {
        ServerMod {
            file_name: format!("{tech}.zip"),
            tech_name: tech.into(),
            name: tech.into(),
            version: version.into(),
            author: "A".into(),
            size_label: size.into(),
            modhub,
            active: true,
        }
    }

    fn local(tech: &str, version: Option<&str>) -> crate::LocalMod {
        crate::LocalMod {
            tech_name: tech.into(),
            version: version.map(Into::into),
            path: None,
            size: None,
            mtime_ms: None,
        }
    }

    #[test]
    fn diff_of_identical_pages_is_empty() {
        let a = vec![
            sm("FS25_A", "1.0", "1 MB", false),
            sm("FS25_B", "2.0", "2 MB", true),
        ];
        let d = diff(&a, &a);
        assert!(d.added.is_empty() && d.removed.is_empty() && d.changed.is_empty());
    }

    #[test]
    fn diff_reports_added_removed_and_version_bumps_in_a_stable_order() {
        let old = vec![
            sm("FS25_Gone", "1.0", "1 MB", false),
            sm("FS25_Bump", "1.0", "1 MB", false),
            sm("FS25_Same", "1.0", "1 MB", false),
        ];
        let new = vec![
            sm("FS25_Zeta", "1.0", "1 MB", false),
            sm("FS25_Same", "1.0", "1 MB", false),
            sm("FS25_Bump", "1.1", "1 MB", false),
            sm("FS25_Alpha", "1.0", "1 MB", false),
        ];
        let d = diff(&old, &new);
        let names = |v: &[ServerMod]| v.iter().map(|m| m.tech_name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&d.added), ["FS25_Alpha", "FS25_Zeta"]);
        assert_eq!(names(&d.removed), ["FS25_Gone"]);
        assert_eq!(d.changed.len(), 1);
        assert_eq!(d.changed[0].tech_name, "FS25_Bump");
        assert_eq!(d.changed[0].from.version, "1.0");
        assert_eq!(d.changed[0].to.version, "1.1");
    }

    #[test]
    fn diff_treats_a_new_size_at_the_same_version_as_a_change() {
        let d = diff(
            &[sm("FS25_A", "1.0", "1.00 MB", false)],
            &[sm("FS25_A", "1.0", "1.20 MB", false)],
        );
        assert_eq!(d.changed.len(), 1);
        assert_eq!(d.changed[0].from.size_label, "1.00 MB");
        assert_eq!(d.changed[0].to.size_label, "1.20 MB");
    }

    #[test]
    fn diff_ignores_flags_that_do_not_change_the_files() {
        let mut b = sm("FS25_A", "1.0", "1 MB", false);
        b.active = false;
        b.author = "Other".into();
        let d = diff(&[sm("FS25_A", "1.0", "1 MB", false)], &[b]);
        assert!(d.changed.is_empty());
    }

    #[test]
    fn diff_matches_tech_names_without_regard_to_case() {
        let d = diff(
            &[sm("FS25_Foo", "1.0", "1 MB", false)],
            &[sm("fs25_foo", "1.0", "1 MB", false)],
        );
        assert!(d.added.is_empty() && d.removed.is_empty() && d.changed.is_empty());
        let d = diff(
            &[sm("FS25_Foo", "1.0", "1 MB", false)],
            &[sm("FS25_FOO", "2.0", "1 MB", false)],
        );
        assert!(d.added.is_empty() && d.removed.is_empty());
        assert_eq!(d.changed.len(), 1);
    }

    #[test]
    fn status_is_present_outdated_or_missing() {
        let server = vec![
            sm("FS25_Have", "1.0", "1 MB", false),
            sm("FS25_Old", "2.0", "1 MB", false),
            sm("FS25_None", "1.0", "1 MB", false),
        ];
        let installed = vec![
            local("FS25_Have", Some("1.0")),
            local("FS25_Old", Some("1.5")),
            local("FS25_Other", Some("1.0")),
        ];
        let s = local_status(&server, &installed, false);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].status, LocalState::Present);
        assert_eq!(s[0].local_version.as_deref(), Some("1.0"));
        assert_eq!(s[1].status, LocalState::Outdated);
        assert_eq!(s[1].local_version.as_deref(), Some("1.5"));
        assert_eq!(s[2].status, LocalState::Missing);
        assert_eq!(s[2].local_version, None);
        assert_eq!(s[1].tech_name, "FS25_Old");
    }

    #[test]
    fn a_local_copy_with_no_version_is_outdated() {
        let s = local_status(
            &[sm("FS25_A", "1.0", "1 MB", false)],
            &[local("FS25_A", None)],
            false,
        );
        assert_eq!(s[0].status, LocalState::Outdated);
        assert_eq!(s[0].local_version, None);
    }

    #[test]
    fn status_matches_tech_names_without_regard_to_case() {
        let s = local_status(
            &[sm("FS25_Foo", "1.0", "1 MB", false)],
            &[local("fs25_FOO", Some("1.0"))],
            false,
        );
        assert_eq!(s[0].status, LocalState::Present);
    }

    #[test]
    fn present_wins_when_several_local_copies_share_a_tech_name() {
        let s = local_status(
            &[sm("FS25_A", "2.0", "1 MB", false)],
            &[local("FS25_A", Some("1.0")), local("FS25_A", Some("2.0"))],
            false,
        );
        assert_eq!(s[0].status, LocalState::Present);
        assert_eq!(s[0].local_version.as_deref(), Some("2.0"));
    }

    #[test]
    fn a_modhub_mod_is_downloadable_only_with_the_opt_in() {
        let server = vec![
            sm("FS25_Hub", "1.0", "1 MB", true),
            sm("FS25_Own", "1.0", "1 MB", false),
        ];
        let off = local_status(&server, &[], false);
        assert!(off[0].modhub && !off[0].downloadable);
        assert!(!off[1].modhub && off[1].downloadable);
        let on = local_status(&server, &[], true);
        assert!(on[0].modhub && on[0].downloadable);
        assert!(on[1].downloadable);
    }

    #[test]
    fn status_serializes_lowercase_camel_case() {
        let s = local_status(&[sm("FS25_A", "1.0", "1 MB", false)], &[], false);
        let v = serde_json::to_value(&s[0]).unwrap();
        assert_eq!(v["status"], "missing");
        assert_eq!(v["techName"], "FS25_A");
        assert_eq!(v["downloadable"], true);
        assert!(v["localVersion"].is_null());
    }

    const FIXTURE: &str = include_str!("../tests/fixtures/dedi_mods.html");
    const CANON: &str = "http://192.0.2.10:8370/mods.html?lang=en";

    #[test]
    fn normalize_accepts_bare_host_port_and_defaults_to_http() {
        assert_eq!(normalize_server_url("192.0.2.10:8370").unwrap(), CANON);
        assert_eq!(normalize_server_url("  192.0.2.10:8370  ").unwrap(), CANON);
        assert_eq!(
            normalize_server_url("Example.COM:80").unwrap(),
            "http://example.com/mods.html?lang=en"
        );
    }

    #[test]
    fn normalize_accepts_root_and_mods_page_forms() {
        for raw in [
            "http://192.0.2.10:8370",
            "http://192.0.2.10:8370/",
            "http://192.0.2.10:8370/mods.html",
            "http://192.0.2.10:8370/mods.html?lang=en",
            "192.0.2.10:8370/mods.html?foo=bar#x",
        ] {
            assert_eq!(normalize_server_url(raw).unwrap(), CANON, "{raw}");
        }
    }

    #[test]
    fn normalize_replaces_an_existing_language() {
        assert_eq!(
            normalize_server_url("http://192.0.2.10:8370/mods.html?lang=de&x=1").unwrap(),
            CANON
        );
    }

    #[test]
    fn normalize_keeps_https_and_ipv6() {
        assert_eq!(
            normalize_server_url("https://farm.example.org:8443/").unwrap(),
            "https://farm.example.org:8443/mods.html?lang=en"
        );
        assert_eq!(
            normalize_server_url("http://[2001:db8::1]:8370/").unwrap(),
            "http://[2001:db8::1]:8370/mods.html?lang=en"
        );
    }

    #[test]
    fn normalize_rejects_bad_input() {
        for raw in [
            "",
            "   ",
            "ftp://192.0.2.10:8370/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ws://192.0.2.10:8370/",
            "http://",
            "http:///mods.html",
            "http://user@192.0.2.10:8370/",
            "http://user:pw@192.0.2.10:8370/",
            "http://192.0.2.10:8370/index.html",
            "http://192.0.2.10:8370/mods/FS25_Foo.zip",
            "http://192.0.2.10:8370/mods.html/extra",
            "http://192.0.2.10:8370/MODS.HTML",
            "http://192.0.2.10:notaport/",
            "192.0.2.10:99999",
        ] {
            assert!(
                normalize_server_url(raw).is_err(),
                "{raw:?} should be rejected"
            );
        }
    }

    fn by_file<'a>(mods: &'a [ServerMod], file: &str) -> &'a ServerMod {
        mods.iter().find(|m| m.file_name == file).unwrap()
    }

    #[test]
    fn fixture_parses_every_mod_row_and_skips_header_and_totals() {
        let mods = parse_mods_page(FIXTURE).unwrap();
        let files: Vec<_> = mods.iter().map(|m| m.file_name.as_str()).collect();
        assert_eq!(
            files,
            [
                "FS25_OrchardHauler.zip",
                "FS25_BarnLightsDemo.zip",
                "FS25_QuietSiloExt.zip",
                "FS25_fieldMarkerTools.zip"
            ]
        );
    }

    #[test]
    fn fixture_modhub_row_fields() {
        let mods = parse_mods_page(FIXTURE).unwrap();
        assert_eq!(
            by_file(&mods, "FS25_OrchardHauler.zip"),
            &ServerMod {
                file_name: "FS25_OrchardHauler.zip".into(),
                tech_name: "FS25_OrchardHauler".into(),
                name: "Orchard Hauler Pack".into(),
                version: "1.0.0.0".into(),
                author: "Example Studio".into(),
                size_label: "12.50 MB".into(),
                modhub: true,
                active: true,
            }
        );
    }

    #[test]
    fn fixture_non_modhub_row_reads_full_values_from_titles_not_truncated_text() {
        let mods = parse_mods_page(FIXTURE).unwrap();
        let m = by_file(&mods, "FS25_BarnLightsDemo.zip");
        assert!(!m.modhub);
        assert!(m.active);
        assert_eq!(m.name, "Barn Lights (Demo)");
        assert_eq!(m.version, "1.2.0.1-1");
        assert_eq!(m.author, "Demo Maker, Second Maker");
        assert_eq!(m.size_label, "0.33 MB");
        assert_eq!(m.tech_name, "FS25_BarnLightsDemo");
    }

    #[test]
    fn fixture_inactive_row_is_kept_and_marked_inactive() {
        let mods = parse_mods_page(FIXTURE).unwrap();
        let m = by_file(&mods, "FS25_QuietSiloExt.zip");
        assert!(!m.active);
        assert!(m.modhub);
    }

    #[test]
    fn fixture_update_icon_does_not_leak_into_the_version() {
        let mods = parse_mods_page(FIXTURE).unwrap();
        assert_eq!(
            by_file(&mods, "FS25_fieldMarkerTools.zip").version,
            "1.5.2.0"
        );
    }

    #[test]
    fn fixture_flag_counts() {
        let mods = parse_mods_page(FIXTURE).unwrap();
        assert_eq!(mods.iter().filter(|m| m.modhub).count(), 3);
        assert_eq!(mods.iter().filter(|m| !m.modhub).count(), 1);
        assert_eq!(mods.iter().filter(|m| m.active).count(), 3);
    }

    #[test]
    fn row_whose_href_differs_from_its_filename_is_dropped() {
        let html = FIXTURE.replace(
            "href=\"mods/FS25_OrchardHauler.zip\"",
            "href=\"mods/FS25_Other.zip\"",
        );
        let mods = parse_mods_page(&html).unwrap();
        assert_eq!(mods.len(), 3);
        assert!(mods.iter().all(|m| m.file_name != "FS25_OrchardHauler.zip"));
        assert!(mods.iter().all(|m| m.file_name != "FS25_Other.zip"));
    }

    #[test]
    fn row_with_disagreeing_download_links_is_dropped() {
        // Only the first of the two links is rewritten.
        let html = FIXTURE.replacen(
            "href=\"mods/FS25_OrchardHauler.zip\"",
            "href=\"mods/FS25_Other.zip\"",
            1,
        );
        assert_eq!(parse_mods_page(&html).unwrap().len(), 3);
    }

    #[test]
    fn rows_with_unsafe_or_non_zip_links_are_dropped() {
        for bad in [
            "a:b.zip",
            "sub/x.zip",
            "..",
            "nul.zip",
            "FS25_QuietSiloExt.txt",
        ] {
            let html = FIXTURE.replace("FS25_QuietSiloExt.zip", bad);
            let mods = parse_mods_page(&html).unwrap();
            assert_eq!(mods.len(), 3, "{bad}");
            assert!(mods.iter().all(|m| m.file_name != bad), "{bad}");
        }
    }

    #[test]
    fn repeated_file_name_keeps_the_first_row_only() {
        let html = FIXTURE.replace("FS25_QuietSiloExt.zip", "FS25_OrchardHauler.zip");
        let mods = parse_mods_page(&html).unwrap();
        assert_eq!(mods.len(), 3);
        assert_eq!(
            by_file(&mods, "FS25_OrchardHauler.zip").name,
            "Orchard Hauler Pack"
        );
    }

    #[test]
    fn localized_yes_no_is_an_error_not_a_guess() {
        let html = FIXTURE.replace(">Yes<", ">Ja<");
        let err = parse_mods_page(&html).unwrap_err();
        assert!(err.contains("not Yes or No"), "{err}");
        // Page text never reaches the webview, not even inside an error.
        assert!(!err.contains("Ja"), "{err}");
    }

    #[test]
    fn page_with_no_mod_rows_is_an_error() {
        let html = "<html><head><title>Farming Simulator Dedicated Server | Mods</title></head>\
                    <body><div class=\"container-row grid-row\"></div></body></html>";
        assert!(parse_mods_page(html).is_err());
        let header_and_totals_only = FIXTURE
            .split(" <div class=\"container-row grid-row\">\n     <div class=\"container-row col col-lg-2")
            .next()
            .unwrap();
        assert!(parse_mods_page(header_and_totals_only).is_err());
    }

    #[test]
    fn page_that_is_not_a_giants_page_is_an_error() {
        assert!(parse_mods_page("").is_err());
        assert!(parse_mods_page("<html><head><title>Router</title></head></html>").is_err());
        let html = FIXTURE.replace("Farming Simulator Dedicated Server", "Some Other Server");
        let err = parse_mods_page(&html).unwrap_err();
        assert!(err.contains("GIANTS"), "{err}");
    }

    /// Against the real page, which is gitignored (GIANTS' markup, third-party mod data).
    ///
    /// The page lists 327 rows and 13 non-ModHub ones, but 3 of those are official DLC packs
    /// (`*.dlc`, no download link, Hub = No), which the row rule drops: 324 mods, 10 non-ModHub.
    #[test]
    #[ignore = "needs reference/samples/dedi_mods.html, which is gitignored"]
    fn real_page_has_324_downloadable_mods_10_non_modhub() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("reference/samples/dedi_mods.html");
        let html = std::fs::read_to_string(&path).unwrap();
        let mods = parse_mods_page(&html).unwrap();
        assert_eq!(mods.len(), 324);
        assert_eq!(mods.iter().filter(|m| !m.modhub).count(), 10);
        assert!(mods.iter().all(|m| m.active));
        assert!(mods.iter().all(|m| safe_file_name(&m.file_name).is_ok()));
        let files: HashSet<_> = mods.iter().map(|m| &m.file_name).collect();
        assert_eq!(files.len(), 324);
    }

    // ---- fetching from a server (a loopback test server; see net's server policy) ----

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// A loopback server answering one canned response per connection, in order (raw bytes, so a
    /// zip can be one). Returns each request's head, once no request comes for 2 s.
    fn serve(listener: TcpListener, answers: Vec<Vec<u8>>) -> std::thread::JoinHandle<Vec<String>> {
        std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let mut got = Vec::new();
            for answer in answers {
                let deadline = Instant::now() + Duration::from_secs(2);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((s, _)) => break s,
                        Err(_) if Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => return got,
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                got.push(String::from_utf8_lossy(&req).to_string());
                let _ = stream.write_all(&answer);
            }
            got
        })
    }

    /// `status`, extra headers (each ending `\r\n`) and `body`, with a matching Content-Length.
    fn reply(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    /// A server on a free loopback port, and the origin that names it.
    fn start(answers: Vec<Vec<u8>>) -> (ServerOrigin, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let origin = ServerOrigin::parse(&format!("127.0.0.1:{port}")).unwrap();
        (origin, serve(listener, answers))
    }

    fn agent() -> crate::net::GuardedAgent {
        crate::net::test_server_agent(None)
    }

    /// A zip with the given entries, each stored.
    fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut zw = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, body) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(body.as_bytes()).unwrap();
        }
        zw.finish().unwrap().into_inner()
    }

    fn mod_zip() -> Vec<u8> {
        zip_of(&[("modDesc.xml", "<modDesc descVersion=\"100\"/>")])
    }

    fn fresh(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("silo_dedi_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn claim_in(dir: &Path) -> crate::PartClaim {
        let dest = dir.join("FS25_Foo.zip");
        crate::claim_part_at(&dest, &dir.join("FS25_Foo.zip.part"), ".part", None).unwrap()
    }

    fn files_in(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn back_to_back_downloads_survive_a_server_that_closes_each_connection() {
        // As a GIANTS server does: no `Connection: close`, and the socket closes a moment after
        // each response, once ureq has already pooled it as open. A request on that pooled
        // connection would fail ("Peer disconnected").
        let zip = mod_zip();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\n\r\n",
            zip.len()
        );
        let answer = [head.as_bytes(), &zip].concat();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let origin = ServerOrigin::parse(&format!("127.0.0.1:{port}")).unwrap();
        let server = std::thread::spawn(move || {
            let mut served = 0;
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                stream.write_all(&answer).unwrap();
                served += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            served
        });
        let dir = fresh("closes_each");
        let agent = agent();
        for i in 0..3 {
            let dest = dir.join(format!("FS25_Foo{i}.zip"));
            let part = dir.join(format!("FS25_Foo{i}.zip.part"));
            let claim = crate::claim_part_at(&dest, &part, ".part", None).unwrap();
            download_to_part_via(&agent, &origin, "FS25_Foo.zip", &claim, &|_, _| {})
                .unwrap_or_else(|e| panic!("download {i}: {e}"));
        }
        assert_eq!(server.join().unwrap(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_origin_builds_the_page_and_zip_urls() {
        let o = ServerOrigin::parse("192.0.2.10:8370").unwrap();
        assert_eq!(o.page_url().as_str(), CANON);
        assert_eq!(o.display(), "http://192.0.2.10:8370");
        assert_eq!(
            o.zip_url("FS25_Foo.zip").unwrap().as_str(),
            "http://192.0.2.10:8370/mods/FS25_Foo.zip"
        );
        // Any form `normalize_server_url` takes gives the same origin.
        let again = ServerOrigin::parse("http://192.0.2.10:8370/mods.html?lang=de").unwrap();
        assert_eq!(o, again);
        let tls = ServerOrigin::parse("https://example.com:8443/").unwrap();
        assert_eq!(tls.display(), "https://example.com:8443");
        // Not a server address, or not a name the policy fetches.
        assert!(ServerOrigin::parse("ftp://192.0.2.10:8370/").is_err());
        assert!(ServerOrigin::parse("file:///etc/passwd").is_err());
        for bad in [
            "../x.zip",
            "a/b.zip",
            "a\\b.zip",
            "x.txt",
            "a b.zip",
            "a%2Fb.zip",
            "x.zip?y=1",
            "x.zip#y",
            ".zip",
            "",
        ] {
            assert!(o.zip_url(bad).is_err(), "should refuse {bad:?}");
        }
    }

    #[test]
    fn a_page_fetch_returns_parsed_mods_only() {
        let (origin, server) = start(vec![reply("200 OK", "", FIXTURE.as_bytes())]);
        let mods = fetch_page_via(&agent(), &origin).unwrap();
        assert_eq!(mods, parse_mods_page(FIXTURE).unwrap());
        assert!(mods.iter().any(|m| !m.modhub));
        let got = server.join().unwrap();
        assert_eq!(got.len(), 1);
        assert!(
            got[0].starts_with("GET /mods.html?lang=en HTTP/1.1\r\n"),
            "{}",
            got[0]
        );
    }

    #[test]
    fn a_page_fetch_refuses_a_redirect_a_bad_status_a_wrong_page_and_a_big_one() {
        let (origin, server) = start(vec![
            reply("302 Found", "Location: /mods.html?lang=en\r\n", b""),
            reply("404 Not Found", "", b"secret internal body"),
            // Some other service: its text is neither parsed nor echoed.
            reply(
                "200 OK",
                "",
                b"<html><title>router</title>secret-config</html>",
            ),
            // Declares more than 10 MB and sends nothing: refused on the header.
            reply_declaring("200 OK", 11 * 1024 * 1024),
        ]);
        let e = fetch_page_via(&agent(), &origin).unwrap_err();
        assert!(e.contains("redirect"), "{e}");
        let e = fetch_page_via(&agent(), &origin).unwrap_err();
        assert!(e.contains("404") && !e.contains("secret"), "{e}");
        let e = fetch_page_via(&agent(), &origin).unwrap_err();
        assert!(e.contains("isn't a GIANTS Dedicated Server"), "{e}");
        assert!(!e.contains("secret"), "{e}");
        let e = fetch_page_via(&agent(), &origin).unwrap_err();
        assert!(e.contains("over 10 MB"), "{e}");
        assert_eq!(server.join().unwrap().len(), 4);
    }

    /// A response head that declares `len` bytes of body and sends none.
    fn reply_declaring(status: &str, len: u64) -> Vec<u8> {
        format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n")
            .into_bytes()
    }

    #[test]
    fn a_zip_download_lands_in_the_part() {
        let zip = mod_zip();
        let (origin, server) = start(vec![reply("200 OK", "", &zip)]);
        let dir = fresh("ok");
        let claim = claim_in(&dir);
        let seen = std::sync::Mutex::new(Vec::new());
        let progress = |done, total| seen.lock().unwrap().push((done, total));
        download_to_part_via(&agent(), &origin, "FS25_Foo.zip", &claim, &progress).unwrap();
        assert_eq!(std::fs::read(claim.path()).unwrap(), zip);
        let seen = seen.into_inner().unwrap();
        let len = zip.len() as u64;
        assert_eq!(seen.first(), Some(&(0, Some(len))));
        assert_eq!(seen.last(), Some(&(len, Some(len))));
        let got = server.join().unwrap();
        assert!(
            got[0].starts_with("GET /mods/FS25_Foo.zip HTTP/1.1\r\n"),
            "{}",
            got[0]
        );
        // Dropping the claim without placing the part removes it, as for any download.
        drop(claim);
        assert!(files_in(&dir).is_empty());
    }

    /// Run a download of whatever `answer` is and return its error, after the claim is dropped
    /// (which is when a failed download's part goes). Asserts nothing is left in the folder.
    fn refused(answer: Vec<u8>, tag: &str) -> String {
        let (origin, server) = start(vec![answer]);
        let dir = fresh(tag);
        let claim = claim_in(&dir);
        let e = download_to_part_via(&agent(), &origin, "FS25_Foo.zip", &claim, &|_, _| {})
            .unwrap_err();
        drop(claim);
        let _ = server.join();
        assert!(files_in(&dir).is_empty(), "{tag}: {:?}", files_in(&dir));
        e
    }

    #[test]
    fn a_download_that_isnt_a_whole_mod_zip_is_refused_and_the_part_removed() {
        // Not a zip at all (an HTML page, say).
        let e = refused(reply("200 OK", "", b"<html>nope</html>"), "html");
        assert!(e.contains("not a valid .zip"), "{e}");
        // Starts with PK but is cut off.
        let e = refused(reply("200 OK", "", b"PK\x03\x04 not really"), "pk");
        assert!(e.contains("isn't a valid .zip"), "{e}");
        // A zip with no modDesc.xml at its root (it is inside a folder).
        let nested = zip_of(&[("Foo/modDesc.xml", "<modDesc/>"), ("x.txt", "x")]);
        let e = refused(reply("200 OK", "", &nested), "nested");
        assert!(e.contains("no modDesc.xml"), "{e}");
        let none = zip_of(&[("x.txt", "x")]);
        let e = refused(reply("200 OK", "", &none), "none");
        assert!(e.contains("no modDesc.xml"), "{e}");
    }

    #[test]
    fn a_download_with_a_wrong_or_missing_length_is_refused_and_the_part_removed() {
        // The server says 100000 bytes and sends a whole zip, then hangs up: short.
        let zip = mod_zip();
        let mut short = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            zip.len() + 100_000
        )
        .into_bytes();
        short.extend_from_slice(&zip);
        let e = refused(short, "short");
        // ureq itself fails a body that ends before its Content-Length ("Peer disconnected");
        // `check_whole` is the second line of defence, tested on its own below.
        assert!(!e.is_empty());
        // No Content-Length at all.
        let mut open = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        open.extend_from_slice(&zip);
        let e = refused(open, "nolen");
        assert!(e.contains("how big"), "{e}");
        // Over the cap, declared: refused before any body.
        let e = refused(
            reply_declaring("200 OK", crate::update::MAX_BYTES + 1),
            "big",
        );
        assert!(e.contains("over 4 GB"), "{e}");
    }

    #[test]
    fn the_byte_count_must_equal_the_declared_length() {
        assert!(check_whole(10, 10).is_ok());
        assert!(check_whole(9, 10).unwrap_err().contains("9 of 10"));
        assert!(check_whole(11, 10).is_err());
    }

    #[test]
    fn a_download_refuses_a_redirect_a_status_and_a_bad_name_without_a_part() {
        let (origin, server) = start(vec![
            reply("302 Found", "Location: /mods/FS25_Foo.zip\r\n", b""),
            reply("404 Not Found", "", b"secret"),
        ]);
        let dir = fresh("status");
        let claim = claim_in(&dir);
        let e = download_to_part_via(&agent(), &origin, "FS25_Foo.zip", &claim, &|_, _| {})
            .unwrap_err();
        assert!(e.contains("redirect"), "{e}");
        let e = download_to_part_via(&agent(), &origin, "FS25_Foo.zip", &claim, &|_, _| {})
            .unwrap_err();
        assert!(e.contains("404") && !e.contains("secret"), "{e}");
        // A name the policy doesn't fetch is refused before any request.
        for bad in ["../x.zip", "a/b.zip", "x.txt"] {
            assert!(download_to_part_via(&agent(), &origin, bad, &claim, &|_, _| {}).is_err());
        }
        assert_eq!(server.join().unwrap().len(), 2);
        // None of these made the part file.
        assert!(files_in(&dir).is_empty());
    }

    #[test]
    fn the_production_fetch_refuses_a_loopback_server_without_connecting() {
        // `fetch_page` / `download_to_part` use the production agents, which have no loopback
        // allowance: a server on 127.0.0.1 is refused at resolve time and never sees a request.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let origin = ServerOrigin::parse(&format!("127.0.0.1:{port}")).unwrap();
        let e = fetch_page(&origin).unwrap_err();
        assert!(e.contains("no address Silo may connect to"), "{e}");
        let dir = fresh("prod");
        let claim = claim_in(&dir);
        let e = download_to_part(&origin, "FS25_Foo.zip", &claim, &|_, _| {}).unwrap_err();
        assert!(e.contains("no address Silo may connect to"), "{e}");
        drop(claim);
        assert!(files_in(&dir).is_empty());
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            listener.accept().is_err(),
            "a production agent connected to loopback"
        );
    }

    // ---- the server-set commands' logic, against a loopback server and a temp mods folder ----

    use crate::organize::Layout;

    fn mod_zip_with(extra: &str) -> Vec<u8> {
        zip_of(&[
            ("modDesc.xml", "<modDesc descVersion=\"100\"/>"),
            ("extra.txt", extra),
        ])
    }

    /// A mods folder with an installed `FS25_Old.zip` (v1.0 bytes) and a database holding a server
    /// set made from `origin`.
    struct Env {
        root: PathBuf,
        db: PathBuf,
        layout: Layout,
        id: i64,
        origin: ServerOrigin,
        old_bytes: Vec<u8>,
    }

    fn env(tag: &str, origin: &ServerOrigin) -> Env {
        let base = fresh(tag);
        let root = base.join("mods");
        std::fs::create_dir_all(&root).unwrap();
        let old_bytes = mod_zip_with("old");
        std::fs::write(root.join("FS25_Old.zip"), &old_bytes).unwrap();
        std::fs::write(root.join("FS25_Same.zip"), mod_zip_with("same")).unwrap();
        let db = base.join("silo.db");
        let mut conn = crate::db::open(&db).unwrap();
        let id = crate::db::create_server_set(
            &mut conn,
            "Server",
            &[],
            origin.page_url().as_str(),
            1,
            false,
            &[],
        )
        .unwrap();
        Env {
            layout: Layout::default_for(&root),
            root,
            db,
            id,
            origin: origin.clone(),
            old_bytes,
        }
    }

    fn page() -> Vec<ServerMod> {
        let mut inactive = sm("FS25_Inactive", "1.0", "1 MB", false);
        inactive.active = false;
        vec![
            sm("FS25_New", "1.0", "1 MB", false),
            sm("FS25_Old", "2.0", "1 MB", false),
            sm("FS25_Same", "1.0", "1 MB", false),
            sm("FS25_Hub", "1.0", "1 MB", true),
            inactive,
        ]
    }

    fn installed_in(env: &Env) -> Vec<crate::LocalMod> {
        let at = |tech: &str, v: &str| crate::LocalMod {
            path: Some(
                env.root
                    .join(format!("{tech}.zip"))
                    .to_string_lossy()
                    .into_owned(),
            ),
            ..local(tech, Some(v))
        };
        vec![at("FS25_Old", "1.0"), at("FS25_Same", "1.0")]
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Run `download` with the real zip fetch through a loopback agent, no lock, and the real
    /// rule for what may be replaced.
    fn run_download(
        env: &Env,
        mods: &[ServerMod],
        fingerprint: &str,
        wanted: &[&str],
        include_modhub: bool,
        installed: &[crate::LocalMod],
    ) -> Result<ServerSetReport, String> {
        let fetch = |_: &ServerOrigin| Ok(mods.to_vec());
        let dl = |o: &ServerOrigin, f: &str, c: &crate::PartClaim, p: &dyn Fn(u64, Option<u64>)| {
            download_to_part_via(&agent(), o, f, c, p)
        };
        let lock = || Ok(Box::new(()) as Box<dyn std::any::Any>);
        let check_new = |_: &Path| Ok(());
        let check_swap = |d: &Path| match crate::update_target_problem(d, &env.layout) {
            Some(p) => Err(p),
            None => Ok(env.layout.clone()),
        };
        let events = std::sync::Mutex::new(Vec::new());
        let progress = |p: crate::ApplyProgress| events.lock().unwrap().push((p.done, p.total));
        let wanted = names(wanted);
        let report = download(
            &DownloadReq {
                db: &env.db,
                loadout_id: env.id,
                tech_names: &wanted,
                include_modhub,
                installed,
                fingerprint,
                root: &env.root,
            },
            &DownloadIo {
                fetch: &fetch,
                download: &dl,
                lock: &lock,
                check_new: &check_new,
                check_swap: &check_swap,
                progress: &progress,
            },
        );
        if report.is_ok() {
            let events = events.into_inner().unwrap();
            assert_eq!(events.last().map(|e| e.0), Some(events.last().unwrap().1));
        }
        report
    }

    fn row<'a>(r: &'a ServerSetReport, tech: &str) -> &'a crate::ApplyRow {
        r.rows.iter().find(|x| x.tech_name == tech).unwrap()
    }

    #[test]
    fn a_download_places_a_missing_mod_swaps_an_outdated_one_and_refuses_the_rest() {
        let new_zip = mod_zip_with("new");
        let updated_zip = mod_zip_with("updated");
        let (origin, server) = start(vec![
            reply("200 OK", "", &new_zip),
            reply("200 OK", "", &updated_zip),
        ]);
        let env = env("cmd_download", &origin);
        let mods = page();
        let fp = fingerprint(&mods).unwrap();
        let r = run_download(
            &env,
            &mods,
            &fp,
            &[
                "FS25_New",
                "FS25_Old",
                "FS25_Same",
                "FS25_Hub",
                "FS25_Nope",
                "FS25_Inactive",
                "FS25_New",
            ],
            false,
            &installed_in(&env),
        )
        .unwrap();

        // A missing mod lands in the mods folder.
        assert_eq!(row(&r, "FS25_New").status, "installed");
        assert_eq!(
            std::fs::read(env.root.join("FS25_New.zip")).unwrap(),
            new_zip
        );
        // An outdated one is replaced, and the old file is kept in backups/.
        assert_eq!(row(&r, "FS25_Old").status, "updated");
        assert_eq!(
            std::fs::read(env.root.join("FS25_Old.zip")).unwrap(),
            updated_zip
        );
        let backups: Vec<_> = std::fs::read_dir(env.root.join("backups"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read(backups[0].path()).unwrap(), env.old_bytes);
        // The current version is present; ModHub is skipped (open page) without the opt-in; a
        // name that isn't on the page or isn't active is refused. No request for any of them.
        assert_eq!(row(&r, "FS25_Same").status, "present");
        assert_eq!(row(&r, "FS25_Hub").status, "skipped");
        assert!(row(&r, "FS25_Hub")
            .detail
            .as_deref()
            .unwrap()
            .contains("direct downloads"));
        assert!(!env.root.join("FS25_Hub.zip").exists());
        assert_eq!(row(&r, "FS25_Nope").status, "skipped");
        assert_eq!(row(&r, "FS25_Inactive").status, "skipped");
        assert_eq!(r.rows.len(), 6, "a repeated name is one row");
        assert_eq!(
            (r.installed, r.updated, r.present, r.skipped, r.failed),
            (1, 1, 1, 3, 0)
        );
        let got = server.join().unwrap();
        let gets: Vec<_> = got.iter().map(|g| g.lines().next().unwrap()).collect();
        assert_eq!(
            gets,
            [
                "GET /mods/FS25_New.zip HTTP/1.1",
                "GET /mods/FS25_Old.zip HTTP/1.1"
            ]
        );
        // No part files are left anywhere, and the choice was saved.
        let mut left = files_in(&env.root);
        left.sort();
        assert_eq!(
            left,
            ["FS25_New.zip", "FS25_Old.zip", "FS25_Same.zip", "backups"]
        );
        let conn = crate::db::open(&env.db).unwrap();
        assert!(
            !crate::db::get_server_set(&conn, env.id)
                .unwrap()
                .unwrap()
                .info
                .include_modhub
        );
    }

    #[test]
    fn a_modhub_mod_downloads_only_with_the_opt_in_and_the_choice_is_saved() {
        let zip = mod_zip_with("hub");
        let (origin, server) = start(vec![reply("200 OK", "", &zip)]);
        let env = env("cmd_modhub", &origin);
        let mods = page();
        let fp = fingerprint(&mods).unwrap();
        let r = run_download(&env, &mods, &fp, &["FS25_Hub"], true, &installed_in(&env)).unwrap();
        assert_eq!(row(&r, "FS25_Hub").status, "installed");
        assert_eq!(std::fs::read(env.root.join("FS25_Hub.zip")).unwrap(), zip);
        server.join().unwrap();
        let conn = crate::db::open(&env.db).unwrap();
        assert!(
            crate::db::get_server_set(&conn, env.id)
                .unwrap()
                .unwrap()
                .info
                .include_modhub
        );
    }

    #[test]
    fn a_download_is_refused_when_the_page_changed_since_the_preview() {
        // No server: nothing may be requested.
        let origin = ServerOrigin::parse("127.0.0.1:9").unwrap();
        let env = env("cmd_fp", &origin);
        let mods = page();
        let stale = fingerprint(&mods[..2]).unwrap();
        let e = run_download(&env, &mods, &stale, &["FS25_New"], true, &[]).unwrap_err();
        assert!(e.contains("changed since you previewed"), "{e}");
        assert!(!env.root.join("FS25_New.zip").exists());
        // Refused before the choice was saved.
        let conn = crate::db::open(&env.db).unwrap();
        assert!(
            !crate::db::get_server_set(&conn, env.id)
                .unwrap()
                .unwrap()
                .info
                .include_modhub
        );
        // The same check guards create and apply-refresh.
        let fetch = |_: &ServerOrigin| Ok(mods.clone());
        let url = env.origin.page_url();
        assert!(create(&env.db, url.as_str(), "S", &stale, &fetch)
            .unwrap_err()
            .contains("changed since you previewed"));
        assert!(apply_refresh(&env.db, env.id, &stale, &fetch)
            .unwrap_err()
            .contains("changed since you previewed"));
        assert_eq!(crate::db::list_server_sets(&conn).unwrap().len(), 1);
    }

    #[test]
    fn a_replacement_needs_the_installed_file_inside_the_library() {
        let origin = ServerOrigin::parse("127.0.0.1:9").unwrap();
        let env = env("cmd_swap_refused", &origin);
        let mods = page();
        let fp = fingerprint(&mods).unwrap();
        let other = fresh("cmd_swap_outside");
        std::fs::write(other.join("FS25_Old.zip"), mod_zip_with("x")).unwrap();
        let outside = |p: Option<String>| crate::LocalMod {
            path: p,
            ..local("FS25_Old", Some("1.0"))
        };
        let wrong_name = env.root.join("FS25_Other.zip");
        std::fs::write(&wrong_name, mod_zip_with("x")).unwrap();
        // A real backup file: refused for being in backups/, not for being missing.
        std::fs::create_dir_all(env.root.join("backups")).unwrap();
        std::fs::write(env.root.join("backups/FS25_Old.zip"), mod_zip_with("b")).unwrap();
        for (label, p) in [
            ("no path", None),
            (
                "outside",
                Some(other.join("FS25_Old.zip").to_string_lossy().into_owned()),
            ),
            (
                "a backup",
                Some(
                    env.root
                        .join("backups")
                        .join("FS25_Old.zip")
                        .to_string_lossy()
                        .into_owned(),
                ),
            ),
            (
                "traversal",
                Some(format!(
                    "{}/../FS25_Old.zip",
                    env.root.join("backups").display()
                )),
            ),
            (
                "another name",
                Some(wrong_name.to_string_lossy().into_owned()),
            ),
        ] {
            // The unreachable server would fail a download; the row must fail before that.
            let r = run_download(&env, &mods, &fp, &["FS25_Old"], false, &[outside(p)]).unwrap();
            let x = row(&r, "FS25_Old");
            assert_eq!(x.status, "failed", "{label}: {x:?}");
            assert!(
                !x.detail.as_deref().unwrap().contains("connect"),
                "{label}: {x:?}"
            );
        }
        assert_eq!(
            std::fs::read(env.root.join("FS25_Old.zip")).unwrap(),
            env.old_bytes
        );
        assert_eq!(files_in(&env.root.join("backups")), ["FS25_Old.zip"]);
    }

    #[test]
    fn a_failed_download_leaves_the_installed_file_and_no_part() {
        let (origin, server) = start(vec![reply("404 Not Found", "", b"")]);
        let env = env("cmd_failed", &origin);
        let mods = page();
        let fp = fingerprint(&mods).unwrap();
        let r = run_download(&env, &mods, &fp, &["FS25_Old"], false, &installed_in(&env)).unwrap();
        assert_eq!(row(&r, "FS25_Old").status, "failed");
        assert_eq!(r.failed, 1);
        server.join().unwrap();
        assert_eq!(
            std::fs::read(env.root.join("FS25_Old.zip")).unwrap(),
            env.old_bytes
        );
        let mut left = files_in(&env.root);
        left.sort();
        assert_eq!(left, ["FS25_Old.zip", "FS25_Same.zip"]);
    }

    #[test]
    fn preview_create_refresh_and_apply_work_on_the_active_mods() {
        let origin = ServerOrigin::parse("192.0.2.10:8370").unwrap();
        let mut mods = page();
        let fetch = |_: &ServerOrigin| Ok(mods.clone());
        let installed = vec![
            local("FS25_Same", Some("1.0")),
            local("FS25_Old", Some("1.0")),
        ];

        let p = preview("192.0.2.10:8370", &installed, &fetch).unwrap();
        assert_eq!(p.url, "http://192.0.2.10:8370/mods.html?lang=en");
        assert_eq!(p.origin, "http://192.0.2.10:8370");
        assert_eq!(p.default_name, "192.0.2.10");
        assert_eq!(p.fingerprint, fingerprint(&mods).unwrap());
        let by = |t: &str| p.rows.iter().find(|r| r.server_mod.tech_name == t).unwrap();
        assert_eq!(p.rows.len(), 4, "inactive mods aren't part of the set");
        assert_eq!(by("FS25_Same").status, LocalState::Present);
        assert_eq!(by("FS25_Old").status, LocalState::Outdated);
        assert_eq!(by("FS25_New").status, LocalState::Missing);
        assert!(by("FS25_New").downloadable && !by("FS25_Hub").downloadable);
        // The row serializes flat, with the page's fields beside the status.
        let json = serde_json::to_value(by("FS25_Old")).unwrap();
        assert_eq!(json["techName"], "FS25_Old");
        assert_eq!(json["status"], "outdated");
        assert_eq!(json["localVersion"], "1.0");

        let db = fresh("cmd_create").join("silo.db");
        let id = create(&db, "192.0.2.10:8370", "  ", &p.fingerprint, &fetch).unwrap();
        let conn = crate::db::open(&db).unwrap();
        let set = crate::db::get_server_set(&conn, id).unwrap().unwrap();
        assert_eq!(set.info.url, p.url);
        assert_eq!(set.snapshot.len(), 4);
        let saved = crate::db::load_loadouts(&conn);
        assert_eq!(
            saved[0].name, "192.0.2.10",
            "an empty name falls back to the host"
        );
        assert_eq!(saved[0].mods.len(), 4);
        assert!(!saved[0].mods.contains(&"FS25_Inactive".to_string()));
        let _ = origin;

        // Nothing changed on the server: an empty diff.
        let r = refresh(&db, id, &installed, &fetch).unwrap();
        assert!(r.diff.added.is_empty() && r.diff.removed.is_empty() && r.diff.changed.is_empty());
        assert!(!r.include_modhub);

        // The server bumps one mod, drops one and adds one.
        mods[1].version = "3.0".into();
        mods.retain(|m| m.tech_name != "FS25_Same");
        mods.push(sm("FS25_Added", "1.0", "1 MB", false));
        let fetch2 = |_: &ServerOrigin| Ok(mods.clone());
        let r = refresh(&db, id, &installed, &fetch2).unwrap();
        assert_eq!(r.diff.added[0].tech_name, "FS25_Added");
        assert_eq!(r.diff.removed[0].tech_name, "FS25_Same");
        assert_eq!(r.diff.changed[0].tech_name, "FS25_Old");
        assert_eq!(r.fingerprint, fingerprint(&mods).unwrap());
        // Refresh changed nothing...
        let set = crate::db::get_server_set(&conn, id).unwrap().unwrap();
        assert_eq!(set.snapshot.len(), 4);
        assert_eq!(crate::db::load_loadouts(&conn)[0].mods.len(), 4);
        // ...applying it does, mods and snapshot together.
        apply_refresh(&db, id, &r.fingerprint, &fetch2).unwrap();
        let set = crate::db::get_server_set(&conn, id).unwrap().unwrap();
        assert!(set.snapshot.iter().any(|m| m.tech_name == "FS25_Added"));
        let now = crate::db::load_loadouts(&conn)[0].mods.clone();
        assert!(now.contains(&"FS25_Added".to_string()));
        assert!(!now.contains(&"FS25_Same".to_string()));
        // A set that isn't a server set is refused.
        let mut conn2 = crate::db::open(&db).unwrap();
        let plain = crate::db::save_loadout(&mut conn2, None, "Plain", &[]).unwrap();
        assert!(refresh(&db, plain, &installed, &fetch2).is_err());
    }
}
