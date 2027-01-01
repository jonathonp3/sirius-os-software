use crate::backend::AppImage;
use glib;
use gtk4::gio;
use gtk4::prelude::*;
use serde::{Deserialize, Serialize};
use sha1::Digest as _;
use sha1::Sha1;
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use url::Url;

const APPIMAGE_EXTENSION: &str = "appimage";
const UPD_INFO_SECTION: &str = ".upd_info";

#[derive(Debug, Clone, Serialize)]
pub struct AppImageUpdate {
    pub path: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppImageSnapshot {
    pub app_path: String,
    pub snapshot_path: String,
    pub version: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StateFile {
    #[serde(default)]
    apps: HashMap<String, AppRecord>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct AppRecord {
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    available_version: Option<String>,
    #[serde(default)]
    snapshot: Option<SnapshotRecord>,
    #[serde(default)]
    saved_snapshot: Option<SnapshotRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SnapshotRecord {
    path: String,
    version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum UpdateSource {
    GitHub {
        owner: String,
        repo: String,
        release: String,
        pattern: String,
    },
    StaticZsync {
        zsync_url: String,
    },
}

impl UpdateSource {
    fn label(&self) -> &'static str {
        match self {
            Self::GitHub { .. } => "GitHub",
            Self::StaticZsync { .. } => "Static URL",
        }
    }
}

#[derive(Debug, Clone)]
struct ZsyncInfo {
    sha1: Option<String>,
    url: Option<String>,
    filename: Option<String>,
}

#[derive(Debug)]
struct UpdateCandidate {
    version: Option<String>,
    download_url: String,
    sha1: Option<String>,
    sha256: Option<String>,
    size: Option<u64>,
}

#[derive(Debug)]
struct ExtractedMetadata {
    desktop_content: String,
    name: String,
    version: Option<String>,
    update_source: Option<UpdateSource>,
    icon: Option<(String, Vec<u8>)>,
}

fn appimage_dir() -> PathBuf {
    glib::home_dir().join(".local/appimages")
}

fn applications_dir() -> PathBuf {
    glib::user_data_dir().join("applications")
}

fn castor_data_dir() -> PathBuf {
    glib::user_data_dir().join("castor")
}

fn state_path() -> PathBuf {
    castor_data_dir().join("appimage-state.json")
}

fn snapshots_dir() -> PathBuf {
    castor_data_dir().join("appimage-snapshots")
}

fn read_state() -> Result<StateFile, String> {
    let path = state_path();
    if !path.exists() {
        return Ok(StateFile::default());
    }
    let contents = fs::read_to_string(&path)
        .map_err(|error| format!("could not read AppImage state: {error}"))?;
    serde_json::from_str(&contents).map_err(|error| format!("invalid AppImage state: {error}"))
}

fn save_state(state: &StateFile) -> Result<(), String> {
    let path = state_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create AppImage state directory: {error}"))?;
    }
    let contents = serde_json::to_string_pretty(state)
        .map_err(|error| format!("could not serialize AppImage state: {error}"))?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, contents)
        .map_err(|error| format!("could not write AppImage state: {error}"))?;
    fs::rename(&temporary, &path)
        .map_err(|error| format!("could not replace AppImage state: {error}"))
}

fn canonical_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn path_key(path: &Path) -> String {
    canonical_path(path).to_string_lossy().to_string()
}

fn desktop_values(content: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    let mut in_main = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_main = trimmed == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            values
                .entry(key.trim().to_string())
                .or_insert_with(|| value.trim().to_string());
        }
    }
    values
}

fn desktop_appimage_path(values: &HashMap<String, String>) -> Option<PathBuf> {
    let path = desktop_appimage_reference(values)?;
    path.is_file().then_some(path)
}

fn desktop_appimage_reference(values: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(try_exec) = values.get("TryExec") {
        let try_exec = try_exec.trim().trim_matches('"');
        let path = PathBuf::from(try_exec);
        if is_appimage(&path) {
            return Some(path);
        }
    }
    let exec = values.get("Exec")?;
    let tokens = shell_words::split(exec).ok()?;
    tokens
        .into_iter()
        .map(PathBuf::from)
        .find(|path| is_appimage(path))
}

fn is_appimage(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(APPIMAGE_EXTENSION))
}

fn installed_desktop_entries() -> Result<Vec<(PathBuf, String)>, String> {
    let directory = applications_dir();
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!(
                "could not read desktop applications directory: {error}"
            ));
        }
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        found.push((path, content));
    }
    Ok(found)
}

pub fn read_appimages() -> Result<Vec<AppImage>, String> {
    let state = read_state()?;
    let mut apps = Vec::new();
    let mut seen = HashSet::new();

    for (_desktop_path, content) in installed_desktop_entries()? {
        let values = desktop_values(&content);
        if values.get("Hidden").is_some_and(|value| value == "true") {
            continue;
        }
        let Some(path) = desktop_appimage_path(&values) else {
            continue;
        };
        let canonical = canonical_path(&path);
        let key = canonical.to_string_lossy().to_string();
        if !seen.insert(key.clone()) {
            continue;
        }

        let name = values
            .get("X-AppImage-Name")
            .or_else(|| values.get("Name"))
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .or_else(|| {
                canonical
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| "AppImage".to_string());
        let current_version = values
            .get("X-AppImage-Version")
            .filter(|version| !version.trim().is_empty())
            .cloned();
        let record = state.apps.get(&key).cloned().unwrap_or_default();
        let rollback_available = record
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| Path::new(&snapshot.path).is_file());
        let saved_snapshot = record
            .saved_snapshot
            .as_ref()
            .filter(|snapshot| Path::new(&snapshot.path).is_file());
        let saved_snapshot_available = saved_snapshot.is_some();
        let saved_snapshot_version = saved_snapshot.and_then(|snapshot| snapshot.version.clone());
        let source = read_update_source(&canonical).ok().flatten();
        apps.push(AppImage {
            name,
            path: key,
            current_version,
            available_version: record.available_version,
            manager: source.map(|source| source.label().to_string()),
            running: is_appimage_running(&canonical),
            paused: record.paused,
            rollback_available,
            saved_snapshot_available,
            saved_snapshot_version,
        });
    }

    apps.sort_by_key(|app| app.name.to_lowercase());
    Ok(apps)
}

