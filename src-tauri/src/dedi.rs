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
// Its first caller is the server-set command (phase 4); until then only the tests use it.
#[allow(dead_code)]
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
}
