#![allow(deprecated, unexpected_cfgs)] // objc2 bindings trigger unexpected_cfgs; deprecated activation API is used for parity.

use super::daemon::{Command, HostRuntime, Snapshot};
use crate::images::{
    image_display_action, ImageConsumer, ImageDisplayAction, ImageKey, ImageLookup, ImageRequest,
    ImageService,
};
use crate::popup::{compute_popup_frame, Rect, POPUP_GAP};
use barman_core::{
    BarConfig, BarDisplays, Content, ContentMetrics, FontSpec, Icon, IconKind, Item, ItemConfig,
    MenuItemSpec, NodeLayout, PopupTrigger, ResolvedContentNode, ResolvedStyle, Theme,
};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc, RwLock},
};

pub struct Session {
    pub bar: BarConfig,
    pub theme: barman_core::Theme,
    pub item_configs: std::collections::BTreeMap<String, barman_core::ItemConfig>,
    pub groups: [Vec<String>; 3],
    pub plugins: crate::staged_plugins::StagedPlugins,
    pub font_files: Vec<PathBuf>,
    pub publication: Option<crate::packages::Prepared>,
    pub diagnostics: Vec<String>,
    pub failed_plugins: Vec<(String, String)>,
}

type CandidateLoader = Arc<
    dyn Fn(
            &std::path::Path,
            Option<crate::management::Request>,
            Option<mpsc::Sender<String>>,
        ) -> Result<Session, String>
        + Send
        + Sync,
>;
type ControlReply = mpsc::Sender<Result<(), String>>;
struct PendingReload {
    result: mpsc::Receiver<Result<Session, String>>,
    reply: ControlReply,
    started: std::time::Instant,
}
struct PendingPublication {
    result: mpsc::Receiver<(Session, Result<(), String>)>,
    reply: ControlReply,
}

fn request_stop(
    reply: mpsc::Sender<Result<(), String>>,
    publication_in_progress: bool,
    deferred: &mut Vec<mpsc::Sender<Result<(), String>>>,
) -> bool {
    if publication_in_progress {
        if deferred.len() >= 16 {
            let _ = reply.send(Err(
                "shutdown is already waiting for package publication".into()
            ));
        } else {
            deferred.push(reply);
        }
        false
    } else {
        let _ = reply.send(Ok(()));
        true
    }
}

#[allow(clippy::too_many_arguments)]
fn start_candidate_load(
    reply: mpsc::Sender<Result<(), String>>,
    publication_in_progress: bool,
    reload_result: &mut Option<PendingReload>,
    reload_worker_gate: &ReloadWorkerGate,
    config_path: &std::path::Path,
    loader: &CandidateLoader,
    operation: Option<crate::management::Request>,
    progress: Option<mpsc::Sender<String>>,
) {
    if publication_in_progress {
        let _ = reply.send(Err("a package publication is in progress".into()));
    } else if reload_result.is_some() {
        let _ = reply.send(Err("a reload is already in progress".into()));
    } else if let Some(permit) = acquire_reload_worker(reload_worker_gate) {
        let (tx, rx) = mpsc::channel();
        let path = config_path.to_path_buf();
        let load = Arc::clone(loader);
        match std::thread::Builder::new()
            .name("barman-reload".into())
            .spawn(move || {
                let _permit = permit;
                let _ = tx.send(load(&path, operation, progress));
            }) {
            Ok(_) => {
                *reload_result = Some(PendingReload {
                    result: rx,
                    reply,
                    started: std::time::Instant::now(),
                })
            }
            Err(error) => {
                let _ = reply.send(Err(format!(
                    "cannot start candidate worker; active configuration unchanged: {error}"
                )));
            }
        }
    } else {
        let _ = reply.send(Err(
            "reload unavailable: a previous timed-out candidate is still loading; active configuration unchanged".into(),
        ));
    }
}

fn start_publication(
    candidate: Session,
    reply: mpsc::Sender<Result<(), String>>,
) -> Option<PendingPublication> {
    let (tx, rx) = mpsc::channel();
    let mut candidate = candidate;
    let Some(publication) = candidate.publication.take() else {
        let _ = reply.send(Err(
            "missing package publication; active configuration unchanged".into(),
        ));
        return None;
    };
    let spawn = std::thread::Builder::new()
        .name("barman-package-publication".into())
        .spawn(move || {
            let result = publication.commit();
            let _ = tx.send((candidate, result));
        });
    match spawn {
        Ok(_) => Some(PendingPublication { result: rx, reply }),
        Err(error) => {
            // Spawn failure means commit was never authorized/executed.
            let _ = reply.send(Err(format!(
                "package publication worker could not start; active configuration unchanged: {error}"
            )));
            None
        }
    }
}
const RELOAD_DEADLINE: std::time::Duration = std::time::Duration::from_secs(45);

type ReloadWorkerGate = Arc<std::sync::atomic::AtomicBool>;
struct ReloadWorkerPermit(ReloadWorkerGate);
impl Drop for ReloadWorkerPermit {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}
fn acquire_reload_worker(gate: &ReloadWorkerGate) -> Option<ReloadWorkerPermit> {
    gate.compare_exchange(
        false,
        true,
        std::sync::atomic::Ordering::AcqRel,
        std::sync::atomic::Ordering::Acquire,
    )
    .ok()
    .map(|_| ReloadWorkerPermit(Arc::clone(gate)))
}
fn reload_deadline_expired(started: std::time::Instant, now: std::time::Instant) -> bool {
    now.saturating_duration_since(started) >= RELOAD_DEADLINE
}

fn retire_timed_out_reload(reload_result: &mut Option<PendingReload>) {
    if let Some(pending) = reload_result.take() {
        let _ = pending.reply.send(Err(
            "reload exceeded the 45-second host deadline; active configuration unchanged".into(),
        ));
        // Dropping the receiver makes any eventual worker result unobservable.
    }
}

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationPresentationOptions,
    NSAttributedStringNSExtendedStringDrawing, NSBackingStoreType, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType,
    NSFloatingWindowLevel, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSImage,
    NSImageAlignment, NSImageFrameStyle, NSImageScaling, NSImageView, NSLigatureAttributeName,
    NSMenu, NSMenuItem, NSPanel, NSScreen, NSStringDrawing, NSStringDrawingOptions, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowLevel,
    NSWindowStyleMask,
};
use objc2_foundation::{
    NSAttributedString, NSAutoreleasePool, NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber,
    NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSUserDefaults,
};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    fn CTFontManagerRegisterFontsForURL(
        url: *const objc2_core_foundation::CFURL,
        scope: u32,
        error: *mut *const objc2_core_foundation::CFError,
    ) -> bool;
}

/// # Safety
/// Must run on the main thread inside a live Foundation autorelease pool; `paths` must be
/// valid filesystem paths and the caller must not retain returned CoreText state.
unsafe fn register_font_files(
    paths: &[PathBuf],
    registered: &mut std::collections::HashSet<PathBuf>,
) {
    for path in paths {
        if registered.contains(path) {
            continue;
        }
        let value = objc2_foundation::NSString::from_str(&path.to_string_lossy());
        let url = objc2_foundation::NSURL::fileURLWithPath(&value);
        let mut error = std::ptr::null();
        // NSURL and CFURL are toll-free bridged. This cast creates a borrowed CFURL pointer;
        // `url` retains the Objective-C object until CoreText registration returns.
        let borrowed_cf_url: *const objc2_core_foundation::CFURL =
            objc2::rc::Retained::as_ptr(&url).cast();
        // SAFETY: the live NSURL supplies a toll-free bridged CFURL; error is a writable
        // out parameter and scope 1 is kCTFontManagerScopeProcess.
        let ok = unsafe { CTFontManagerRegisterFontsForURL(borrowed_cf_url, 1, &mut error) };
        let already_registered = std::ptr::NonNull::new(error.cast_mut()).is_some_and(|error| {
            // SAFETY: CoreText returns a +1 CFError through this out parameter.
            let error = unsafe { objc2_core_foundation::CFRetained::from_raw(error) };
            // kCTFontManagerErrorAlreadyRegistered, as defined in CTFontManagerErrors.h.
            error.code() == 105
        });
        if ok || already_registered {
            registered.insert(path.clone());
        } else {
            eprintln!(
                "barman: cannot register font {}; using fallback",
                path.display()
            );
        }
    }
}

/// Run AppKit on the main thread while Lua callbacks remain on dedicated workers.
/// The event loop polls bounded plugin result slots and never waits for Lua.
fn dispatch_animation_events(
    plugins: &[barman_plugin::PluginHandle],
    failed: &std::collections::HashSet<String>,
    now: std::time::Instant,
    next_animation: &mut std::collections::BTreeMap<String, (u64, std::time::Instant)>,
) {
    let opted_in: std::collections::BTreeSet<_> = plugins
        .iter()
        .filter_map(|plugin| {
            plugin
                .manifest
                .animation_interval_ms()
                .ok()
                .flatten()
                .map(|interval| (plugin.manifest.id.clone(), interval))
        })
        .collect();
    next_animation.retain(|id, _| opted_in.iter().any(|(plugin_id, _)| plugin_id == id));
    for plugin in plugins {
        if failed.contains(&plugin.manifest.id) {
            continue;
        }
        let Some((_, interval_ms)) = opted_in.iter().find(|(id, _)| id == &plugin.manifest.id)
        else {
            continue;
        };
        let state = next_animation.entry(plugin.manifest.id.clone()).or_insert((
            *interval_ms,
            now + std::time::Duration::from_millis(*interval_ms),
        ));
        if state.0 != *interval_ms {
            *state = (
                *interval_ms,
                now + std::time::Duration::from_millis(*interval_ms),
            );
        } else if now >= state.1 {
            let _ = plugin.try_event(barman_core::PluginEvent::animation());
            state.1 = now + std::time::Duration::from_millis(*interval_ms);
        }
    }
}

