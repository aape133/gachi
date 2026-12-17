//! A newer gachi: asked of GitHub (the project's latest release), once at startup if the
//! setting allows and whenever the settings' "about" page asks; and installed when the user
//! says so.
//!
//! Installing: the release's installer and its signature are downloaded from GitHub, the
//! signature is checked against the key built in here (`UPDATE_KEY`; the private half is
//! kept off the repository, on the PC releases are made on: scripts/sign_update.py), and
//! only then is the installer started, as an update (`/P /R /UPDATE`: a progress window and
//! nothing to answer, the new version started at the end). The app closes so that the
//! installer can replace it. A release without a signature is not installed from the app;
//! its download page is still offered.
//!
//! GitHub's API answers one internet address 60 times an hour, counting everyone and every
//! program behind that address (a school, an office, a VPN). When it refuses, the version is
//! learnt from where the project's "latest release" page sends a browser on to, which is not
//! counted.
//!
//! The requests are plain HTTPS GETs written out by hand (the app has no HTTP client, and
//! these few requests do not earn one). They carry nothing about this PC but the app's name.

use std::path::PathBuf;
use std::time::Duration;

use gachi_lang::tr;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HOST: &str = "api.github.com";
const PATH: &str = "/repos/aape133/gachi/releases/latest";
/// the page that sends on to the latest release's own (asked when the API refuses)
const PAGE_HOST: &str = "github.com";
const PAGE_PATH: &str = "/aape133/gachi/releases/latest";
/// where it sends on to, before the release's tag
const TAGS: &str = "https://github.com/aape133/gachi/releases/tag/";
/// where the release's files are: no other address in the release's description is used
const DOWNLOADS: &str = "https://github.com/aape133/gachi/releases/download/";
/// the whole exchange of a check
const TIMEOUT: Duration = Duration::from_secs(10);
/// a download that gets nothing for this long has stopped
const STALL: Duration = Duration::from_secs(30);
/// more than this is not a release description
const MAX_REPLY: usize = 512 * 1024;
/// more than this is not our installer (about 11 MB)
const MAX_INSTALLER: usize = 64 * 1024 * 1024;
/// a signature is one line
const MAX_SIGNATURE: usize = 1024;
/// a head longer than this is not an answer to us
const MAX_HEAD: usize = 64 * 1024;
/// GitHub sends a release file on from its download address to its file store
const MAX_REDIRECTS: usize = 5;

/// The public half of the key the release installers are signed with (Ed25519).
const UPDATE_KEY: &str = "1bb6df5cdfc2c64197aac131c43cecfa7e0b7ce48c0cdda00c301f7ef7481291";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Update {
    /// "0.1.1"
    pub version: String,
}

/// The latest release, as far as an update needs it.
#[derive(Debug, Clone, PartialEq)]
struct Release {
    version: String,
    /// the installer's and its signature's download addresses, if the release has both
    files: Option<(String, String)>,
}

/// The newer version, if there is one. `Ok(None)`: this is the latest (or there is no
/// release to compare with).
pub async fn check() -> Result<Option<Update>, String> {
    let rel = latest(env!("CARGO_PKG_VERSION")).await?;
    Ok(rel.map(|r| Update { version: r.version }))
}

/// The latest release, if it is newer than `current`.
async fn latest(current: &str) -> Result<Option<Release>, String> {
    latest_from(PATH, current).await
}

/// …asked of the API at `path` ([`PATH`], but for a test of what follows a refusal).
async fn latest_from(path: &str, current: &str) -> Result<Option<Release>, String> {
    let reply = ask(HOST, path, "application/vnd.github+json").await?;
    match reply.status {
        200 => Ok(newer_in(&reply.body, current)),
        // no release yet (or the repository is not public)
        404 => Ok(None),
        // refused (asked too often from this address), or GitHub's API has trouble: its
        // pages may still answer. If they do not, what the API said is what is told.
        s => from_page(current)
            .await
            .ok_or_else(|| tr!("update.couldnt_check_s", s)),
    }
}

