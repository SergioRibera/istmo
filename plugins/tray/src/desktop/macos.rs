//! macOS: `NSStatusItem` + `NSMenu`, on the main thread.
//!
//! Other threads only post a wake to the main queue (asynchronously, so a
//! caller never waits for the main thread). The app must run the main
//! run loop: winit / eframe do, tray-only apps call
//! [`crate::run_event_loop`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use istmo_menu::{CheckState, ItemId, ItemKind, Label, Menu, MenuNode, Modifiers, Shortcut};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSCellImagePosition, NSControlStateValueMixed,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventMask, NSEventModifierFlags,
    NSEventType, NSImage, NSMenu, NSMenuDelegate, NSMenuItem, NSMenuItemBadge, NSScreen,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObject, NSObjectProtocol, NSPoint, NSSize, NSString};

use crate::engine::{Backend, Dirty, Hit, Key, MenuDirty, Shared, TrayState};
use crate::image::DecodedIcon;
use crate::{
    Anchor, AnchorPrecision, Event, EventSupport, HostState, MenuSupport, Orientation, Pointer,
    PrimaryAction, Rect, ScrollDelta, Support, TrayBackend, TrayCapabilities, TrayError,
};

/// Menu bar icon height, in points.
const BAR_ICON: f64 = 18.0;
/// Menu item icon size, in points.
const ITEM_ICON: f64 = 16.0;

struct Mac {
    shared: Weak<Shared>,
    /// A wake is queued on the main queue and has not run yet.
    queued: Arc<AtomicBool>,
}

impl Backend for Mac {
    fn capabilities(&self) -> TrayCapabilities {
        capabilities()
    }

    fn wake(&self) {
        if self.queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let shared = self.shared.clone();
        let queued = Arc::clone(&self.queued);
        dispatch2::DispatchQueue::main().exec_async(move || {
            queued.store(false, Ordering::Release);
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            if let Some(shared) = shared.upgrade() {
                apply_pending(mtm, &shared);
            }
        });
    }
}

#[expect(clippy::unnecessary_wraps, reason = "has the `StartBackend` signature")]
pub(crate) fn start(shared: &Arc<Shared>) -> Result<Arc<dyn Backend>, TrayError> {
    // The menu bar is always there.
    shared.set_host(HostState::Available);
    Ok(Arc::new(Mac {
        shared: Arc::downgrade(shared),
        queued: Arc::new(AtomicBool::new(false)),
    }))
}

/// Runs the application's main run loop as a menu bar app (no Dock icon,
/// not in the app switcher) until [`quit`].
///
/// # Panics
///
/// When called off the main thread.
pub(crate) fn run_event_loop() {
    let mtm = MainThreadMarker::new().expect("run_event_loop must be called on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    let _changed = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.run();
}

/// Makes [`run_event_loop`] return. Callable from any thread.
pub(crate) fn quit() {
    dispatch2::DispatchQueue::main().exec_async(|| {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        app.stop(None);
        // `stop:` takes effect once the loop handles an event: post one.
        if let Some(event) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::ApplicationDefined,
            NSPoint::ZERO,
            NSEventModifierFlags(0),
            0.0,
            0,
            None,
            0,
            0,
            0,
        ) {
            app.postEvent_atStart(&event, true);
        }
    });
}

thread_local! {
    /// The main thread's status items.
    static ITEMS: RefCell<HashMap<Key, Item>> = RefCell::new(HashMap::new());
    /// `NSImage`s per decoded icon and size in points, so an animation
    /// encodes each frame once. Dropped once the icon is gone.
    static IMAGES: RefCell<HashMap<(usize, u64), CachedImage>> = RefCell::new(HashMap::new());
    /// The radio items' on-state dot.
    static RADIO_DOT: RefCell<Option<Retained<NSImage>>> = const { RefCell::new(None) };
    /// The scroll-wheel monitor, installed with the first status item.
    static SCROLL_MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

struct CachedImage {
    icon: Weak<DecodedIcon>,
    image: Retained<NSImage>,
}

/// Scroll steps per line, as KDE and Win32 count a wheel notch.
const STEPS_PER_LINE: f64 = 120.0;
/// Trackpad (precise) deltas are in points; about this many per line.
const POINTS_PER_LINE: f64 = 10.0;

/// One status item and what it was built from.
struct Item {
    status: Retained<NSStatusItem>,
    target: Retained<Target>,
    menu: Retained<NSMenu>,
    menu_items: HashMap<ItemId, Retained<NSMenuItem>>,
    primary: PrimaryAction,
}

impl Drop for Item {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status);
    }
}