fn is_appimage_running(path: &Path) -> bool {
    let path = canonical_path(path);
    let needle = path.as_os_str().as_bytes();
    let proc_dir = Path::new("/proc");
    let Ok(entries) = fs::read_dir(proc_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.as_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        let process = entry.path();
        if let Ok(environ) = fs::read(process.join("environ")) {
            if environ.split(|byte| *byte == 0).any(|variable| {
                variable
                    .strip_prefix(b"APPIMAGE=")
                    .is_some_and(|value| value == needle)
            }) {
                return true;
            }
        }
        if let Ok(executable) = fs::read_link(process.join("exe")) {
            if canonical_path(&executable) == path {
                return true;
            }
        }
    }
    false
}

fn read_update_source(path: &Path) -> Result<Option<UpdateSource>, String> {
    let output = Command::new("readelf")
        .args(["--string-dump", UPD_INFO_SECTION, "--wide"])
        .arg(path)
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run readelf: {error}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let text = format!("{}\n{}", text, String::from_utf8_lossy(&output.stderr));
    Ok(parse_update_info(&text))
}

fn parse_update_info(output: &str) -> Option<UpdateSource> {
    if let Some(start) = output.find("gh-releases-zsync|") {
        let candidate = output[start..].split_whitespace().next().unwrap_or("");
        let parts: Vec<&str> = candidate.split('|').collect();
        if parts.len() == 5 {
            return Some(UpdateSource::GitHub {
                owner: parts[1].to_string(),
                repo: parts[2].to_string(),
                release: parts[3].to_string(),
                pattern: parts[4].to_string(),
            });
        }
    }
    if let Some(start) = output.find("zsync|http") {
        let candidate = output[start..].split_whitespace().next().unwrap_or("");
        let url = candidate.strip_prefix("zsync|")?;
        return Some(UpdateSource::StaticZsync {
            zsync_url: url.to_string(),
        });
    }
    None
}

fn parse_zsync_info(text: &str) -> ZsyncInfo {
    let mut info = ZsyncInfo {
        sha1: None,
        url: None,
        filename: None,
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "SHA-1" => info.sha1 = Some(value.to_ascii_lowercase()),
            "URL" => info.url = Some(value.to_string()),
            "Filename" => info.filename = Some(value.to_string()),
            _ => {}
        }
    }
    info
}

fn sha1_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path)
        .map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let mut hasher = Sha1::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("could not hash {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path)
        .map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("could not hash {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("Castor/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn http_text(url: &str) -> Result<String, String> {
    http_agent()
        .get(url)
        .call()
        .map_err(|error| format!("request failed for {url}: {error}"))?
        .into_string()
        .map_err(|error| format!("could not read response from {url}: {error}"))
}

fn http_json(url: &str) -> Result<serde_json::Value, String> {
    let text = http_text(url)?;
    serde_json::from_str(&text).map_err(|error| format!("invalid JSON from {url}: {error}"))
}

fn download_to(url: &str, destination: &Path) -> Result<(), String> {
    let response = http_agent()
        .get(url)
        .call()
        .map_err(|error| format!("download failed for {url}: {error}"))?;
    let mut reader = response.into_reader();
    let mut file = fs::File::create(destination)
        .map_err(|error| format!("could not create {}: {error}", destination.display()))?;
    std::io::copy(&mut reader, &mut file)
        .map_err(|error| format!("could not write {}: {error}", destination.display()))?;
    file.sync_all()
        .map_err(|error| format!("could not flush {}: {error}", destination.display()))
}

fn resolve_relative_url(base: &str, value: &str) -> String {
    Url::parse(base)
        .and_then(|base| base.join(value))
        .map(|url| url.to_string())
        .unwrap_or_else(|_| value.to_string())
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.as_bytes();
    let text = text.as_bytes();
    let mut table = vec![vec![false; text.len() + 1]; pattern.len() + 1];
    table[0][0] = true;
    for index in 1..=pattern.len() {
        if pattern[index - 1] == b'*' {
            table[index][0] = table[index - 1][0];
        }
    }
    for p in 1..=pattern.len() {
        for t in 1..=text.len() {
            table[p][t] = if pattern[p - 1] == b'*' {
                table[p - 1][t] || table[p][t - 1]
            } else if pattern[p - 1] == b'?' || pattern[p - 1] == text[t - 1] {
                table[p - 1][t - 1]
            } else {
                false
            };
        }
    }
    table[pattern.len()][text.len()]
}

fn github_release_data(
    owner: &str,
    repo: &str,
    release: &str,
) -> Result<Option<serde_json::Value>, String> {
    let url = if matches!(release, "latest-pre" | "latest-all") {
        format!("https://api.github.com/repos/{owner}/{repo}/releases?per_page=20")
    } else {
        format!("https://api.github.com/repos/{owner}/{repo}/releases/latest")
    };
    let data = http_json(&url)?;
    if let Some(releases) = data.as_array() {
        for release in releases {
            if release.get("draft").and_then(serde_json::Value::as_bool) == Some(true) {
                continue;
            }
            return Ok(Some(release.clone()));
        }
        return Ok(None);
    }
    Ok(Some(data))
}

fn github_asset<'a>(release: &'a serde_json::Value, name: &str) -> Option<&'a serde_json::Value> {
    release
        .get("assets")
        .and_then(serde_json::Value::as_array)?
        .iter()
        .find(|asset| asset.get("name").and_then(serde_json::Value::as_str) == Some(name))
}