/// The latest release as its page tells it (see [`newer_at`]). None: the page told nothing.
async fn from_page(current: &str) -> Option<Option<Release>> {
    let reply = ask(PAGE_HOST, PAGE_PATH, "text/html").await.ok()?;
    newer_at(&reply.location?, current)
}

/// One question of a check, answered within [`TIMEOUT`].
async fn ask(host: &str, path: &str, accept: &str) -> Result<Reply, String> {
    tokio::time::timeout(TIMEOUT, get(host, path, accept, MAX_REPLY, &mut |_, _| {}))
        .await
        .map_err(|_| tr!("update.no_answer"))?
}

/// An update's installer, downloaded and its signature checked: ready to run.
pub struct Ready {
    pub version: String,
    path: PathBuf,
}

impl Ready {
    /// Starts the installer as an update. The app is to close then: the installer replaces
    /// it and starts the new version.
    pub fn run(&self) -> Result<(), String> {
        std::process::Command::new(&self.path)
            .args(["/P", "/R", "/UPDATE"])
            .spawn()
            .map(|_| ())
            .map_err(|e| tr!("update.couldnt_start_s", s = e))
    }
}

/// Downloads the latest release's installer and checks its signature. `progress` hears of
/// the installer's bytes so far (and the whole, when known). Not run yet (see
/// [`Ready::run`]): whoever asked looks first whether a room was entered meanwhile.
pub async fn fetch(
    progress: &mut (dyn FnMut(usize, Option<usize>) + Send),
) -> Result<Ready, String> {
    let rel = latest(env!("CARGO_PKG_VERSION"))
        .await?
        .ok_or_else(|| tr!("update.none_newer"))?;
    let (exe_url, sig_url) = rel.files.ok_or_else(|| tr!("update.no_installer"))?;
    let file = installer_name(&rel.version);
    let sig = download(&sig_url, MAX_SIGNATURE, &mut |_, _| {}).await?;
    let exe = download(&exe_url, MAX_INSTALLER, progress).await?;
    let key = unhex(UPDATE_KEY).expect("the built-in key is hex");
    if !verify(&key, &rel.version, &file, &exe, &sig) {
        return Err(tr!("update.bad_signature"));
    }
    let dir = folder();
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join(&file);
    std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(&path, &exe))
        .map_err(|e| tr!("update.couldnt_start_s", s = e))?;
    Ok(Ready {
        version: rel.version,
        path,
    })
}

/// Where a downloaded installer is put.
fn folder() -> PathBuf {
    std::env::temp_dir().join("gachi-update")
}

/// Removes the installer an update left behind (at start: it has done its work).
pub fn tidy() {
    let _ = std::fs::remove_dir_all(folder());
}

/// "gachi_0.12.1_x64-setup.exe", the name the build gives the installer
fn installer_name(version: &str) -> String {
    format!("gachi_{version}_x64-setup.exe")
}

/// A release file: from its download address on, through GitHub's redirect to its store.
async fn download(
    url: &str,
    max: usize,
    progress: &mut (dyn FnMut(usize, Option<usize>) + Send),
) -> Result<Vec<u8>, String> {
    let mut url = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let (host, path) = https_parts(&url)
            .filter(|(h, _)| trusted_host(h))
            .ok_or_else(|| tr!("update.unexpected_answer"))?;
        let r = get(&host, &path, "application/octet-stream", max, progress).await?;
        match r.status {
            200 => return Ok(r.body),
            301 | 302 | 303 | 307 | 308 => {
                url = r.location.ok_or_else(|| tr!("update.unexpected_answer"))?
            }
            s => return Err(tr!("update.couldnt_download_s", s)),
        }
    }
    Err(tr!("update.unexpected_answer"))
}

