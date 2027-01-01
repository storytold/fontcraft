//! WOFF and WOFF2 files: web fonts, a plain font (or a WOFF2 collection) compressed for the web.
//! Everything that reads a font file's bytes reads them through [`read_font_file`], which opens
//! only a regular file and bounds the read. [`font_bytes`] adds the unpacking of a web font for
//! the readers that want the plain font, which is what the rest of the library sees.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// The largest web font file read, and the largest plain font unpacked from one. wuff refuses
/// larger WOFF2 output on its own; a WOFF file's tables are checked against it before unpacking.
pub const MAX_UNPACKED: u64 = 128 << 20;

/// `checkSumAdjustment` makes a font's checksum this.
const CHECKSUM_MAGIC: u32 = 0xB1B0_AFBA;

/// The kind of web font a file is, told by its first four bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebFont {
    /// WOFF 1.0: tables compressed one by one with zlib.
    Woff,
    /// WOFF 2.0: the tables compressed together with Brotli, some of them transformed.
    Woff2,
}

impl WebFont {
    /// The kind of web font `data` is; `None` for anything else.
    pub fn of(data: &[u8]) -> Option<WebFont> {
        match data.get(..4)? {
            b"wOFF" => Some(WebFont::Woff),
            b"wOF2" => Some(WebFont::Woff2),
            _ => None,
        }
    }

    /// The kind of web font the file at `path` is; `None` for anything else, a file that can't
    /// be read or one that is not a regular file.
    pub fn of_file(path: &Path) -> Option<WebFont> {
        WebFont::of_regular_file(path).ok().flatten()
    }

    /// The kind of web font the file at `path` is, `None` for another kind of file. Anything but
    /// a regular file (a pipe, say) is an [`io::ErrorKind::InvalidData`] error, and is not waited
    /// for: the file is opened without blocking and its kind is checked on the open handle.
    pub fn of_regular_file(path: &Path) -> io::Result<Option<WebFont>> {
        let file = open_regular(path)?.0;
        Ok(WebFont::of(&read_head(&file)?))
    }

    /// The format's name, as the Info tab shows it.
    pub fn name(self) -> &'static str {
        match self {
            WebFont::Woff => "WOFF",
            WebFont::Woff2 => "WOFF2",
        }
    }
}

/// The plain font a web font holds; any other data as it is. A damaged web font, or one that
/// would unpack to more than [`MAX_UNPACKED`] bytes, is an [`io::ErrorKind::InvalidData`] error.
pub fn unpack(data: Vec<u8>) -> io::Result<Vec<u8>> {
    let damaged = |kind: WebFont| io::Error::new(io::ErrorKind::InvalidData, format!("the {} file can't be unpacked", kind.name()));
    match WebFont::of(&data) {
        None => Ok(data),
        Some(WebFont::Woff2) => wuff::decompress_woff2(&data).map_err(|_| damaged(WebFont::Woff2)),
        Some(WebFont::Woff) => {
            // wuff reserves each table's stated length before inflating it.
            if woff_unpacked_len(&data).is_none_or(|len| len > MAX_UNPACKED) {
                return Err(damaged(WebFont::Woff));
            }
            let mut font = wuff::decompress_woff1(&data).map_err(|_| damaged(WebFont::Woff))?;
            settle_adjustment(&mut font);
            Ok(font)
        }
    }
}

/// The largest plain font file read whole. Real fonts, CJK families among them, stay far below it.
pub const MAX_FONT_FILE: u64 = 1 << 30;

/// The bytes of the font file at `path` as they lie on disk, a web font packed. Only a regular
/// file is read (the file is opened once, without blocking, and its kind checked on the open
/// handle), and no more than [`MAX_UNPACKED`] bytes of a web font or [`MAX_FONT_FILE`] of any
/// other file: a larger file, or one that is not a regular file, is an
/// [`io::ErrorKind::InvalidData`] error.
pub fn read_font_file(path: &Path) -> io::Result<Vec<u8>> {
    read_capped(path, |kind| if kind.is_some() { MAX_UNPACKED } else { MAX_FONT_FILE })
}

/// The `O_NONBLOCK` flag of `open` on the targets where it is known: opening a pipe with it does
/// not wait for a writer.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
const NONBLOCK: Option<i32> = Some(0x4);
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(
        target_arch = "x86",
        target_arch = "x86_64",
        target_arch = "arm",
        target_arch = "aarch64",
        target_arch = "riscv32",
        target_arch = "riscv64",
        target_arch = "powerpc",
        target_arch = "powerpc64",
        target_arch = "s390x",
        target_arch = "loongarch64"
    )
))]
const NONBLOCK: Option<i32> = Some(0o4000);
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly")),
    not(all(
        any(target_os = "linux", target_os = "android"),
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "riscv32",
            target_arch = "riscv64",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "s390x",
            target_arch = "loongarch64"
        )
    ))
))]
const NONBLOCK: Option<i32> = None;