fn resolve_update(path: &Path) -> Result<Option<UpdateCandidate>, String> {
    let Some(source) = read_update_source(path)? else {
        return Ok(None);
    };
    match source {
        UpdateSource::GitHub {
            owner,
            repo,
            release,
            pattern,
        } => {
            let release_data = github_release_data(&owner, &repo, &release)?
                .ok_or_else(|| "GitHub release not found".to_string())?;

            let matching_assets: Vec<&serde_json::Value> = release_data
                .get("assets")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter(|asset| {
                    asset
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|name| wildcard_match(&pattern, name))
                })
                .collect();

            let zsync_asset = matching_assets.iter().copied().find(|asset| {
                asset
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|name| name.ends_with(".zsync"))
            });

            let target_name = if let Some(zsync_asset) = zsync_asset {
                zsync_asset
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .strip_suffix(".zsync")
                    .unwrap_or("")
                    .to_string()
            } else {
                matching_assets
                    .first()
                    .and_then(|asset| asset.get("name"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            let asset = github_asset(&release_data, &target_name)
                .ok_or_else(|| format!("GitHub release has no asset for {pattern}"))?;

            let mut sha1 = None;
            if let Some(zsync_asset) = zsync_asset {
                let zsync_url = zsync_asset
                    .get("browser_download_url")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| "GitHub zsync asset has no download URL".to_string())?;
                let zsync = parse_zsync_info(&http_text(zsync_url)?);
                sha1 = zsync.sha1;
            }
            let download_url = asset
                .get("browser_download_url")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "GitHub asset has no download URL".to_string())?
                .to_string();
            let size = asset.get("size").and_then(serde_json::Value::as_u64);
            let digest = asset
                .get("digest")
                .and_then(serde_json::Value::as_str)
                .and_then(|digest| digest.strip_prefix("sha256:"))
                .map(str::to_string);
            let candidate = UpdateCandidate {
                version: github_version_label(
                    release_data
                        .get("tag_name")
                        .and_then(serde_json::Value::as_str),
                    &target_name,
                ),
                download_url,
                sha1,
                sha256: digest,
                size,
            };
            if update_available(path, &candidate)? {
                Ok(Some(candidate))
            } else {
                Ok(None)
            }
        }
        UpdateSource::StaticZsync { zsync_url } => {
            let zsync = parse_zsync_info(&http_text(&zsync_url)?);
            let download_url = zsync
                .url
                .as_deref()
                .map(|url| resolve_relative_url(&zsync_url, url))
                .unwrap_or_else(|| zsync_url.trim_end_matches(".zsync").to_string());
            let candidate = UpdateCandidate {
                version: zsync.filename,
                download_url,
                sha1: zsync.sha1,
                sha256: None,
                size: None,
            };
            if update_available(path, &candidate)? {
                Ok(Some(candidate))
            } else {
                Ok(None)
            }
        }
    }
}

fn github_version_label(release_tag: Option<&str>, asset_name: &str) -> Option<String> {
    let tag = release_tag.unwrap_or("").trim();
    if !tag.is_empty() && !matches!(tag, "latest" | "continuous" | "latest-pre" | "latest-all") {
        return Some(tag.to_string());
    }
    let name = asset_name.strip_suffix(".zsync").unwrap_or(asset_name);
    let name = name
        .strip_suffix(".AppImage")
        .or_else(|| name.strip_suffix(".appimage"))
        .unwrap_or(name);
    let version = name.rsplit(['-', '_']).next().unwrap_or(name);
    let looks_like_version = version.starts_with('v')
        || (version.starts_with(|character: char| character.is_ascii_digit())
            && version.contains('.'));
    looks_like_version.then(|| version.to_string())
}

fn update_available(path: &Path, candidate: &UpdateCandidate) -> Result<bool, String> {
    if let Some(sha1) = &candidate.sha1 {
        return Ok(sha1_file(path)? != *sha1);
    }
    if let Some(sha256) = &candidate.sha256 {
        return Ok(sha256_file(path)? != *sha256);
    }
    if let Some(size) = candidate.size {
        let current = fs::metadata(path)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?
            .len();
        return Ok(current != size);
    }
    Ok(true)
}

pub fn check_updates() -> Result<Vec<AppImageUpdate>, String> {
    let apps = read_appimages()?;
    let mut state = read_state()?;
    let mut updates = Vec::new();
    for app in apps {
        let Some(manager) = &app.manager else {
            if let Some(record) = state.apps.get_mut(&app.path) {
                record.available_version = None;
            }
            continue;
        };
        let _ = manager;
        let candidate = resolve_update(Path::new(&app.path))?;
        let record = state.apps.entry(app.path.clone()).or_default();
        if let Some(candidate) = candidate {
            record.available_version = candidate.version.clone();
            updates.push(AppImageUpdate {
                path: app.path,
                version: candidate.version,
            });
        } else {
            record.available_version = None;
        }
    }
    save_state(&state)?;
    Ok(updates)
}

fn find_desktop_file(path: &Path) -> Option<(PathBuf, String)> {
    installed_desktop_entries()
        .ok()?
        .into_iter()
        .find(|(_, content)| {
            desktop_values(content).get("X-AppImage-Name").is_some()
                && desktop_appimage_path(&desktop_values(content))
                    .is_some_and(|entry| canonical_path(&entry) == canonical_path(path))
        })
}

fn update_desktop_version(path: &Path, version: Option<&str>) -> Result<(), String> {
    let Some((desktop_path, content)) = find_desktop_file(path) else {
        return Ok(());
    };
    let values = [("X-AppImage-Version", version.unwrap_or(""))];
    let updated = rewrite_desktop(&content, &values);
    let temporary = desktop_path.with_extension("desktop.tmp");
    fs::write(&temporary, updated)
        .map_err(|error| format!("could not write desktop entry: {error}"))?;
    fs::rename(&temporary, &desktop_path)
        .map_err(|error| format!("could not replace desktop entry: {error}"))
}

fn snapshot_root(path: &Path) -> PathBuf {
    let hash = format!("{:x}", Sha1::digest(path_key(path).as_bytes()));
    snapshots_dir().join(hash)
}

fn snapshot_path(path: &Path, saved: bool) -> Result<PathBuf, String> {
    let mut directory = snapshot_root(path);
    if saved {
        directory.push("saved");
    }
    fs::create_dir_all(&directory)
        .map_err(|error| format!("could not create snapshot directory: {error}"))?;
    let filename = path
        .file_name()
        .ok_or_else(|| "AppImage path has no filename".to_string())?;
    Ok(directory.join(filename))
}

fn take_snapshot(
    path: &Path,
    version: Option<&str>,
    saved: bool,
) -> Result<SnapshotRecord, String> {
    let snapshot = snapshot_path(path, saved)?;
    fs::copy(path, &snapshot)
        .map_err(|error| format!("could not snapshot {}: {error}", path.display()))?;
    let mut permissions = fs::metadata(&snapshot)
        .map_err(|error| format!("could not read snapshot permissions: {error}"))?
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&snapshot, permissions)
        .map_err(|error| format!("could not set snapshot permissions: {error}"))?;
    Ok(SnapshotRecord {
        path: snapshot.to_string_lossy().to_string(),
        version: version.map(str::to_string),
    })
}