/// "https://host/path" → (host, path); None for anything else.
fn https_parts(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, "/"),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        || path.bytes().any(|b| b <= b' ' || b == 0x7f)
    {
        return None;
    }
    Some((host.to_ascii_lowercase(), path.to_string()))
}

/// GitHub's own addresses: the download page, and the stores it sends a file on to.
fn trusted_host(host: &str) -> bool {
    host == "github.com" || host.ends_with(".githubusercontent.com")
}

/// An HTTP/1.1 reply.
#[derive(Debug, PartialEq)]
struct Reply {
    status: u16,
    /// where a redirect points (the one header acted on)
    location: Option<String>,
    body: Vec<u8>,
}

/// GET https://{host}{path}, with at most `max` bytes of body.
async fn get(
    host: &str,
    path: &str,
    accept: &str,
    max: usize,
    progress: &mut (dyn FnMut(usize, Option<usize>) + Send),
) -> Result<Reply, String> {
    let cfg = crate::signal::tls_config().ok_or_else(|| tr!("update.couldnt_read_certificates"))?;
    let tcp = tokio::net::TcpStream::connect((host, 443))
        .await
        .map_err(|e| e.to_string())?;
    let name =
        rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|e| e.to_string())?;
    let mut tls = tokio_rustls::TlsConnector::from(cfg)
        .connect(name, tcp)
        .await
        .map_err(|e| e.to_string())?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: gachi\r\nAccept: {accept}\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    let mut head: Option<Head> = None;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match tokio::time::timeout(STALL, tls.read(&mut buf)).await {
            Err(_) => return Err(tr!("update.no_answer")),
            Ok(Ok(n)) => n,
            // (servers that close without a TLS goodbye: what was read is still the reply,
            // and one cut short is caught by its length below)
            Ok(Err(_)) if !raw.is_empty() => 0,
            Ok(Err(e)) => return Err(e.to_string()),
        };
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
        if head.is_none() {
            head = parse_head(&raw);
            if head.is_none() && raw.len() > MAX_HEAD {
                return Err(tr!("update.unexpected_answer"));
            }
        }
        if let Some(h) = &head {
            let got = raw.len() - h.len;
            if got > max + MAX_HEAD {
                return Err(tr!("update.answer_too_large"));
            }
            if h.status == 200 {
                progress(got.min(max), h.length);
            }
            if !h.chunked && h.length.is_some_and(|l| got >= l) {
                break;
            }
        }
    }
    assemble(&raw, max)
}

/// The head of a reply: status, its own length (with the blank line), and the headers
/// that matter here.
#[derive(Debug, PartialEq)]
struct Head {
    status: u16,
    len: usize,
    length: Option<usize>,
    chunked: bool,
    location: Option<String>,
}

/// None until the head is all there (or if it is not HTTP).
fn parse_head(raw: &[u8]) -> Option<Head> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let text = std::str::from_utf8(&raw[..end]).ok()?;
    let mut lines = text.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let mut h = Head {
        status,
        len: end + 4,
        length: None,
        chunked: false,
        location: None,
    };
    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k.eq_ignore_ascii_case("content-length") {
            h.length = v.parse().ok();
        } else if k.eq_ignore_ascii_case("transfer-encoding") {
            h.chunked = v.to_ascii_lowercase().contains("chunked");
        } else if k.eq_ignore_ascii_case("location") {
            h.location = Some(v.to_string());
        }
    }
    Some(h)
}

/// A whole reply as read: its status, redirect and body (chunks joined; one shorter than
/// it said is an error, one longer than `max` too).
fn assemble(raw: &[u8], max: usize) -> Result<Reply, String> {
    let h = parse_head(raw).ok_or_else(|| tr!("update.unexpected_answer"))?;
    let rest = &raw[h.len..];
    let body = if h.chunked {
        dechunk(rest, max).ok_or_else(|| tr!("update.cut_short"))?
    } else if let Some(l) = h.length {
        if rest.len() < l {
            return Err(tr!("update.cut_short"));
        }
        rest[..l].to_vec()
    } else {
        rest.to_vec()
    };
    if body.len() > max {
        return Err(tr!("update.answer_too_large"));
    }
    Ok(Reply {
        status: h.status,
        location: h.location,
        body,
    })
}