/// The regular file at `path`, opened once, and its metadata. A pipe is opened without waiting for
/// a writer, so the kind is checked on the handle; where the flag is not known the path is
/// checked before the open instead. Anything but a regular file is an
/// [`io::ErrorKind::InvalidData`] error.
pub(crate) fn open_regular(path: &Path) -> io::Result<(File, std::fs::Metadata)> {
    let not_regular = || io::Error::new(io::ErrorKind::InvalidData, "not a regular file");
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        match NONBLOCK {
            Some(flag) => {
                options.custom_flags(flag);
            }
            None => {
                if !std::fs::metadata(path)?.is_file() {
                    return Err(not_regular());
                }
            }
        }
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(not_regular());
    }
    Ok((file, meta))
}

/// The first four bytes of `file` (fewer for a shorter file), which tell the kind of a web font.
fn read_head(file: &File) -> io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(4);
    file.take(4).read_to_end(&mut head)?;
    Ok(head)
}

/// The bytes of the regular file at `path`, opened once. `cap` gives the most that may be read
/// from the kind of web font the file's head tells (`None` for another file); a file over it is
/// an [`io::ErrorKind::InvalidData`] error.
fn read_capped(path: &Path, cap: impl FnOnce(Option<WebFont>) -> u64) -> io::Result<Vec<u8>> {
    let too_large = || io::Error::new(io::ErrorKind::InvalidData, "the font file is too large");
    let (file, meta) = open_regular(path)?;
    let head = read_head(&file)?;
    let cap = cap(WebFont::of(&head));
    if meta.len() > cap {
        return Err(too_large());
    }
    // The length is within the cap, so the buffer is sized once and never past it.
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(usize::try_from(meta.len()).unwrap_or(0))?;
    bytes.extend_from_slice(&head);
    file.take((cap + 1).saturating_sub(head.len() as u64)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(too_large());
    }
    Ok(bytes)
}

/// The bytes of the font file at `path`, a web font unpacked ([`unpack`]). The file is read as
/// [`read_font_file`] does.
pub fn font_bytes(path: &Path) -> io::Result<Vec<u8>> {
    unpack(read_font_file(path)?)
}

/// The file extension that fits the plain font `font`: `otf` for PostScript outlines, `ttc` for
/// a collection, else `ttf`.
pub fn plain_extension(font: &[u8]) -> &'static str {
    match font.get(..4) {
        Some(b"OTTO") => "otf",
        Some(b"ttcf") => "ttc",
        _ => "ttf",
    }
}

/// The size of the font a WOFF file unpacks to, from its table directory; `None` when the
/// directory can't be read.
fn woff_unpacked_len(data: &[u8]) -> Option<u64> {
    let tables = u64::from(u16::from_be_bytes(data.get(12..14)?.try_into().ok()?));
    let mut len = 12 + 16 * tables;
    for i in 0..tables {
        let at = usize::try_from(44 + 20 * i).ok()?;
        let orig = data.get(at + 12..at + 16)?;
        len += u64::from(u32::from_be_bytes(orig.try_into().ok()?)).next_multiple_of(4);
    }
    Some(len)
}

