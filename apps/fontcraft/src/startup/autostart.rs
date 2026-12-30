//! Start at sign-in: the entry each system reads as the user signs in, naming the app to start.
//! macOS starts the user's LaunchAgents, Windows the values of the user's `Run` key, and Linux
//! desktops the XDG autostart entries. The entry is the setting: the app writes it, removes it
//! and reads it back, and keeps no copy of its own.

use std::io;
use std::path::{Path, PathBuf};

/// The user's `Run` key, under `HKEY_CURRENT_USER`.
#[cfg_attr(not(windows), expect(dead_code, reason = "read by the Windows registry calls only"))]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// How a system starts apps at sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    /// A LaunchAgent in `~/Library/LaunchAgents`.
    Mac,
    /// A value of the user's `Run` key.
    Windows,
    /// An XDG autostart entry in `$XDG_CONFIG_HOME/autostart`.
    FreeDesktop,
}

impl System {
    /// The running system, or `None` where the app can't register itself: inside a Flatpak
    /// sandbox, whose autostart goes through a portal, and on other systems.
    pub fn this() -> Option<System> {
        if cfg!(target_os = "macos") {
            Some(System::Mac)
        } else if cfg!(windows) {
            Some(System::Windows)
        } else if cfg!(unix) && std::env::var_os("FLATPAK_ID").is_none() {
            Some(System::FreeDesktop)
        } else {
            None
        }
    }
}

/// Where a system's entry lives and what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// A file: a LaunchAgent property list (macOS) or a desktop entry (Linux).
    File { path: PathBuf, contents: String },
    /// A value of the user's `Run` key (Windows): its name and the command line.
    RunValue { name: String, command: String },
}

/// What an entry is made from.
pub struct Place<'a> {
    /// The program to start.
    pub exe: &'a Path,
    /// The user's home folder.
    pub home: &'a Path,
    /// `$XDG_CONFIG_HOME`, when it is set to an absolute path.
    pub config_home: Option<&'a Path>,
}

/// The entry that starts `place.exe` at sign-in on `system`, named by the app id.
pub fn entry(system: System, place: &Place) -> Entry {
    let id = crate::APP_ID;
    match system {
        System::Mac => Entry::File {
            path: place.home.join("Library/LaunchAgents").join(format!("{id}.plist")),
            contents: launch_agent(id, place.exe, crate::tray::ARGUMENT),
        },
        System::Windows => {
            Entry::RunValue { name: crate::NAME.to_owned(), command: format!("\"{}\" {}", place.exe.display(), crate::tray::ARGUMENT) }
        }
        System::FreeDesktop => {
            let config = place.config_home.map_or_else(|| place.home.join(".config"), Path::to_path_buf);
            Entry::File { path: config.join("autostart").join(format!("{id}.desktop")), contents: desktop_entry(place.exe) }
        }
    }
}

/// The entry for this run of the app, or why there is none.
pub fn for_this_run() -> Result<Entry, Unavailable> {
    let system = System::this().ok_or(Unavailable)?;
    // An AppImage runs from a mount that is gone after sign-out; the image itself stays.
    let exe = match std::env::var_os("APPIMAGE").filter(|_| system == System::FreeDesktop) {
        Some(image) => PathBuf::from(image),
        None => std::env::current_exe().map_err(|_| Unavailable)?,
    };
    let home = std::env::home_dir().ok_or(Unavailable)?;
    let config_home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|dir| dir.is_absolute());
    Ok(entry(system, &Place { exe: &exe, home: &home, config_home: config_home.as_deref() }))
}

/// This installation can't start at sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unavailable;

/// Whether `entry` is in place and the system will start it. A desktop entry the desktop's own
/// settings turned off counts as off.
pub fn is_on(entry: &Entry) -> bool {
    match entry {
        Entry::File { path, .. } => match std::fs::read_to_string(path) {
            Ok(text) => !text.lines().map(str::trim).any(|line| line == "Hidden=true" || line == "X-GNOME-Autostart-enabled=false"),
            Err(_) => false,
        },
        Entry::RunValue { name, .. } => run_value(name).is_some(),
    }
}

/// Brings an entry version 0.2 wrote up to date: it started the app without [`crate::tray::ARGUMENT`],
/// so its window opened at each sign-in. An entry that starts another program stays, and so does a
/// desktop entry (Linux), which starts the app with its window.
pub fn renew() {
    let Ok(entry) = for_this_run() else { return };
    let old = match &entry {
        Entry::RunValue { name, command } => run_value(name).is_some_and(|value| is_old(&value, command)),
        Entry::File { path, contents } => std::fs::read_to_string(path).is_ok_and(|text| is_old_agent(&text, contents)),
    };
    if old && let Err(e) = set(&entry, true) {
        log::warn!("the start at sign-in was not brought up to date: {e}");
    }
    starts_by_entry(&entry);
}

