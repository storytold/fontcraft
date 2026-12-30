//! What the app and the second process say to each other: the document's path one way, and its
//! fonts or why they are not known the other.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::read::{MAX_FONTS, NeededFont, Unread};

/// Both sides are the same program, but the app may have been replaced on disk since it started.
const VERSION: u8 = 1;
/// The longest answer the app reads, in bytes.
pub(crate) const MAX_ANSWER: u64 = 256 << 10;
/// The longest path, in bytes.
const MAX_PATH: u32 = 128 << 10;
/// The longest reason sent, in characters, and read, in bytes.
const MAX_REASON: usize = 300;

type Fonts = Result<Vec<NeededFont>, Unread>;

/// An answer after its version.
#[derive(Serialize, Deserialize)]
struct Answer {
    fonts: Fonts,
}

/// Sends the path of the document to read.
pub(crate) fn ask(to: &mut impl Write, path: &Path) -> io::Result<()> {
    let bytes = path_bytes(path);
    let len = u32::try_from(bytes.len()).ok().filter(|len| *len <= MAX_PATH).ok_or(io::ErrorKind::InvalidInput)?;
    to.write_all(&[VERSION])?;
    to.write_all(&len.to_le_bytes())?;
    to.write_all(&bytes)?;
    to.flush()
}

/// The path [`ask`] sent.
pub(crate) fn asked(from: &mut impl Read) -> io::Result<PathBuf> {
    let (mut version, mut len) = ([0; 1], [0; 4]);
    from.read_exact(&mut version)?;
    from.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len);
    if version != [VERSION] || len > MAX_PATH {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len as usize];
    from.read_exact(&mut bytes)?;
    path_of(bytes).ok_or_else(|| io::ErrorKind::InvalidData.into())
}

#[cfg(windows)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt as _;
    path.as_os_str().encode_wide().flat_map(u16::to_le_bytes).collect()
}

#[cfg(windows)]
fn path_of(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt as _;
    let (units, rest) = bytes.as_chunks::<2>();
    let units: Vec<u16> = units.iter().map(|unit| u16::from_le_bytes(*unit)).collect();
    rest.is_empty().then(|| OsString::from_wide(&units).into())
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt as _;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(unix)]
fn path_of(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;
    Some(OsString::from_vec(bytes).into())
}

/// `fonts` as the bytes of an answer.
pub(crate) fn encode(fonts: Fonts) -> Option<Vec<u8>> {
    let short = |why: String| why.chars().filter(|c| !c.is_control()).take(MAX_REASON).collect();
    let fonts = fonts.map_err(|why| match why {
        Unread::Unreachable(why) => Unread::Unreachable(short(why)),
        Unread::Damaged(why) => Unread::Damaged(short(why)),
        why => why,
    });
    let mut bytes = vec![VERSION];
    bytes.extend(postcard::to_stdvec(&Answer { fonts }).ok()?);
    Some(bytes)
}

/// The answer in `bytes`, which come from a process that read a hostile document: anything but a
/// whole and proper answer is none.
pub(crate) fn decode(bytes: &[u8]) -> Fonts {
    let answer = || {
        let (&version, rest) = bytes.split_first()?;
        if version != VERSION || bytes.len() as u64 > MAX_ANSWER {
            return None;
        }
        let (answer, left) = postcard::take_from_bytes::<Answer>(rest).ok()?;
        let proper = match &answer.fonts {
            Ok(fonts) => fonts.len() <= MAX_FONTS && fonts.iter().all(NeededFont::is_clean),
            Err(Unread::Unreachable(why) | Unread::Damaged(why)) => why.len() <= 4 * MAX_REASON && !why.chars().any(char::is_control),
            Err(_) => true,
        };
        (left.is_empty() && proper).then_some(answer.fonts)
    };
    answer().unwrap_or(Err(Unread::Stopped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font(family: &str) -> NeededFont {
        NeededFont { family: Some(family.to_owned()), postscript: None }
    }

    #[test]
    fn only_a_whole_and_proper_answer_counts() {
        let answers = [Ok(vec![font("Hack"), font("Noto Sans")]), Ok(Vec::new()), Err(Unread::Damaged("cut\nshort".to_owned()))];
        for answer in answers {
            let bytes = encode(answer.clone()).expect("an answer");
            let read = decode(&bytes);
            assert_eq!(read.as_ref().ok(), answer.as_ref().ok());
            assert_ne!(read, Err(Unread::Stopped));
            for end in 0..bytes.len() {
                assert_eq!(decode(&bytes[..end]), Err(Unread::Stopped), "cut off at {end} of {bytes:?}");
            }
            assert_eq!(decode(&[&bytes[..], b"more"].concat()), Err(Unread::Stopped));
            assert_eq!(decode(&[&[VERSION + 1], &bytes[1..]].concat()), Err(Unread::Stopped));
        }
        let raw = |fonts: Vec<NeededFont>| [&[VERSION], postcard::to_stdvec(&Answer { fonts: Ok(fonts) }).expect("bytes").as_slice()].concat();
        let many = (0..=MAX_FONTS).map(|n| font(&n.to_string())).collect();
        for fonts in [many, vec![font(&"x".repeat(300))], vec![font("a\u{1b}b")], vec![font("")], vec![NeededFont::default()]] {
            assert_eq!(decode(&raw(fonts)), Err(Unread::Stopped));
        }
        assert_eq!(decode(&[0xFF; 600]), Err(Unread::Stopped));
    }

    #[test]
    fn a_path_arrives_as_it_was_sent() {
        let mut path = std::env::temp_dir().join("Entwürfe 文書.docx");
        #[cfg(unix)]
        path.push(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"\xFF"));
        #[cfg(windows)]
        path.push(<OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[0xD800]));
        let mut sent = Vec::new();
        ask(&mut sent, &path).expect("sent");
        assert_eq!(asked(&mut sent.as_slice()).expect("read"), path);
        assert!(asked(&mut &sent[..sent.len() - 1]).is_err());
    }
}
