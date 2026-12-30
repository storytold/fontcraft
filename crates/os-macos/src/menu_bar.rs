//! The app's icon in the menu bar with its menu, its icon in the Dock, and the event macOS sends
//! when the user opens the running app again. The menu's items call an object of this module, so
//! they need no menu event handler of the process, which the app's own menu bar has.

#![allow(unsafe_code, reason = "a class of our own and the calls that name its methods are unsafe")]

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, Sel};
use objc2::{AnyThread as _, DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSControlStateValueMixed, NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu,
    NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSData, NSSize, NSString};

/// The side of the icon in points.
const SIDE: f64 = 18.0;

/// What the user asks of the app from outside its window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    /// To show its window: the menu's item, or the app opened again from Finder, Spotlight or the Dock.
    Show,
    /// To turn every font off.
    DeactivateAll,
    /// To turn a collection on or off: the [`Choice::id`] of the item picked.
    Collection(String),
    /// To quit.
    Quit,
}

/// An item of the Collections submenu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// Tells the item apart, also once the items moved.
    pub id: String,
    pub title: String,
    pub check: Check,
    pub enabled: bool,
}

/// The mark beside an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Off,
    On,
    Mixed,
}

/// Told what the user asks, on the main thread.
type Answer = Box<dyn Fn(Asked)>;

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class doesn't implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Answer]
    struct Target;

    impl Target {
        // SAFETY: an action takes its sender, which may be nil, and returns nothing.
        #[unsafe(method(showApp:))]
        fn show_app(&self, _sender: Option<&AnyObject>) {
            (self.ivars())(Asked::Show);
        }

        // SAFETY: as `showApp:`.
        #[unsafe(method(deactivateAll:))]
        fn deactivate_all(&self, _sender: Option<&AnyObject>) {
            (self.ivars())(Asked::DeactivateAll);
        }

        // SAFETY: as `showApp:`.
        #[unsafe(method(pickCollection:))]
        fn pick_collection(&self, sender: Option<&AnyObject>) {
            let item = sender.and_then(|sender| sender.downcast_ref::<NSMenuItem>());
            let id = item.and_then(|item| item.representedObject()).and_then(|object| object.downcast::<NSString>().ok());
            if let Some(id) = id {
                (self.ivars())(Asked::Collection(id.to_string()));
            }
        }

        // SAFETY: as `showApp:`.
        #[unsafe(method(quitApp:))]
        fn quit_app(&self, _sender: Option<&AnyObject>) {
            (self.ivars())(Asked::Quit);
        }

        // SAFETY: a handler of Apple events takes the event and its reply, and returns nothing.
        #[unsafe(method(reopenApp:withReplyEvent:))]
        fn reopen_app(&self, _event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            (self.ivars())(Asked::Show);
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker, answer: Answer) -> Retained<Self> {
        let target = mtm.alloc::<Self>().set_ivars(answer);
        // SAFETY: NSObject's `init` takes nothing and completes the object.
        unsafe { msg_send![super(target), init] }
    }

    /// An item of the menu that calls `action`, one of this class's; without one it is for a submenu,
    /// for which AppKit sets its own action.
    fn item(&self, mtm: MainThreadMarker, action: Option<Sel>) -> Retained<NSMenuItem> {
        let empty = NSString::new();
        // SAFETY: `action` is a selector of this class with an action's signature.
        let item = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), &empty, action, &empty) };
        if action.is_some() {
            // SAFETY: the item keeps no reference to its target, which `MenuBarIcon` holds as long as the item.
            unsafe { item.setTarget(Some(self)) };
        }
        item
    }
}

thread_local! {
    /// The target that answers the reopen event. The event manager keeps no reference to it, so it stays
    /// here for as long as the app runs, also once its icon is gone.
    static REOPENS: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
}

/// Has `target` answer the event Finder, Spotlight, Launchpad, the Dock and `open` send when the user
/// opens the app while it runs. It takes the place of AppKit's own answer, which brings back a
/// minimized window but not a hidden one.
fn answer_reopen(target: Retained<Target>) {
    let manager = NSAppleEventManager::sharedAppleEventManager();
    let (class, id) = (u32::from_be_bytes(*b"aevt"), u32::from_be_bytes(*b"rapp"));
    // SAFETY: the selector is `Target`'s, with the signature the manager calls, the codes are the
    // four-character codes it takes, and `REOPENS` keeps the target.
    unsafe {
        let _: () =
            msg_send![&*manager, setEventHandler: &*target, andSelector: sel!(reopenApp:withReplyEvent:), forEventClass: class, andEventID: id];
    }
    // After the manager has the new one, as this lets go of the one before.
    REOPENS.set(Some(target));
}

/// The app's icon in the menu bar, until it is dropped.
pub struct MenuBarIcon {
    status: Retained<NSStatusItem>,
    show: Retained<NSMenuItem>,
    deactivate_all: Retained<NSMenuItem>,
    /// The item that opens `submenu`.
    collections: Retained<NSMenuItem>,
    submenu: Retained<NSMenu>,
    /// The items of `submenu` with their [`Choice::id`]s, in its order.
    entries: Vec<(String, Retained<NSMenuItem>)>,
    quit: Retained<NSMenuItem>,
    /// Called by the items, which keep no reference to it.
    target: Retained<Target>,
}