/// The chunks of a body joined. None for a body cut short, for one of more than `max`
/// bytes, and for a chunk whose length is no number, or one too large to add to (it is
/// the server's word).
fn dechunk(mut b: &[u8], max: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n")?;
        let line = std::str::from_utf8(&b[..eol]).ok()?;
        let len = usize::from_str_radix(line.split(';').next()?.trim(), 16).ok()?;
        b = &b[eol + 2..];
        if len == 0 {
            return Some(out);
        }
        // (with its line end; `out` never holds more than `max`)
        let whole = len.checked_add(2)?;
        if b.len() < whole || len > max.saturating_sub(out.len()) {
            return None;
        }
        out.extend_from_slice(&b[..len]);
        b = &b[whole..];
    }
}

/// The release in `json` (GitHub's "latest release"), if it is newer than `current`.
fn newer_in(json: &[u8], current: &str) -> Option<Release> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let version = newer(&numbers(v["tag_name"].as_str()?)?, current)?;
    let file = installer_name(&version);
    let url_of = |name: &str| {
        v["assets"]
            .as_array()?
            .iter()
            .find(|a| a["name"].as_str() == Some(name))?["browser_download_url"]
            .as_str()
            .filter(|u| u.starts_with(DOWNLOADS))
            .map(str::to_string)
    };
    let files = url_of(&file).zip(url_of(&format!("{file}.sig")));
    Some(Release { version, files })
}

/// The release at `page` (where GitHub's "latest release" page sends on to), if it is newer
/// than `current`: None if that is no release's page, Some(None) if it is not newer. Its
/// files are not listed there: they are at the addresses every release of ours has them at
/// (and the installer runs only with its signature, wherever it was found).
fn newer_at(page: &str, current: &str) -> Option<Option<Release>> {
    let theirs = numbers(page.strip_prefix(TAGS)?)?;
    Some(newer(&theirs, current).map(|version| {
        let exe = format!("{DOWNLOADS}v{version}/{}", installer_name(&version));
        let sig = format!("{exe}.sig");
        Release {
            version,
            files: Some((exe, sig)),
        }
    }))
}

/// The version `theirs` ("0.1.1"), if it is newer than `current`.
fn newer(theirs: &[u32], current: &str) -> Option<String> {
    // a build made between releases ("0.7.0-dev") comes before the release of its numbers
    let (ours, pre) = match current.split_once('-') {
        Some((n, _)) => (numbers(n)?, true),
        None => (numbers(current)?, false),
    };
    if theirs < ours.as_slice() || (theirs == ours && !pre) {
        return None;
    }
    // (written out again from the numbers: the tag's own text is never shown)
    let n: Vec<String> = theirs.iter().map(|n| n.to_string()).collect();
    Some(n.join("."))
}

/// "v0.1.10" → [0, 1, 10]. None for anything that is not dotted numbers.
fn numbers(tag: &str) -> Option<Vec<u32>> {
    let t = tag.trim().trim_start_matches(['v', 'V']);
    let v: Option<Vec<u32>> = t.split('.').map(|p| p.parse().ok()).collect();
    v.filter(|v| !v.is_empty() && v.len() <= 4)
}

/// What a release installer's signature is made over (scripts/sign_update.py writes the
/// same): the version and file name too, so that a signed installer cannot be passed off
/// as another version.
fn signed_text(version: &str, file: &str, installer: &[u8]) -> String {
    let sha = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, installer);
    format!(
        "gachi update\nversion {version}\nfile {file}\nsha256 {}\n",
        hex(sha.as_ref())
    )
}

