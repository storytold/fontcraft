//! The documents the system lists as recently opened.
//!
//! Windows keeps a shell link for each in the Recent folder, whose format is [MS-SHLLINK]. Linux
//! desktops keep them in `recently-used.xbel` (freedesktop.org, Desktop Bookmark specification).

use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use craft::xml::{Event, Options};

/// The most bytes read of one shell link; a real one has a few thousand.
const MAX_LINK: u64 = 256 << 10;
/// The most bytes read of a list of recent files.
const MAX_LIST: u64 = 64 << 20;
/// The most links looked at in the Recent folder; Windows keeps a few hundred.
const MAX_LINKS: usize = 10_000;

/// Where the system lists the recent documents.
#[derive(Clone, Debug)]
pub(crate) enum Place {
    /// A folder of shell links.
    Links(PathBuf),
    /// A desktop bookmark file.
    Bookmarks(PathBuf),
}

/// The list as it was at the last look.
pub(crate) struct Recent {
    place: Place,
    /// Each entry with what changes as it is opened again. `None` before the first look.
    seen: Option<HashMap<String, String>>,
    /// The state of the bookmark file at the last look, so an unchanged one isn't read again.
    stamp: Option<String>,
}

impl Recent {
    pub(crate) fn new(place: Place) -> Recent {
        Recent { place, seen: None, stamp: None }
    }

    /// This system's list, `None` when it has none that can be read.
    pub(crate) fn of_this_system() -> Option<Recent> {
        let place = if cfg!(windows) {
            Place::Links(PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows\Recent"))
        } else if cfg!(target_os = "macos") {
            return None;
        } else {
            // The XDG Base Directory specification: a relative path is not valid.
            let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
            let data = data.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
            Place::Bookmarks(data.join("recently-used.xbel"))
        };
        Some(Recent::new(place))
    }

    /// The files opened since the last look. The first look only learns the list.
    pub(crate) fn opened(&mut self) -> Vec<PathBuf> {
        match self.place.clone() {
            Place::Links(folder) => {
                let now = links(&folder);
                let changed = self.changed(now);
                changed.iter().filter_map(|name| target(&folder.join(name))).collect()
            }
            Place::Bookmarks(file) => {
                let stamp = std::fs::metadata(&file).ok().map(|meta| format!("{:?} {}", meta.modified().ok(), meta.len()));
                if self.seen.is_some() && stamp == self.stamp {
                    return Vec::new();
                }
                // A list being replaced can't be read for a moment: the next look tries again.
                let list = if stamp.is_none() { Some(HashMap::new()) } else { bookmarks(&file) };
                let Some(list) = list else { return Vec::new() };
                self.stamp = stamp;
                self.changed(list).iter().filter_map(|href| file_url(href)).collect()
            }
        }
    }

    /// The entries of `now` that are new or changed, and `now` as the list from here on.
    fn changed(&mut self, now: HashMap<String, String>) -> Vec<String> {
        let before = self.seen.replace(now);
        let (Some(before), Some(now)) = (before, &self.seen) else { return Vec::new() };
        let mut changed: Vec<String> = now.iter().filter(|(name, state)| before.get(*name) != Some(state)).map(|(name, _)| name.clone()).collect();
        changed.sort_unstable();
        changed
    }
}

/// The shell links in `folder`, each with the time it was written.
fn links(folder: &Path) -> HashMap<String, String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten().take(MAX_LINKS);
    entries
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let written = entry.metadata().ok()?.modified().ok()?;
            name.to_ascii_lowercase().ends_with(".lnk").then(|| (name, format!("{written:?}")))
        })
        .collect()
}

/// The file the shell link at `path` leads to.
fn target(path: &Path) -> Option<PathBuf> {
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(MAX_LINK).read_to_end(&mut bytes).ok()?;
    let folder = path.parent()?;
    link_targets(&bytes).into_iter().map(|target| folder.join(target)).find(|target| target.is_file())
}

/// The paths a shell link may lead to, the surest first ([MS-SHLLINK] 2.1 to 2.4). A path in
/// bytes doesn't name its code page, so each likely one gives a candidate.
pub(crate) fn link_targets(bytes: &[u8]) -> Vec<String> {
    link_parts(bytes).unwrap_or_default()
}

fn link_parts(link: &[u8]) -> Option<Vec<String>> {
    const HEADER: usize = 0x4C;
    const HAS_ID_LIST: u32 = 1;
    const HAS_LINK_INFO: u32 = 1 << 1;
    const HAS_NAME: u32 = 1 << 2;
    const HAS_RELATIVE_PATH: u32 = 1 << 3;
    const IS_UNICODE: u32 = 1 << 7;
    if u32_at(link, 0)? as usize != HEADER {
        return None;
    }
    let flags = u32_at(link, 0x14)?;
    let mut at = HEADER;
    if flags & HAS_ID_LIST != 0 {
        at += 2 + u16_at(link, at)? as usize;
    }
    let mut found = Vec::new();
    let mut in_bytes = Vec::new();
    if flags & HAS_LINK_INFO != 0 {
        let len = u32_at(link, at)? as usize;
        info_paths(link.get(at..at.checked_add(len)?)?, &mut found, &mut in_bytes);
        at += len;
    }
    // The string data: a count of characters, then the characters.
    for flag in [HAS_NAME, HAS_RELATIVE_PATH] {
        if flags & flag == 0 {
            continue;
        }
        let Some(count) = u16_at(link, at).map(usize::from) else { break };
        let len = if flags & IS_UNICODE != 0 { count * 2 } else { count };
        let Some(text) = link.get(at + 2..at + 2 + len) else { break };
        at += 2 + len;
        if flag == HAS_RELATIVE_PATH && flags & IS_UNICODE != 0 {
            found.push(utf16(text));
        }
    }
    found.extend(in_bytes);
    found.retain(|path| !path.is_empty());
    Some(found)
}