pub fn run_host(
    session: Session,
    mut runtime: HostRuntime,
    config_path: PathBuf,
    loader: CandidateLoader,
) -> Result<(), String> {
    let Session {
        mut bar,
        mut theme,
        mut item_configs,
        groups: mut group_ids,
        plugins,
        mut font_files,
        mut diagnostics,
        mut failed_plugins,
        publication: _, // The caller has already published the initial session.
    } = session;
    let mut registered_fonts = std::collections::HashSet::new();
    let commands = runtime
        .commands
        .take()
        .ok_or("host runtime command receiver was already taken")?;
    let snapshot = Arc::clone(&runtime.snapshot);
    let mut reload_result: Option<PendingReload> = None;
    let mut publication_result: Option<PendingPublication> = None;
    let mut deferred_stops = Vec::new();
    let mut stop_after_publication = false;
    let reload_worker_gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut failed = std::collections::HashSet::<String>::new();
    let mtm = MainThreadMarker::new().ok_or("AppKit host must run on the main thread")?;
    // SAFETY: this entry point has the main-thread marker and keeps the pool alive
    // for the host and all AppKit objects driven by this run loop.
    unsafe {
        let _pool = NSAutoreleasePool::new();
        register_font_files(&font_files, &mut registered_fonts);
        let app = NSApplication::sharedApplication(mtm);
        let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let mut height = f64::from(bar.height);
        let mut items: std::collections::BTreeMap<String, Item> = plugins
            .iter()
            .flat_map(|plugin| {
                plugin
                    .items
                    .iter()
                    .map(move |item| (item.qualified_id(&plugin.manifest.id), item.clone()))
            })
            .collect();
        let mut images = ImageService::new();
        let screens = current_screens(mtm, bar.displays, app.currentSystemPresentationOptions());
        if screens.is_empty() {
            return Err("AppKit did not report any screens".into());
        }
        let mut surfaces = create_bar_surfaces(
            &screens,
            mtm,
            height,
            &bar,
            &theme,
            &item_configs,
            &items,
            &group_ids,
            &mut images,
        )?;
        for diagnostic in images.take_diagnostics() {
            eprintln!("barman: {diagnostic}");
        }
        let mut hovered: Option<BarSelection> = None;
        let mut pressed: Option<BarSelection> = None;
        let mut open_popup: Option<OpenPopup> = None;
        let mut hovered_popup: Option<PointerSelection> = None;
        let mut pressed_popup: Option<PointerSelection> = None;
        let mut popup_close_deadline: Option<std::time::Instant> = None;
        let mut popup_pointer_inside = false;
        let mut mouse_buttons_down: usize = 0;
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        let mut plugins = plugins.activate();
        update_snapshot(
            &snapshot,
            &config_path,
            &plugins,
            "running",
            &failed,
            &failed_plugins,
            &diagnostics,
        );
        let mut next_screen_check =
            std::time::Instant::now() + std::time::Duration::from_millis(250);
        let mut next_tick = std::time::Instant::now();
        let mut next_animation = std::collections::BTreeMap::new();
        loop {
            let _iteration_pool = NSAutoreleasePool::new();
            let mut bar_repositioned = false;
            if std::time::Instant::now() >= next_screen_check {
                next_screen_check =
                    std::time::Instant::now() + std::time::Duration::from_millis(250);
                let screens =
                    current_screens(mtm, bar.displays, app.currentSystemPresentationOptions());
                if screen_configuration_changed(&surfaces, &screens) {
                    close_popup(
                        &mut open_popup,
                        &plugins,
                        &mut hovered_popup,
                        &mut pressed_popup,
                        &mut popup_close_deadline,
                        true,
                    );
                    popup_pointer_inside = false;
                    reset_bar_interaction(&plugins, &mut hovered, &mut pressed);
                    match create_bar_surfaces(
                        &screens,
                        mtm,
                        height,
                        &bar,
                        &theme,
                        &item_configs,
                        &items,
                        &group_ids,
                        &mut images,
                    ) {
                        Ok(mut next) => {
                            remove_bar_surfaces(&mut surfaces);
                            for surface in &next {
                                surface.window.setAcceptsMouseMovedEvents(true);
                            }
                            surfaces = std::mem::take(&mut next);
                        }
                        Err(error) => {
                            eprintln!("barman: screen update error: {error}");
                        }
                    }
                    for diagnostic in images.take_diagnostics() {
                        eprintln!("barman: {diagnostic}");
                    }
                } else {
                    for (surface, screen) in surfaces.iter_mut().zip(&screens) {
                        if surface.top_inset != screen.top_inset {
                            surface.top_inset = screen.top_inset;
                            surface.window.setFrame_display(
                                bar_window_frame(surface.screen_frame, height, surface.top_inset),
                                true,
                            );
                            pressed = None;
                            pressed_popup = None;
                            bar_repositioned = true;
                        }
                    }
                }
            }
            match commands.try_recv() {
                Ok(Command::Stop(reply)) => {
                    if request_stop(reply, publication_result.is_some(), &mut deferred_stops) {
                        break;
                    }
                }
                Ok(Command::Reload(reply)) => {
                    start_candidate_load(
                        reply,
                        publication_result.is_some(),
                        &mut reload_result,
                        &reload_worker_gate,
                        &config_path,
                        &loader,
                        None,
                        None,
                    );
                }
                Ok(Command::Manage(operation, reply, progress)) => {
                    start_candidate_load(
                        reply,
                        publication_result.is_some(),
                        &mut reload_result,
                        &reload_worker_gate,
                        &config_path,
                        &loader,
                        Some(operation),
                        Some(progress),
                    );
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if publication_result.is_some() {
                        stop_after_publication = true;
                    } else {
                        return Err("IPC command channel closed".into());
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
            if reload_result.as_ref().is_some_and(|pending| {
                reload_deadline_expired(pending.started, std::time::Instant::now())
            }) {
                retire_timed_out_reload(&mut reload_result);
            }
            let mut install = None;
            if let Some(outcome) = reload_result
                .as_ref()
                .map(|pending| pending.result.try_recv())
            {
                if !matches!(outcome, Err(mpsc::TryRecvError::Empty)) {
                    if let Some(pending) = reload_result.take() {
                        if reload_deadline_expired(pending.started, std::time::Instant::now()) {
                            let _ = pending.reply.send(Err("reload exceeded the 45-second host deadline; active configuration unchanged".into()));
                        } else {
                            match outcome {
                                Ok(Ok(candidate)) if candidate.publication.is_some() => {
                                    // This is the sole authorization point for publication.
                                    publication_result =
                                        start_publication(candidate, pending.reply);
                                }
                                Ok(Ok(candidate)) => install = Some((candidate, pending.reply)),
                                Ok(Err(error)) => {
                                    let _ = pending.reply.send(Err(format!(
                                        "reload rejected; active configuration unchanged: {error}"
                                    )));
                                }
                                Err(_) => {
                                    let _ = pending.reply.send(Err("reload worker exited without a candidate; active configuration unchanged".into()));
                                }
                            }
                        }
                    }
                }
            }
            let mut publication_finished = false;
            if let Some(outcome) = publication_result
                .as_ref()
                .map(|pending| pending.result.try_recv())
            {
                if !matches!(outcome, Err(mpsc::TryRecvError::Empty)) {
                    if let Some(pending) = publication_result.take() {
                        publication_finished = true;
                        match outcome {
                            Ok((candidate, Ok(()))) => install = Some((candidate, pending.reply)),
                            Ok((_, Err(error))) => {
                                let _ = pending.reply.send(Err(format!(
                                    "package publication: {error}; active UI configuration unchanged"
                                )));
                            }
                            Err(_) => {
                                // A worker exiting after authorization leaves an unknown outcome.
                                let _ = pending.reply.send(Err("package publication outcome is unknown; active UI configuration unchanged".into()));
                            }
                        }
                    }
                }
            }
            if let Some((candidate, reply)) = install {
                close_popup(
                    &mut open_popup,
                    &plugins,
                    &mut hovered_popup,
                    &mut pressed_popup,
                    &mut popup_close_deadline,
                    false,
                );
                popup_pointer_inside = false;
                reset_bar_interaction(&plugins, &mut hovered, &mut pressed);
                apply_session(
                    candidate,
                    &mut bar,
                    &mut theme,
                    &mut item_configs,
                    &mut plugins,
                    &mut items,
                    &mut group_ids,
                    &mut height,
                    &mut failed,
                    &mut diagnostics,
                    &mut failed_plugins,
                    &mut surfaces,
                    &mut images,
                    &mut font_files,
                    &mut registered_fonts,
                    &snapshot,
                    &config_path,
                );
                next_screen_check = std::time::Instant::now();
                let _ = reply.send(Ok(()));
            }
            if publication_finished && (stop_after_publication || !deferred_stops.is_empty()) {
                for stop in deferred_stops.drain(..) {
                    let _ = stop.send(Ok(()));
                }
                break;
            }
            // Process at most one AppKit event, with a short deadline so plugin
            // completions and timer ticks are applied without a blocking callback.
            let date = NSDate::dateWithTimeIntervalSinceNow(0.02);
            let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&date),
                NSDefaultRunLoopMode,
                true,
            );
            let mut interaction_changed = false;
            let mut popup_changed = false;
            let mut pending_popup_toggle: Option<BarSelection> = None;
            if let Some(event) = event {
                let modifiers = event_modifiers(&event);
                let screen_location = NSEvent::mouseLocation();
                let geometries: Vec<_> = surfaces
                    .iter()
                    .map(|surface| (surface.window.frame(), surface.placed.as_slice()))
                    .collect();
                let bar_selection =
                    locate_bar_pointer(&geometries, &items, height, screen_location);
                let inside_popup = open_popup
                    .as_ref()
                    .is_some_and(|open| pointer_inside_popup(open, screen_location));
                let popup_selection = open_popup
                    .as_ref()
                    .and_then(|open| locate_popup_pointer(open, screen_location));
                let on_popup_owner = bar_selection.as_ref().is_some_and(|bar| {
                    open_popup.as_ref().is_some_and(|open| {
                        open.bar_surface == bar.surface && open.item_id == bar.selection.item
                    })
                });
                if open_popup.is_some()
                    && !inside_popup
                    && !on_popup_owner
                    && matches!(
                        event.r#type(),
                        NSEventType::LeftMouseDown | NSEventType::RightMouseDown
                    )
                {
                    close_popup(
                        &mut open_popup,
                        &plugins,
                        &mut hovered_popup,
                        &mut pressed_popup,
                        &mut popup_close_deadline,
                        true,
                    );
                    popup_changed = true;
                    popup_pointer_inside = false;
                }
                let previous_pressed = pressed.clone();
                let previous_pressed_popup = pressed_popup.clone();
                match event.r#type() {
                    NSEventType::LeftMouseDown => {
                        if inside_popup {
                            pressed_popup =
                                popup_selection.filter(|selection| selection.node.is_some());
                            pressed = None;
                        } else {
                            pressed_popup = None;
                            pressed = bar_selection.clone();
                        }
                    }
                    NSEventType::LeftMouseUp => {
                        if let Some(selection) = pressed_popup.take() {
                            let release = if inside_popup { popup_selection } else { None };
                            if selection.node.is_some() && release.as_ref() == Some(&selection) {
                                dispatch_selection_event(
                                    &plugins,
                                    &selection,
                                    "click",
                                    Some(1),
                                    modifiers.clone(),
                                );
                            }
                        } else if let Some(selection) = pressed.take() {
                            if released_bar_click(&selection, bar_selection.as_ref()).is_some() {
                                dispatch_selection_event(
                                    &plugins,
                                    &selection.selection,
                                    "click",
                                    Some(1),
                                    modifiers.clone(),
                                );
                                if items
                                    .get(&selection.selection.item)
                                    .and_then(|item| item.popup.as_ref())
                                    .is_some_and(|popup| popup.trigger == PopupTrigger::Click)
                                {
                                    pending_popup_toggle = Some(selection);
                                }
                            }
                        }
                    }
                    NSEventType::RightMouseDown => {
                        if inside_popup {
                            if let Some(selection) = popup_selection {
                                if selection.node.is_some() {
                                    dispatch_selection_event(
                                        &plugins,
                                        &selection,
                                        "right_click",
                                        Some(2),
                                        modifiers.clone(),
                                    );
                                }
                            }
                        } else if let Some(selection) = bar_selection.clone() {
                            let id = selection.selection.item.clone();
                            if let Some(item) = items.get(&id) {
                                if item
                                    .popup
                                    .as_ref()
                                    .is_some_and(|popup| popup.trigger == PopupTrigger::RightClick)
                                {
                                    pending_popup_toggle = Some(selection);
                                } else if !item.menu.is_empty() {
                                    if let Some(surface) = surfaces.get(selection.surface) {
                                        let bar_frame = surface.window.frame();
                                        let local = NSPoint::new(
                                            screen_location.x - bar_frame.origin.x,
                                            screen_location.y - bar_frame.origin.y,
                                        );
                                        if let Some(action) = show_context_menu(
                                            &surface.content_view,
                                            local,
                                            &item.menu,
                                        ) {
                                            dispatch_item_event(
                                                &plugins,
                                                &id,
                                                "menu_action",
                                                None,
                                                Some(2),
                                                modifiers.clone(),
                                                Some(action),
                                            );
                                        }
                                    }
                                } else {
                                    dispatch_selection_event(
                                        &plugins,
                                        &selection.selection,
                                        "right_click",
                                        Some(2),
                                        modifiers.clone(),
                                    );
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if pressed != previous_pressed {
                    interaction_changed = true;
                }
                if pressed_popup != previous_pressed_popup {
                    popup_changed = true;
                }
                app.sendEvent(&event);
            }
            // Reconcile hover and popup pointer state from the current global
            // pointer position so enter/leave do not depend on continuous motion.
            let screen_location = NSEvent::mouseLocation();
            let geometries: Vec<_> = surfaces
                .iter()
                .map(|surface| (surface.window.frame(), surface.placed.as_slice()))
                .collect();
            let bar_pointer_selection =
                locate_bar_pointer(&geometries, &items, height, screen_location);
            interaction_changed |=
                update_bar_hover(&plugins, bar_pointer_selection.clone(), &mut hovered);
            let inside_popup_now = open_popup
                .as_ref()
                .is_some_and(|open| pointer_inside_popup(open, screen_location));
            let popup_hover_selection = open_popup
                .as_ref()
                .and_then(|open| locate_popup_pointer(open, screen_location))
                .filter(|selection| selection.node.is_some());
            popup_changed |= update_hover(&plugins, popup_hover_selection, &mut hovered_popup);
            if inside_popup_now != popup_pointer_inside {
                popup_pointer_inside = inside_popup_now;
                popup_changed = true;
            }

            let buttons = NSEvent::pressedMouseButtons();
            let newly_pressed = (buttons & !mouse_buttons_down) & 0b11;
            mouse_buttons_down = buttons;
            if newly_pressed != 0 {
                if let Some(open) = open_popup.as_ref() {
                    let on_owner = bar_pointer_selection.as_ref().is_some_and(|bar| {
                        open.bar_surface == bar.surface && open.item_id == bar.selection.item
                    });
                    if !inside_popup_now && !on_owner {
                        close_popup(
                            &mut open_popup,
                            &plugins,
                            &mut hovered_popup,
                            &mut pressed_popup,
                            &mut popup_close_deadline,
                            true,
                        );
                        popup_changed = true;
                    }
                }
            }

            let now = std::time::Instant::now();
            if now >= next_tick {
                for plugin in &plugins {
                    if failed.contains(&plugin.manifest.id) {
                        continue;
                    }
                    let _ = plugin.try_event(barman_core::PluginEvent::tick());
                }
                next_tick = now + std::time::Duration::from_secs(1);
            }
            dispatch_animation_events(&plugins, &failed, now, &mut next_animation);
            let image_changed = images.poll_results();
            for diagnostic in images.take_diagnostics() {
                eprintln!("barman: {diagnostic}");
            }
            let mut bar_changed = interaction_changed || image_changed;
            for plugin in &plugins {
                if failed.contains(&plugin.manifest.id) {
                    continue;
                }
                if let Some(result) = plugin.take_event_result() {
                    match result {
                        Ok(updates) => {
                            for update in updates {
                                let id = format!("{}.{}", plugin.manifest.id, update.id);
                                if let Some(item) = items.get_mut(&id) {
                                    apply_update(item, update);
                                    bar_changed = true;
                                }
                            }
                        }
                        Err(error) => {
                            eprintln!(
                                "barman: plugin `{}` event failed: {error}",
                                plugin.manifest.id
                            );
                            failed.insert(plugin.manifest.id.clone());
                            remove_owned_items(&mut items, &plugin.manifest.id, &plugin.items);
                            bar_changed = true;
                        }
                    }
                }
            }

            if let Some(toggle) = pending_popup_toggle.take() {
                let item_id = toggle.selection.item.clone();
                if open_popup
                    .as_ref()
                    .is_some_and(|open| open.item_id == item_id)
                {
                    close_popup(
                        &mut open_popup,
                        &plugins,
                        &mut hovered_popup,
                        &mut pressed_popup,
                        &mut popup_close_deadline,
                        true,
                    );
                    popup_changed = true;
                    popup_pointer_inside = false;
                } else if items
                    .get(&item_id)
                    .and_then(|item| item.popup.as_ref())
                    .is_some()
                {
                    close_popup(
                        &mut open_popup,
                        &plugins,
                        &mut hovered_popup,
                        &mut pressed_popup,
                        &mut popup_close_deadline,
                        true,
                    );
                    if let Some(surface) = surfaces.get(toggle.surface) {
                        open_popup = open_popup_for(
                            &item_id,
                            toggle.surface,
                            surface,
                            &items,
                            &bar,
                            &theme,
                            &item_configs,
                            mtm,
                            &mut images,
                        );
                    }
                    if open_popup.is_some() {
                        popup_changed = true;
                        popup_pointer_inside = false;
                    }
                }
            }

            let close_missing = open_popup.as_ref().is_some_and(|open| {
                open.bar_surface >= surfaces.len()
                    || !items
                        .get(&open.item_id)
                        .is_some_and(|item| item.visible && item.popup.is_some())
            });
            if close_missing {
                let item_exists = open_popup
                    .as_ref()
                    .is_some_and(|open| items.contains_key(&open.item_id));
                close_popup(
                    &mut open_popup,
                    &plugins,
                    &mut hovered_popup,
                    &mut pressed_popup,
                    &mut popup_close_deadline,
                    item_exists,
                );
                popup_changed = true;
                popup_pointer_inside = false;
            }

            if let Some(owner) = hovered.as_ref() {
                let owner_id = owner.selection.item.clone();
                let wants_hover_popup = items
                    .get(&owner_id)
                    .and_then(|item| item.popup.as_ref())
                    .is_some_and(|popup| popup.trigger == PopupTrigger::Hover);
                // Open a hover popup immediately only when nothing is open.
                // Click/right-click popups persist until dismissal, and an
                // existing hover popup is not replaced until its leave grace
                // expires so adjacent hover transitions do not race/flash.
                if wants_hover_popup && open_popup.is_none() {
                    if let Some(surface) = surfaces.get(owner.surface) {
                        open_popup = open_popup_for(
                            &owner_id,
                            owner.surface,
                            surface,
                            &items,
                            &bar,
                            &theme,
                            &item_configs,
                            mtm,
                            &mut images,
                        );
                    }
                    if open_popup.is_some() {
                        popup_changed = true;
                        popup_pointer_inside = false;
                    }
                }
            }

            let mut close_hover = false;
            if let Some(open) = open_popup.as_ref() {
                if open.trigger == PopupTrigger::Hover {
                    let anchor_hovered = hovered.as_ref().is_some_and(|selection| {
                        selection.surface == open.bar_surface
                            && selection.selection.item == open.item_id
                    });
                    if anchor_hovered || inside_popup_now {
                        popup_close_deadline = None;
                    } else {
                        match popup_close_deadline {
                            None => {
                                popup_close_deadline =
                                    Some(now + std::time::Duration::from_millis(200));
                            }
                            Some(deadline) if now >= deadline => close_hover = true,
                            _ => {}
                        }
                    }
                } else {
                    popup_close_deadline = None;
                }
            }
            if close_hover {
                close_popup(
                    &mut open_popup,
                    &plugins,
                    &mut hovered_popup,
                    &mut pressed_popup,
                    &mut popup_close_deadline,
                    true,
                );
                popup_changed = true;
                popup_pointer_inside = false;
                if let Some(owner) = hovered.as_ref() {
                    let owner_id = owner.selection.item.clone();
                    let wants_hover_popup = items
                        .get(&owner_id)
                        .and_then(|item| item.popup.as_ref())
                        .is_some_and(|popup| popup.trigger == PopupTrigger::Hover);
                    if wants_hover_popup {
                        if let Some(surface) = surfaces.get(owner.surface) {
                            open_popup = open_popup_for(
                                &owner_id,
                                owner.surface,
                                surface,
                                &items,
                                &bar,
                                &theme,
                                &item_configs,
                                mtm,
                                &mut images,
                            );
                        }
                        if open_popup.is_some() {
                            popup_changed = true;
                            popup_pointer_inside = false;
                        }
                    }
                }
            }

            if bar_changed {
                update_snapshot(
                    &snapshot,
                    &config_path,
                    &plugins,
                    "running",
                    &failed,
                    &failed_plugins,
                    &diagnostics,
                );
                // Explicit layout stays authoritative: updates affect appearance,
                // not membership or order.
                for group in &mut group_ids {
                    group.retain(|id| items.contains_key(id));
                }
                render_bar_surfaces(
                    &mut surfaces,
                    height,
                    &bar,
                    &theme,
                    &item_configs,
                    &items,
                    &group_ids,
                    hovered.as_ref(),
                    pressed.as_ref(),
                    &mut images,
                );
                if open_popup.is_some() {
                    popup_changed = true;
                }
            }
            if open_popup.is_some() && (bar_changed || popup_changed || bar_repositioned) {
                let pointer_inside = open_popup
                    .as_ref()
                    .is_some_and(|open| pointer_inside_popup(open, screen_location));
                let result = if let Some(open) = open_popup.as_mut() {
                    match surfaces.get(open.bar_surface) {
                        Some(surface) => update_popup_window(
                            open,
                            &items,
                            &bar,
                            &theme,
                            &item_configs,
                            surface,
                            hovered_popup.as_ref(),
                            pressed_popup.as_ref(),
                            pointer_inside,
                            mtm,
                            &mut images,
                        ),
                        None => Ok(false),
                    }
                } else {
                    Ok(true)
                };
                match result {
                    Ok(true) => {
                        popup_pointer_inside = pointer_inside;
                    }
                    Ok(false) => {
                        let item_exists = open_popup
                            .as_ref()
                            .is_some_and(|open| items.contains_key(&open.item_id));
                        close_popup(
                            &mut open_popup,
                            &plugins,
                            &mut hovered_popup,
                            &mut pressed_popup,
                            &mut popup_close_deadline,
                            item_exists,
                        );
                        popup_pointer_inside = false;
                    }
                    Err(error) => eprintln!("barman: popup render error: {error}"),
                }
            }
            for diagnostic in images.take_diagnostics() {
                eprintln!("barman: {diagnostic}");
            }
        }
    }
    Ok(())
}

fn bar_window_frame(screen_frame: NSRect, height: f64, top_inset: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(
            screen_frame.origin.x,
            screen_frame.origin.y + screen_frame.size.height - top_inset - height,
        ),
        NSSize::new(screen_frame.size.width, height),
    )
}

fn menu_bar_can_overlay(
    auto_hide_enabled: bool,
    presentation: NSApplicationPresentationOptions,
) -> bool {
    auto_hide_enabled
        || presentation.intersects(
            NSApplicationPresentationOptions::AutoHideMenuBar
                | NSApplicationPresentationOptions::HideMenuBar,
        )
}

fn reserved_menu_bar_inset(screen_frame: NSRect, visible_frame: NSRect, can_overlay: bool) -> f64 {
    if can_overlay {
        return 0.0;
    }
    let screen_top = screen_frame.origin.y + screen_frame.size.height;
    let visible_top = visible_frame.origin.y + visible_frame.size.height;
    (screen_top - visible_top).clamp(0.0, screen_frame.size.height)
}

fn bar_window_level() -> NSWindowLevel {
    // Stay above desktop windows without competing with system panels. The menu
    // bar's reveal must never cause Barman to change levels or cover it.
    NSFloatingWindowLevel
}

fn popup_window_level() -> NSWindowLevel {
    // The popup is above its anchor, but remains below native overlays too.
    bar_window_level() + 1
}

fn rect_equal(left: NSRect, right: NSRect) -> bool {
    left.origin.x == right.origin.x
        && left.origin.y == right.origin.y
        && left.size.width == right.size.width
        && left.size.height == right.size.height
}

fn select_screens(
    all: Vec<BarScreen>,
    active: Option<BarScreen>,
    displays: BarDisplays,
) -> Vec<BarScreen> {
    match displays {
        BarDisplays::All => all,
        BarDisplays::Active => active
            .or_else(|| all.first().cloned())
            .into_iter()
            .collect(),
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> *const objc2_core_foundation::CFUUID;
}

fn screen_identity(screen: &NSScreen) -> ScreenIdentity {
    use objc2_foundation::ns_string;
    let number = screen
        .deviceDescription()
        .objectForKey(ns_string!("NSScreenNumber"))
        .and_then(|value| {
            value
                .downcast_ref::<NSNumber>()
                .map(NSNumber::unsignedIntValue)
        });
    let uuid = number.and_then(|number| {
        // SAFETY: NSScreen supplies the CoreGraphics display number; the Create API
        // returns a null pointer or a retained UUID. It does not modify the display.
        let uuid = unsafe { CGDisplayCreateUUIDFromDisplayID(number) };
        let uuid = std::ptr::NonNull::new(uuid.cast_mut())?;
        // SAFETY: this is a +1 CFUUID under the Core Foundation Create rule.
        let uuid = unsafe { objc2_core_foundation::CFRetained::from_raw(uuid) };
        objc2_core_foundation::CFUUID::new_string(None, Some(&uuid)).map(|value| value.to_string())
    });
    ScreenIdentity {
        name: screen.localizedName().to_string(),
        number,
        uuid,
    }
}

fn bar_screen(screen: &NSScreen, can_overlay: bool) -> BarScreen {
    let frame = screen.frame();
    BarScreen {
        frame,
        display: screen_identity(screen),
        top_inset: reserved_menu_bar_inset(frame, screen.visibleFrame(), can_overlay),
    }
}

fn current_screens(
    mtm: MainThreadMarker,
    displays: BarDisplays,
    presentation: NSApplicationPresentationOptions,
) -> Vec<BarScreen> {
    // Activating Barman can temporarily clear AutoHideMenuBar even though the
    // desktop still auto-hides its menu. An absent preference falls back to AppKit.
    let auto_hide_enabled = NSUserDefaults::standardUserDefaults()
        .boolForKey(objc2_foundation::ns_string!("_HIHideMenuBar"));
    let can_overlay = menu_bar_can_overlay(auto_hide_enabled, presentation);
    let mut screens: Vec<_> = NSScreen::screens(mtm)
        .iter()
        .map(|screen| bar_screen(&screen, can_overlay))
        .collect();
    screens.sort_by(|left, right| {
        left.frame
            .origin
            .x
            .total_cmp(&right.frame.origin.x)
            .then(left.frame.origin.y.total_cmp(&right.frame.origin.y))
            .then(left.frame.size.width.total_cmp(&right.frame.size.width))
            .then(left.frame.size.height.total_cmp(&right.frame.size.height))
            .then(left.display.name.cmp(&right.display.name))
            .then(left.display.number.cmp(&right.display.number))
    });
    let active = if displays == BarDisplays::Active {
        NSScreen::mainScreen(mtm).map(|screen| bar_screen(&screen, can_overlay))
    } else {
        None
    };
    select_screens(screens, active, displays)
}

fn screen_configuration_changed(surfaces: &[BarSurface], screens: &[BarScreen]) -> bool {
    surfaces.len() != screens.len()
        || surfaces.iter().zip(screens).any(|(surface, screen)| {
            !rect_equal(surface.screen_frame, screen.frame) || surface.display != screen.display
        })
}

#[allow(clippy::too_many_arguments)]
/// # Safety
/// Must run on the main thread inside a live AppKit autorelease pool.
unsafe fn create_bar_surface(
    mtm: MainThreadMarker,
    screen: &BarScreen,
    height: f64,
    bar: &BarConfig,
    theme: &Theme,
    item_configs: &std::collections::BTreeMap<String, ItemConfig>,
    items: &std::collections::BTreeMap<String, Item>,
    group_ids: &[Vec<String>; 3],
    images: &mut ImageService,
) -> Result<BarSurface, String> {
    unsafe {
        let screen_frame = screen.frame;
        let window = BarWindow::new(
            mtm,
            bar_window_frame(screen_frame, height, screen.top_inset),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setLevel(bar_window_level());
        window.setOpaque(color_alpha(&bar.background) == 255);
        window.setHasShadow(false);
        window.setBackgroundColor(Some(&color(&bar.background)));
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        window.setReleasedWhenClosed(false);
        let content_view = window
            .contentView()
            .ok_or("AppKit window has no content view")?;
        let tracking_area = NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            content_view.bounds(),
            NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect
                | NSTrackingAreaOptions::EnabledDuringMouseDrag,
            Some(content_view.as_ref()),
            None,
        );
        content_view.addTrackingArea(&tracking_area);
        let mut views = std::collections::BTreeMap::new();
        let placed = render_items(
            &content_view,
            screen_frame.size.width,
            height,
            bar,
            theme,
            item_configs,
            items,
            group_ids,
            &screen.display,
            &mut views,
            None,
            None,
            ((window.backingScaleFactor() * 1000.0).round().max(1000.0) as u32).max(1),
            images,
        )?;
        let backing_scale_milli =
            ((window.backingScaleFactor() * 1000.0).round().max(1000.0) as u32).max(1);
        window.setAcceptsMouseMovedEvents(true);
        window.makeKeyAndOrderFront(None);
        Ok(BarSurface {
            window,
            content_view,
            _tracking_area: tracking_area,
            screen_frame,
            top_inset: screen.top_inset,
            display: screen.display.clone(),
            views,
            placed,
            backing_scale_milli,
        })
    }
}

#[allow(clippy::too_many_arguments)]
/// # Safety
/// Must run on the main thread inside a live AppKit autorelease pool.
unsafe fn create_bar_surfaces(
    screens: &[BarScreen],
    mtm: MainThreadMarker,
    height: f64,
    bar: &BarConfig,
    theme: &Theme,
    item_configs: &std::collections::BTreeMap<String, ItemConfig>,
    items: &std::collections::BTreeMap<String, Item>,
    group_ids: &[Vec<String>; 3],
    images: &mut ImageService,
) -> Result<Vec<BarSurface>, String> {
    unsafe {
        let mut surfaces = Vec::with_capacity(screens.len());
        for screen in screens {
            match create_bar_surface(
                mtm,
                screen,
                height,
                bar,
                theme,
                item_configs,
                items,
                group_ids,
                images,
            ) {
                Ok(surface) => surfaces.push(surface),
                Err(error) => {
                    remove_bar_surfaces(&mut surfaces);
                    return Err(error);
                }
            }
        }
        Ok(surfaces)
    }
}

fn remove_bar_surfaces(surfaces: &mut Vec<BarSurface>) {
    for surface in surfaces.drain(..) {
        surface.window.orderOut(None);
        surface.window.close();
    }
}

#[allow(clippy::too_many_arguments)]
/// # Safety
/// Must run on the main thread inside a live AppKit autorelease pool with valid live views.
unsafe fn render_bar_surfaces(
    surfaces: &mut [BarSurface],
    height: f64,
    bar: &BarConfig,
    theme: &Theme,
    item_configs: &std::collections::BTreeMap<String, ItemConfig>,
    items: &std::collections::BTreeMap<String, Item>,
    group_ids: &[Vec<String>; 3],
    hovered: Option<&BarSelection>,
    pressed: Option<&BarSelection>,
    images: &mut ImageService,
) {
    unsafe {
        for (index, surface) in surfaces.iter_mut().enumerate() {
            let hovered_selection = hovered
                .filter(|selection| selection.surface == index)
                .map(|selection| &selection.selection);
            let pressed_selection = pressed
                .filter(|selection| selection.surface == index)
                .map(|selection| &selection.selection);
            match render_items(
                &surface.content_view,
                surface.screen_frame.size.width,
                height,
                bar,
                theme,
                item_configs,
                items,
                group_ids,
                &surface.display,
                &mut surface.views,
                hovered_selection,
                pressed_selection,
                surface.backing_scale_milli,
                images,
            ) {
                Ok(next) => surface.placed = next,
                Err(error) => eprintln!("barman: render error: {error}"),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)] // Applies all existing AppKit loop state at one commit point.
/// # Safety
/// Must run on the main thread inside a live AppKit autorelease pool with valid bar
/// content views and plugin handles that outlive this call.
unsafe fn apply_session(
    candidate: Session,
    bar: &mut BarConfig,
    theme: &mut barman_core::Theme,
    item_configs: &mut std::collections::BTreeMap<String, barman_core::ItemConfig>,
    plugins: &mut Vec<barman_plugin::PluginHandle>,
    items: &mut std::collections::BTreeMap<String, Item>,
    group_ids: &mut [Vec<String>; 3],
    height: &mut f64,
    failed: &mut std::collections::HashSet<String>,
    diagnostics: &mut Vec<String>,
    failed_plugins: &mut Vec<(String, String)>,
    surfaces: &mut [BarSurface],
    images: &mut ImageService,
    font_files: &mut Vec<PathBuf>,
    registered_fonts: &mut std::collections::HashSet<PathBuf>,
    snapshot: &Arc<RwLock<Snapshot>>,
    config_path: &std::path::Path,
) {
    unsafe {
        *bar = candidate.bar;
        *theme = candidate.theme;
        *item_configs = candidate.item_configs;
        *font_files = candidate.font_files;
        register_font_files(font_files, registered_fonts);
        *height = f64::from(bar.height);
        *plugins = candidate.plugins.activate();
        *diagnostics = candidate.diagnostics;
        *failed_plugins = candidate.failed_plugins;
        *items = plugins
            .iter()
            .flat_map(|p| {
                p.items
                    .iter()
                    .map(move |item| (item.qualified_id(&p.manifest.id), item.clone()))
            })
            .collect();
        *group_ids = candidate.groups;
        failed.clear();
        for surface in surfaces.iter_mut() {
            let frame = bar_window_frame(surface.screen_frame, *height, surface.top_inset);
            surface.window.setFrame_display(frame, true);
            surface
                .window
                .setOpaque(color_alpha(&bar.background) == 255);
            surface
                .window
                .setBackgroundColor(Some(&color(&bar.background)));
        }
        render_bar_surfaces(
            surfaces,
            *height,
            bar,
            theme,
            item_configs,
            items,
            group_ids,
            None,
            None,
            images,
        );
        update_snapshot(
            snapshot,
            config_path,
            plugins,
            "running",
            failed,
            failed_plugins,
            diagnostics,
        );
    }
}

fn update_snapshot(
    snapshot: &Arc<RwLock<Snapshot>>,
    config_path: &std::path::Path,
    plugins: &[barman_plugin::PluginHandle],
    state: &str,
    failed: &std::collections::HashSet<String>,
    failed_plugins: &[(String, String)],
    diagnostics: &[String],
) {
    if let Ok(mut value) = snapshot.write() {
        value.state = if diagnostics.is_empty() && failed.is_empty() {
            state.into()
        } else {
            "degraded".into()
        };
        value.config = config_path.display().to_string();
        value.diagnostics = diagnostics.to_vec();
        value.plugins = failed_plugins.to_vec();
        value.plugins.extend(plugins.iter().map(|p| {
            let status = if failed.contains(&p.manifest.id) {
                "failed"
            } else {
                "running"
            };
            (p.manifest.id.clone(), status.to_string())
        }));
    }
}

fn remove_owned_items(
    items: &mut std::collections::BTreeMap<String, Item>,
    plugin_id: &str,
    declarations: &[Item],
) {
    for item in declarations {
        items.remove(&item.qualified_id(plugin_id));
    }
}

fn apply_update(item: &mut Item, update: barman_core::ItemUpdate) {
    if let Some(value) = update.visible {
        item.visible = value;
    }
    if let Some(value) = update.position {
        item.position = value;
    }
    if let Some(value) = update.padding {
        item.padding = value;
    }
    if let Some(value) = update.foreground {
        item.foreground = Some(value);
    }
    if let Some(value) = update.background {
        item.background = Some(value);
    }
    if let Some(display) = update.display {
        item.display = match display {
            barman_core::DisplayUpdate::Set(selector) => Some(selector),
            barman_core::DisplayUpdate::Clear => None,
        };
    }
    if let Some(style) = update.style {
        item.style.merge(&style);
    }
    if let Some(states) = update.states {
        for (state, style) in states {
            item.states.entry(state).or_default().merge(&style);
        }
    }
    if let Some(state) = update.state {
        item.state = Some(state);
    }
    if let Some(menu) = update.menu {
        item.menu = menu;
    }
    if let Some(content) = update.content {
        item.content = content;
    }
    if let Some(popup) = update.popup {
        item.popup = Some(popup);
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PlacedItem {
    id: String,
    /// Full transparent layout allocation, including margins.
    x: f64,
    width: f64,
    /// Painted and clickable border-box geometry, excluding margins.
    box_x: f64,
    box_width: f64,
    margin_top: f64,
    margin_bottom: f64,
    content_left: f64,
    content_top_inset: f64,
    layout: Option<NodeLayout>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NodeTarget {
    path: Vec<usize>,
    id: Option<String>,
    action: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PointerSelection {
    item: String,
    node: Option<NodeTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BarSelection {
    surface: usize,
    selection: PointerSelection,
}

#[derive(Debug)]
struct ItemMeasurement {
    /// Border-box width (the configured `width` applies to this box).
    box_width: f64,
    /// Outer width including transparent margins and additive item spacing.
    total_width: f64,
    margin_left: f64,
    margin_right: f64,
    margin_top: f64,
    margin_bottom: f64,
    root_height: f64,
    resolved_content: ResolvedContentNode,
    leaves: Vec<ContentMetrics>,
}

struct NodeView {
    key: String,
    container: Retained<NSView>,
    content_clip: Retained<NSView>,
    icon_label: Retained<LeafTextView>,
    icon_image: Retained<NSImageView>,
    text_label: Retained<LeafTextView>,
    image_view: Retained<NSImageView>,
    image_consumer: ImageConsumer,
    image_key: Option<ImageKey>,
    image: Option<Retained<NSImage>>,
    children: Vec<NodeView>,
}

struct ItemView {
    container: Retained<NSView>,
    content_clip: Retained<NSView>,
    nodes: Vec<NodeView>,
}

struct BarSurface {
    window: Retained<BarWindow>,
    content_view: Retained<NSView>,
    _tracking_area: Retained<NSTrackingArea>,
    screen_frame: NSRect,
    top_inset: f64,
    display: ScreenIdentity,
    views: std::collections::BTreeMap<String, ItemView>,
    placed: Vec<PlacedItem>,
    backing_scale_milli: u32,
}

#[derive(Clone, Debug)]
struct BarScreen {
    frame: NSRect,
    top_inset: f64,
    display: ScreenIdentity,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ScreenIdentity {
    name: String,
    number: Option<u32>,
    uuid: Option<String>,
}

impl ScreenIdentity {
    fn matches(&self, selector: &str) -> bool {
        if let Some(id) = selector.strip_prefix("id:") {
            self.uuid
                .as_deref()
                .is_some_and(|uuid| uuid.eq_ignore_ascii_case(id))
                || id
                    .parse::<u32>()
                    .ok()
                    .is_some_and(|number| self.number == Some(number))
        } else {
            selector == self.name
        }
    }
}

enum IconContent {
    None,
    Glyph(String),
    SfSymbol(String),
}

fn icon_content(icon: &Icon) -> IconContent {
    match icon {
        Icon::Text(value) => {
            if value.is_empty() {
                IconContent::None
            } else {
                IconContent::Glyph(value.clone())
            }
        }
        Icon::Structured(spec) => match spec.kind {
            IconKind::Glyph => IconContent::Glyph(spec.value.clone()),
            IconKind::SfSymbol => IconContent::SfSymbol(spec.value.clone()),
        },
    }
}

fn active_states<'a>(
    qualified_id: &str,
    item: &'a Item,
    hovered: Option<&str>,
    pressed: Option<&str>,
) -> Vec<&'a str> {
    let mut states = Vec::new();
    if hovered == Some(qualified_id) {
        states.push("hover");
    }
    if pressed == Some(qualified_id) {
        states.push("pressed");
    }
    if let Some(state) = &item.state {
        states.push(state.as_str());
    }
    states
}

/// # Safety
/// Uses AppKit font APIs and must run on the main thread inside a live autorelease pool.
unsafe fn make_font(spec: Option<&FontSpec>, default_size: u32) -> (Retained<NSFont>, f64) {
    let size = f64::from(spec.and_then(FontSpec::size).unwrap_or(default_size));
    if let Some(name) = spec.and_then(FontSpec::name) {
        let value = NSString::from_str(name);
        if let Some(font) = NSFont::fontWithName_size(&value, size) {
            return (font, size);
        }
        let mut warned = MISSING_FONTS
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if warned.insert(name.to_owned()) {
            eprintln!("barman: font `{name}` not found; using the system fallback");
        }
    }
    let bold = matches!(
        spec,
        Some(FontSpec::Detailed(details)) if details.weight.as_deref().is_some_and(|weight| weight.eq_ignore_ascii_case("bold"))
    );
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    (font, size)
}

/// # Safety
/// `font` must be a valid live NSFont object, and this must run on the main thread inside
/// a live autorelease pool.
unsafe fn measure_text(text: &str, font: &NSFont) -> (f64, f64) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    let value = NSString::from_str(text);
    // NSFont is an NSObject subclass; AppKit attribute dictionaries store object pointers.
    let font_object: &AnyObject = &*(font as *const NSFont as *const AnyObject);
    let attributes = NSDictionary::from_slices(&[NSFontAttributeName], &[font_object]);
    let size = value.sizeWithAttributes(Some(&attributes));
    (size.width, size.height)
}

/// # Safety
/// Uses AppKit font measurement and must run on the main thread inside a live autorelease
/// pool.
unsafe fn measure_text_leaf(text: &str, style: &ResolvedStyle) -> ContentMetrics {
    let (text_font, _) = make_font(style.font.as_ref(), 13);
    if text.is_empty() {
        return ContentMetrics {
            width: 0.0,
            height: 0.0,
        };
    }
    let (width, height) = measure_text(text, &text_font);
    ContentMetrics {
        width: width + 2.0,
        height,
    }
}

/// # Safety
/// Uses AppKit font/icon measurement and must run on the main thread inside a live
/// autorelease pool.
unsafe fn measure_icon_leaf(icon: &Icon, style: &ResolvedStyle) -> ContentMetrics {
    let icon_spec = style.icon_font.as_ref().or(style.font.as_ref());
    let (icon_font, default_icon_size) = make_font(icon_spec, 13);
    let icon_size = f64::from(style.icon_size.unwrap_or(default_icon_size as u32));
    match icon_content(icon) {
        IconContent::None => ContentMetrics {
            width: 0.0,
            height: 0.0,
        },
        IconContent::Glyph(glyph) => {
            let (width, height) = measure_text(&glyph, &icon_font);
            ContentMetrics {
                width: width + 2.0,
                height,
            }
        }
        IconContent::SfSymbol(_) => ContentMetrics {
            width: icon_size,
            height: icon_size,
        },
    }
}

/// # Safety
/// Uses AppKit font/icon measurement and must run on the main thread inside a live
/// autorelease pool. `resolved` must mirror `content`'s child structure.
unsafe fn collect_leaf_metrics(
    content: &Content,
    resolved: &ResolvedContentNode,
    leaves: &mut Vec<ContentMetrics>,
) {
    match content {
        Content::Row { children, .. } | Content::Column { children, .. } => {
            for (child, resolved_child) in children.iter().zip(resolved.children.iter()) {
                collect_leaf_metrics(child, resolved_child, leaves);
            }
        }
        Content::Text { text, .. } => {
            leaves.push(measure_text_leaf(text, &resolved.style));
        }
        Content::Icon { icon, .. } => {
            leaves.push(measure_icon_leaf(icon, &resolved.style));
        }
        Content::Image { width, height, .. } => {
            leaves.push(ContentMetrics {
                width: f64::from(*width),
                height: f64::from(*height),
            });
        }
    }
}

fn item_content_geometry(
    box_width: f64,
    box_height: f64,
    resolved: &ResolvedStyle,
) -> (f64, f64, f64, f64) {
    let border = resolved
        .border
        .as_ref()
        .map_or(0.0, |border| f64::from(border.width));
    let left = border + f64::from(resolved.padding_left);
    let top = border + f64::from(resolved.padding_top);
    let inner_width = (box_width
        - f64::from(resolved.padding_left)
        - f64::from(resolved.padding_right)
        - border * 2.0)
        .max(0.0);
    let inner_height = (box_height
        - f64::from(resolved.padding_top)
        - f64::from(resolved.padding_bottom)
        - border * 2.0)
        .max(0.0);
    (left, top, inner_width, inner_height)
}

fn item_measurement_from_content(
    content: &Content,
    resolved_content: ResolvedContentNode,
    leaves: Vec<ContentMetrics>,
    resolved: &ResolvedStyle,
) -> ItemMeasurement {
    let root = barman_core::measure_styled_content(content, &resolved_content, &leaves);
    let border = resolved
        .border
        .as_ref()
        .map_or(0.0, |border| f64::from(border.width));
    let natural = f64::from(resolved.padding_left)
        + f64::from(resolved.padding_right)
        + root.width
        + border * 2.0;
    let box_width = resolved.width.map(f64::from).unwrap_or(natural).max(1.0);
    let margin_left = f64::from(resolved.margin_left);
    let margin_right = f64::from(resolved.margin_right);
    ItemMeasurement {
        box_width,
        total_width: box_width + margin_left + margin_right,
        margin_left,
        margin_right,
        margin_top: f64::from(resolved.margin_top),
        margin_bottom: f64::from(resolved.margin_bottom),
        root_height: root.height,
        resolved_content,
        leaves,
    }
}

/// # Safety
/// Uses AppKit font/icon measurement and must run on the main thread inside a live
/// autorelease pool.
unsafe fn measure_item(
    item: &Item,
    resolved: &ResolvedStyle,
    resolved_content: ResolvedContentNode,
) -> ItemMeasurement {
    let mut leaves = Vec::new();
    collect_leaf_metrics(&item.content, &resolved_content, &mut leaves);
    item_measurement_from_content(&item.content, resolved_content, leaves, resolved)
}

fn layout_placed(
    screen_width: f64,
    padding: f64,
    groups: &[Vec<String>; 3],
    items: &std::collections::BTreeMap<String, Item>,
    measurements: &std::collections::BTreeMap<String, ItemMeasurement>,
    spacing: f64,
) -> Vec<PlacedItem> {
    let groups_items: [Vec<(&String, &ItemMeasurement)>; 3] = std::array::from_fn(|index| {
        groups[index]
            .iter()
            .filter_map(|id| {
                items
                    .get(id)
                    .filter(|item| item.visible)
                    .and_then(|_| measurements.get(id).map(|measurement| (id, measurement)))
            })
            .collect()
    });
    let totals: [f64; 3] = std::array::from_fn(|index| {
        let count = groups_items[index].len();
        if count == 0 {
            0.0
        } else {
            groups_items[index]
                .iter()
                .map(|(_, measurement)| measurement.total_width)
                .sum::<f64>()
                + spacing.max(0.0) * (count as f64 - 1.0)
        }
    });
    let bounds = group_bounds(screen_width, padding, totals);
    let mut placed = Vec::new();
    for index in 0..3 {
        let capacity = (bounds[index].end - bounds[index].start).max(0.0);
        let content_width = totals[index].min(capacity);
        let mut x = match index {
            0 => bounds[index].start,
            1 => bounds[index].start + (capacity - content_width) / 2.0,
            _ => bounds[index].end - content_width,
        };
        let mut remaining = content_width;
        let count = groups_items[index].len();
        for (position, (id, measurement)) in groups_items[index].iter().enumerate() {
            if remaining <= 0.0 {
                break;
            }
            let width = measurement.total_width.min(remaining);
            let box_x = x + measurement.margin_left;
            let box_width = (width - measurement.margin_left - measurement.margin_right)
                .max(0.0)
                .min(measurement.box_width);
            placed.push(PlacedItem {
                id: (*id).clone(),
                x,
                width,
                box_x,
                box_width,
                margin_top: measurement.margin_top,
                margin_bottom: measurement.margin_bottom,
                content_left: 0.0,
                content_top_inset: 0.0,
                layout: None,
            });
            remaining -= width;
            x += width;
            if position + 1 < count && remaining > 0.0 {
                let gap = spacing.max(0.0).min(remaining);
                remaining -= gap;
                x += gap;
            }
        }
    }
    placed
}

fn hit_test_placed(placed: &[PlacedItem], x: f64, y: f64, bar_height: f64) -> Option<&PlacedItem> {
    placed.iter().find(|item| {
        x >= item.box_x
            && x < item.box_x + item.box_width
            && y >= item.margin_bottom
            && y < bar_height - item.margin_top
    })
}

fn locate_surface_pointer(
    item_id: &str,
    content: &Content,
    hit: &PlacedItem,
    surface_height: f64,
    location: NSPoint,
) -> Option<PointerSelection> {
    let mut selection = PointerSelection {
        item: item_id.to_string(),
        node: None,
    };
    let Some(layout) = &hit.layout else {
        return Some(selection);
    };
    let box_height = (surface_height - hit.margin_top - hit.margin_bottom).max(0.0);
    let x = location.x - hit.box_x - hit.content_left;
    let y = box_height - (location.y - hit.margin_bottom) - hit.content_top_inset;
    let chain = barman_core::hit_test_content_chain(content, layout, x, y);
    if let Some((path, content, _)) = chain
        .iter()
        .rev()
        .find(|(_, content, _)| content.meta().action.is_some())
    {
        selection.node = Some(NodeTarget {
            path: path.clone(),
            id: content.meta().id.clone(),
            action: content.meta().action.clone(),
        });
    }
    Some(selection)
}

fn locate_pointer(
    placed: &[PlacedItem],
    items: &std::collections::BTreeMap<String, Item>,
    bar_height: f64,
    location: NSPoint,
) -> Option<PointerSelection> {
    let hit = hit_test_placed(placed, location.x, location.y, bar_height)?;
    let item = items.get(&hit.id)?;
    locate_surface_pointer(&hit.id, &item.content, hit, bar_height, location)
}

fn locate_bar_at_screen(
    placed: &[PlacedItem],
    items: &std::collections::BTreeMap<String, Item>,
    bar_height: f64,
    window_frame: NSRect,
    screen_location: NSPoint,
) -> Option<PointerSelection> {
    let local = NSPoint::new(
        screen_location.x - window_frame.origin.x,
        screen_location.y - window_frame.origin.y,
    );
    locate_pointer(placed, items, bar_height, local)
}

fn locate_bar_pointer(
    geometries: &[(NSRect, &[PlacedItem])],
    items: &std::collections::BTreeMap<String, Item>,
    bar_height: f64,
    screen_location: NSPoint,
) -> Option<BarSelection> {
    geometries
        .iter()
        .enumerate()
        .find_map(|(surface, (window_frame, placed))| {
            locate_bar_at_screen(placed, items, bar_height, *window_frame, screen_location)
                .map(|selection| BarSelection { surface, selection })
        })
}

struct OpenPopup {
    item_id: String,
    bar_surface: usize,
    trigger: PopupTrigger,
    panel: Retained<PopupPanel>,
    surface: Retained<PopupContentView>,
    view: ItemView,
    content: Content,
    placed: PlacedItem,
    width: f64,
    height: f64,
}

fn pointer_inside_popup(open: &OpenPopup, screen_location: NSPoint) -> bool {
    let frame = open.panel.frame();
    screen_location.x >= frame.origin.x
        && screen_location.x < frame.origin.x + frame.size.width
        && screen_location.y >= frame.origin.y
        && screen_location.y < frame.origin.y + frame.size.height
}

fn locate_popup_pointer(open: &OpenPopup, screen_location: NSPoint) -> Option<PointerSelection> {
    if !pointer_inside_popup(open, screen_location) {
        return None;
    }
    let frame = open.panel.frame();
    let local = NSPoint::new(
        screen_location.x - frame.origin.x,
        screen_location.y - frame.origin.y,
    );
    locate_surface_pointer(
        &open.item_id,
        &open.content,
        &open.placed,
        open.height,
        local,
    )
}

fn anchor_rect(
    placed: &[PlacedItem],
    item_id: &str,
    bar_frame: NSRect,
    bar_height: f64,
) -> Option<Rect> {
    let item = placed.iter().find(|item| item.id == item_id)?;
    let box_height = (bar_height - item.margin_top - item.margin_bottom).max(0.0);
    Some(Rect::new(
        bar_frame.origin.x + item.box_x,
        bar_frame.origin.y + item.margin_bottom,
        item.box_width,
        box_height,
    ))
}

fn screen_visible_rect(mtm: MainThreadMarker, anchor: Rect) -> Rect {
    for screen in NSScreen::screens(mtm).iter() {
        let frame = screen.frame();
        let contains = anchor.mid_x() >= frame.origin.x
            && anchor.mid_x() < frame.origin.x + frame.size.width
            && anchor.mid_y() >= frame.origin.y
            && anchor.mid_y() < frame.origin.y + frame.size.height;
        if contains {
            let visible = screen.visibleFrame();
            return Rect::new(
                visible.origin.x,
                visible.origin.y,
                visible.size.width,
                visible.size.height,
            );
        }
    }
    NSScreen::mainScreen(mtm).map_or(Rect::new(0.0, 0.0, 1.0, 1.0), |screen| {
        let visible = screen.visibleFrame();
        Rect::new(
            visible.origin.x,
            visible.origin.y,
            visible.size.width,
            visible.size.height,
        )
    })
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool.
unsafe fn create_open_popup(
    mtm: MainThreadMarker,
    item_id: &str,
    bar_surface: usize,
    trigger: PopupTrigger,
) -> OpenPopup {
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
    let panel = PopupPanel::new(mtm, frame);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    panel.setHidesOnDeactivate(false);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setMovable(false);
    panel.setAcceptsMouseMovedEvents(true);
    panel.setReleasedWhenClosed(false);
    // Set the level after panel configuration so AppKit's floating-panel
    // defaults do not replace it.
    panel.setLevel(popup_window_level());
    let surface = PopupContentView::new(mtm, frame);
    surface.setWantsLayer(true);
    panel.setContentView(Some(&surface));
    let view = create_item_view(&surface, mtm);
    OpenPopup {
        item_id: item_id.to_string(),
        bar_surface,
        trigger,
        panel,
        surface,
        view,
        content: Content::default(),
        placed: PlacedItem {
            id: item_id.to_string(),
            x: 0.0,
            width: 1.0,
            box_x: 0.0,
            box_width: 1.0,
            margin_top: 0.0,
            margin_bottom: 0.0,
            content_left: 0.0,
            content_top_inset: 0.0,
            layout: None,
        },
        width: 1.0,
        height: 1.0,
    }
}

#[allow(clippy::too_many_arguments)]
/// # Safety
/// Must run on the main thread inside a live autorelease pool with valid live views.
unsafe fn update_popup_window(
    open: &mut OpenPopup,
    items: &std::collections::BTreeMap<String, Item>,
    bar: &BarConfig,
    theme: &Theme,
    item_configs: &std::collections::BTreeMap<String, ItemConfig>,
    surface: &BarSurface,
    hovered_popup: Option<&PointerSelection>,
    pressed_popup: Option<&PointerSelection>,
    popup_pointer_inside: bool,
    mtm: MainThreadMarker,
    images: &mut ImageService,
) -> Result<bool, String> {
    unsafe {
        let Some(item) = items.get(&open.item_id).filter(|item| item.visible) else {
            return Ok(false);
        };
        let Some(popup) = item.popup.as_ref() else {
            return Ok(false);
        };
        let bar_height = f64::from(bar.height);
        let Some(anchor) = anchor_rect(
            &surface.placed,
            &open.item_id,
            surface.window.frame(),
            bar_height,
        ) else {
            return Ok(false);
        };
        let visible = screen_visible_rect(mtm, anchor);
        let empty_nodes = std::collections::BTreeMap::new();
        let popup_nodes = item_configs
            .get(&open.item_id)
            .and_then(|config| config.popup.as_ref())
            .map(|config| &config.nodes)
            .unwrap_or(&empty_nodes);
        let mut root_states = Vec::new();
        if popup_pointer_inside {
            root_states.push("hover");
        }
        if pressed_popup.is_some_and(|selection| selection.item == open.item_id) {
            root_states.push("pressed");
        }
        let root_style = barman_core::resolve_popup_style_with(
            bar,
            theme,
            item_configs,
            &open.item_id,
            item,
            &root_states,
        )
        .map_err(|error| error.to_string())?;
        let hovered_path = hovered_popup
            .filter(|selection| selection.item == open.item_id)
            .and_then(|selection| selection.node.as_ref())
            .map(|node| node.path.as_slice());
        let pressed_path = pressed_popup
            .filter(|selection| selection.item == open.item_id)
            .and_then(|selection| selection.node.as_ref())
            .map(|node| node.path.as_slice());
        let content = &popup.content;
        let resolved_content = barman_core::resolve_content_styles_with(
            &root_style,
            content,
            popup_nodes,
            |_, path| {
                let mut states = Vec::new();
                if hovered_path == Some(path) {
                    states.push("hover");
                }
                if pressed_path == Some(path) {
                    states.push("pressed");
                }
                states
            },
        )
        .map_err(|error| error.to_string())?;
        let mut leaves = Vec::new();
        collect_leaf_metrics(content, &resolved_content, &mut leaves);
        let measurement =
            item_measurement_from_content(content, resolved_content, leaves, &root_style);
        let border = root_style
            .border
            .as_ref()
            .map_or(0.0, |border| f64::from(border.width));
        let natural_height = f64::from(root_style.padding_top)
            + f64::from(root_style.padding_bottom)
            + measurement.root_height
            + border * 2.0;
        let requested_width = root_style
            .width
            .map(f64::from)
            .unwrap_or(measurement.box_width)
            .max(1.0);
        let requested_height = root_style
            .height
            .map(f64::from)
            .unwrap_or(natural_height)
            .max(1.0);
        let preliminary = compute_popup_frame(
            anchor,
            requested_width,
            requested_height,
            popup.placement,
            visible,
            POPUP_GAP,
        );
        let width = preliminary.width.max(1.0);
        let height = preliminary.height.max(1.0);
        let mut placed = PlacedItem {
            id: open.item_id.clone(),
            x: 0.0,
            width,
            box_x: 0.0,
            box_width: width,
            margin_top: 0.0,
            margin_bottom: 0.0,
            content_left: 0.0,
            content_top_inset: 0.0,
            layout: None,
        };
        update_item_view(
            &mut open.view,
            &mut placed,
            content,
            &measurement,
            &root_style,
            height,
            mtm,
            surface.backing_scale_milli,
            images,
        )?;
        let final_frame =
            compute_popup_frame(anchor, width, height, popup.placement, visible, POPUP_GAP);
        open.panel.setFrame_display(
            NSRect::new(
                NSPoint::new(final_frame.x, final_frame.y),
                NSSize::new(final_frame.width, final_frame.height),
            ),
            true,
        );
        open.surface.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(final_frame.width, final_frame.height),
        ));
        open.trigger = popup.trigger;
        open.content.clone_from(content);
        open.placed = placed;
        open.width = final_frame.width;
        open.height = final_frame.height;
        Ok(true)
    }
}

#[allow(clippy::too_many_arguments)]
/// # Safety
/// Must run on the main thread inside a live autorelease pool.
unsafe fn open_popup_for(
    item_id: &str,
    bar_surface: usize,
    surface: &BarSurface,
    items: &std::collections::BTreeMap<String, Item>,
    bar: &BarConfig,
    theme: &Theme,
    item_configs: &std::collections::BTreeMap<String, ItemConfig>,
    mtm: MainThreadMarker,
    images: &mut ImageService,
) -> Option<OpenPopup> {
    let trigger = items.get(item_id)?.popup.as_ref()?.trigger;
    let mut open = create_open_popup(mtm, item_id, bar_surface, trigger);
    match update_popup_window(
        &mut open,
        items,
        bar,
        theme,
        item_configs,
        surface,
        None,
        None,
        false,
        mtm,
        images,
    ) {
        Ok(true) => {
            open.panel.orderFrontRegardless();
            Some(open)
        }
        Ok(false) => {
            open.panel.orderOut(None);
            None
        }
        Err(error) => {
            eprintln!("barman: popup render error: {error}");
            open.panel.orderOut(None);
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn close_popup(
    open: &mut Option<OpenPopup>,
    plugins: &[barman_plugin::PluginHandle],
    hovered_popup: &mut Option<PointerSelection>,
    pressed_popup: &mut Option<PointerSelection>,
    deadline: &mut Option<std::time::Instant>,
    notify: bool,
) {
    if notify {
        if let Some(old) = hovered_popup.take() {
            dispatch_selection_event(plugins, &old, "hover_leave", None, Vec::new());
        }
    } else {
        *hovered_popup = None;
    }
    *pressed_popup = None;
    *deadline = None;
    if let Some(popup) = open.take() {
        popup.panel.orderOut(None);
    }
}

define_class!(
    // NSWindow's default frame constraint moves borderless windows below the
    // menu bar. Barman intentionally anchors its bar at the physical top edge,
    // so preserve the requested frame exactly.
    #[unsafe(super = NSWindow)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct BarWindow;

    unsafe impl NSObjectProtocol for BarWindow {}

    impl BarWindow {
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, frame_rect: NSRect, _screen: Option<&NSScreen>) -> NSRect {
            frame_rect
        }
    }
);

impl BarWindow {
    fn new(
        mtm: MainThreadMarker,
        content_rect: NSRect,
        style_mask: NSWindowStyleMask,
        backing: NSBackingStoreType,
        defer: bool,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe {
            objc2::msg_send![
                super(this),
                initWithContentRect: content_rect,
                styleMask: style_mask,
                backing: backing,
                defer: defer
            ]
        }
    }
}

define_class!(
    #[unsafe(super = NSPanel)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct PopupPanel;

    unsafe impl NSObjectProtocol for PopupPanel {}

    impl PopupPanel {
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, frame_rect: NSRect, _screen: Option<&NSScreen>) -> NSRect {
            frame_rect
        }

        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            false
        }
    }
);

impl PopupPanel {
    fn new(mtm: MainThreadMarker, content_rect: NSRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe {
            objc2::msg_send![
                super(this),
                initWithContentRect: content_rect,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        }
    }
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct PopupContentView;

    unsafe impl NSObjectProtocol for PopupContentView {}

    impl PopupContentView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            // Pointer routing is host-managed from global locations; returning
            // the panel content view keeps first-click acceptance consistent.
            self as *const Self as *mut NSView
        }
    }
);

impl PopupContentView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { objc2::msg_send![super(this), initWithFrame: frame] }
    }
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Option<Retained<NSAttributedString>>>]
    struct LeafTextView;

    unsafe impl NSObjectProtocol for LeafTextView {}

    impl LeafTextView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            let text = self.ivars().borrow().clone();
            if let Some(text) = text {
                let bounds = self.bounds();
                text.drawWithRect_options_context(
                    bounds,
                    NSStringDrawingOptions::UsesLineFragmentOrigin,
                    None,
                );
            }
        }
    }
);

impl LeafTextView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::new(None));
        unsafe { objc2::msg_send![super(this), initWithFrame: frame] }
    }

    fn set_attributed(&self, value: Option<Retained<NSAttributedString>>) {
        *self.ivars().borrow_mut() = value;
        self.setNeedsDisplay(true);
    }
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool; `content` must be a valid
/// live NSView that remains alive while the returned item container is attached.
unsafe fn paint_box_layer(view: &NSView, style: &ResolvedStyle) -> Result<(), String> {
    let layer = view
        .layer()
        .ok_or_else(|| "item container has no CALayer".to_string())?;
    let background_cg = match &style.background {
        Some(background) => color(background).CGColor(),
        None => NSColor::clearColor().CGColor(),
    };
    layer.setBackgroundColor(Some(&background_cg));
    layer.setCornerRadius(f64::from(style.corner_radius));
    layer.setMasksToBounds(true);
    if let Some(border) = &style.border {
        let border_cg = color(&border.color).CGColor();
        layer.setBorderColor(Some(&border_cg));
        layer.setBorderWidth(f64::from(border.width));
    } else {
        layer.setBorderWidth(0.0);
    }
    Ok(())
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool; `content` must be a valid
/// live NSView that remains alive while the returned item container is attached.
unsafe fn create_item_view(content: &NSView, mtm: MainThreadMarker) -> ItemView {
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
    let container = NSView::initWithFrame(NSView::alloc(mtm), frame);
    container.setWantsLayer(true);
    let content_clip = NSView::initWithFrame(NSView::alloc(mtm), frame);
    content_clip.setWantsLayer(true);
    if let Some(layer) = content_clip.layer() {
        layer.setMasksToBounds(true);
    }
    container.addSubview(&content_clip);
    content.addSubview(&container);
    ItemView {
        container,
        content_clip,
        nodes: Vec::new(),
    }
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool; `parent` must be a valid
/// live NSView that remains alive while the returned node view is attached.
unsafe fn create_node_view(parent_content: &NSView, mtm: MainThreadMarker) -> NodeView {
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
    let container = NSView::initWithFrame(NSView::alloc(mtm), frame);
    container.setWantsLayer(true);
    let content_clip = NSView::initWithFrame(NSView::alloc(mtm), frame);
    content_clip.setWantsLayer(true);
    if let Some(layer) = content_clip.layer() {
        layer.setMasksToBounds(true);
    }
    let icon_label = LeafTextView::new(mtm, frame);
    let icon_image = NSImageView::initWithFrame(NSImageView::alloc(mtm), frame);
    icon_image.setImageAlignment(NSImageAlignment::AlignCenter);
    icon_image.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    icon_image.setImageFrameStyle(NSImageFrameStyle::None);
    let text_label = LeafTextView::new(mtm, frame);
    let image_view = NSImageView::initWithFrame(NSImageView::alloc(mtm), frame);
    image_view.setImageAlignment(NSImageAlignment::AlignCenter);
    image_view.setImageScaling(NSImageScaling::ScaleNone);
    image_view.setImageFrameStyle(NSImageFrameStyle::None);
    image_view.setHidden(true);
    content_clip.addSubview(&icon_label);
    content_clip.addSubview(&icon_image);
    content_clip.addSubview(&text_label);
    content_clip.addSubview(&image_view);
    container.addSubview(&content_clip);
    parent_content.addSubview(&container);
    NodeView {
        key: String::new(),
        container,
        content_clip,
        icon_label,
        icon_image,
        text_label,
        image_view,
        image_consumer: ImageConsumer::default(),
        image_key: None,
        image: None,
        children: Vec::new(),
    }
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool; `label`, `font`, and
/// `text_color` must be valid live Objective-C objects retained for this call.
unsafe fn set_label(label: &LeafTextView, text: &str, font: &NSFont, text_color: &NSColor) {
    let value = NSString::from_str(text);
    let font_object: &AnyObject = &*(font as *const NSFont as *const AnyObject);
    let color_object: &AnyObject = &*(text_color as *const NSColor as *const AnyObject);
    let ligature = NSNumber::numberWithInt(1);
    let ligature_object: &AnyObject = &*(&*ligature as *const NSNumber as *const AnyObject);
    let attributes = NSDictionary::from_slices(
        &[
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSLigatureAttributeName,
        ],
        &[font_object, color_object, ligature_object],
    );
    let attributed = NSAttributedString::initWithString_attributes(
        NSAttributedString::alloc(),
        &value,
        Some(&attributes),
    );
    label.set_attributed(Some(attributed));
    label.setHidden(text.is_empty());
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool with valid live node views
/// and finite content geometry.
#[allow(clippy::too_many_arguments)]
unsafe fn update_node_leaf(
    view: &mut NodeView,
    content: &Content,
    style: &ResolvedStyle,
    width: f64,
    height: f64,
    backing_scale_milli: u32,
    images: &mut ImageService,
) {
    unsafe {
        view.icon_label.setHidden(true);
        view.icon_image.setHidden(true);
        view.text_label.setHidden(true);
        view.image_view.setHidden(true);
        if !matches!(content, Content::Image { .. }) {
            images.retire(&view.image_consumer);
            view.image_view.setImage(None);
            view.image_key = None;
            view.image = None;
        }
        let content_frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
        let text_color = color(&style.foreground);
        let icon_color = color(style.icon_color.as_ref().unwrap_or(&style.foreground));
        match content {
            Content::Text { text, .. } => {
                let (text_font, _) = make_font(style.font.as_ref(), 13);
                view.text_label.setFrame(content_frame);
                set_label(&view.text_label, text, &text_font, &text_color);
            }
            Content::Icon { icon, .. } => {
                let (icon_font, _) =
                    make_font(style.icon_font.as_ref().or(style.font.as_ref()), 13);
                view.icon_label.setFrame(content_frame);
                view.icon_image.setFrame(content_frame);
                match icon_content(icon) {
                    IconContent::None => {}
                    IconContent::Glyph(glyph) => {
                        set_label(&view.icon_label, &glyph, &icon_font, &icon_color);
                    }
                    IconContent::SfSymbol(symbol) => {
                        let name = NSString::from_str(&symbol);
                        if let Some(image) =
                            NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None)
                        {
                            view.icon_image.setImage(Some(&image));
                            view.icon_image.setContentTintColor(Some(&icon_color));
                            view.icon_image.setHidden(false);
                        } else {
                            set_label(&view.icon_label, &symbol, &icon_font, &icon_color);
                        }
                    }
                }
            }
            Content::Image {
                source,
                fit,
                template,
                ..
            } => {
                if width <= 0.0 || height <= 0.0 {
                    images.retire(&view.image_consumer);
                    return;
                }
                view.image_view.setFrame(content_frame);
                let scale = f64::from(backing_scale_milli.max(1)) / 1000.0;
                let pixel_width = (width * scale).round().max(1.0) as u32;
                let pixel_height = (height * scale).round().max(1.0) as u32;
                let request = ImageRequest {
                    path: PathBuf::from(source),
                    width: pixel_width,
                    height: pixel_height,
                    scale_milli: backing_scale_milli.max(1),
                    fit: *fit,
                };
                let lookup = images.lookup_for(&view.image_consumer, &request);
                let action = image_display_action(view.image_key.as_ref(), Some(&lookup));
                if action == ImageDisplayAction::Apply {
                    if let ImageLookup::Ready { key, image } = lookup {
                        let ns_image = NSImage::initWithCGImage_size(
                            NSImage::alloc(),
                            image.cg_image(),
                            NSSize::new(width, height),
                        );
                        ns_image.setTemplate(*template);
                        view.image_key = Some(key);
                        view.image = Some(ns_image);
                    }
                }
                // view.image owns the previously displayed NSImage independently
                // of the raster cache, so pending/failed lookups (including cache
                // eviction) keep the previous image visible until a valid replacement.
                if let Some(ns_image) = &view.image {
                    ns_image.setTemplate(*template);
                    view.image_view.setFrame(content_frame);
                    view.image_view.setImage(Some(ns_image));
                    if *template {
                        view.image_view.setContentTintColor(Some(&text_color));
                    } else {
                        view.image_view.setContentTintColor(None);
                    }
                    view.image_view.setHidden(false);
                } else {
                    view.image_view.setImage(None);
                    view.image_view.setHidden(true);
                }
            }
            Content::Row { .. } | Content::Column { .. } => {}
        }
    }
}

/// Move retained views to a surface-local pool before matching the new tree.
/// Named keys then follow an item to a new parent; anonymous keys remain path-based.
fn collect_retained_views(view: NodeView, pool: &mut std::collections::BTreeMap<String, NodeView>) {
    let mut view = view;
    view.container.removeFromSuperview();
    for child in view.children.drain(..) {
        collect_retained_views(child, pool);
    }
    let key = std::mem::take(&mut view.key);
    pool.insert(key, view);
}

fn node_key(content: &Content, parent_key: &str, index: usize, is_root: bool) -> String {
    if let Some(id) = content.meta().id.as_deref() {
        format!("id:{id}")
    } else if is_root {
        "path:root".into()
    } else {
        format!("path:{parent_key}/{index}")
    }
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool with valid live views.
#[allow(clippy::too_many_arguments)]
unsafe fn reconcile_node_view(
    old: &mut std::collections::BTreeMap<String, NodeView>,
    parent_content: &NSView,
    key: String,
    content: &Content,
    layout: &NodeLayout,
    parent_origin_x: f64,
    parent_origin_y: f64,
    parent_content_height: f64,
    mtm: MainThreadMarker,
    backing_scale_milli: u32,
    images: &mut ImageService,
) -> Result<NodeView, String> {
    unsafe {
        let mut view = match old.remove(&key) {
            Some(view) => view,
            None => create_node_view(parent_content, mtm),
        };
        view.container.removeFromSuperview();
        parent_content.addSubview(&view.container);
        view.key = key;
        let relative_x = layout.x - parent_origin_x;
        let relative_y = layout.y - parent_origin_y;
        let frame = NSRect::new(
            NSPoint::new(
                relative_x,
                parent_content_height - relative_y - layout.height,
            ),
            NSSize::new(layout.width, layout.height),
        );
        view.container.setFrame(frame);
        paint_box_layer(&view.container, &layout.style)?;

        let content_left = layout.content.x - layout.x;
        let content_top = layout.content.y - layout.y;
        view.content_clip.setFrame(NSRect::new(
            NSPoint::new(
                content_left,
                layout.height - content_top - layout.content.height,
            ),
            NSSize::new(layout.content.width, layout.content.height),
        ));
        update_node_leaf(
            &mut view,
            content,
            &layout.style,
            layout.content.width,
            layout.content.height,
            backing_scale_milli,
            images,
        );

        if let Content::Row { children, .. } | Content::Column { children, .. } = content {
            let mut next = Vec::with_capacity(children.len());
            for (index, (child_content, child_layout)) in
                children.iter().zip(layout.children.iter()).enumerate()
            {
                let child_key = node_key(child_content, &view.key, index, false);
                next.push(reconcile_node_view(
                    old,
                    &view.content_clip,
                    child_key,
                    child_content,
                    child_layout,
                    layout.content.x,
                    layout.content.y,
                    layout.content.height,
                    mtm,
                    backing_scale_milli,
                    images,
                )?);
            }
            view.children = next;
        }
        Ok(view)
    }
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool with valid live item views,
/// finite frame geometry, and node views owned by the content clip.
#[allow(clippy::too_many_arguments)]
unsafe fn update_item_view(
    view: &mut ItemView,
    placed: &mut PlacedItem,
    content: &Content,
    measurement: &ItemMeasurement,
    resolved: &ResolvedStyle,
    height: f64,
    mtm: MainThreadMarker,
    backing_scale_milli: u32,
    images: &mut ImageService,
) -> Result<(), String> {
    unsafe {
        let box_height = (height - measurement.margin_top - measurement.margin_bottom).max(0.0);
        let frame = NSRect::new(
            NSPoint::new(placed.box_x, measurement.margin_bottom),
            NSSize::new(placed.box_width, box_height),
        );
        view.container.setFrame(frame);
        paint_box_layer(&view.container, resolved)?;

        let (content_left, content_top_inset, inner_width, inner_height) =
            item_content_geometry(placed.box_width, box_height, resolved);
        placed.content_left = content_left;
        placed.content_top_inset = content_top_inset;
        view.content_clip.setFrame(NSRect::new(
            NSPoint::new(content_left, box_height - content_top_inset - inner_height),
            NSSize::new(inner_width, inner_height),
        ));
        let layout = barman_core::layout_styled_content(
            content,
            &measurement.resolved_content,
            &measurement.leaves,
            inner_width,
            inner_height,
            resolved.align,
        );
        let mut old = std::collections::BTreeMap::new();
        for node in view.nodes.drain(..) {
            collect_retained_views(node, &mut old);
        }
        let root_key = node_key(content, "", 0, true);
        let root_view = reconcile_node_view(
            &mut old,
            &view.content_clip,
            root_key,
            content,
            &layout,
            0.0,
            0.0,
            inner_height,
            mtm,
            backing_scale_milli,
            images,
        )?;
        view.nodes = vec![root_view];
        placed.layout = Some(layout);
        Ok(())
    }
}

fn item_visible_on_display(item: &Item, display: &ScreenIdentity) -> bool {
    item.display
        .as_deref()
        .is_none_or(|selector| display.matches(selector))
}

#[allow(clippy::too_many_arguments)]
/// # Safety
/// Must run on the main thread inside a live autorelease pool; `content` must be a valid
/// live NSView and every view in `views` must be owned by it.
unsafe fn render_items(
    content: &NSView,
    screen_width: f64,
    height: f64,
    bar: &BarConfig,
    theme: &Theme,
    item_configs: &std::collections::BTreeMap<String, ItemConfig>,
    items: &std::collections::BTreeMap<String, Item>,
    groups: &[Vec<String>; 3],
    display: &ScreenIdentity,
    views: &mut std::collections::BTreeMap<String, ItemView>,
    hovered: Option<&PointerSelection>,
    pressed: Option<&PointerSelection>,
    backing_scale_milli: u32,
    images: &mut ImageService,
) -> Result<Vec<PlacedItem>, String> {
    let mtm = MainThreadMarker::new().ok_or("AppKit rendering requires the main thread")?;
    let empty_nodes = std::collections::BTreeMap::new();
    let mut measurements = std::collections::BTreeMap::new();
    let mut styles = std::collections::BTreeMap::new();
    for id in groups.iter().flatten() {
        if let Some(item) = items
            .get(id)
            .filter(|item| item.visible && item_visible_on_display(item, display))
        {
            let hovered_item = hovered
                .filter(|selection| selection.item == *id)
                .map(|_| id.as_str());
            let pressed_item = pressed
                .filter(|selection| selection.item == *id)
                .map(|_| id.as_str());
            let states = active_states(id, item, hovered_item, pressed_item);
            let hovered_path = hovered
                .filter(|selection| selection.item == *id)
                .and_then(|selection| selection.node.as_ref())
                .map(|node| node.path.as_slice());
            let pressed_path = pressed
                .filter(|selection| selection.item == *id)
                .and_then(|selection| selection.node.as_ref())
                .map(|node| node.path.as_slice());
            let resolved =
                barman_core::resolve_style_with(bar, theme, item_configs, id, item, &states)
                    .map_err(|error| error.to_string())?;
            let nodes = item_configs
                .get(id)
                .map(|config| &config.nodes)
                .unwrap_or(&empty_nodes);
            let resolved_content = barman_core::resolve_content_styles_with(
                &resolved,
                &item.content,
                nodes,
                |_, path| {
                    let mut node_states = Vec::new();
                    if hovered_path == Some(path) {
                        node_states.push("hover");
                    }
                    if pressed_path == Some(path) {
                        node_states.push("pressed");
                    }
                    node_states
                },
            )
            .map_err(|error| error.to_string())?;
            measurements.insert(id.clone(), measure_item(item, &resolved, resolved_content));
            styles.insert(id.as_str(), resolved);
        }
    }
    let spacing = f64::from(theme.item_spacing.unwrap_or(0));
    let mut placed = layout_placed(
        screen_width,
        f64::from(bar.padding),
        groups,
        items,
        &measurements,
        spacing,
    );
    let placed_ids: std::collections::HashSet<_> =
        placed.iter().map(|item| item.id.clone()).collect();
    let stale: Vec<_> = views
        .keys()
        .filter(|id| !placed_ids.contains(*id))
        .cloned()
        .collect();
    for id in stale {
        if let Some(view) = views.remove(&id) {
            view.container.removeFromSuperview();
        }
    }
    for placed_item in &mut placed {
        let item = items
            .get(&placed_item.id)
            .ok_or_else(|| format!("placed item `{}` is missing", placed_item.id))?;
        let resolved = styles
            .get(placed_item.id.as_str())
            .ok_or_else(|| format!("missing style for `{}`", placed_item.id))?;
        let measurement = measurements
            .get(&placed_item.id)
            .ok_or_else(|| format!("missing measurement for `{}`", placed_item.id))?;
        let view = views
            .entry(placed_item.id.clone())
            .or_insert_with(|| create_item_view(content, mtm));
        update_item_view(
            view,
            placed_item,
            &item.content,
            measurement,
            resolved,
            height,
            mtm,
            backing_scale_milli,
            images,
        )?;
    }
    Ok(placed)
}

fn split_owner<'a, 'b>(
    qualified: &'b str,
    plugins: &'a [barman_plugin::PluginHandle],
) -> Option<(&'a barman_plugin::PluginHandle, &'b str)> {
    // Inspection rejects duplicate qualified IDs, so only one declared item can match.
    plugins.iter().find_map(|plugin| {
        let local = qualified
            .strip_prefix(&plugin.manifest.id)?
            .strip_prefix('.')?;
        plugin
            .items
            .iter()
            .any(|item| item.id == local)
            .then_some((plugin, local))
    })
}

#[allow(clippy::too_many_arguments)]
fn dispatch_item_event(
    plugins: &[barman_plugin::PluginHandle],
    qualified: &str,
    kind: &str,
    target: Option<String>,
    button: Option<u32>,
    modifiers: Vec<String>,
    action: Option<String>,
) {
    let Some((plugin, local)) = split_owner(qualified, plugins) else {
        return;
    };
    let event = barman_core::PluginEvent {
        kind: kind.into(),
        item: Some(local.into()),
        target,
        button,
        modifiers,
        action,
    };
    let _ = plugin.try_event(event);
}

fn dispatch_selection_event(
    plugins: &[barman_plugin::PluginHandle],
    selection: &PointerSelection,
    kind: &str,
    button: Option<u32>,
    modifiers: Vec<String>,
) {
    let target = selection.node.as_ref().and_then(|node| node.id.clone());
    let action = selection.node.as_ref().and_then(|node| node.action.clone());
    dispatch_item_event(
        plugins,
        &selection.item,
        kind,
        target,
        button,
        modifiers,
        action,
    );
}

fn released_click<'a>(
    pressed: &'a PointerSelection,
    release: Option<&PointerSelection>,
) -> Option<&'a PointerSelection> {
    release.filter(|value| *value == pressed).map(|_| pressed)
}

fn released_bar_click<'a>(
    pressed: &'a BarSelection,
    release: Option<&BarSelection>,
) -> Option<&'a PointerSelection> {
    let release = release.filter(|value| value.surface == pressed.surface)?;
    released_click(&pressed.selection, Some(&release.selection))
}

fn update_hover(
    plugins: &[barman_plugin::PluginHandle],
    new_hover: Option<PointerSelection>,
    hovered: &mut Option<PointerSelection>,
) -> bool {
    if *hovered == new_hover {
        return false;
    }
    if let Some(old) = hovered.take() {
        dispatch_selection_event(plugins, &old, "hover_leave", None, Vec::new());
    }
    if let Some(new) = new_hover {
        dispatch_selection_event(plugins, &new, "hover_enter", None, Vec::new());
        *hovered = Some(new);
    }
    true
}

fn reset_bar_interaction(
    plugins: &[barman_plugin::PluginHandle],
    hovered: &mut Option<BarSelection>,
    pressed: &mut Option<BarSelection>,
) {
    let _ = update_bar_hover(plugins, None, hovered);
    *pressed = None;
}

fn update_bar_hover(
    plugins: &[barman_plugin::PluginHandle],
    new_hover: Option<BarSelection>,
    hovered: &mut Option<BarSelection>,
) -> bool {
    if *hovered == new_hover {
        return false;
    }
    if let Some(old) = hovered.take() {
        dispatch_selection_event(plugins, &old.selection, "hover_leave", None, Vec::new());
    }
    if let Some(new) = new_hover {
        dispatch_selection_event(plugins, &new.selection, "hover_enter", None, Vec::new());
        *hovered = Some(new);
    }
    true
}

fn event_modifiers(event: &NSEvent) -> Vec<String> {
    let flags = event.modifierFlags();
    let mut modifiers = Vec::new();
    if flags.contains(NSEventModifierFlags::Shift) {
        modifiers.push("shift".into());
    }
    if flags.contains(NSEventModifierFlags::Control) {
        modifiers.push("ctrl".into());
    }
    if flags.contains(NSEventModifierFlags::Option) {
        modifiers.push("option".into());
    }
    if flags.contains(NSEventModifierFlags::Command) {
        modifiers.push("command".into());
    }
    modifiers
}

static MENU_SELECTION: AtomicUsize = AtomicUsize::new(usize::MAX);
static MISSING_FONTS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(menuAction:))]
        fn menu_action(&self, sender: &NSMenuItem) {
            let tag = sender.tag();
            if tag >= 0 {
                MENU_SELECTION.store(tag as usize, Ordering::SeqCst);
            }
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { objc2::msg_send![super(this), init] }
    }
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool with a valid live NSView
/// and valid menu entries; AppKit owns menu item targets during tracking.
unsafe fn show_context_menu(
    view: &NSView,
    point: NSPoint,
    entries: &[MenuItemSpec],
) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let mtm = MainThreadMarker::new()?;
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let target = MenuTarget::new(mtm);
    let target_object: &AnyObject = &*(&*target as *const MenuTarget as *const AnyObject);
    let empty = NSString::from_str("");
    for (index, entry) in entries.iter().enumerate() {
        if entry.separator {
            let separator = NSMenuItem::separatorItem(mtm);
            menu.addItem(&separator);
            continue;
        }
        let title = NSString::from_str(entry.title.as_deref().unwrap_or(""));
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &title,
            Some(sel!(menuAction:)),
            &empty,
        );
        item.setTarget(Some(target_object));
        item.setTag(index as isize);
        item.setEnabled(!entry.disabled);
        item.setState(if entry.checked {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        menu.addItem(&item);
    }
    MENU_SELECTION.store(usize::MAX, Ordering::SeqCst);
    menu.popUpMenuPositioningItem_atLocation_inView(None, point, Some(view));
    let selection = MENU_SELECTION.load(Ordering::SeqCst);
    if selection < entries.len() {
        entries[selection].id.clone()
    } else {
        None
    }
}

