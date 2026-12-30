#![cfg(target_os = "macos")]

//! The CoreText calls the font activation needs on macOS: registering and unregistering font
//! files for the user's login session, which makes them available to every app of the user
//! until logout. Also the file manager's move to the Trash, which says where the file went, and the
//! app's icons in the menu bar and the Dock ([`menu_bar`]). This is the only crate of the workspace
//! that may use `unsafe`: each unsafe CoreText call is a small function of its own, and [`menu_bar`],
//! which defines an Objective-C class, allows it for the whole module. The crate is empty on other
//! systems.

pub mod menu_bar;

use std::fmt;
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFError, CFRetained, CFString, CFURL};
use objc2_core_text::{
    CTFontManagerError, CTFontManagerGetScopeForURL, CTFontManagerRegisterFontsForURL, CTFontManagerScope, CTFontManagerUnregisterFontsForURL,
    kCTFontManagerErrorDomain,
};
use objc2_foundation::{NSFileManager, NSURL};

/// Why CoreText refused a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// A font with the same name is already registered, so CoreText won't register this one.
    Conflict,
    /// CoreText read the file and refused it as not a font or a broken one.
    Damaged(String),
    /// Any other failure, as CoreText put it.
    Failed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict => f.write_str("a font with the same name is already registered"),
            Self::Damaged(why) | Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// Whether this process can add fonts for every app of the user: not from inside the app
/// sandbox.
pub fn check_supported() -> Result<(), String> {
    if std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some() {
        return Err("a sandboxed app can't add fonts for other apps".into());
    }
    Ok(())
}

/// Registers the font file at `path` (a font or a collection) for the login session. A file
/// already registered for the session counts as success.
pub fn register_session(path: &Path) -> Result<(), Error> {
    let url = url(path)?;
    match session_call(CTFontManagerRegisterFontsForURL, &url) {
        Ok(()) => Ok(()),
        Err(Some(e)) if core_text_code(&e) == Some(CTFontManagerError::AlreadyRegistered) => Ok(()),
        Err(e) => Err(refusal(e.as_deref())),
    }
}

/// Unregisters the font file at `path` from the login session. A file that isn't registered for
/// the session (any more) counts as success.
pub fn unregister_session(path: &Path) -> Result<(), Error> {
    let url = url(path)?;
    match session_call(CTFontManagerUnregisterFontsForURL, &url) {
        Ok(()) => Ok(()),
        Err(Some(e)) if core_text_code(&e) == Some(CTFontManagerError::NotRegistered) => Ok(()),
        // CoreText may report another error, such as a missing file, for a registration that is
        // already gone.
        Err(_) if !session_registered(path) => Ok(()),
        Err(e) => Err(refusal(e.as_deref())),
    }
}

/// Whether the font file at `path` is registered for the login session. CoreText compares the
/// letters of a path exactly here, while a case-insensitive volume takes a folder's name in any
/// case. So `path` is also looked up as its real path: names as the disk spells them, links resolved.
pub fn session_registered(path: &Path) -> bool {
    let registered = |path: &Path| url(path).is_ok_and(|u| scope(&u) == CTFontManagerScope::Session);
    registered(path) || path.canonicalize().is_ok_and(|real| registered(&real))
}

/// Moves the file at `path` to the Trash with the file manager: where it is in the Trash.
pub fn trash_file(path: &Path) -> Result<PathBuf, Error> {
    let url = NSURL::from_file_path(path).ok_or_else(|| Error::Failed(format!("{} can't be made a file URL", path.display())))?;
    let mut resulting = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting))
        .map_err(|e| Error::Failed(e.localizedDescription().to_string()))?;
    resulting
        .and_then(|url| url.to_file_path())
        .ok_or_else(|| Error::Failed(format!("the file manager didn't say where {} went in the Trash", path.display())))
}

fn url(path: &Path) -> Result<CFRetained<CFURL>, Error> {
    CFURL::from_file_path(path).ok_or_else(|| Error::Failed(format!("{} can't be made a file URL", path.display())))
}

/// CoreText's register and unregister functions for one URL.
type SessionCall = unsafe extern "C-unwind" fn(&CFURL, CTFontManagerScope, *mut *mut CFError) -> bool;

/// Runs `call` for `url` in the session scope; `Err` holds the error CoreText gave, if any.
#[allow(unsafe_code, reason = "CoreText's register and unregister functions are unsafe foreign functions")]
fn session_call(call: SessionCall, url: &CFURL) -> Result<(), Option<CFRetained<CFError>>> {
    let mut error: *mut CFError = ptr::null_mut();
    // SAFETY: `call` is `CTFontManagerRegisterFontsForURL` or `CTFontManagerUnregisterFontsForURL`,
    // which read `url` and may store an error in `error`, a valid out-pointer that outlives the
    // call.
    let done = unsafe { call(url, CTFontManagerScope::Session, &mut error) };
    // SAFETY: a non-null `error` is a CFError CoreText created for us (the Create rule), so this
    // takes over its one reference.
    let error = NonNull::new(error).map(|e| unsafe { CFRetained::from_raw(e) });
    if done { Ok(()) } else { Err(error) }
}

#[allow(unsafe_code, reason = "CTFontManagerGetScopeForURL is an unsafe foreign function")]
fn scope(url: &CFURL) -> CTFontManagerScope {
    // SAFETY: the call only reads `url`, a valid CFURL.
    unsafe { CTFontManagerGetScopeForURL(url) }
}

#[allow(unsafe_code, reason = "reading a foreign static is unsafe")]
fn core_text_domain() -> &'static CFString {
    // SAFETY: CoreText initialises this constant string when it is loaded and never changes it.
    unsafe { kCTFontManagerErrorDomain }
}

/// The CoreText font manager error code of `error`, if it is one.
fn core_text_code(error: &CFError) -> Option<CTFontManagerError> {
    let domain = error.domain()?;
    (&*domain == core_text_domain()).then(|| CTFontManagerError(error.code()))
}

fn refusal(error: Option<&CFError>) -> Error {
    let Some(error) = error else { return Error::Failed("CoreText failed without giving a reason".into()) };
    let why = error.description().map_or_else(String::new, |d| d.to_string());
    match core_text_code(error) {
        Some(CTFontManagerError::DuplicatedName) => Error::Conflict,
        Some(CTFontManagerError::UnrecognizedFormat | CTFontManagerError::InvalidFontData) => Error::Damaged(why),
        _ => {
            let domain = error.domain().map_or_else(String::new, |d| d.to_string());
            Error::Failed(format!("{why} ({domain} error {})", error.code()))
        }
    }
}