/// Tells macOS whether `entry` is in place and starts this program, so that it doesn't open the app at
/// login too: with "Reopen windows when logging back in" it would, and its window with it. Call it
/// whenever the entry was read or changed. An entry switched off in the system's Login Items still
/// counts, as nothing in it says so.
pub fn starts_by_entry(entry: &Entry) {
    let by_entry = matches!(entry, Entry::File { path, contents }
        if cfg!(target_os = "macos") && std::fs::read_to_string(path).is_ok_and(|text| same_program(&text, contents)));
    #[cfg(target_os = "macos")]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        /// What macOS was told last, as it counts the calls.
        static BY_ENTRY: AtomicBool = AtomicBool::new(false);
        if BY_ENTRY.swap(by_entry, Ordering::Relaxed) != by_entry {
            craft_font_os_macos_shim::menu_bar::relaunch_at_login(!by_entry);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = by_entry;
}

/// Whether two LaunchAgents start the same program, whatever else they say.
fn same_program(one: &str, other: &str) -> bool {
    fn program(agent: &str) -> Option<&str> {
        let (_, arguments) = agent.split_once("<key>ProgramArguments</key>")?;
        let (_, first) = arguments.split_once("<string>")?;
        first.split_once("</string>").map(|(program, _)| program)
    }
    program(one).is_some_and(|started| program(other) == Some(started))
}

/// Whether `value` is what version 0.2 wrote where this one writes `command`.
fn is_old(value: &str, command: &str) -> bool {
    command.strip_suffix(crate::tray::ARGUMENT).is_some_and(|old| old.trim_end() == value)
}

/// Whether `text` is the LaunchAgent version 0.2 wrote where this one writes `contents`.
fn is_old_agent(text: &str, contents: &str) -> bool {
    let argument = agent_argument(crate::tray::ARGUMENT);
    contents.contains(&argument) && contents.replace(&argument, "") == text
}

/// Puts `entry` in place, or removes it.
pub fn set(entry: &Entry, on: bool) -> io::Result<()> {
    match (entry, on) {
        (Entry::File { path, contents }, true) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, contents)
        }
        (Entry::File { path, .. }, false) => match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            done => done,
        },
        (Entry::RunValue { name, command }, true) => set_run_value(name, Some(command)),
        (Entry::RunValue { name, .. }, false) => set_run_value(name, None),
    }
}

/// `argument` as a line of a LaunchAgent's `ProgramArguments`.
fn agent_argument(argument: &str) -> String {
    format!("\t\t<string>{}</string>\n", xml_text(argument))
}

/// A LaunchAgent that starts `exe` with `argument` once as the user logs in to the desktop.
fn launch_agent(label: &str, exe: &Path, argument: &str) -> String {
    let exe = agent_argument(&exe.to_string_lossy());
    let argument = agent_argument(argument);
    let label = xml_text(label);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\t<array>\n{exe}{argument}\t</array>\n\
         \t<key>RunAtLoad</key>\n\t<true/>\n\
         \t<key>LimitLoadToSessionType</key>\n\t<string>Aqua</string>\n\
         \t<key>ProcessType</key>\n\t<string>Interactive</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

/// A desktop entry that starts `exe`.
fn desktop_entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        name = crate::NAME,
        exec = exec_argument(&exe.to_string_lossy())
    )
}

/// `text` as XML character data.
fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `arg` as one argument of a desktop entry's `Exec` key: quoted, with the characters the
/// quoting reserves escaped, then the value's own escape for the backslash.
fn exec_argument(arg: &str) -> String {
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    for c in arg.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted.replace('\\', "\\\\").replace('%', "%%")
}

#[cfg(windows)]
fn run_value(name: &str) -> Option<String> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    RegKey::predef(HKEY_CURRENT_USER).open_subkey(RUN_KEY).and_then(|key| key.get_value(name)).ok()
}

#[cfg(windows)]
fn set_run_value(name: &str, command: Option<&String>) -> io::Result<()> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    match command {
        Some(command) => key.set_value(name, command),
        None => match key.delete_value(name) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            done => done,
        },
    }
}

#[cfg(not(windows))]
fn run_value(_: &str) -> Option<String> {
    None
}