fn color_alpha(value: &str) -> u8 {
    let Some(hex) = value.strip_prefix('#') else {
        return 255;
    };
    if hex.len() == 8 {
        u8::from_str_radix(&hex[6..8], 16).unwrap_or(255)
    } else {
        255
    }
}

fn color(value: &str) -> Retained<NSColor> {
    let hex = value.trim_start_matches('#');
    let red = u8::from_str_radix(&hex[0..2], 16).unwrap_or(255);
    let green = u8::from_str_radix(&hex[2..4], 16).unwrap_or(255);
    let blue = u8::from_str_radix(&hex[4..6], 16).unwrap_or(255);
    let alpha = if hex.len() == 8 {
        u8::from_str_radix(&hex[6..8], 16).unwrap_or(255)
    } else {
        255
    };
    NSColor::colorWithCalibratedRed_green_blue_alpha(
        f64::from(red) / 255.0,
        f64::from(green) / 255.0,
        f64::from(blue) / 255.0,
        f64::from(alpha) / 255.0,
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct GroupBounds {
    start: f64,
    end: f64,
}

/// Keep SketchyBar-like left/center/right anchors whenever they fit. If their
/// natural rectangles collide or exceed the usable width, give each non-empty
/// group an equal contiguous band in left/center/right order; the last item in
/// a band is clipped to the remaining width and later items are omitted.
fn group_bounds(screen_width: f64, padding: f64, widths: [f64; 3]) -> [GroupBounds; 3] {
    let screen_width = screen_width.max(0.0);
    let edge = padding.max(0.0).min(screen_width / 2.0);
    let usable_end = (screen_width - edge).max(edge);
    let usable_width = usable_end - edge;
    let widths = widths.map(|width| width.max(0.0));
    let starts = [
        edge,
        ((screen_width - widths[1]) / 2.0).clamp(edge, (usable_end - widths[1]).max(edge)),
        (usable_end - widths[2]).max(edge),
    ];
    let normal: [GroupBounds; 3] = std::array::from_fn(|index| GroupBounds {
        start: starts[index],
        end: starts[index] + widths[index],
    });
    let fits = widths.iter().all(|width| *width <= usable_width)
        && (0..3).all(|left| {
            (left + 1..3).all(|right| {
                widths[left] == 0.0
                    || widths[right] == 0.0
                    || normal[left].end <= normal[right].start
            })
        });
    if fits {
        return normal;
    }

    let active = widths.iter().filter(|width| **width > 0.0).count();
    if active == 0 {
        return [GroupBounds {
            start: edge,
            end: edge,
        }; 3];
    }
    let band_width = usable_width / active as f64;
    let mut cursor = edge;
    std::array::from_fn(|index| {
        if widths[index] == 0.0 {
            GroupBounds {
                start: cursor,
                end: cursor,
            }
        } else {
            let bounds = GroupBounds {
                start: cursor,
                end: (cursor + band_width).min(usable_end),
            };
            cursor = bounds.end;
            bounds
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use barman_core::NodeMeta;

    fn default_resolved_content() -> ResolvedContentNode {
        let style = barman_core::resolve_style_with(
            &BarConfig::default(),
            &Theme::default(),
            &std::collections::BTreeMap::new(),
            "test",
            &Item::default(),
            &[],
        )
        .unwrap();
        ResolvedContentNode {
            style,
            children: Vec::new(),
        }
    }

    fn text_content(text: &str) -> Content {
        Content::Text {
            text: text.into(),
            meta: NodeMeta::default(),
        }
    }

    fn update_text(update: &barman_core::ItemUpdate) -> Option<&str> {
        match update.content.as_ref()? {
            Content::Text { text, .. } => Some(text),
            _ => None,
        }
    }

    #[test]
    fn snapshot_reports_failed_startup_plugins_and_diagnostics() {
        let snapshot = Arc::new(RwLock::new(Snapshot::default()));
        update_snapshot(
            &snapshot,
            std::path::Path::new("/tmp/config.toml"),
            &[],
            "running",
            &std::collections::HashSet::new(),
            &[("/plugins/broken".into(), "failed".into())],
            &["broken plugin manifest".into()],
        );
        let value = snapshot.read().unwrap();
        assert_eq!(value.state, "degraded");
        assert_eq!(value.plugins, [("/plugins/broken".into(), "failed".into())]);
        assert_eq!(value.diagnostics, ["broken plugin manifest"]);
        assert_eq!(value.config, "/tmp/config.toml");
    }

    #[test]
    fn animation_dispatch_is_opt_in_and_does_not_replace_tick_delivery() {
        let root =
            std::env::temp_dir().join(format!("barman-animation-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("animated")).unwrap();
        std::fs::create_dir_all(root.join("ordinary")).unwrap();
        for (id, defaults) in [
            ("animated", "[defaults]\nanimation_interval_ms = 50\n"),
            ("ordinary", ""),
        ] {
            let package = root.join(id);
            std::fs::write(
                package.join("plugin.toml"),
                format!("id='{id}'\nversion='1'\napi_version=1\n{defaults}"),
            )
            .unwrap();
            std::fs::write(package.join("init.lua"), "return { items={{id='x',content={type='row'}}}, on_event=function(e) return {{id='x', content={type='text', text=e.type}}} end }").unwrap();
        }
        let loaded = barman_plugin::load_parallel_with_cache_root(
            ["animated", "ordinary"]
                .into_iter()
                .map(|id| (root.join(id), None))
                .collect(),
            2,
            &root.join("cache"),
        );
        let plugins: Vec<_> = loaded.into_iter().map(Result::unwrap).collect();
        let now = std::time::Instant::now();
        let mut schedule = std::collections::BTreeMap::new();
        dispatch_animation_events(
            &plugins,
            &std::collections::HashSet::new(),
            now,
            &mut schedule,
        );
        assert_eq!(schedule.len(), 1);
        std::thread::sleep(std::time::Duration::from_millis(60));
        dispatch_animation_events(
            &plugins,
            &std::collections::HashSet::new(),
            std::time::Instant::now(),
            &mut schedule,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let animated_update = loop {
            if let Some(Ok(updates)) = plugins[0].take_event_result() {
                break updates;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(update_text(&animated_update[0]), Some("animation"));
        assert!(plugins[1].take_event_result().is_none());
        assert_eq!(
            update_text(&plugins[0].event(barman_core::PluginEvent::tick()).unwrap()[0]),
            Some("tick")
        );
        assert_eq!(
            update_text(&plugins[1].event(barman_core::PluginEvent::tick()).unwrap()[0]),
            Some("tick")
        );
        assert!(!schedule.contains_key("ordinary"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn hit_testing_routes_clicks_only_to_visible_rendered_items() {
        let mut items = std::collections::BTreeMap::new();
        items.insert(
            "pulse.count".into(),
            barman_core::Item {
                id: "count".into(),
                position: barman_core::Position::Left,
                content: Content::default(),
                visible: true,
                padding: 0,
                foreground: None,
                background: None,
                ..Default::default()
            },
        );
        let groups = [vec!["pulse.count".into()], Vec::new(), Vec::new()];
        let mut measurements = std::collections::BTreeMap::new();
        measurements.insert(
            "pulse.count".into(),
            ItemMeasurement {
                box_width: 100.0,
                total_width: 100.0,
                margin_left: 0.0,
                margin_right: 0.0,
                margin_top: 0.0,
                margin_bottom: 0.0,
                root_height: 0.0,
                resolved_content: default_resolved_content(),
                leaves: Vec::new(),
            },
        );
        let placed = layout_placed(1000.0, 8.0, &groups, &items, &measurements, 0.0);
        assert_eq!(
            hit_test_placed(&placed, 20.0, 15.0, 30.0).map(|item| item.id.as_str()),
            Some("pulse.count")
        );
        assert_eq!(hit_test_placed(&placed, 900.0, 15.0, 30.0), None);
        items.get_mut("pulse.count").unwrap().visible = false;
        let placed = layout_placed(1000.0, 8.0, &groups, &items, &measurements, 0.0);
        assert_eq!(hit_test_placed(&placed, 20.0, 15.0, 30.0), None);
    }

    #[test]
    fn bar_window_frames_cover_each_screen_top_edge() {
        let secondary = NSRect::new(NSPoint::new(-1920.0, -200.0), NSSize::new(1920.0, 1080.0));
        let main = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(2560.0, 1440.0));
        let secondary_bar = bar_window_frame(secondary, 30.0, 0.0);
        let main_bar = bar_window_frame(main, 30.0, 0.0);
        assert_eq!(secondary_bar.origin.x, -1920.0);
        assert_eq!(secondary_bar.origin.y, 850.0);
        assert_eq!(secondary_bar.size.width, 1920.0);
        assert_eq!(secondary_bar.size.height, 30.0);
        assert_eq!(main_bar.origin.x, 0.0);
        assert_eq!(main_bar.origin.y, 1410.0);
        assert_eq!(main_bar.size.width, 2560.0);
        assert_eq!(main_bar.size.height, 30.0);
    }

    #[test]
    fn locate_bar_pointer_uses_screen_containing_pointer() {
        let mut items = std::collections::BTreeMap::new();
        items.insert(
            "p.a".into(),
            Item {
                id: "a".into(),
                content: text_content("x"),
                visible: true,
                ..Default::default()
            },
        );
        let placed = vec![PlacedItem {
            id: "p.a".into(),
            x: 10.0,
            width: 50.0,
            box_x: 10.0,
            box_width: 50.0,
            margin_top: 0.0,
            margin_bottom: 0.0,
            content_left: 0.0,
            content_top_inset: 0.0,
            layout: None,
        }];
        let geometries = [
            (
                bar_window_frame(
                    NSRect::new(NSPoint::new(-1920.0, -200.0), NSSize::new(1920.0, 1080.0)),
                    30.0,
                    0.0,
                ),
                placed.as_slice(),
            ),
            (
                bar_window_frame(
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(2560.0, 1440.0)),
                    30.0,
                    0.0,
                ),
                placed.as_slice(),
            ),
        ];
        let secondary_hit =
            locate_bar_pointer(&geometries, &items, 30.0, NSPoint::new(-1900.0, 860.0))
                .expect("pointer on secondary bar");
        assert_eq!(secondary_hit.surface, 0);
        assert_eq!(secondary_hit.selection.item, "p.a");
        let main_hit = locate_bar_pointer(&geometries, &items, 30.0, NSPoint::new(20.0, 1420.0))
            .expect("pointer on main bar");
        assert_eq!(main_hit.surface, 1);
        assert_eq!(main_hit.selection.item, "p.a");
        assert!(locate_bar_pointer(&geometries, &items, 30.0, NSPoint::new(20.0, 500.0)).is_none());
    }

    #[test]
    fn barman_windows_stay_below_system_overlays() {
        use objc2_app_kit::{NSMainMenuWindowLevel, NSModalPanelWindowLevel, NSNormalWindowLevel};
        assert!(NSNormalWindowLevel < bar_window_level());
        assert!(bar_window_level() < popup_window_level());
        assert!(popup_window_level() < NSModalPanelWindowLevel);
        assert!(popup_window_level() < NSMainMenuWindowLevel);
    }

    #[test]
    fn desktop_auto_hide_survives_focus_changes_on_a_notched_secondary() {
        let frame = NSRect::new(NSPoint::new(2560.0, -149.0), NSSize::new(1728.0, 1117.0));
        let visible = NSRect::new(frame.origin, NSSize::new(1728.0, 1085.0));
        for mode in [
            NSApplicationPresentationOptions::AutoHideMenuBar,
            NSApplicationPresentationOptions::Default,
            NSApplicationPresentationOptions::AutoHideMenuBar,
        ] {
            let overlay = menu_bar_can_overlay(true, mode);
            let inset = reserved_menu_bar_inset(frame, visible, overlay);
            assert_eq!(bar_window_frame(frame, 30.0, inset).origin.y, 938.0);
        }
    }

    #[test]
    fn fixed_menu_reserves_space_but_auto_hide_keeps_the_physical_top_edge() {
        let secondary = NSRect::new(NSPoint::new(-1920.0, -200.0), NSSize::new(1920.0, 1080.0));
        let visible = NSRect::new(NSPoint::new(-1920.0, -170.0), NSSize::new(1920.0, 1026.0));
        let fixed = reserved_menu_bar_inset(
            secondary,
            visible,
            menu_bar_can_overlay(false, NSApplicationPresentationOptions::Default),
        );
        assert_eq!(fixed, 24.0);
        assert_eq!(bar_window_frame(secondary, 30.0, fixed).origin.y, 826.0);
        for mode in [
            NSApplicationPresentationOptions::AutoHideMenuBar,
            NSApplicationPresentationOptions::HideMenuBar,
        ] {
            let inset =
                reserved_menu_bar_inset(secondary, visible, menu_bar_can_overlay(false, mode));
            assert_eq!(inset, 0.0);
            assert_eq!(bar_window_frame(secondary, 30.0, inset).origin.y, 850.0);
        }
        // A dock reservation on the bottom does not move Barman down.
        let dock_only = NSRect::new(NSPoint::new(-1920.0, -170.0), NSSize::new(1920.0, 1050.0));
        assert_eq!(reserved_menu_bar_inset(secondary, dock_only, false), 0.0);
    }

    #[test]
    fn select_screens_respects_all_and_active_modes() {
        let main = BarScreen {
            top_inset: 0.0,
            frame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(2560.0, 1440.0)),
            display: ScreenIdentity {
                name: "Main".into(),
                ..Default::default()
            },
        };
        let secondary = BarScreen {
            top_inset: 0.0,
            frame: NSRect::new(NSPoint::new(-1920.0, 0.0), NSSize::new(1920.0, 1080.0)),
            display: ScreenIdentity {
                name: "Secondary".into(),
                ..Default::default()
            },
        };
        let all = vec![secondary.clone(), main.clone()];
        let all_selected = select_screens(all.clone(), Some(secondary.clone()), BarDisplays::All);
        assert_eq!(all_selected.len(), 2);
        assert_eq!(all_selected[0].display.name, "Secondary");
        assert_eq!(all_selected[1].display.name, "Main");
        let active_selected =
            select_screens(all.clone(), Some(secondary.clone()), BarDisplays::Active);
        assert_eq!(active_selected.len(), 1);
        assert_eq!(active_selected[0].display.name, "Secondary");
        let fallback = select_screens(all, None, BarDisplays::Active);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].display.name, "Secondary");
    }

    #[test]
    fn bar_click_release_must_stay_on_same_surface() {
        let pressed = BarSelection {
            surface: 0,
            selection: PointerSelection {
                item: "p.a".into(),
                node: None,
            },
        };
        let same_surface = BarSelection {
            surface: 0,
            selection: pressed.selection.clone(),
        };
        let other_surface = BarSelection {
            surface: 1,
            selection: pressed.selection.clone(),
        };
        assert!(released_bar_click(&pressed, Some(&same_surface)).is_some());
        assert!(released_bar_click(&pressed, Some(&other_surface)).is_none());
        assert!(released_bar_click(&pressed, None).is_none());
    }

    #[test]
    fn timed_out_reload_is_retired_and_late_result_cannot_block_new_reload() {
        let (old_tx, old_rx) = mpsc::channel();
        let (old_reply_tx, old_reply_rx) = mpsc::channel();
        let mut current = Some(PendingReload {
            result: old_rx,
            reply: old_reply_tx,
            started: std::time::Instant::now(),
        });
        let (release_old_tx, release_old_rx) = mpsc::channel::<()>();
        let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let permit = acquire_reload_worker(&gate).expect("first loader acquires the gate");
        let old_worker = std::thread::spawn(move || {
            let _permit = permit;
            release_old_rx.recv().unwrap();
            let _ = old_tx.send(Err("late old result".into()));
        });

        retire_timed_out_reload(&mut current);
        assert!(
            current.is_none(),
            "timed-out result slot is retired immediately"
        );
        assert!(old_reply_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
            .unwrap_err()
            .contains("45-second host deadline"));

        for _ in 0..8 {
            assert!(
                acquire_reload_worker(&gate).is_none(),
                "retries must not create loaders while abandoned worker is stuck"
            );
        }
        release_old_tx.send(()).unwrap();
        old_worker.join().unwrap();
        assert!(
            current.is_none(),
            "late result must not restore retired reload"
        );
        let new_permit = acquire_reload_worker(&gate)
            .expect("a completed abandoned worker releases the loader gate");
        drop(new_permit);
    }

    #[test]
    fn stop_waits_for_authorized_publication() {
        let (stop_tx, stop_rx) = mpsc::channel();
        let mut deferred = Vec::new();
        assert!(!request_stop(stop_tx, true, &mut deferred));
        assert!(stop_rx.try_recv().is_err());
        assert_eq!(deferred.len(), 1);
        for reply in deferred.drain(..) {
            let _ = reply.send(Ok(()));
        }
        assert_eq!(stop_rx.recv().unwrap(), Ok(()));
    }

    #[test]
    fn publication_worker_reports_commit_success_and_failure() {
        use std::{fs, path::PathBuf, time::SystemTime};

        fn setup() -> (PathBuf, PathBuf, crate::packages::Prepared) {
            let root = std::env::temp_dir().join(format!(
                "barman-bar-publication-{}-{:?}",
                std::process::id(),
                SystemTime::now()
            ));
            fs::create_dir(&root).unwrap();
            let config = root.join("config.toml");
            fs::write(&config, "packages = []\n").unwrap();
            let prepared =
                crate::packages::prepare(&config, &[], crate::packages::Mode::Install).unwrap();
            (root, config, prepared)
        }

        fn session(publication: crate::packages::Prepared) -> Session {
            Session {
                bar: BarConfig::default(),
                theme: barman_core::Theme::default(),
                item_configs: std::collections::BTreeMap::new(),
                groups: std::array::from_fn(|_| Vec::new()),
                plugins: Default::default(),
                font_files: Vec::new(),
                publication: Some(publication),
                diagnostics: Vec::new(),
                failed_plugins: Vec::new(),
            }
        }

        let (root, _, prepared) = setup();
        let (reply_tx, reply_rx) = mpsc::channel();
        let PendingPublication {
            result: result_rx,
            reply,
        } = start_publication(session(prepared), reply_tx).unwrap();
        let (_, result) = result_rx.recv().unwrap();
        assert!(result.is_ok());
        reply.send(Ok(())).unwrap();
        assert_eq!(reply_rx.recv().unwrap(), Ok(()));
        fs::remove_dir_all(root).unwrap();

        let (root, config, prepared) = setup();
        fs::write(&config, "packages = ['stale']\n").unwrap();
        let (reply_tx, reply_rx) = mpsc::channel();
        let PendingPublication {
            result: result_rx,
            reply,
        } = start_publication(session(prepared), reply_tx).unwrap();
        let (_, result) = result_rx.recv().unwrap();
        assert!(result.is_err());
        reply
            .send(Err("package publication failed".into()))
            .unwrap();
        assert!(reply_rx.recv().unwrap().is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reload_deadline_is_expired_at_exact_boundary() {
        let started = std::time::Instant::now();
        assert!(!reload_deadline_expired(
            started,
            started + RELOAD_DEADLINE - std::time::Duration::from_nanos(1)
        ));
        assert!(reload_deadline_expired(started, started + RELOAD_DEADLINE));
        assert!(reload_deadline_expired(
            started,
            started + RELOAD_DEADLINE + std::time::Duration::from_nanos(1)
        ));
    }

    #[test]
    fn live_updates_merge_partial_fields() {
        let mut item = barman_core::Item {
            id: "time".into(),
            position: barman_core::Position::Right,
            content: text_content("old"),
            visible: true,
            padding: 2,
            foreground: None,
            background: None,
            ..Default::default()
        };
        apply_update(
            &mut item,
            barman_core::ItemUpdate {
                id: "time".into(),
                position: Some(barman_core::Position::Left),
                content: Some(text_content("now")),
                visible: Some(false),
                padding: None,
                foreground: None,
                background: None,
                ..Default::default()
            },
        );
        assert_eq!(item.content, text_content("now"));
        assert!(!item.visible);
        assert_eq!(item.position, barman_core::Position::Left);
    }

    #[test]
    fn live_update_replaces_full_content_tree() {
        let mut item = barman_core::Item {
            id: "stats".into(),
            content: text_content("old"),
            ..Default::default()
        };
        let replacement = Content::Column {
            meta: Default::default(),
            gap: None,
            align: None,
            children: vec![
                text_content("one"),
                text_content("two"),
                text_content("three"),
            ],
        };
        apply_update(
            &mut item,
            barman_core::ItemUpdate {
                id: "stats".into(),
                content: Some(replacement.clone()),
                ..Default::default()
            },
        );
        assert_eq!(item.content, replacement);
        assert_eq!(item.content.leaf_count(), 3);
    }

    #[test]
    fn alpha_color_makes_window_non_opaque_only_when_translucent() {
        assert_eq!(color_alpha("#112233"), 255);
        assert_eq!(color_alpha("#112233ff"), 255);
        assert_eq!(color_alpha("#11223380"), 128);
        assert_eq!(color_alpha("#11223300"), 0);
    }

    #[test]
    fn normal_groups_keep_left_center_right_anchors_when_they_do_not_overlap() {
        let bounds = group_bounds(1000.0, 10.0, [100.0, 120.0, 110.0]);
        assert_eq!(
            bounds[0],
            GroupBounds {
                start: 10.0,
                end: 110.0
            }
        );
        assert_eq!(
            bounds[1],
            GroupBounds {
                start: 440.0,
                end: 560.0
            }
        );
        assert_eq!(
            bounds[2],
            GroupBounds {
                start: 880.0,
                end: 990.0
            }
        );
    }

    #[test]
    fn overflowing_groups_get_disjoint_bands_inside_screen_padding() {
        let bounds = group_bounds(900.0, 10.0, [500.0, 500.0, 500.0]);
        assert_eq!(bounds[0].start, 10.0);
        assert!((bounds[0].end - bounds[1].start).abs() < f64::EPSILON);
        assert!((bounds[1].end - bounds[2].start).abs() < f64::EPSILON);
        assert!((bounds[2].end - 890.0).abs() < f64::EPSILON);
        for pair in bounds.windows(2) {
            assert!(pair[0].end <= pair[1].start);
        }
    }

    #[test]
    fn overlap_uses_only_nonempty_groups_for_overflow_bands() {
        let bounds = group_bounds(1000.0, 10.0, [400.0, 400.0, 0.0]);
        assert_eq!(
            bounds[0],
            GroupBounds {
                start: 10.0,
                end: 500.0
            }
        );
        assert_eq!(
            bounds[1],
            GroupBounds {
                start: 500.0,
                end: 990.0
            }
        );
        assert_eq!(
            bounds[2],
            GroupBounds {
                start: 990.0,
                end: 990.0
            }
        );
    }
    #[test]
    fn box_measurement_includes_border_padding_and_outer_margins() {
        let config: barman_core::Config = toml::from_str(
            r##"packages=[]
[items."p.item".style]
padding={left=3,right=4,top=2,bottom=5}
margin={left=7,right=5,top=4,bottom=6}
border={color="#ffffff",width=2}
"##,
        )
        .unwrap();
        let item = Item {
            id: "item".into(),
            ..Default::default()
        };
        let resolved = barman_core::resolve_style(&config, "p.item", &item, &[]).unwrap();
        let content = text_content("x");
        let leaves = vec![ContentMetrics {
            width: 30.0,
            height: 10.0,
        }];
        let resolved_content = barman_core::resolve_content_styles(
            &resolved,
            &content,
            &std::collections::BTreeMap::new(),
            &[],
        )
        .unwrap();
        let measurement =
            item_measurement_from_content(&content, resolved_content, leaves, &resolved);
        assert_eq!(measurement.box_width, 41.0); // 30 content + 7 padding + 4 border
        assert_eq!(measurement.total_width, 53.0); // border box + 12 transparent margin
        assert_eq!(
            (measurement.margin_top, measurement.margin_bottom),
            (4.0, 6.0)
        );
        assert_eq!(
            item_content_geometry(41.0, 30.0, &resolved),
            (5.0, 4.0, 30.0, 19.0)
        );

        let fixed: barman_core::Config = toml::from_str(
            r#"packages=[]
[items."p.item".style]
width=50
margin=10
"#,
        )
        .unwrap();
        let fixed_style = barman_core::resolve_style(&fixed, "p.item", &item, &[]).unwrap();
        let content = text_content("x");
        let leaves = vec![ContentMetrics {
            width: 30.0,
            height: 10.0,
        }];
        let resolved_content = barman_core::resolve_content_styles(
            &fixed_style,
            &content,
            &std::collections::BTreeMap::new(),
            &[],
        )
        .unwrap();
        let fixed_measurement =
            item_measurement_from_content(&content, resolved_content, leaves, &fixed_style);
        assert_eq!(fixed_measurement.box_width, 50.0);
        assert_eq!(fixed_measurement.total_width, 70.0);
        assert_eq!(
            (
                fixed_measurement.margin_left,
                fixed_measurement.margin_right
            ),
            (10.0, 10.0)
        );
    }

    #[test]
    fn margins_are_transparent_non_clickable_and_clipping_respects_box_edges() {
        let mut items = std::collections::BTreeMap::new();
        items.insert(
            "p.item".into(),
            Item {
                visible: true,
                ..Default::default()
            },
        );
        let groups = [vec!["p.item".into()], Vec::new(), Vec::new()];
        let mut measurements = std::collections::BTreeMap::new();
        measurements.insert(
            "p.item".into(),
            ItemMeasurement {
                box_width: 50.0,
                total_width: 62.0,
                margin_left: 7.0,
                margin_right: 5.0,
                margin_top: 4.0,
                margin_bottom: 6.0,
                root_height: 0.0,
                resolved_content: default_resolved_content(),
                leaves: Vec::new(),
            },
        );
        let placed = layout_placed(50.0, 0.0, &groups, &items, &measurements, 3.0);
        assert_eq!(placed.len(), 1);
        assert_eq!((placed[0].x, placed[0].width), (0.0, 50.0));
        assert_eq!((placed[0].box_x, placed[0].box_width), (7.0, 38.0));
        assert_eq!(hit_test_placed(&placed, 6.0, 15.0, 30.0), None);
        assert_eq!(
            hit_test_placed(&placed, 7.0, 15.0, 30.0).map(|p| p.id.as_str()),
            Some("p.item")
        );
        assert_eq!(hit_test_placed(&placed, 20.0, 5.9, 30.0), None);
        assert_eq!(
            hit_test_placed(&placed, 20.0, 6.0, 30.0).map(|p| p.id.as_str()),
            Some("p.item")
        );
        assert_eq!(hit_test_placed(&placed, 20.0, 26.0, 30.0), None);

        let mut with_next = items.clone();
        with_next.insert(
            "p.next".into(),
            Item {
                visible: true,
                ..Default::default()
            },
        );
        let groups = [
            vec!["p.item".into(), "p.next".into()],
            Vec::new(),
            Vec::new(),
        ];
        measurements.insert(
            "p.next".into(),
            ItemMeasurement {
                box_width: 10.0,
                total_width: 10.0,
                margin_left: 0.0,
                margin_right: 0.0,
                margin_top: 0.0,
                margin_bottom: 0.0,
                root_height: 0.0,
                resolved_content: default_resolved_content(),
                leaves: Vec::new(),
            },
        );
        let placed = layout_placed(100.0, 0.0, &groups, &with_next, &measurements, 3.0);
        assert_eq!(placed[1].x, 65.0); // item outer width 62 + additive spacing 3
    }

    #[test]
    fn layout_placed_applies_spacing_clipping_and_hit_testing() {
        let mut items = std::collections::BTreeMap::new();
        for id in ["a", "b"] {
            items.insert(
                format!("p.{id}"),
                Item {
                    id: id.into(),
                    content: text_content("x"),
                    visible: true,
                    ..Default::default()
                },
            );
        }
        let mut measurements = std::collections::BTreeMap::new();
        for id in ["p.a", "p.b"] {
            measurements.insert(
                id.into(),
                ItemMeasurement {
                    box_width: 50.0,
                    total_width: 50.0,
                    margin_left: 0.0,
                    margin_right: 0.0,
                    margin_top: 0.0,
                    margin_bottom: 0.0,
                    root_height: 0.0,
                    resolved_content: default_resolved_content(),
                    leaves: Vec::new(),
                },
            );
        }
        let groups = [vec!["p.a".into(), "p.b".into()], Vec::new(), Vec::new()];
        let placed = layout_placed(200.0, 10.0, &groups, &items, &measurements, 6.0);
        assert_eq!(placed.len(), 2);
        assert_eq!(placed[0].x, 10.0);
        assert_eq!(placed[1].x, 66.0);
        assert_eq!(
            hit_test_placed(&placed, 70.0, 15.0, 30.0).map(|item| item.id.as_str()),
            Some("p.b")
        );
        let clipped = layout_placed(80.0, 10.0, &groups, &items, &measurements, 6.0);
        assert_eq!(clipped.len(), 2);
        assert!(clipped[1].width < 50.0);
    }

    #[test]
    fn item_display_uses_stable_identity_even_with_duplicate_display_names() {
        use barman_core::DisplayUpdate::{Clear, Set};
        let first = ScreenIdentity {
            name: "Dell".into(),
            number: Some(12),
            uuid: Some("AAA11111-2222-3333-4444-555555555555".into()),
        };
        let second = ScreenIdentity {
            name: first.name.clone(),
            number: Some(87),
            uuid: Some("BBB11111-2222-3333-4444-555555555555".into()),
        };
        let mut item = Item {
            id: "x".into(),
            display: Some("id:bbb11111-2222-3333-4444-555555555555".into()),
            visible: true,
            ..Default::default()
        };
        assert!(!item_visible_on_display(&item, &first));
        assert!(item_visible_on_display(&item, &second));
        apply_update(
            &mut item,
            barman_core::ItemUpdate {
                id: "x".into(),
                display: Some(Set("id:12".into())),
                ..Default::default()
            },
        );
        assert!(item_visible_on_display(&item, &first));
        assert!(!item_visible_on_display(&item, &second));
        apply_update(
            &mut item,
            barman_core::ItemUpdate {
                id: "x".into(),
                display: Some(Clear),
                ..Default::default()
            },
        );
        assert!(item_visible_on_display(&item, &first));
        assert!(item_visible_on_display(&item, &second));
        item.display = Some("Dell".into());
        assert!(
            item_visible_on_display(&item, &first),
            "legacy exact-name selectors remain supported"
        );
        item.display = Some("not-connected".into());
        assert!(!item_visible_on_display(&item, &first));
    }

    #[test]
    fn plugin_failure_removes_only_its_declared_items() {
        let widget = Item {
            id: "widget".into(),
            ..Default::default()
        };
        let mut items = std::collections::BTreeMap::from([
            (widget.qualified_id("music"), widget.clone()),
            (widget.qualified_id("music.extra"), widget.clone()),
        ]);
        remove_owned_items(&mut items, "music", &[widget]);
        assert_eq!(
            items.keys().map(String::as_str).collect::<Vec<_>>(),
            ["music.extra.widget"]
        );
    }

    #[test]
    fn session_interaction_reset_cancels_pending_press() {
        let selection = BarSelection {
            surface: 0,
            selection: PointerSelection {
                item: "p.widget".into(),
                node: None,
            },
        };
        let (mut hover, mut press) = (Some(selection.clone()), Some(selection));
        reset_bar_interaction(&[], &mut hover, &mut press);
        assert!(hover.is_none());
        assert!(press.is_none());
    }

    #[test]
    fn reparented_named_nodes_keep_keys_but_anonymous_paths_change() {
        let mut named = text_content("x");
        if let Content::Text { meta, .. } = &mut named {
            meta.id = Some("retained".into());
        }
        assert_eq!(
            node_key(&named, "path:a", 0, false),
            node_key(&named, "path:b", 1, false)
        );
        let anonymous = text_content("x");
        assert_ne!(
            node_key(&anonymous, "path:a", 0, false),
            node_key(&anonymous, "path:b", 1, false)
        );
    }

    #[test]
    fn active_states_include_host_hover_pressed_and_plugin_state() {
        let item = Item {
            id: "time".into(),
            state: Some("warning".into()),
            ..Default::default()
        };
        assert_eq!(
            active_states("clock.time", &item, Some("clock.time"), Some("clock.time")),
            ["hover", "pressed", "warning"]
        );
        assert_eq!(active_states("clock.time", &item, None, None), ["warning"]);
    }

    #[test]
    fn dispatch_routes_item_handlers_with_dotted_plugin_ids() {
        let root = std::env::temp_dir().join(format!(
            "barman-dispatch-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("plugin.toml"),
            "id='clock.extra'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        std::fs::write(
            root.join("init.lua"),
            r#"return {
                items = { { id = 'widget', content = { type = 'text', text = 'x' } } },
                handlers = {
                    widget = {
                        click = function(e)
                            return { { id = 'widget', content = { type = 'text', text = 'clicked '..tostring(e.button)..' '..e.type..' '..tostring(e.target)..' '..tostring(e.action) } } }
                        end,
                    },
                },
            }"#,
        )
        .unwrap();
        let mut handles = barman_plugin::load_parallel_with_cache_root(
            vec![(root.clone(), None)],
            1,
            &root.join(".test-cache"),
        );
        let handle = handles.pop().unwrap().unwrap();
        let selection = PointerSelection {
            item: "clock.extra.widget".into(),
            node: Some(NodeTarget {
                path: vec![0],
                id: Some("control".into()),
                action: Some("toggle".into()),
            }),
        };
        dispatch_selection_event(
            std::slice::from_ref(&handle),
            &selection,
            "click",
            Some(1),
            Vec::new(),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let updates = loop {
            if let Some(result) = handle.take_event_result() {
                break result.unwrap();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(
            update_text(&updates[0]),
            Some("clicked 1 click control toggle")
        );
        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pointer_selection_hover_state_and_release_activation_are_node_aware() {
        let content = Content::Column {
            meta: NodeMeta::default(),
            gap: Some(2),
            align: Some(barman_core::ContentAlign::Start),
            children: vec![
                Content::Text {
                    meta: NodeMeta {
                        id: Some("first".into()),
                        action: Some("tap".into()),
                        ..Default::default()
                    },
                    text: "one".into(),
                },
                Content::Text {
                    meta: NodeMeta {
                        id: Some("second".into()),
                        ..Default::default()
                    },
                    text: "two".into(),
                },
            ],
        };
        let config: barman_core::Config = toml::from_str("packages=[]").unwrap();
        let item = Item {
            id: "demo".into(),
            content: content.clone(),
            ..Default::default()
        };
        let item_style = barman_core::resolve_style(&config, "demo.item", &item, &[]).unwrap();
        let resolved_content = barman_core::resolve_content_styles(
            &item_style,
            &item.content,
            &std::collections::BTreeMap::new(),
            &[],
        )
        .unwrap();
        let leaves = [
            ContentMetrics {
                width: 10.0,
                height: 10.0,
            },
            ContentMetrics {
                width: 10.0,
                height: 10.0,
            },
        ];
        let layout = barman_core::layout_styled_content(
            &item.content,
            &resolved_content,
            &leaves,
            100.0,
            30.0,
            barman_core::TextAlign::Left,
        );
        let placed = vec![PlacedItem {
            id: "demo.item".into(),
            x: 0.0,
            width: 100.0,
            box_x: 10.0,
            box_width: 100.0,
            margin_top: 0.0,
            margin_bottom: 0.0,
            content_left: 0.0,
            content_top_inset: 0.0,
            layout: Some(layout),
        }];
        let mut items = std::collections::BTreeMap::new();
        items.insert("demo.item".into(), item);

        let first = locate_pointer(&placed, &items, 30.0, NSPoint::new(11.0, 25.0)).unwrap();
        assert_eq!(
            first,
            PointerSelection {
                item: "demo.item".into(),
                node: Some(NodeTarget {
                    path: vec![0],
                    id: Some("first".into()),
                    action: Some("tap".into()),
                }),
            }
        );
        let second = locate_pointer(&placed, &items, 30.0, NSPoint::new(11.0, 13.0)).unwrap();
        assert_eq!(second.node, None);
        assert!(locate_pointer(&placed, &items, 30.0, NSPoint::new(500.0, 25.0)).is_none());

        let mut hovered = None;
        assert!(update_hover(&[], Some(first.clone()), &mut hovered));
        assert_eq!(hovered, Some(first.clone()));
        assert!(!update_hover(&[], Some(first.clone()), &mut hovered));
        assert!(update_hover(&[], None, &mut hovered));
        assert!(hovered.is_none());

        assert!(released_click(&first, Some(&first)).is_some());
        assert!(released_click(&first, Some(&second)).is_none());
        assert!(released_click(&first, None).is_none());
        assert!(released_click(&second, Some(&second)).is_some());
    }

    #[test]
    fn hover_enter_and_leave_dispatch_node_targets_without_continuous_motion() {
        let root = std::env::temp_dir().join(format!(
            "barman-hover-dispatch-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("plugin.toml"),
            "id='hover'
version='1'
api_version=1
",
        )
        .unwrap();
        std::fs::write(
            root.join("init.lua"),
            r#"return {
                items = { { id = 'widget', content = { type = 'text', text = 'x' } } },
                handlers = {
                    widget = {
                        hover_enter = function(e)
                            return { { id = 'widget', content = { type = 'text', text = 'enter '..tostring(e.target)..' '..tostring(e.action) } } }
                        end,
                        hover_leave = function(e)
                            return { { id = 'widget', content = { type = 'text', text = 'leave '..tostring(e.target)..' '..tostring(e.action) } } }
                        end,
                    },
                },
            }"#,
        )
        .unwrap();
        let mut handles = barman_plugin::load_parallel_with_cache_root(
            vec![(root.clone(), None)],
            1,
            &root.join(".test-cache"),
        );
        let handle = handles.pop().unwrap().unwrap();
        let selection = PointerSelection {
            item: "hover.widget".into(),
            node: Some(NodeTarget {
                path: vec![0],
                id: Some("control".into()),
                action: Some("toggle".into()),
            }),
        };
        let mut hovered = None;
        assert!(update_hover(
            std::slice::from_ref(&handle),
            Some(selection.clone()),
            &mut hovered
        ));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let enter = loop {
            if let Some(result) = handle.take_event_result() {
                break result.unwrap();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(update_text(&enter[0]), Some("enter control toggle"));
        assert!(update_hover(
            std::slice::from_ref(&handle),
            None,
            &mut hovered
        ));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let leave = loop {
            if let Some(result) = handle.take_event_result() {
                break result.unwrap();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(update_text(&leave[0]), Some("leave control toggle"));
        assert!(hovered.is_none());
        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn popup_surface_hit_testing_selects_deepest_action_node() {
        let content: Content = toml::from_str(
            "type='column'\ngap=4\nchildren=[{type='text',id='title',text='Title'},{type='text',id='go',action='run',text='Go',style={padding=4}}]\n",
        )
        .unwrap();
        let item_style = barman_core::resolve_style_with(
            &BarConfig::default(),
            &Theme::default(),
            &std::collections::BTreeMap::new(),
            "pop.anchor",
            &Item::default(),
            &[],
        )
        .unwrap();
        let resolved = barman_core::resolve_content_styles(
            &item_style,
            &content,
            &std::collections::BTreeMap::new(),
            &[],
        )
        .unwrap();
        let leaves = [
            ContentMetrics {
                width: 10.0,
                height: 10.0,
            },
            ContentMetrics {
                width: 20.0,
                height: 16.0,
            },
        ];
        let layout = barman_core::layout_styled_content(
            &content,
            &resolved,
            &leaves,
            100.0,
            100.0,
            barman_core::TextAlign::Left,
        );
        let go = &layout.children[1];
        let (go_x, go_y) = (go.x, go.y);
        let placed = PlacedItem {
            id: "pop.anchor".into(),
            x: 0.0,
            width: 100.0,
            box_x: 0.0,
            box_width: 100.0,
            margin_top: 0.0,
            margin_bottom: 0.0,
            content_left: 0.0,
            content_top_inset: 0.0,
            layout: Some(layout),
        };
        let selection = locate_surface_pointer(
            "pop.anchor",
            &content,
            &placed,
            100.0,
            NSPoint::new(go_x + 2.0, 100.0 - (go_y + 2.0)),
        )
        .unwrap();
        let node = selection.node.expect("action node");
        assert_eq!(node.id.as_deref(), Some("go"));
        assert_eq!(node.action.as_deref(), Some("run"));
        assert_eq!(node.path, vec![1]);
        let background = locate_surface_pointer(
            "pop.anchor",
            &content,
            &placed,
            100.0,
            NSPoint::new(99.0, 1.0),
        )
        .unwrap();
        assert!(background.node.is_none());
    }
}