fn apply_pending(mtm: MainThreadMarker, shared: &Arc<Shared>) {
    for (tray, dirty) in shared.take_pending() {
        apply(mtm, shared, tray, &dirty);
    }
    IMAGES.with(|images| {
        images
            .borrow_mut()
            .retain(|_, cached| cached.icon.strong_count() > 0);
    });
}

fn apply(mtm: MainThreadMarker, shared: &Arc<Shared>, tray: Key, dirty: &Dirty) {
    if dirty.removed {
        // Dropped outside the map borrow: removing the item may call
        // back into the menu delegate.
        let removed = ITEMS.with(|items| items.borrow_mut().remove(&tray));
        drop(removed);
        if !dirty.added {
            return;
        }
    }
    if dirty.added {
        let Some(item) = create(mtm, shared, tray) else {
            return;
        };
        let replaced = ITEMS.with(|items| items.borrow_mut().insert(tray, item));
        drop(replaced);
        return;
    }
    ITEMS.with(|items| {
        let items = items.borrow();
        let Some(item) = items.get(&tray) else {
            return;
        };
        let state = shared.lock();
        let Some(entry) = state.trays.get(&tray) else {
            return;
        };
        if dirty.icon || dirty.title {
            set_button(mtm, item, entry);
        }
        if dirty.tooltip {
            set_tooltip(mtm, item, entry);
        }
        if dirty.visible {
            item.status.setVisible(entry.visible);
        }
        match &dirty.menu {
            MenuDirty::Clean => {}
            MenuDirty::Patches(patches) => {
                for patch in patches {
                    if let (Some(node), Some(menu_item)) =
                        (entry.menu.get(patch.id), item.menu_items.get(&patch.id))
                    {
                        configure(menu_item, node, entry);
                    }
                }
            }
            MenuDirty::Rebuild => {
                drop(items);
                rebuild_menu(mtm, tray, entry);
            }
        }
        drop(state);
    });
}

fn create(mtm: MainThreadMarker, shared: &Arc<Shared>, tray: Key) -> Option<Item> {
    let state = shared.lock();
    let entry = state.trays.get(&tray)?;
    let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    status.setAutosaveName(Some(&NSString::from_str(&entry.id)));
    install_scroll_monitor();
    let target = Target::new(mtm, Arc::downgrade(shared), tray);
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    menu.setDelegate(Some(ProtocolObject::from_ref(&*target)));
    let mut item = Item {
        status,
        target,
        menu,
        menu_items: HashMap::new(),
        primary: entry.primary,
    };
    fill_menu(
        mtm,
        &item.menu,
        &mut item.menu_items,
        &item.target,
        &entry.menu,
        None,
        entry,
    );
    match entry.primary {
        PrimaryAction::Activate => {
            if let Some(button) = item.status.button(mtm) {
                // SAFETY: the target outlives the button (both live in
                // `Item`, the button is removed with the status item) and
                // `buttonClicked:` takes one object argument.
                unsafe {
                    button.setTarget(Some(&item.target));
                }
                // SAFETY: as above.
                unsafe {
                    button.setAction(Some(sel!(buttonClicked:)));
                }
                let _old = button.sendActionOn(
                    NSEventMask::LeftMouseUp
                        | NSEventMask::RightMouseUp
                        | NSEventMask::OtherMouseUp,
                );
            }
        }
        // `ShowMenu`, and actions added later.
        _ => item.status.setMenu(Some(&item.menu)),
    }
    set_button(mtm, &item, entry);
    set_tooltip(mtm, &item, entry);
    item.status.setVisible(entry.visible);
    drop(state);
    Some(item)
}