#[cfg(not(windows))]
fn set_run_value(_: &str, _: Option<&String>) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "the registry is a Windows feature"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each system's entry names the program, quoted or escaped so that a path with spaces and
    /// the characters each format reserves comes through whole, and lives where that system
    /// looks for it.
    #[test]
    fn each_system_entry_starts_the_program_from_where_the_system_looks() {
        let home = Path::new("/Users/sam");
        let exe = Path::new("/Applications/Font & Type/FontCraft.app/Contents/MacOS/fontcraft");
        let Entry::File { path, contents } = entry(System::Mac, &Place { exe, home, config_home: None }) else { panic!("macOS uses a file") };
        assert_eq!(path, home.join("Library/LaunchAgents/ai.storyteller.fontcraft.plist"));
        assert!(contents.contains("<string>/Applications/Font &amp; Type/FontCraft.app/Contents/MacOS/fontcraft</string>"), "{contents}");
        assert!(contents.contains("<key>RunAtLoad</key>\n\t<true/>"), "{contents}");
        assert!(contents.contains("/fontcraft</string>\n\t\t<string>--tray</string>\n\t</array>"), "{contents}");

        let exe = Path::new(r"C:\Program Files\FontCraft\fontcraft.exe");
        let windows = entry(System::Windows, &Place { exe, home: Path::new(r"C:\Users\sam"), config_home: None });
        assert_eq!(windows, Entry::RunValue { name: "FontCraft".into(), command: r#""C:\Program Files\FontCraft\fontcraft.exe" --tray"#.into() });

        let home = Path::new("/home/sam");
        let exe = Path::new("/opt/Font Craft/$bin/fontcraft");
        let Entry::File { path, contents } = entry(System::FreeDesktop, &Place { exe, home, config_home: None }) else { panic!("Linux uses a file") };
        assert_eq!(path, home.join(".config/autostart/ai.storyteller.fontcraft.desktop"));
        assert!(contents.lines().any(|line| line == r#"Exec="/opt/Font Craft/\\$bin/fontcraft""#), "{contents}");
        let config = Path::new("/home/sam/.cfg");
        let Entry::File { path, .. } = entry(System::FreeDesktop, &Place { exe, home, config_home: Some(config) }) else {
            panic!("Linux uses a file")
        };
        assert!(path.starts_with(config.join("autostart")), "{path:?}");
    }

    /// Only the entry of this very program from version 0.2 is brought up to date: not one that is
    /// already, and not another copy's or one the user changed.
    #[test]
    fn only_this_program_s_entry_from_before_the_tray_is_old() {
        let command = |exe: &str| {
            let place = Place { exe: Path::new(exe), home: Path::new(r"C:\Users\sam"), config_home: None };
            let Entry::RunValue { command, .. } = entry(System::Windows, &place) else { panic!("Windows uses a value") };
            command
        };
        let now = command(r"C:\Program Files\FontCraft\fontcraft.exe");
        assert!(is_old(r#""C:\Program Files\FontCraft\fontcraft.exe""#, &now));
        assert!(!is_old(&now, &now), "written by this version");
        assert!(!is_old(r#""D:\Portable\fontcraft.exe""#, &now), "another copy's");
        assert!(!is_old(r#""C:\Program Files\FontCraft\fontcraft.exe" --version"#, &now), "changed by the user");
    }

    /// The same for the LaunchAgent of macOS.
    #[test]
    fn only_this_program_s_launch_agent_from_before_the_menu_bar_is_old() {
        let agent = |exe: &str| {
            let Entry::File { contents, .. } = entry(System::Mac, &Place { exe: Path::new(exe), home: Path::new("/Users/sam"), config_home: None })
            else {
                panic!("macOS uses a file")
            };
            contents
        };
        let before = |agent: &str| agent.replace("\t\t<string>--tray</string>\n", "");
        let now = agent("/Applications/Font & Type/FontCraft.app/Contents/MacOS/FontCraft");
        assert!(is_old_agent(&before(&now), &now));
        // Only an entry of this program keeps macOS from opening the app at login, also an old or changed one.
        let moved = agent("/Users/sam/Downloads/FontCraft.app/Contents/MacOS/FontCraft");
        assert!(same_program(&before(&now), &now) && same_program(&now.replace("Interactive", "Background"), &now));
        assert!(!same_program(&moved, &now) && !same_program("", &now) && !same_program("", ""));
        assert!(!is_old_agent(&now, &now), "written by this version");
        assert!(!is_old_agent(&before(&agent("/Volumes/FontCraft/FontCraft.app/Contents/MacOS/FontCraft")), &now), "another copy's");
        assert!(!is_old_agent(&before(&now).replace("Interactive", "Background"), &now), "changed by the user");
        let Entry::File { contents, .. } =
            entry(System::FreeDesktop, &Place { exe: Path::new("/usr/bin/fontcraft"), home: Path::new("/home/sam"), config_home: None })
        else {
            panic!("Linux uses a file")
        };
        assert!(!is_old_agent(&contents, &contents), "Linux has no tray to start in");
    }

    /// The setting reads the entry back: on once written, off once removed, and off when the
    /// desktop's own start-up settings turned the entry off.
    #[test]
    fn a_written_entry_reads_back_until_removed_or_turned_off() {
        let dir = std::env::temp_dir().join(format!("fontcraft-autostart-{}", std::process::id()));
        let place = Place { exe: Path::new("/usr/bin/fontcraft"), home: &dir, config_home: None };
        let written = entry(System::FreeDesktop, &place);
        assert!(!is_on(&written));
        set(&written, true).unwrap();
        assert!(is_on(&written));
        let Entry::File { path, contents } = &written else { panic!("Linux uses a file") };
        std::fs::write(path, contents.replace("X-GNOME-Autostart-enabled=true", "X-GNOME-Autostart-enabled=false")).unwrap();
        assert!(!is_on(&written));
        set(&written, false).unwrap();
        assert!(!is_on(&written));
        set(&written, false).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