/// Sets `head.checkSumAdjustment` of the single font `font` to fit its bytes, which unpacking
/// may have laid out differently from the font the web font was made from.
pub(crate) fn settle_adjustment(font: &mut [u8]) {
    let be32 = |b: &[u8], at: usize| b.get(at..at + 4).and_then(|s| s.try_into().ok()).map(u32::from_be_bytes);
    let Some(tables) = font.get(4..6).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]]))) else { return };
    let Some(head) = (0..tables).map(|i| 12 + 16 * i).find(|&r| font.get(r..r + 4) == Some(b"head")) else { return };
    let Some(field) = be32(font, head + 8).and_then(|offset| usize::try_from(offset).ok()).map(|offset| offset + 8) else { return };
    let Some(slot) = font.get_mut(field..field + 4) else { return };
    slot.fill(0);
    let sum = font.chunks(4).fold(0u32, |sum, word| {
        let mut padded = [0; 4];
        padded[..word.len()].copy_from_slice(word);
        sum.wrapping_add(u32::from_be_bytes(padded))
    });
    if let Some(slot) = font.get_mut(field..field + 4) {
        slot.copy_from_slice(&CHECKSUM_MAGIC.wrapping_sub(sum).to_be_bytes());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `font` as an uncompressed WOFF file: each table stored as it is, which the format allows.
    pub(crate) fn woff(font: &[u8]) -> Vec<u8> {
        let be32 = |at: usize| u32::from_be_bytes(font[at..at + 4].try_into().unwrap());
        let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
        let mut data = Vec::new();
        let mut directory = Vec::new();
        let mut offset = 44 + 20 * tables;
        for i in 0..tables {
            let record = 12 + 16 * i;
            let (start, len) = (be32(record + 8) as usize, be32(record + 12) as usize);
            directory.extend_from_slice(&font[record..record + 4]);
            directory.extend_from_slice(&(offset as u32).to_be_bytes());
            directory.extend_from_slice(&(len as u32).to_be_bytes());
            directory.extend_from_slice(&(len as u32).to_be_bytes());
            directory.extend_from_slice(&font[record + 4..record + 8]);
            data.extend_from_slice(&font[start..start + len]);
            data.resize(data.len().next_multiple_of(4), 0);
            offset = 44 + 20 * tables + data.len();
        }
        let mut out = b"wOFF".to_vec();
        out.extend_from_slice(&font[0..4]);
        out.extend_from_slice(&((44 + directory.len() + data.len()) as u32).to_be_bytes());
        out.extend_from_slice(&(tables as u16).to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&(font.len() as u32).to_be_bytes());
        out.extend_from_slice(&[0, 1, 0, 0]);
        out.extend_from_slice(&[0; 20]);
        out.extend(directory);
        out.extend(data);
        out
    }

    #[test]
    fn a_woff_file_unpacks_to_a_font_that_checks_as_its_original() {
        let font = epaint_default_fonts::HACK_REGULAR;
        let packed = woff(font);
        assert_eq!(WebFont::of(&packed), Some(WebFont::Woff));
        let plain = unpack(packed).unwrap();
        assert_eq!(WebFont::of(&plain), None);
        assert_eq!(plain_extension(&plain), "ttf");
        assert_eq!(crate::check(&plain), crate::check(font), "the plain font checks as the font the WOFF was made from");
    }

    #[test]
    fn a_file_read_stops_at_its_cap_and_refuses_what_is_not_a_regular_file() {
        let dir = std::env::temp_dir().join(format!("craft-library-capped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.ttf");
        std::fs::write(&file, [7u8; 64]).unwrap();
        assert_eq!(read_capped(&file, |_| 64).unwrap().len(), 64);
        assert_eq!(read_capped(&file, |_| 63).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(read_capped(&dir, |_| 64).unwrap_err().kind(), io::ErrorKind::InvalidData);
        // A pipe named like a font is refused without waiting for a writer.
        #[cfg(unix)]
        {
            let fifo = dir.join("pipe.ttf");
            if std::process::Command::new("mkfifo").arg(&fifo).status().is_ok_and(|s| s.success()) {
                assert_eq!(read_font_file(&fifo).unwrap_err().kind(), io::ErrorKind::InvalidData);
                assert_eq!(WebFont::of_regular_file(&fifo).unwrap_err().kind(), io::ErrorKind::InvalidData);
                assert_eq!(WebFont::of_file(&fifo), None);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_or_oversized_web_font_is_an_error() {
        let mut cut = woff(epaint_default_fonts::HACK_REGULAR);
        cut.truncate(cut.len() / 2);
        assert!(unpack(cut).is_err());
        let mut huge = woff(epaint_default_fonts::HACK_REGULAR);
        // The first table says it unpacks to 4 GiB.
        huge[44 + 12..44 + 16].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(unpack(huge).is_err());
        assert!(unpack(b"wOF2 and nothing else".to_vec()).is_err());
        assert_eq!(unpack(b"not a font".to_vec()).unwrap(), b"not a font");
    }

    #[test]
    fn a_scan_lists_web_fonts_and_reads_a_damaged_one_as_a_file_without_faces() {
        let dir = std::env::temp_dir().join(format!("craft-library-webfont-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Hack.woff"), woff(epaint_default_fonts::HACK_REGULAR)).unwrap();
        std::fs::write(dir.join("Broken.woff2"), b"wOF2 and nothing else").unwrap();
        let entries = crate::scan(std::slice::from_ref(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        let faces =
            |name: &str| entries.iter().find(|e| e.key.path.ends_with(name)).map(|e| e.faces.iter().map(|f| f.family.clone()).collect::<Vec<_>>());
        assert_eq!(faces("Hack.woff"), Some(vec!["Hack".to_owned()]));
        assert_eq!(faces("Broken.woff2"), Some(Vec::new()), "a damaged web font is listed without faces");
    }
}