fn rebuild_menu(mtm: MainThreadMarker, tray: Key, entry: &TrayState) {
    ITEMS.with(|items| {
        let mut items = items.borrow_mut();
        let Some(item) = items.get_mut(&tray) else {
            return;
        };
        item.menu.removeAllItems();
        item.menu_items.clear();
        let Item {
            menu,
            menu_items,
            target,
            ..
        } = item;
        fill_menu(mtm, menu, menu_items, target, &entry.menu, None, entry);
    });
}

fn image(icon: &Arc<DecodedIcon>, points: f64) -> Option<Retained<NSImage>> {
    let key = (Arc::as_ptr(icon) as usize, points.to_bits());
    let cached = IMAGES.with(|images| {
        images
            .borrow()
            .get(&key)
            // A dead entry's address may belong to a new icon.
            .filter(|cached| cached.icon.upgrade().is_some_and(|c| Arc::ptr_eq(&c, icon)))
            .map(|cached| cached.image.clone())
    });
    if cached.is_some() {
        return cached;
    }
    let image = make_image(icon, points)?;
    IMAGES.with(|images| {
        images.borrow_mut().insert(
            key,
            CachedImage {
                icon: Arc::downgrade(icon),
                image: image.clone(),
            },
        )
    });
    Some(image)
}

fn make_image(icon: &DecodedIcon, points: f64) -> Option<Retained<NSImage>> {
    let image = if let Some(name) = icon.name() {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            None,
        )?
    } else {
        // Two device pixels per point: sharp on Retina, scaled down
        // by AppKit elsewhere.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "icon sizes are small positive constants"
        )]
        let pixels = (points * 2.0) as u32;
        let png = icon.raster(pixels)?.to_png();
        NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png))?
    };
    image.setSize(NSSize::new(points, points));
    image.setTemplate(icon.is_template());
    Some(image)
}

fn set_button(mtm: MainThreadMarker, item: &Item, entry: &TrayState) {
    let Some(button) = item.status.button(mtm) else {
        return;
    };
    button.setImage(image(entry.icon.frame(), BAR_ICON).as_deref());
    let title = entry.title.as_deref().unwrap_or_default();
    button.setTitle(&NSString::from_str(title));
    button.setImagePosition(if title.is_empty() {
        NSCellImagePosition::ImageOnly
    } else {
        NSCellImagePosition::ImageLeft
    });
}

fn set_tooltip(mtm: MainThreadMarker, item: &Item, entry: &TrayState) {
    let Some(button) = item.status.button(mtm) else {
        return;
    };
    let text = entry.tooltip.as_ref().map(|tip| {
        tip.body.as_ref().map_or_else(
            || NSString::from_str(&tip.title),
            |body| NSString::from_str(&format!("{}\n{body}", tip.title)),
        )
    });
    button.setToolTip(text.as_deref());
}

fn fill_menu(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    menu_items: &mut HashMap<ItemId, Retained<NSMenuItem>>,
    target: &Target,
    model: &Menu,
    parent: Option<ItemId>,
    entry: &TrayState,
) {
    for node in model.children(parent) {
        let menu_item = if matches!(node.kind, ItemKind::Separator) {
            NSMenuItem::separatorItem(mtm)
        } else if matches!(node.kind, ItemKind::Header) && has_section_headers() {
            NSMenuItem::sectionHeaderWithTitle(&NSString::from_str(&label(node)), mtm)
        } else {
            let (key, modifiers) = node.shortcut.as_ref().map_or_else(
                || (String::new(), NSEventModifierFlags::empty()),
                key_equivalent,
            );
            // SAFETY: `itemClicked:` takes one object argument; the
            // target set below outlives the item (both live in `Item`).
            let menu_item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&label(node)),
                    Some(sel!(itemClicked:)),
                    &NSString::from_str(&key),
                )
            };
            menu_item.setKeyEquivalentModifierMask(modifiers);
            // SAFETY: as above.
            unsafe { menu_item.setTarget(Some(target)) };
            menu_item.setTag(isize::try_from(node.id.value).unwrap_or(isize::MAX));
            menu_item
        };
        configure(&menu_item, node, entry);
        if matches!(node.kind, ItemKind::Submenu) {
            let submenu = NSMenu::new(mtm);
            submenu.setAutoenablesItems(false);
            fill_menu(
                mtm,
                &submenu,
                menu_items,
                target,
                model,
                Some(node.id),
                entry,
            );
            menu_item.setSubmenu(Some(&submenu));
        }
        menu.addItem(&menu_item);
        menu_items.insert(node.id, menu_item);
    }
}