fn replace_file(source: &Path, destination: &Path) -> Result<(), String> {
    let parent = destination
        .parent()
        .ok_or_else(|| "AppImage path has no parent".to_string())?;
    let temporary = parent.join(format!(
        ".castor-{}-{}.tmp",
        std::process::id(),
        destination
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "appimage".to_string())
    ));
    fs::copy(source, &temporary)
        .map_err(|error| format!("could not stage {}: {error}", destination.display()))?;
    let mut permissions = fs::metadata(&temporary)
        .map_err(|error| format!("could not read staged permissions: {error}"))?
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&temporary, permissions)
        .map_err(|error| format!("could not set staged permissions: {error}"))?;
    fs::rename(&temporary, destination)
        .map_err(|error| format!("could not replace {}: {error}", destination.display()))
}

fn download_and_replace(
    path: &Path,
    candidate: &UpdateCandidate,
    manual: bool,
) -> Result<String, String> {
    if is_appimage_running(path) {
        return Err(format!("Close {} before updating it", path.display()));
    }
    let parent = path
        .parent()
        .ok_or_else(|| "AppImage path has no parent".to_string())?;
    let temporary = parent.join(format!(
        ".castor-download-{}-{}.tmp",
        std::process::id(),
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "appimage".to_string())
    ));
    download_to(&candidate.download_url, &temporary)?;
    if let Some(expected) = &candidate.sha1 {
        if sha1_file(&temporary)? != *expected {
            let _ = fs::remove_file(&temporary);
            return Err(format!("SHA-1 mismatch for {}", path.display()));
        }
    }
    if let Some(expected) = &candidate.sha256 {
        if sha256_file(&temporary)? != *expected {
            let _ = fs::remove_file(&temporary);
            return Err(format!("SHA-256 mismatch for {}", path.display()));
        }
    }
    if let Some(size) = candidate.size {
        if fs::metadata(&temporary)
            .map_err(|error| format!("could not read download: {error}"))?
            .len()
            != size
        {
            let _ = fs::remove_file(&temporary);
            return Err(format!("size mismatch for {}", path.display()));
        }
    }

    let mut state = read_state()?;
    let version = update_desktop_current_version(path);
    let snapshot = take_snapshot(path, version.as_deref(), false)?;
    let record = state.apps.entry(path_key(path)).or_default();
    record.snapshot = Some(snapshot);
    replace_file(&temporary, path)?;
    let _ = fs::remove_file(&temporary);
    let new_version = read_appimage_version(path).or_else(|| candidate.version.clone());
    update_desktop_version(path, new_version.as_deref())?;
    let record = state.apps.entry(path_key(path)).or_default();
    record.available_version = None;
    if manual {
        record.paused = false;
    }
    save_state(&state)?;
    Ok(new_version.unwrap_or_else(|| "unknown".to_string()))
}

fn update_desktop_current_version(path: &Path) -> Option<String> {
    find_desktop_file(path)
        .and_then(|(_, content)| desktop_values(&content).get("X-AppImage-Version").cloned())
        .filter(|version| !version.trim().is_empty())
}

fn read_appimage_version(path: &Path) -> Option<String> {
    let metadata = extract_metadata(path).ok()?;
    metadata.version
}

pub fn update_appimages(paths: &[String], manual: bool) -> Result<Vec<String>, String> {
    let mut updated = Vec::new();
    for path in paths {
        let path = Path::new(path);
        if !path.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        let candidate = resolve_update(path)?
            .ok_or_else(|| format!("No update available for {}", path.display()))?;
        let version = download_and_replace(path, &candidate, manual)?;
        updated.push(format!("{} {}", path.display(), version));
    }
    Ok(updated)
}

pub fn rollback_appimages(paths: &[String], pause: bool) -> Result<Vec<String>, String> {
    let mut state = read_state()?;
    let mut rolled_back = Vec::new();
    for path in paths {
        let path = Path::new(path);
        if is_appimage_running(path) {
            return Err(format!("Close {} before rolling it back", path.display()));
        }
        let record = state
            .apps
            .get(&path_key(path))
            .ok_or_else(|| format!("No rollback snapshot for {}", path.display()))?;
        let snapshot = record
            .snapshot
            .as_ref()
            .ok_or_else(|| format!("No rollback snapshot for {}", path.display()))?;
        let snapshot_path = Path::new(&snapshot.path);
        if !snapshot_path.is_file() {
            return Err(format!(
                "Rollback snapshot is missing for {}",
                path.display()
            ));
        }
        replace_file(snapshot_path, path)?;
        update_desktop_version(path, snapshot.version.as_deref())?;
        let record = state.apps.entry(path_key(path)).or_default();
        record.available_version = None;
        if pause {
            record.paused = true;
        }
        rolled_back.push(path.display().to_string());
    }
    save_state(&state)?;
    Ok(rolled_back)
}

pub fn save_snapshots(paths: &[String]) -> Result<Vec<AppImageSnapshot>, String> {
    let mut state = read_state()?;
    let mut saved = Vec::with_capacity(paths.len());
    for path in paths {
        let path = Path::new(path);
        if !path.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        let version = update_desktop_current_version(path).or_else(|| read_appimage_version(path));
        let snapshot = take_snapshot(path, version.as_deref(), true)?;
        state.apps.entry(path_key(path)).or_default().saved_snapshot = Some(snapshot.clone());
        saved.push(AppImageSnapshot {
            app_path: path_key(path),
            snapshot_path: snapshot.path,
            version: snapshot.version,
        });
    }
    save_state(&state)?;
    Ok(saved)
}

pub fn restore_saved_snapshots(paths: &[String], pause: bool) -> Result<Vec<String>, String> {
    let mut state = read_state()?;
    let mut restored = Vec::new();
    for path in paths {
        let path = Path::new(path);
        if is_appimage_running(path) {
            return Err(format!("Close {} before restoring it", path.display()));
        }
        let record = state
            .apps
            .get(&path_key(path))
            .ok_or_else(|| format!("No saved snapshot for {}", path.display()))?;
        let snapshot = record
            .saved_snapshot
            .as_ref()
            .ok_or_else(|| format!("No saved snapshot for {}", path.display()))?;
        let snapshot_path = Path::new(&snapshot.path);
        if !snapshot_path.is_file() {
            return Err(format!("Saved snapshot is missing for {}", path.display()));
        }
        replace_file(snapshot_path, path)?;
        update_desktop_version(path, snapshot.version.as_deref())?;
        let record = state.apps.entry(path_key(path)).or_default();
        record.available_version = None;
        if pause {
            record.paused = true;
        }
        restored.push(path.display().to_string());
    }
    save_state(&state)?;
    Ok(restored)
}