/// Is `signature` (the .sig file: the signature in hex, one line) `key`'s, over this
/// installer as this version?
fn verify(key: &[u8], version: &str, file: &str, installer: &[u8], signature: &[u8]) -> bool {
    let Some(sig) = std::str::from_utf8(signature)
        .ok()
        .and_then(|s| unhex(s.trim()))
    else {
        return false;
    };
    sig.len() == 64
        && aws_lc_rs::signature::UnparsedPublicKey::new(&aws_lc_rs::signature::ED25519, key)
            .verify(signed_text(version, file, installer).as_bytes(), &sig)
            .is_ok()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(numbers("v0.1.10") > numbers("0.1.9"));
        assert!(numbers("0.2") > numbers("0.1.9"));
        assert_eq!(numbers("v0.1.0"), numbers("0.1.0"));
        assert_eq!(numbers("nightly"), None);
        assert_eq!(numbers("1.0-beta"), None);
        assert_eq!(numbers(""), None);
    }

    #[test]
    fn only_a_newer_release_is_reported() {
        let rel = |tag: &str| {
            format!(
                r#"{{"tag_name":"{tag}","body":"- 고친 것\r\n- 새 기능\u0007","draft":false,"prerelease":false}}"#
            )
        };
        let version = |r: Option<Release>| r.map(|r| r.version);
        assert_eq!(newer_in(rel("v0.1.0").as_bytes(), "0.1.0"), None);
        assert_eq!(newer_in(rel("v0.0.9").as_bytes(), "0.1.0"), None);
        assert_eq!(
            version(newer_in(rel("v0.1.1").as_bytes(), "0.1.0")),
            Some("0.1.1".into())
        );
        assert_eq!(
            newer_in(br#"{"tag_name":"v9.0.0","prerelease":true}"#, "0.1.0"),
            None
        );
        // a build between releases: its own release is newer, the one before it is not
        assert_eq!(
            version(newer_in(rel("v0.7.0").as_bytes(), "0.7.0-dev")),
            Some("0.7.0".into())
        );
        assert_eq!(newer_in(rel("v0.6.1").as_bytes(), "0.7.0-dev"), None);
        assert_eq!(newer_in(b"<html>", "0.1.0"), None);
        assert_eq!(newer_in(br#"{"message":"Not Found"}"#, "0.1.0"), None);
    }

    #[test]
    fn the_installer_and_its_signature_are_found_on_github_only() {
        let dl = "https://github.com/aape133/gachi/releases/download/v0.12.1/";
        let rel = |assets: &str| {
            format!(
                r#"{{"tag_name":"v0.12.1","draft":false,"prerelease":false,"assets":[{assets}]}}"#
            )
        };
        let asset = |name: &str, url: &str| {
            format!(r#"{{"name":"{name}","browser_download_url":"{url}","size":1}}"#)
        };
        let exe = "gachi_0.12.1_x64-setup.exe";
        let both = rel(&[
            asset(
                "gachi_0.12.1_vst3.zip",
                &format!("{dl}gachi_0.12.1_vst3.zip"),
            ),
            asset(exe, &format!("{dl}{exe}")),
            asset(&format!("{exe}.sig"), &format!("{dl}{exe}.sig")),
        ]
        .join(","));
        assert_eq!(
            newer_in(both.as_bytes(), "0.12.0").unwrap().files,
            Some((format!("{dl}{exe}"), format!("{dl}{exe}.sig")))
        );
        // no signature: told of, not installed from the app
        let unsigned = rel(&asset(exe, &format!("{dl}{exe}")));
        let r = newer_in(unsigned.as_bytes(), "0.12.0").unwrap();
        assert_eq!((r.version.as_str(), r.files), ("0.12.1", None));
        // a file somewhere else is not taken
        let elsewhere = rel(&[
            asset(exe, &format!("https://example.com/{exe}")),
            asset(&format!("{exe}.sig"), &format!("{dl}{exe}.sig")),
        ]
        .join(","));
        assert_eq!(
            newer_in(elsewhere.as_bytes(), "0.12.0").unwrap().files,
            None
        );
    }

    #[test]
    fn the_latest_release_is_read_from_its_pages_address() {
        let tag = |t: &str| format!("https://github.com/aape133/gachi/releases/tag/{t}");
        let dl = "https://github.com/aape133/gachi/releases/download/v0.12.1/";
        let exe = "gachi_0.12.1_x64-setup.exe";
        let r = newer_at(&tag("v0.12.1"), "0.12.0").unwrap().unwrap();
        assert_eq!(r.version, "0.12.1");
        assert_eq!(
            r.files,
            Some((format!("{dl}{exe}"), format!("{dl}{exe}.sig")))
        );
        // the one running, an older one, a build between releases
        assert_eq!(newer_at(&tag("v0.12.1"), "0.12.1"), Some(None));
        assert_eq!(newer_at(&tag("v0.12.1"), "0.13.0"), Some(None));
        assert_eq!(newer_at(&tag("v0.12.1"), "0.13.0-dev"), Some(None));
        assert!(newer_at(&tag("v0.13.0"), "0.13.0-dev").unwrap().is_some());
        // no release's page: nothing was learnt (not "this is the latest")
        for page in [
            "https://github.com/aape133/gachi/releases",
            "https://github.com/login",
            "https://github.com/other/gachi/releases/tag/v9.0.0",
            "https://example.com/aape133/gachi/releases/tag/v9.0.0",
            "",
        ] {
            assert_eq!(newer_at(page, "0.12.0"), None, "{page}");
        }
        for t in ["", "nightly", "v9.0.0/../x", "v9.0.0?x=1"] {
            assert_eq!(newer_at(&tag(t), "0.12.0"), None, "{t}");
        }
    }

    #[test]
    fn replies_are_taken_apart() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(
            assemble(plain, 100),
            Ok(Reply {
                status: 200,
                location: None,
                body: b"{}".to_vec()
            })
        );
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4;x=1\r\n\":1}\r\n0\r\n\r\n";
        assert_eq!(assemble(chunked, 100).unwrap().body, b"{\"a\":1}".to_vec());
        assert_eq!(
            assemble(b"HTTP/1.1 404 Not Found\r\n\r\n", 100).map(|r| r.status),
            Ok(404)
        );
        let moved = b"HTTP/1.1 302 Found\r\nlocation: https://release-assets.githubusercontent.com/x?y=1\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(
            assemble(moved, 100).unwrap().location.as_deref(),
            Some("https://release-assets.githubusercontent.com/x?y=1")
        );
        // cut short, too large, not HTTP
        assert!(assemble(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort", 100).is_err());
        assert!(assemble(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nff\r\nshort",
            100
        )
        .is_err());
        assert!(assemble(b"HTTP/1.1 200 OK\r\n\r\n0123456789", 5).is_err());
        assert!(assemble(b"garbage", 100).is_err());
        // a chunk as long as a number holds, first or after another: an error like one cut
        // short (2 was added to it unchecked, and the bytes read so far: a panic)
        let chunks = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        for len in [
            usize::MAX,
            usize::MAX - 1,
            usize::MAX - 2,
            usize::MAX / 2 + 1,
        ] {
            let first = format!("{chunks}{len:x}\r\nx\r\n0\r\n\r\n");
            assert!(assemble(first.as_bytes(), 100).is_err(), "{len:x}");
            let later = format!("{chunks}1\r\na\r\n{len:x}\r\nx\r\n0\r\n\r\n");
            assert!(assemble(later.as_bytes(), 100).is_err(), "{len:x}");
            // (and with as much room as there is)
            assert!(assemble(later.as_bytes(), usize::MAX).is_err(), "{len:x}");
        }
        assert!(assemble(format!("{chunks}fffffffffffffffffff\r\nx").as_bytes(), 100).is_err());
        // chunks that fill the room to the byte are taken; one more is not
        let full = format!("{chunks}2\r\nab\r\n3\r\ncde\r\n0\r\n\r\n");
        assert_eq!(
            assemble(full.as_bytes(), 5).unwrap().body,
            b"abcde".to_vec()
        );
        assert!(assemble(full.as_bytes(), 4).is_err());
        // a head is not taken before it is all there
        assert_eq!(parse_head(b"HTTP/1.1 200 OK\r\nContent-Len"), None);
    }

    #[test]
    fn only_github_addresses_are_followed() {
        assert_eq!(
            https_parts("https://github.com/aape133/gachi/releases/download/v1/a.exe"),
            Some((
                "github.com".into(),
                "/aape133/gachi/releases/download/v1/a.exe".into()
            ))
        );
        assert!(trusted_host("github.com"));
        assert!(trusted_host("release-assets.githubusercontent.com"));
        assert!(trusted_host("objects.githubusercontent.com"));
        assert!(!trusted_host("githubusercontent.com.example.com"));
        assert!(!trusted_host("evilgithub.com"));
        assert_eq!(https_parts("http://github.com/a"), None);
        assert_eq!(https_parts("https://github.com:8443/a"), None);
        assert_eq!(https_parts("https://user@github.com/a"), None);
        assert_eq!(https_parts("https://github.com/a b"), None);
        assert_eq!(https_parts("https://github.com/a\r\nX: y"), None);
    }

    #[test]
    fn an_installer_runs_only_with_the_keys_signature_for_its_version() {
        use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let key = pair.public_key().as_ref().to_vec();
        let exe = b"MZ the installer".to_vec();
        let file = installer_name("0.12.1");
        let sig = |v: &str, f: &str, b: &[u8]| {
            format!(
                "{}\n",
                hex(pair.sign(signed_text(v, f, b).as_bytes()).as_ref())
            )
            .into_bytes()
        };
        let good = sig("0.12.1", &file, &exe);
        assert!(verify(&key, "0.12.1", &file, &exe, &good));
        // another file, another version's signature, a damaged or missing signature
        assert!(!verify(&key, "0.12.1", &file, b"MZ another", &good));
        let old = sig("0.11.0", &installer_name("0.11.0"), &exe);
        assert!(!verify(&key, "0.12.1", &file, &exe, &old));
        let mut bad = good.clone();
        bad[0] = if bad[0] == b'0' { b'1' } else { b'0' };
        assert!(!verify(&key, "0.12.1", &file, &exe, &bad));
        assert!(!verify(&key, "0.12.1", &file, &exe, b""));
        assert!(!verify(&key, "0.12.1", &file, &exe, b"zz"));
        // and not with another key (the built-in one is not this test's)
        let built_in = unhex(UPDATE_KEY).unwrap();
        assert_eq!(built_in.len(), 32);
        assert!(!verify(&built_in, "0.12.1", &file, &exe, &good));
    }

    #[test]
    fn the_signature_check_is_plain_ed25519() {
        // RFC 8032's test 2: what any Ed25519 signer makes (the signing script's openssl
        // too) is what the check here takes, and one changed bit is not
        let key =
            unhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c").unwrap();
        let mut sig = unhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
             085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        )
        .unwrap();
        let check = |sig: &[u8]| {
            aws_lc_rs::signature::UnparsedPublicKey::new(&aws_lc_rs::signature::ED25519, &key)
                .verify(&[0x72], sig)
                .is_ok()
        };
        assert!(check(&sig));
        sig[63] ^= 1;
        assert!(!check(&sig));
    }

    #[test]
    fn the_signed_text_is_what_the_signing_script_writes() {
        // scripts/sign_update.py builds the same lines; this is its output for "MZ"
        assert_eq!(
            signed_text("0.12.1", "gachi_0.12.1_x64-setup.exe", b"MZ"),
            "gachi update\nversion 0.12.1\nfile gachi_0.12.1_x64-setup.exe\nsha256 \
             9b8db510ef42b8ed54a3712636fda55a4f8cfcd5493e20b74ab00cd4f3979f2d\n"
        );
    }
}

#[cfg(test)]
mod live {
    /// Asks GitHub for real (run by hand: `cargo test -p gachi live -- --ignored`).
    #[tokio::test]
    #[ignore]
    async fn github_answers() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let reply = super::get(
            super::HOST,
            super::PATH,
            "application/vnd.github+json",
            super::MAX_REPLY,
            &mut |_, _| {},
        )
        .await
        .expect("reply");
        println!("status {}, {} bytes", reply.status, reply.body.len());
        assert!(reply.status == 200 || reply.status == 404);
        println!("{:?}", super::check().await);
        // (what a 0.0.1 would be told)
        println!("{:?}", super::newer_in(&reply.body, "0.0.1"));
    }

    /// When the API refuses (here: an address it answers only to those signed in), the
    /// release is found by its page, the same one with the same files as the API names
    /// (by hand, as above).
    #[tokio::test]
    #[ignore]
    async fn a_refusal_is_made_up_for_by_the_page() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let refused = super::ask(super::HOST, "/user", "application/json").await;
        assert_eq!(refused.unwrap().status, 401);
        let found = super::latest_from("/user", "0.0.1").await.unwrap().unwrap();
        println!("{found:?}");
        let current = super::latest_from("/user", &found.version).await;
        assert_eq!(current, Ok(None), "the latest is not newer than itself");
        assert_eq!(super::latest("0.0.1").await, Ok(Some(found.clone())));
        let (_, sig) = found.files.unwrap();
        let sig = super::download(&sig, super::MAX_SIGNATURE, &mut |_, _| {}).await;
        assert_eq!(sig.unwrap().trim_ascii().len(), 128);
    }

    /// Downloads a release's installer the way an update does, through GitHub's redirect
    /// (by hand: `GACHI_LIVE_DOWNLOAD=0.11.5 cargo test -p gachi live -- --ignored`).
    #[tokio::test]
    #[ignore]
    async fn a_release_installer_downloads() {
        let Ok(v) = std::env::var("GACHI_LIVE_DOWNLOAD") else {
            println!("GACHI_LIVE_DOWNLOAD not set: skipped");
            return;
        };
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let file = super::installer_name(&v);
        let url = format!("{}v{v}/{file}", super::DOWNLOADS);
        let mut seen = (0, None);
        let body = super::download(&url, super::MAX_INSTALLER, &mut |d, t| seen = (d, t))
            .await
            .expect("download");
        let sha = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &body);
        println!(
            "{file}: {} bytes, last progress {seen:?}, sha256 {}",
            body.len(),
            super::hex(sha.as_ref())
        );
        assert_eq!(&body[..2], b"MZ");
        assert_eq!(seen, (body.len(), Some(body.len())));
    }

    /// An installer signed by scripts/sign_update.py passes the app's check with the
    /// built-in key (by hand, after signing: `GACHI_SIGNED=<…_x64-setup.exe> cargo test -p
    /// gachi live -- --ignored`).
    #[test]
    #[ignore]
    fn a_signed_installer_passes() {
        let Ok(path) = std::env::var("GACHI_SIGNED") else {
            println!("GACHI_SIGNED not set: skipped");
            return;
        };
        let path = std::path::PathBuf::from(path);
        let file = path.file_name().unwrap().to_str().unwrap().to_string();
        let version = file
            .strip_prefix("gachi_")
            .and_then(|f| f.strip_suffix("_x64-setup.exe"))
            .expect("an installer's name");
        let exe = std::fs::read(&path).unwrap();
        let sig = std::fs::read(path.with_file_name(format!("{file}.sig"))).unwrap();
        let key = super::unhex(super::UPDATE_KEY).unwrap();
        assert!(super::verify(&key, version, &file, &exe, &sig));
        // and as another version, not
        assert!(!super::verify(&key, "99.0.0", &file, &exe, &sig));
        println!("{file}: the signature is the release key's");
    }
}