/// The text shown (mnemonics have no meaning in macOS menus).
fn label(node: &MenuNode) -> String {
    Label::parse(&node.label).text().to_owned()
}

/// `sectionHeaderWithTitle:` exists (macOS 14).
fn has_section_headers() -> bool {
    NSMenuItem::class()
        .metaclass()
        .responds_to(sel!(sectionHeaderWithTitle:))
}

/// Applies every property of `node` that can change in place.
fn configure(menu_item: &NSMenuItem, node: &MenuNode, entry: &TrayState) {
    if matches!(node.kind, ItemKind::Separator) {
        menu_item.setHidden(!node.visible);
        return;
    }
    menu_item.setTitle(&NSString::from_str(&label(node)));
    menu_item.setEnabled(node.enabled && !matches!(node.kind, ItemKind::Header));
    menu_item.setHidden(!node.visible);
    match node.kind {
        ItemKind::Check(check) => menu_item.setState(match check.state {
            CheckState::On => NSControlStateValueOn,
            CheckState::Off => NSControlStateValueOff,
            // `Mixed`, and states added later.
            _ => NSControlStateValueMixed,
        }),
        ItemKind::Radio(radio) => {
            menu_item.setState(if radio.selected {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            let dot = radio_dot();
            // SAFETY: the image is retained by the item.
            unsafe { menu_item.setOnStateImage(dot.as_deref()) };
        }
        // Actions, submenus, headers, and kinds added later.
        _ => {}
    }
    let icon = entry
        .item_icons
        .get(&node.id)
        .and_then(|icon| image(icon, ITEM_ICON));
    menu_item.setImage(icon.as_deref());
    if menu_item.respondsToSelector(sel!(setSubtitle:)) {
        let subtitle = node.subtitle.as_deref().map(NSString::from_str);
        menu_item.setSubtitle(subtitle.as_deref());
    }
    if menu_item.respondsToSelector(sel!(setBadge:)) {
        let badge = node.badge.as_deref().map(|text| {
            // SAFETY: `initWithString:` takes an `NSString`; the badge
            // class exists wherever `setBadge:` does.
            let badge: Retained<NSMenuItemBadge> = unsafe {
                msg_send![NSMenuItemBadge::alloc(), initWithString: &*NSString::from_str(text)]
            };
            badge
        });
        menu_item.setBadge(badge.as_deref());
    }
}

fn radio_dot() -> Option<Retained<NSImage>> {
    RADIO_DOT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let dot = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("circle.fill"),
                None,
            )?;
            dot.setSize(NSSize::new(6.0, 6.0));
            *slot = Some(dot);
        }
        slot.clone()
    })
}

/// Watches scroll-wheel events for the ones over a status item. Status
/// item windows belong to the app, so a local monitor sees them; the
/// event is always passed on.
fn install_scroll_monitor() {
    SCROLL_MONITOR.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return;
        }
        let handler = block2::RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a live event for the duration of the
            // call.
            on_scroll(unsafe { event.as_ref() });
            event.as_ptr()
        });
        // SAFETY: the handler returns the event it was given, a valid
        // pointer; AppKit copies the block.
        *slot = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::ScrollWheel,
                &handler,
            )
        };
    });
}