fn desktop_entries_for_app(path: &Path) -> Result<Vec<(PathBuf, HashMap<String, String>)>, String> {
    let canonical = canonical_path(path);
    let mut found = Vec::new();
    for (desktop_path, content) in installed_desktop_entries()? {
        let values = desktop_values(&content);
        if desktop_appimage_reference(&values)
            .is_some_and(|entry| canonical_path(&entry) == canonical)
        {
            found.push((desktop_path, values));
        }
    }
    Ok(found)
}

fn managed_icon_candidates(
    path: &Path,
    desktop_entries: &[(PathBuf, HashMap<String, String>)],
) -> Vec<PathBuf> {
    let icons_dir = appimage_dir().join(".icons");
    let canonical_icons = canonical_path(&icons_dir);
    let mut candidates = Vec::new();
    let mut add = |candidate: PathBuf| {
        if candidate.is_file()
            && canonical_path(&candidate).starts_with(&canonical_icons)
            && !candidates.contains(&candidate)
        {
            candidates.push(candidate);
        }
    };
    for (_, values) in desktop_entries {
        let Some(icon) = values.get("Icon").map(|icon| icon.trim()) else {
            continue;
        };
        if icon.is_empty() {
            continue;
        }
        let icon_path = PathBuf::from(icon);
        if icon_path.is_absolute() {
            add(icon_path);
        } else {
            add(icons_dir.join(icon));
            for extension in ["png", "svg", "jpg", "jpeg"] {
                add(icons_dir.join(format!("{icon}.{extension}")));
            }
        }
    }
    if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
        add(icons_dir.join(stem));
        for extension in ["png", "svg", "jpg", "jpeg"] {
            add(icons_dir.join(format!("{stem}.{extension}")));
        }
    }
    candidates
}

pub fn remove_appimages(paths: &[String], delete_snapshots: bool) -> Result<Vec<String>, String> {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for path in paths {
        let canonical = canonical_path(Path::new(path));
        let key = canonical.to_string_lossy().to_string();
        if seen.insert(key) {
            unique.push(canonical);
        }
    }
    for path in &unique {
        if is_appimage_running(path) {
            return Err(format!("Close {} before removing it", path.display()));
        }
    }

    let mut state = read_state()?;
    let mut removed = Vec::new();
    for path in &unique {
        let desktop_entries = desktop_entries_for_app(path)?;
        let icons = managed_icon_candidates(path, &desktop_entries);
        let key = path_key(path);
        let has_state = state.apps.contains_key(&key);
        if !is_appimage(path) || (desktop_entries.is_empty() && !has_state) {
            return Err(format!("No managed AppImage found at {}", path.display()));
        }

        if path.is_file() {
            gio::File::for_path(path)
                .trash(None::<&gio::Cancellable>)
                .map_err(|error| format!("could not move {} to Trash: {error}", path.display()))?;
        }
        for (desktop_path, _) in &desktop_entries {
            match fs::remove_file(desktop_path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!(
                        "could not remove desktop entry {}: {error}",
                        desktop_path.display()
                    ));
                }
            }
        }
        for icon in &icons {
            match fs::remove_file(icon) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!(
                        "could not remove AppImage icon {}: {error}",
                        icon.display()
                    ));
                }
            }
        }

        let has_snapshots = state
            .apps
            .get(&key)
            .is_some_and(|record| record.snapshot.is_some() || record.saved_snapshot.is_some());
        if delete_snapshots || !has_snapshots {
            let root = snapshot_root(path);
            if root.exists() {
                fs::remove_dir_all(&root).map_err(|error| {
                    format!("could not remove snapshots for {}: {error}", path.display())
                })?;
            }
            state.apps.remove(&key);
        }
        removed.push(path.display().to_string());
    }

    if !removed.is_empty() {
        let _ = Command::new("update-desktop-database")
            .arg(applications_dir())
            .arg("-q")
            .status();
    }
    save_state(&state)?;
    Ok(removed)
}

pub fn set_paused(paths: &[String], paused: bool) -> Result<(), String> {
    let mut state = read_state()?;
    for path in paths {
        let path = Path::new(path);
        if !path.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        state.apps.entry(path_key(path)).or_default().paused = paused;
    }
    save_state(&state)
}

pub fn update_all() -> Result<Vec<String>, String> {
    let apps = read_appimages()?;
    let mut updated = Vec::new();
    for app in apps {
        if app.paused || app.running {
            continue;
        }
        let path = Path::new(&app.path);
        let candidate = resolve_update(path)?;
        if let Some(candidate) = candidate {
            let version = download_and_replace(path, &candidate, false)?;
            updated.push(format!("{} {}", app.path, version));
        }
    }
    Ok(updated)
}

fn extract_metadata(path: &Path) -> Result<ExtractedMetadata, String> {
    let members = archive_paths(path)?;
    let desktop_member = members
        .iter()
        .find(|member| !member.contains('/') && member.ends_with(".desktop"))
        .ok_or_else(|| format!("{} has no root desktop entry", path.display()))?
        .clone();
    let desktop_content = extract_member(path, &desktop_member)?;
    let values = desktop_values(&desktop_content);
    let name = values
        .get("X-AppImage-Name")
        .or_else(|| values.get("Name"))
        .filter(|name| !name.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_else(|| "AppImage".to_string())
        });
    let version = values
        .get("X-AppImage-Version")
        .filter(|version| !version.trim().is_empty())
        .cloned();
    let icon = extract_icon(path, &members, values.get("Icon").map(String::as_str));
    let update_source = read_update_source(path)?;
    Ok(ExtractedMetadata {
        desktop_content,
        name,
        version,
        update_source,
        icon,
    })
}

