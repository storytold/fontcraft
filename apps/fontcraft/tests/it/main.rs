//! Documents made to exhaust their reader, read by the program itself as the app has them read: in
//! a second process of it.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use craft::zip::{Compression, Writer};
use craft_font_documents::{ARGUMENT, NeededFont, Reading, Unread};
use flate2::write::ZlibEncoder;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

const PROGRAM: &str = env!("CARGO_BIN_EXE_fontcraft");
/// Longer than the app waits for an answer.
const HANG: Duration = Duration::from_secs(60);
/// Less than the process gives itself for a document.
const OWN_LIMIT: Duration = Duration::from_secs(10);

/// One test at a time: each may take a gigabyte, and one looks at the processes of all.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A folder of this test's own, removed with it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("fontcraft-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).expect("a folder for the test");
        Folder(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).expect("the test's file");
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The answer of a second process for the document at `path`.
fn read(path: &Path) -> Result<Vec<String>, Unread> {
    let (wake, woken) = channel();
    let reading = Reading::start(PROGRAM.into(), path.to_path_buf(), move || {
        let _ = wake.send(());
    });
    woken.recv_timeout(HANG).expect("the reading ends");
    let fonts = reading.poll().expect("the answer is there once the app is woken");
    fonts.map(|fonts| fonts.iter().map(NeededFont::name).map(str::to_owned).collect())
}

fn package(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = Writer::new();
    for (name, data) in parts {
        zip.add(name, data.as_bytes(), Compression::Deflated).expect("a part");
    }
    zip.finish().expect("a package")
}

fn sheet(styles: &str) -> Vec<u8> {
    package(&[("xl/workbook.xml", "<workbook/>"), ("xl/styles.xml", styles)])
}

fn good_sheet() -> Vec<u8> {
    sheet(r#"<styleSheet><fonts><font><name val="Cell Face"/></font></fonts><cellXfs><xf fontId="0"/></cellXfs></styleSheet>"#)
}

/// A PDF whose `streams` object streams each hold a font descriptor and a text of `size` bytes.
fn packed_pdf(streams: usize, size: usize) -> Vec<u8> {
    let text = vec![b'a'; size];
    let mut file = b"%PDF-1.7\n".to_vec();
    let mut places = Vec::new();
    let mut object = |file: &mut Vec<u8>, body: &[u8]| {
        places.push(file.len());
        file.extend(format!("{} 0 obj\n", places.len()).bytes());
        file.extend(body);
        file.extend(b"\nendobj\n");
    };
    object(&mut file, b"<< /Type /Catalog /Pages 2 0 R >>");
    object(&mut file, b"<< /Type /Pages /Kids [] /Count 0 >>");
    let first_packed = 3 + streams + 1;
    for n in 0..streams {
        let head = format!("{} 0 ", first_packed + n);
        let mut packed = ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        packed.write_all(format!("{head}<< /Type /FontDescriptor /FontName /Packed-{n} /Text (").as_bytes()).expect("packed");
        packed.write_all(&text).expect("packed");
        packed.write_all(b") >>").expect("packed");
        let packed = packed.finish().expect("packed");
        let dict = format!("<< /Type /ObjStm /N 1 /First {} /Filter /FlateDecode /Length {} >>\nstream\n", head.len(), packed.len());
        object(&mut file, &[dict.as_bytes(), &packed, b"\nendstream"].concat());
    }
    let table = file.len();
    places.push(table);
    // Cross-reference entries: kind, place or stream, generation or index.
    let mut entries = vec![0; 7];
    for place in &places {
        entries.push(1);
        entries.extend((*place as u32).to_be_bytes());
        entries.extend([0; 2]);
    }
    for n in 0..streams {
        entries.push(2);
        entries.extend((3 + n as u32).to_be_bytes());
        entries.extend([0; 2]);
    }
    let size = entries.len() / 7;
    file.extend(format!("{} 0 obj\n<< /Type /XRef /Size {size} /W [1 4 2] /Root 1 0 R /Length {} >>\nstream\n", places.len(), entries.len()).bytes());
    file.extend(entries);
    file.extend(format!("\nendstream\nendobj\nstartxref\n{table}\n%%EOF\n").bytes());
    file
}

#[test]
fn a_pdf_that_unpacks_to_more_than_the_limit_costs_only_its_own_answer() {
    let _alone = alone();
    let folder = Folder::new("packed-pdf");
    assert_eq!(read(&folder.file("small.pdf", &packed_pdf(3, 1000))), Ok(vec!["Packed-0".into(), "Packed-1".into(), "Packed-2".into()]));
    let large = packed_pdf(24, 60 << 20);
    assert!(large.len() < 16 << 20, "the file itself is small: {}", large.len());
    assert_eq!(read(&folder.file("large.pdf", &large)), Err(Unread::Stopped));
    assert_eq!(read(&folder.file("good.xlsx", &good_sheet())), Ok(vec!["Cell Face".into()]));
}

/// Both once took more memory than any computer has. Their readers now leave the names out, so the
/// rest of the document is read.
#[test]
fn a_document_that_repeats_a_huge_attribute_is_read_within_the_limits() {
    let _alone = alone();
    let folder = Folder::new("huge-attribute");
    let spaces = format!(
        r#"<d><automatic-styles><style name="S" family="graphic"><text-properties font-name="Shape Face"/></style></automatic-styles><body><rect style-name="{}S"/></body></d>"#,
        " ".repeat(60 << 20)
    );
    assert_eq!(read(&folder.file("spaces.odg", &package(&[("content.xml", &spaces)]))), Ok(vec!["Shape Face".into()]));
    let name = format!(
        r#"<styleSheet><fonts><font><name val="{}"/></font><font><name val="Cell Face"/></font></fonts><cellXfs>{}<xf fontId="1"/></cellXfs></styleSheet>"#,
        "x".repeat(40 << 20),
        r#"<xf fontId="0"/>"#.repeat(500_000)
    );
    assert_eq!(read(&folder.file("name.xlsx", &sheet(&name))), Ok(vec!["Cell Face".into()]));
}

/// A workbook whose drawings take seconds to go through.
fn slow_sheet() -> Vec<u8> {
    let drawing = format!("<d>{}</d>", "<a/>".repeat(15 << 20));
    let names: Vec<String> = (1..=8).map(|n| format!("xl/drawings/drawing{n}.xml")).collect();
    let parts: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), drawing.as_str())).chain([("xl/workbook.xml", "<workbook/>")]).collect();
    package(&parts)
}