fn on_scroll(event: &NSEvent) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(window) = event.window(mtm) else {
        return;
    };
    let target = ITEMS.with(|items| {
        let items = items.try_borrow().ok()?;
        items
            .values()
            .find(|item| {
                item.status
                    .button(mtm)
                    .and_then(|button| button.window())
                    .is_some_and(|w| Retained::as_ptr(&w) == Retained::as_ptr(&window))
            })
            .map(|item| item.target.clone())
    });
    let Some(target) = target else {
        return;
    };
    let per_unit = if event.hasPreciseScrollingDeltas() {
        STEPS_PER_LINE / POINTS_PER_LINE
    } else {
        STEPS_PER_LINE
    };
    // AppKit's deltas are positive up / left, flipped once more with
    // natural scrolling; the event says down / right is positive.
    let sign = if event.isDirectionInvertedFromDevice() {
        1.0
    } else {
        -1.0
    };
    for (delta, orientation) in [
        (event.scrollingDeltaY(), Orientation::Vertical),
        (event.scrollingDeltaX(), Orientation::Horizontal),
    ] {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "rounded wheel steps fit an i32"
        )]
        let delta = (delta * per_unit * sign).round() as i32;
        if delta != 0 {
            target.emit(&Event::Scroll(ScrollDelta { delta, orientation }));
        }
    }
}

fn key_equivalent(shortcut: &Shortcut) -> (String, NSEventModifierFlags) {
    let mut flags = NSEventModifierFlags::empty();
    for (bit, flag) in [
        (Modifiers::SHIFT, NSEventModifierFlags::Shift),
        (Modifiers::CONTROL, NSEventModifierFlags::Control),
        (Modifiers::ALT, NSEventModifierFlags::Option),
        (Modifiers::SUPER, NSEventModifierFlags::Command),
    ] {
        if shortcut.modifiers.contains(bit) {
            flags |= flag;
        }
    }
    let named = |code: u32| char::from_u32(code).map(String::from);
    let key = match shortcut.key.as_str() {
        "Enter" => Some("\r".to_owned()),
        "Escape" => Some("\u{1b}".to_owned()),
        "Tab" => Some("\t".to_owned()),
        "Space" => Some(" ".to_owned()),
        "Backspace" => Some("\u{8}".to_owned()),
        "Delete" => Some("\u{7f}".to_owned()),
        "Up" => named(0xF700),
        "Down" => named(0xF701),
        "Left" => named(0xF702),
        "Right" => named(0xF703),
        "Insert" => named(0xF727),
        "Home" => named(0xF729),
        "End" => named(0xF72B),
        "PageUp" => named(0xF72C),
        "PageDown" => named(0xF72D),
        key => key
            .strip_prefix('F')
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| (1..=24).contains(n))
            .and_then(|n| named(0xF704 + n - 1))
            .or_else(|| Some(key.to_lowercase())),
    };
    (key.unwrap_or_default(), flags)
}

/// The status item's frame, in physical pixels from the top-left of the
/// main screen.
fn anchor(mtm: MainThreadMarker, status: &NSStatusItem) -> Option<Anchor> {
    let window = status.button(mtm)?.window()?;
    let frame = window.frame();
    let scale = window.backingScaleFactor();
    let screens = NSScreen::screens(mtm);
    let main_height = screens.firstObject()?.frame().size.height;
    let top = main_height - (frame.origin.y + frame.size.height);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "screen coordinates fit an i32; sizes are positive"
    )]
    let rect = Rect {
        x: (frame.origin.x * scale).round() as i32,
        y: (top * scale).round() as i32,
        width: (frame.size.width * scale).round() as u32,
        height: (frame.size.height * scale).round() as u32,
    };
    Some(Anchor {
        rect,
        scale,
        precision: AnchorPrecision::IconRect,
    })
}