fn extract_icon(
    path: &Path,
    members: &[String],
    icon_name: Option<&str>,
) -> Option<(String, Vec<u8>)> {
    let icon_name = icon_name?.trim();
    let icon_stem = icon_name_stem(icon_name);
    let icon_member = icon_name.trim_start_matches('/');
    let mut candidates = vec![
        format!("{icon_stem}.png"),
        format!("{icon_stem}.svg"),
        format!("{icon_stem}.xpm"),
        format!("{icon_stem}.ico"),
        format!("usr/share/icons/hicolor/scalable/apps/{icon_stem}.svg"),
        format!("usr/share/icons/hicolor/512x512/apps/{icon_stem}.png"),
        format!("usr/share/icons/hicolor/256x256/apps/{icon_stem}.png"),
        format!("usr/share/icons/hicolor/128x128/apps/{icon_stem}.png"),
        format!("usr/share/icons/hicolor/96x96/apps/{icon_stem}.png"),
    ];
    if !icon_member.is_empty() {
        candidates.push(icon_member.to_string());
    }
    for candidate in candidates {
        if !members.iter().any(|member| member == &candidate) {
            continue;
        }
        if let Ok(bytes) = extract_member_bytes(path, &candidate) {
            if let Some(extension) = icon_extension(&bytes) {
                return Some((extension.to_string(), bytes));
            }
        }
    }
    if members.iter().any(|member| member == ".DirIcon") {
        if let Ok(bytes) = extract_member_bytes(path, ".DirIcon") {
            if let Some(extension) = icon_extension(&bytes) {
                return Some((extension.to_string(), bytes));
            }
            if let Ok(target) = String::from_utf8(bytes) {
                let target = target
                    .trim()
                    .trim_start_matches("./")
                    .trim_start_matches('/');
                if !target.is_empty()
                    && target != ".DirIcon"
                    && members.iter().any(|member| member == target)
                {
                    if let Ok(bytes) = extract_member_bytes(path, target) {
                        if let Some(extension) = icon_extension(&bytes) {
                            return Some((extension.to_string(), bytes));
                        }
                    }
                }
            }
        }
    }
    None
}

fn icon_name_stem(icon_name: &str) -> &str {
    let name = icon_name.trim();
    let basename = Path::new(name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(name);
    let extension = Path::new(basename)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if matches!(
        extension.as_deref(),
        Some("png" | "svg" | "jpg" | "jpeg" | "webp" | "xpm" | "ico")
    ) {
        Path::new(basename)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(basename)
    } else {
        basename
    }
}

fn icon_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"BM") {
        Some("bmp")
    } else if bytes.starts_with(b"\x00\x00\x01\x00") {
        Some("ico")
    } else if bytes.starts_with(b"/* XPM */") {
        Some("xpm")
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        let head: String = text
            .trim_start_matches('\u{feff}')
            .trim_start()
            .chars()
            .take(4096)
            .collect();
        if head.to_ascii_lowercase().contains("<svg") {
            Some("svg")
        } else {
            None
        }
    } else {
        None
    }
}

fn archive_paths(path: &Path) -> Result<Vec<String>, String> {
    let output = Command::new("7z")
        .args(["l", "-slt"])
        .arg(path)
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run 7z: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "7z could not read {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut members = Vec::new();
    for line in text.lines() {
        if let Some(member) = line.strip_prefix("Path = ") {
            if member != path.to_string_lossy() {
                members.push(member.to_string());
            }
        }
    }
    Ok(members)
}

fn extract_member(path: &Path, member: &str) -> Result<String, String> {
    let output = Command::new("7z")
        .args(["x", "-so"])
        .arg(path)
        .arg(member)
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run 7z: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "7z could not extract {member} from {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| format!("{member} is not valid UTF-8: {error}"))
}

fn extract_member_bytes(path: &Path, member: &str) -> Result<Vec<u8>, String> {
    let output = Command::new("7z")
        .args(["x", "-so"])
        .arg(path)
        .arg(member)
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run 7z: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "7z could not extract {member} from {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn launch_arguments(exec: &str) -> Vec<String> {
    let tokens = shell_words::split(exec).unwrap_or_default();
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if token == "env"
            || (token.contains('=') && !token.starts_with('/') && !token.starts_with('-'))
        {
            index += 1;
            continue;
        }
        index += 1;
        break;
    }
    tokens[index..].to_vec()
}

fn desktop_argument_has_field_code(argument: &str) -> bool {
    let bytes = argument.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 1 < bytes.len() {
            let code = bytes[index + 1];
            if code == b'%' {
                index += 2;
                continue;
            }
            if matches!(
                code,
                b'f' | b'F'
                    | b'u'
                    | b'U'
                    | b'd'
                    | b'D'
                    | b'n'
                    | b'N'
                    | b'i'
                    | b'c'
                    | b'k'
                    | b'v'
                    | b'm'
            ) {
                return true;
            }
        }
        index += 1;
    }
    false
}

fn quote_desktop_argument(argument: &str) -> String {
    if desktop_argument_has_field_code(argument) {
        argument.to_string()
    } else {
        shell_words::quote(argument).into_owned()
    }
}

fn normalize_desktop_exec(exec: &str) -> String {
    match shell_words::split(exec) {
        Ok(tokens) => {
            let mut normalized = Vec::new();
            let mut command_started = false;
            for token in tokens {
                if !command_started {
                    if token == "env"
                        || (token.contains('=')
                            && !token.starts_with('/')
                            && !token.starts_with('-'))
                    {
                        normalized.push(token);
                        continue;
                    }
                    command_started = true;
                }
                normalized.push(quote_desktop_argument(&token));
            }
            normalized.join(" ")
        }
        Err(_) => exec.to_string(),
    }
}

fn rewrite_desktop(content: &str, updates: &[(&str, &str)]) -> String {
    let mut result = String::new();
    let mut in_main = false;
    let mut applied = HashSet::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_main {
                append_missing_desktop_values(&mut result, updates, &applied);
                in_main = false;
            }
            result.push_str(line);
            result.push('\n');
            if trimmed == "[Desktop Entry]" {
                in_main = true;
            }
            continue;
        }
        if in_main {
            if let Some((key, _)) = line.split_once('=') {
                let key = key.trim();
                if let Some((_, value)) = updates.iter().find(|(name, _)| *name == key) {
                    result.push_str(key);
                    result.push('=');
                    result.push_str(value);
                    result.push('\n');
                    applied.insert(key.to_string());
                    continue;
                }
            }
        }
        result.push_str(line);
        result.push('\n');
    }
    if in_main {
        append_missing_desktop_values(&mut result, updates, &applied);
    }
    result
}

