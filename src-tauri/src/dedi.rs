//! Read a GIANTS Dedicated Server's mods page (`mods.html`) as a list of the server's mods.
//!
//! Pure logic, no I/O: the fetch lives elsewhere and hands this module the page text. The page
//! is HTML, not XML (`<img>` tags are never closed), so it goes through an html5ever parser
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
use std::collections::HashSet;
use url::Url;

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
        other => Err(format!(
            "the server page's {what} column says {other:?}, not Yes or No (is the page in English?)"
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(err.contains("Ja"), "{err}");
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
}