struct TargetIvars {
    shared: Weak<Shared>,
    tray: Key,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; the target does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "IstmoTrayTarget"]
    #[ivars = TargetIvars]
    struct Target;

    impl Target {
        #[unsafe(method(itemClicked:))]
        fn item_clicked(&self, sender: &NSMenuItem) {
            let Some(shared) = self.ivars().shared.upgrade() else {
                return;
            };
            if let Ok(item) = u32::try_from(sender.tag()) {
                shared.activate_item(self.ivars().tray, ItemId::from(item));
            }
        }

        #[unsafe(method(buttonClicked:))]
        fn button_clicked(&self, _sender: &AnyObject) {
            self.on_button();
        }
    }

    unsafe impl NSObjectProtocol for Target {}

    unsafe impl NSMenuDelegate for Target {
        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _menu: &NSMenu) {
            self.emit(&Event::MenuOpened);
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _menu: &NSMenu) {
            self.emit(&Event::MenuClosed);
            let tray = self.ivars().tray;
            // With `Activate` the menu is attached only while a right
            // click shows it.
            ITEMS.with(|items| {
                if let Ok(items) = items.try_borrow()
                    && let Some(item) = items.get(&tray)
                    && item.primary == PrimaryAction::Activate
                {
                    item.status.setMenu(None);
                }
            });
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker, shared: Weak<Shared>, tray: Key) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars { shared, tray });
        // SAFETY: `NSObject`'s `init` on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }

    fn emit(&self, event: &Event<Hit>) {
        if let Some(shared) = self.ivars().shared.upgrade() {
            shared.emit(self.ivars().tray, event);
        }
    }

    /// A click on the status button with `PrimaryAction::Activate`.
    fn on_button(&self) {
        let mtm = self.mtm();
        let (kind, clicks) = NSApplication::sharedApplication(mtm)
            .currentEvent()
            .map_or((None, 1), |event| {
                (Some(event.r#type()), event.clickCount())
            });
        let tray = self.ivars().tray;
        let found = ITEMS.with(|items| {
            let items = items.try_borrow().ok()?;
            let item = items.get(&tray)?;
            Some((item.status.clone(), item.menu.clone()))
        });
        let Some((status, menu)) = found else {
            return;
        };
        let pointer = Pointer {
            anchor: anchor(mtm, &status),
        };
        match kind {
            Some(NSEventType::RightMouseUp) => {
                status.setMenu(Some(&menu));
                if let Some(button) = status.button(mtm) {
                    // SAFETY: a click on our own button with no sender.
                    unsafe { button.performClick(None) };
                }
            }
            Some(NSEventType::OtherMouseUp) => self.emit(&Event::SecondaryClick(pointer)),
            // The second click of a double click: the first one already
            // sent `Activate`. Activates the default item, as Windows does.
            _ if clicks >= 2 => {
                self.emit(&Event::DoubleClick(pointer));
                self.activate_default();
            }
            _ => self.emit(&Event::Click(pointer)),
        }
    }

    fn activate_default(&self) {
        let Some(shared) = self.ivars().shared.upgrade() else {
            return;
        };
        let tray = self.ivars().tray;
        let default = shared.lock().trays.get(&tray).and_then(|entry| {
            entry
                .menu
                .nodes()
                .iter()
                .find(|node| node.is_default && node.enabled && node.visible)
                .map(|node| node.id)
        });
        if let Some(item) = default {
            shared.activate_item(tray, item);
        }
    }
}

const fn capabilities() -> TrayCapabilities {
    TrayCapabilities {
        backend: TrayBackend::AppKit,
        host: HostState::Available,
        max_items: None,
        min_frame_ms: 16,
        image_names: Support::Native,
        template_images: Support::Native,
        title: Support::Native,
        tooltip_body: Support::Emulated,
        menu: MenuSupport {
            check: Support::Native,
            mixed: Support::Native,
            radio: Support::Emulated,
            item_icons: Support::Native,
            shortcuts: Support::Native,
            header: Support::Native,
            subtitle: Support::Native,
            badge: Support::Native,
            default_item: Support::Emulated,
            mnemonics: Support::Unsupported,
            live_while_open: Support::Native,
        },
        events: EventSupport {
            activate: Support::Native,
            secondary: Support::Native,
            double_click: Support::Native,
            scroll: Support::Native,
            menu_open_close: Support::Native,
        },
        anchor: Some(AnchorPrecision::IconRect),
    }
}