fn append_missing_desktop_values(
    result: &mut String,
    updates: &[(&str, &str)],
    applied: &HashSet<String>,
) {
    for (key, value) in updates {
        if !applied.contains(*key) {
            result.push_str(key);
            result.push('=');
            result.push_str(value);
            result.push('\n');
        }
    }
}

fn safe_stem(name: &str) -> String {
    let mut stem = String::new();
    for character in name.trim().to_ascii_lowercase().chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
            stem.push(character);
        } else if character.is_whitespace() {
            stem.push('_');
        }
    }
    let stem = stem.trim_matches(|character| character == '_' || character == '.');
    if stem.is_empty() {
        "appimage".to_string()
    } else {
        stem.chars().take(80).collect()
    }
}

fn unique_appimage_path(directory: &Path, name: &str, version: Option<&str>) -> PathBuf {
    let base = safe_stem(name);
    let mut candidate = directory.join(format!("{base}.appimage"));
    if !candidate.exists() {
        return candidate;
    }
    if let Some(version) = version {
        let version = safe_stem(version);
        candidate = directory.join(format!("{base}_{version}.appimage"));
        if !candidate.exists() {
            return candidate;
        }
    }
    let mut index = 2;
    loop {
        candidate = directory.join(format!("{base}_{index}.appimage"));
        if !candidate.exists() {
            return candidate;
        }
        index += 1;
    }
}

pub fn repair_desktop_exec_field_codes() -> Result<usize, String> {
    let mut repaired = 0;
    for (desktop_path, content) in installed_desktop_entries()? {
        let values = desktop_values(&content);
        if values.get("Hidden").is_some_and(|value| value == "true") {
            continue;
        }
        if desktop_appimage_reference(&values).is_none() {
            continue;
        }
        let Some(exec) = values.get("Exec") else {
            continue;
        };
        let normalized = normalize_desktop_exec(exec);
        if normalized == *exec {
            continue;
        }
        let updated = rewrite_desktop(&content, &[("Exec", normalized.as_str())]);
        let temporary = desktop_path.with_extension("desktop.tmp");
        fs::write(&temporary, updated)
            .map_err(|error| format!("could not write desktop entry: {error}"))?;
        fs::rename(&temporary, &desktop_path)
            .map_err(|error| format!("could not replace desktop entry: {error}"))?;
        repaired += 1;
    }
    if repaired > 0 {
        let _ = Command::new("update-desktop-database")
            .arg(applications_dir())
            .arg("-q")
            .status();
    }
    Ok(repaired)
}

pub fn install_appimage(source: &Path) -> Result<AppImage, String> {
    if !source.is_file() {
        return Err(format!("{} is not a file", source.display()));
    }
    let metadata = extract_metadata(source)?;
    let directory = appimage_dir();
    fs::create_dir_all(&directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
    let source_canonical = canonical_path(source);
    let target = if source_canonical.parent() == Some(directory.as_path()) {
        source_canonical.clone()
    } else {
        let target = unique_appimage_path(&directory, &metadata.name, metadata.version.as_deref());
        fs::copy(&source_canonical, &target)
            .map_err(|error| format!("could not copy AppImage: {error}"))?;
        target
    };
    let mut permissions = fs::metadata(&target)
        .map_err(|error| format!("could not read AppImage permissions: {error}"))?
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&target, permissions)
        .map_err(|error| format!("could not make AppImage executable: {error}"))?;

    let stem = target
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| safe_stem(&metadata.name));
    let icon_path = if let Some((extension, bytes)) = &metadata.icon {
        let icons = directory.join(".icons");
        fs::create_dir_all(&icons)
            .map_err(|error| format!("could not create icon directory: {error}"))?;
        let icon_path = icons.join(format!("{stem}.{extension}"));
        let mut file = fs::File::create(&icon_path)
            .map_err(|error| format!("could not create icon: {error}"))?;
        file.write_all(bytes)
            .map_err(|error| format!("could not write icon: {error}"))?;
        Some(icon_path)
    } else {
        None
    };

    let exec = build_exec(&target, &metadata.desktop_content);
    let mut desktop_updates = vec![
        ("TryExec", target.to_string_lossy().to_string()),
        ("Exec", exec),
        ("X-AppImage-Name", metadata.name.clone()),
    ];
    let icon_value = icon_path
        .as_ref()
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_else(|| "application-x-executable".to_string());
    if let Some(version) = &metadata.version {
        desktop_updates.push(("X-AppImage-Version", version.clone()));
    }
    let desktop_updates_ref: Vec<(&str, &str)> = desktop_updates
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .chain(std::iter::once(("Icon", icon_value.as_str())))
        .collect();
    let desktop = rewrite_desktop(&metadata.desktop_content, &desktop_updates_ref);
    let desktop_path = applications_dir().join(format!("{stem}.desktop"));
    fs::create_dir_all(applications_dir())
        .map_err(|error| format!("could not create applications directory: {error}"))?;
    fs::write(&desktop_path, desktop)
        .map_err(|error| format!("could not write desktop entry: {error}"))?;
    let _ = Command::new("update-desktop-database")
        .arg(applications_dir())
        .arg("-q")
        .status();

    let source = metadata.update_source;
    Ok(AppImage {
        name: metadata.name,
        path: path_key(&target),
        current_version: metadata.version,
        available_version: None,
        manager: source.map(|source| source.label().to_string()),
        running: false,
        paused: false,
        rollback_available: false,
        saved_snapshot_available: false,
        saved_snapshot_version: None,
    })
}