impl MenuBarIcon {
    /// Puts the icon in the menu bar: the template image `png`, named `name`. A click opens its menu,
    /// whose labels [`MenuBarIcon::label`] gives. `answer` is told what the user picks there, and when
    /// the user opens the running app again. Main thread only.
    pub fn new(png: &[u8], name: &str, answer: impl Fn(Asked) + 'static) -> Result<Self, String> {
        let mtm = MainThreadMarker::new().ok_or("the menu bar is reached from the main thread only")?;
        let name = NSString::from_str(name);
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png)).ok_or("the icon can't be read")?;
        image.setSize(NSSize::new(SIDE, SIDE));
        image.setTemplate(true);
        // What a screen reader says for the icon.
        image.setAccessibilityDescription(Some(&name));

        let target = Target::new(mtm, Box::new(answer));
        let (show, quit) = (target.item(mtm, Some(sel!(showApp:))), target.item(mtm, Some(sel!(quitApp:))));
        let (deactivate_all, collections) = (target.item(mtm, Some(sel!(deactivateAll:))), target.item(mtm, None));
        let (menu, submenu) = (NSMenu::new(mtm), NSMenu::new(mtm));
        // Otherwise AppKit enables every item whose target answers its action.
        menu.setAutoenablesItems(false);
        submenu.setAutoenablesItems(false);
        collections.setSubmenu(Some(&submenu));
        deactivate_all.setEnabled(false);
        collections.setEnabled(false);
        for item in [&show, &NSMenuItem::separatorItem(mtm), &deactivate_all, &collections, &NSMenuItem::separatorItem(mtm), &quit] {
            menu.addItem(item);
        }

        let bar = NSStatusBar::systemStatusBar();
        let status = bar.statusItemWithLength(NSVariableStatusItemLength);
        let Some(button) = status.button(mtm) else {
            bar.removeStatusItem(&status);
            return Err("macOS gave no place in the menu bar".to_owned());
        };
        button.setImage(Some(&image));
        button.setToolTip(Some(&name));
        status.setMenu(Some(&menu));
        answer_reopen(target.clone());
        Ok(MenuBarIcon { status, show, deactivate_all, collections, submenu, entries: Vec::new(), quit, target })
    }

    /// The labels of the menu's own items.
    pub fn label(&self, show: &str, deactivate_all: &str, collections: &str, quit: &str) {
        self.show.setTitle(&NSString::from_str(show));
        self.deactivate_all.setTitle(&NSString::from_str(deactivate_all));
        self.collections.setTitle(&NSString::from_str(collections));
        // A submenu shows the title of its item, and a screen reader may read the submenu's own.
        self.submenu.setTitle(&NSString::from_str(collections));
        self.quit.setTitle(&NSString::from_str(quit));
    }

    /// Whether Deactivate All can be picked, and the collections' items. An open menu stays open:
    /// its items change in place, and are replaced only when the collections or their order changed.
    pub fn update(&mut self, deactivate_all: bool, choices: &[Choice]) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        self.deactivate_all.setEnabled(deactivate_all);
        if !self.entries.iter().map(|(id, _)| id).eq(choices.iter().map(|choice| &choice.id)) {
            self.submenu.removeAllItems();
            self.entries.clear();
            for choice in choices {
                let item = self.target.item(mtm, Some(sel!(pickCollection:)));
                let id = NSString::from_str(&choice.id);
                let object: &AnyObject = &id;
                // SAFETY: the object is a string, which `pickCollection:` reads as one.
                unsafe { item.setRepresentedObject(Some(object)) };
                self.submenu.addItem(&item);
                self.entries.push((choice.id.clone(), item));
            }
        }
        for ((_, item), choice) in self.entries.iter().zip(choices) {
            item.setTitle(&NSString::from_str(&choice.title));
            item.setState(match choice.check {
                Check::Off => NSControlStateValueOff,
                Check::On => NSControlStateValueOn,
                Check::Mixed => NSControlStateValueMixed,
            });
            item.setEnabled(choice.enabled);
        }
        self.collections.setEnabled(!choices.is_empty());
    }
}

impl Drop for MenuBarIcon {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status);
    }
}

/// Whether macOS opens the app again at login when it ran at log out. It counts the calls, so one that
/// turns it back on follows each that turned it off. Does nothing off the main thread.
pub fn relaunch_at_login(on: bool) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    if on {
        app.enableRelaunchOnLogin();
    } else {
        app.disableRelaunchOnLogin();
    }
}

/// Gives the app its icon in the Dock, brings it back from hiding and gives it the focus, or takes the icon away and
/// hides the app, which gives the focus to the app used before. Does nothing off the main thread.
pub fn show_in_dock(shown: bool) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    if shown {
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.unhide(None);
        // A minimized window doesn't take the focus from another app as it comes back.
        #[allow(deprecated, reason = "its replacement needs macOS 14")]
        app.activateIgnoringOtherApps(true);
    } else {
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.hide(None);
    }
}