/// How many processes this one has started that still run.
fn children() -> usize {
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let own = sysinfo::get_current_pid().ok();
    system.processes().values().filter(|process| process.parent() == own && process.thread_kind().is_none()).count()
}

/// What the app writes to the process for the document at `path`.
fn request(path: &Path) -> Vec<u8> {
    #[cfg(windows)]
    let path: Vec<u8> = std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str()).flat_map(u16::to_le_bytes).collect();
    #[cfg(unix)]
    let path = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    [&[1], &(path.len() as u32).to_le_bytes()[..], &path].concat()
}

#[test]
fn a_stop_ends_the_process_and_so_does_the_end_of_the_app() {
    let _alone = alone();
    let folder = Folder::new("stopped");
    let slow = folder.file("slow.xlsx", &slow_sheet());
    let before = children();
    let reading = Reading::start(PROGRAM.into(), slow.clone(), || {});
    let started = Instant::now();
    while children() == before && started.elapsed() < HANG {
        std::thread::yield_now();
    }
    assert_eq!(children(), before + 1, "the document is read in a process of its own");
    assert!(reading.poll().is_none(), "it is still being read");
    drop(reading);
    assert_eq!(children(), before, "the process is gone");
    assert_eq!(read(&folder.file("good.xlsx", &good_sheet())), Ok(vec!["Cell Face".into()]));

    // An app that ends takes its end of the process's input with it.
    let mut orphan = Command::new(PROGRAM).arg(ARGUMENT).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().expect("started");
    let mut input = orphan.stdin.take().expect("its input");
    input.write_all(&request(&slow)).expect("asked");
    drop(input);
    let started = Instant::now();
    let end = loop {
        if let Some(end) = orphan.try_wait().expect("waited") {
            break end;
        }
        assert!(started.elapsed() < OWN_LIMIT, "the process ends with the app, not at its own limit");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(!end.success(), "it ends without reading on");
}