fn build_exec(path: &Path, desktop: &str) -> String {
    let arguments = desktop_values(desktop)
        .get("Exec")
        .map(|exec| launch_arguments(exec))
        .unwrap_or_default();
    let mut command = vec![path.to_string_lossy().to_string()];
    command.extend(arguments);
    let command = command
        .iter()
        .map(|argument| quote_desktop_argument(argument))
        .collect::<Vec<_>>()
        .join(" ");
    format!("env DESKTOPINTEGRATION=1 {command}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_names_keep_dotted_non_image_suffixes() {
        assert_eq!(
            icon_name_stem("ai.storyteller.artcraft-launcher"),
            "ai.storyteller.artcraft-launcher"
        );
        assert_eq!(icon_name_stem("demo.png"), "demo");
        assert_eq!(icon_name_stem("/usr/share/icons/demo.bar.svg"), "demo.bar");
    }

    #[test]
    fn icon_extensions_reject_diricon_pointer_text() {
        assert_eq!(icon_extension(b"\x89PNG\r\n\x1a\nbytes"), Some("png"));
        assert_eq!(
            icon_extension(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
            Some("svg")
        );
        assert_eq!(
            icon_extension(b"ai.storyteller.artcraft-launcher.png"),
            None
        );
    }

    #[test]
    fn parses_github_update_info() {
        let output = "String dump of section '.upd_info':\n  [     0]  gh-releases-zsync|jonathonp3|sirius-os-harness|latest|Deneb-*.AppImage.zsync\n";
        assert_eq!(
            parse_update_info(output),
            Some(UpdateSource::GitHub {
                owner: "jonathonp3".to_string(),
                repo: "sirius-os-harness".to_string(),
                release: "latest".to_string(),
                pattern: "Deneb-*.AppImage.zsync".to_string(),
            })
        );
    }

    #[test]
    fn parses_static_zsync_update_info() {
        let output = "String dump of section '.upd_info':\n  [     0]  zsync|https://example.com/App.AppImage.zsync\n";
        assert_eq!(
            parse_update_info(output),
            Some(UpdateSource::StaticZsync {
                zsync_url: "https://example.com/App.AppImage.zsync".to_string(),
            })
        );
    }

    #[test]
    fn parses_zsync_headers() {
        let info = parse_zsync_info(
            "ZSync-MTime: 2026\nURL: https://example.com/App.AppImage\nFilename: App.AppImage\nSHA-1: ABCDEF\n",
        );
        assert_eq!(
            info.url.as_deref(),
            Some("https://example.com/App.AppImage")
        );
        assert_eq!(info.filename.as_deref(), Some("App.AppImage"));
        assert_eq!(info.sha1.as_deref(), Some("abcdef"));
    }

    #[test]
    fn extracts_launch_arguments_from_env_exec() {
        assert_eq!(
            launch_arguments("env APPIMAGE_EXTRACT_AND_RUN=1 AppRun --no-sandbox %U"),
            vec!["--no-sandbox", "%U"]
        );
        assert_eq!(
            launch_arguments("env DESKTOPINTEGRATION=1 /tmp/app.appimage --flag"),
            vec!["--flag"]
        );
    }

    #[test]
    fn rewrites_desktop_keys_without_losing_other_content() {
        let input = "[Desktop Entry]\nName=Demo\nExec=AppRun --flag %U\nIcon=demo\n\n[Desktop Action Foo]\nExec=AppRun --action\n";
        let output = rewrite_desktop(
            input,
            &[
                (
                    "Exec",
                    "env DESKTOPINTEGRATION=1 \"/tmp/demo.appimage\" --flag %U",
                ),
                ("Icon", "/tmp/demo.png"),
                ("X-AppImage-Version", "1.2.3"),
            ],
        );
        assert!(output.contains("Name=Demo"));
        assert!(output.contains("Exec=env DESKTOPINTEGRATION=1 \"/tmp/demo.appimage\" --flag %U"));
        assert!(output.contains("Icon=/tmp/demo.png"));
        assert!(output.contains("X-AppImage-Version=1.2.3"));
        assert!(output.contains("[Desktop Action Foo]"));
        assert!(output.contains("Exec=AppRun --action"));
    }

    #[test]
    fn generated_exec_keeps_field_codes_unquoted() {
        let desktop = "[Desktop Entry]\nName=Demo\nExec=AppRun --no-sandbox %U\n";
        assert_eq!(
            build_exec(Path::new("/tmp/Demo.AppImage"), desktop),
            "env DESKTOPINTEGRATION=1 /tmp/Demo.AppImage --no-sandbox %U"
        );
    }

    #[test]
    fn repairs_quoted_field_codes_in_existing_exec_lines() {
        assert_eq!(
            normalize_desktop_exec("env DESKTOPINTEGRATION=1 /tmp/Demo.AppImage '%U'"),
            "env DESKTOPINTEGRATION=1 /tmp/Demo.AppImage %U"
        );
        assert_eq!(
            normalize_desktop_exec("env DESKTOPINTEGRATION=1 /tmp/Demo.AppImage --no-sandbox '%U'"),
            "env DESKTOPINTEGRATION=1 /tmp/Demo.AppImage --no-sandbox %U"
        );
        assert_eq!(
            normalize_desktop_exec("env DESKTOPINTEGRATION=1 /tmp/Demo.AppImage %U"),
            "env DESKTOPINTEGRATION=1 /tmp/Demo.AppImage %U"
        );
    }

    #[test]
    fn wildcard_matching_handles_release_assets() {
        assert!(wildcard_match(
            "Deneb-*.AppImage.zsync",
            "Deneb-0.3.121.AppImage.zsync"
        ));
        assert!(!wildcard_match(
            "Deneb-*.AppImage.zsync",
            "Lyra-0.2.133.AppImage.zsync"
        ));
        assert!(wildcard_match("App-?.AppImage", "App-1.AppImage"));
    }

    #[test]
    fn derives_versions_from_generic_release_assets() {
        assert_eq!(
            github_version_label(Some("latest"), "Deneb-0.3.121.AppImage"),
            Some("0.3.121".to_string())
        );
        assert_eq!(
            github_version_label(Some("v0.25.0"), "PhotoCraft-0.25.0.AppImage"),
            Some("v0.25.0".to_string())
        );
        assert_eq!(
            github_version_label(
                Some("latest"),
                "linuxdeploy-plugin-appimage-x86_64.AppImage"
            ),
            None
        );
    }

    #[test]
    fn safe_stem_sanitizes_names() {
        assert_eq!(safe_stem("My App!"), "my_app");
        assert_eq!(safe_stem("  "), "appimage");
    }

    #[test]
    fn old_state_without_saved_snapshot_still_loads() {
        let state: StateFile = serde_json::from_str(
            r#"{"apps":{"/tmp/demo.appimage":{"paused":false,"available_version":null,"snapshot":null}}}"#,
        )
        .unwrap();
        let record = state.apps.get("/tmp/demo.appimage").unwrap();
        assert!(record.saved_snapshot.is_none());
    }
}