/// The paths of a LinkInfo structure ([MS-SHLLINK] 2.3): a base, or a network share's name, and
/// the rest of the path.
fn info_paths(info: &[u8], found: &mut Vec<String>, in_bytes: &mut Vec<String>) {
    const WITH_UNICODE: u32 = 0x24;
    /// `LinkInfoFlags`: the path is on a volume, or on a network share.
    const ON_VOLUME: u32 = 1;
    const ON_SHARE: u32 = 1 << 1;
    /// The network link's structure without the offsets of its Unicode names.
    const SHARE_HEADER: u32 = 0x14;
    let field = |at| u32_at(info, at).unwrap_or(0) as usize;
    let flags = field(0x08) as u32;
    let unicode = field(0x04) as u32 >= WITH_UNICODE;
    let suffix = info.get(field(0x18)..).unwrap_or_default();
    let wide_suffix = if unicode { info.get(field(0x20)..).map(utf16) } else { None };
    if flags & ON_VOLUME != 0 {
        if unicode && let (Some(base), Some(rest)) = (info.get(field(0x1C)..), &wide_suffix) {
            found.push(utf16(base) + rest);
        }
        let base = info.get(field(0x10)..).unwrap_or_default();
        in_bytes.extend(decoded(&[to_nul(base), to_nul(suffix)].concat()));
    }
    if flags & ON_SHARE != 0
        && let Some(share) = info.get(field(0x14)..)
        && let Some(name) = u32_at(share, 0x08)
    {
        let join = |name: String, rest: &str| format!("{}\\{rest}", name.trim_end_matches('\\'));
        if name > SHARE_HEADER
            && let Some(wide) = u32_at(share, 0x14).and_then(|at| share.get(at as usize..))
            && let Some(rest) = &wide_suffix
        {
            found.push(join(utf16(wide), rest));
        }
        let name = share.get(name as usize..).unwrap_or_default();
        in_bytes.extend(decoded(&[to_nul(name), b"\\", to_nul(suffix)].concat()));
    }
}

/// `bytes` in each code page Windows uses for a language with an alphabet.
fn decoded(bytes: &[u8]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for page in 1250..=1258 {
        let text: String = bytes.iter().map(|&b| craft::codepage::windows_byte(page, b)).collect();
        if !found.contains(&text) {
            found.push(text);
        }
    }
    found
}

fn to_nul(bytes: &[u8]) -> &[u8] {
    bytes.split(|&b| b == 0).next().unwrap_or_default()
}

fn utf16(bytes: &[u8]) -> String {
    let units = bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair));
    String::from_utf16_lossy(&units.take_while(|&unit| unit != 0).collect::<Vec<_>>())
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    bytes.get(at..at.checked_add(2)?)?.try_into().ok().map(u16::from_le_bytes)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..at.checked_add(4)?)?.try_into().ok().map(u32::from_le_bytes)
}

/// The addresses in the bookmark file at `path`, each with the times it was changed and visited.
fn bookmarks(path: &Path) -> Option<HashMap<String, String>> {
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(MAX_LIST).read_to_end(&mut bytes).ok()?;
    let text = craft::xml::to_utf8(&bytes);
    let mut events = Options::local().events(&text);
    let mut found = HashMap::new();
    while let Some(event) = events.next().ok()? {
        if let Event::Start { name, attrs } = event
            && name == "bookmark"
        {
            let get = |key: &str| attrs.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str());
            if let Some(href) = get("href") {
                let state = format!("{} {}", get("modified").unwrap_or_default(), get("visited").unwrap_or_default());
                found.insert(href.to_owned(), state);
            }
        }
    }
    Some(found)
}

/// The path of a `file` address on this computer (RFC 8089), its escapes decoded (RFC 3986, 2.1).
pub(crate) fn file_url(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    if !matches!(&rest[..rest.len() - path.len()], "" | "localhost") {
        return None;
    }
    let mut bytes = Vec::with_capacity(path.len());
    let mut from = path.bytes();
    while let Some(b) = from.next() {
        if b == b'%' {
            let digits = [from.next()?, from.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    // On Windows the address's path starts before the drive: `/C:/…`.
    Some(PathBuf::from(if cfg!(windows) { path.trim_start_matches('/') } else { &path }))
}

#[cfg(test)]
#[path = "recent_tests.rs"]
pub(crate) mod tests;
