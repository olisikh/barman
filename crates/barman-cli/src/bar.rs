#![allow(deprecated, unexpected_cfgs)] // cocoa 0.27 remains usable; its replacement is a larger API migration.

use super::daemon::{Command, HostRuntime, Snapshot};
use barman_core::{
    BarConfig, FontSpec, Icon, IconKind, Item, ItemStyleOverride, MenuItemSpec, ResolvedRowStyle,
    ResolvedStyle, RowMetrics, RowStyle, TextAlign, Theme,
};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc, RwLock},
};

pub struct Session {
    pub bar: BarConfig,
    pub theme: barman_core::Theme,
    pub style: std::collections::BTreeMap<String, barman_core::ItemStyleOverride>,
    pub groups: [Vec<(String, Item)>; 3],
    pub plugins: Vec<barman_plugin::PluginHandle>,
    pub font_files: Vec<PathBuf>,
    pub publication: Option<crate::packages::Prepared>,
}

type CandidateLoader = Arc<
    dyn Fn(&std::path::Path, Option<crate::management::Request>) -> Result<Session, String>
        + Send
        + Sync,
>;
type ReloadResult = (
    mpsc::Receiver<Result<Session, String>>,
    Option<mpsc::Sender<Result<(), String>>>,
    std::time::Instant,
);
type PublicationResult = (
    mpsc::Receiver<(Session, Result<(), String>)>,
    Option<mpsc::Sender<Result<(), String>>>,
);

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

fn start_candidate_load(
    reply: mpsc::Sender<Result<(), String>>,
    publication_in_progress: bool,
    reload_result: &mut Option<ReloadResult>,
    reload_worker_gate: &ReloadWorkerGate,
    config_path: &std::path::Path,
    loader: &CandidateLoader,
    operation: Option<crate::management::Request>,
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
                let _ = tx.send(load(&path, operation));
            }) {
            Ok(_) => *reload_result = Some((rx, Some(reply), std::time::Instant::now())),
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
) -> Option<PublicationResult> {
    let (tx, rx) = mpsc::channel();
    let mut candidate = candidate;
    let publication = candidate.publication.take().expect("publication candidate");
    let spawn = std::thread::Builder::new()
        .name("barman-package-publication".into())
        .spawn(move || {
            let result = publication.commit();
            let _ = tx.send((candidate, result));
        });
    match spawn {
        Ok(_) => Some((rx, Some(reply))),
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

fn retire_timed_out_reload(reload_result: &mut Option<ReloadResult>) {
    if let Some((receiver, reply, _)) = reload_result.take() {
        if let Some(reply) = reply {
            let _ = reply.send(Err(
                "reload exceeded the 45-second host deadline; active configuration unchanged"
                    .into(),
            ));
        }
        // Dropping the receiver makes any eventual worker result unobservable.
        drop(receiver);
    }
}

use cocoa::{
    appkit::{
        NSApp, NSApplication, NSApplicationActivationPolicyAccessory, NSBackingStoreBuffered,
        NSColor, NSScreen, NSTextField, NSView, NSWindow, NSWindowCollectionBehavior,
        NSWindowStyleMask,
    },
    base::{id, nil, NO, YES},
    foundation::{NSAutoreleasePool, NSPoint, NSRect, NSSize, NSString},
};
use objc::{
    class,
    declare::ClassDecl,
    msg_send,
    runtime::{Class, Object, Sel},
    sel, sel_impl,
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSFontAttributeName: id;
}

#[link(name = "CoreText", kind = "framework")]
extern "C" {
    fn CTFontManagerRegisterFontsForURL(url: id, scope: u32, error: *mut id) -> bool;
}

/// # Safety
/// Must run on the main thread inside a live Foundation autorelease pool; `paths` must be
/// valid filesystem paths and the caller must not retain returned CoreText state.
unsafe fn register_font_files(
    paths: &[PathBuf],
    registered: &mut std::collections::HashSet<PathBuf>,
) {
    for path in paths {
        if !registered.insert(path.clone()) {
            continue;
        }
        let value = NSString::alloc(nil).init_str(&path.to_string_lossy());
        let url: id = msg_send![class!(NSURL), fileURLWithPath: value];
        let _: () = msg_send![value, release];
        if url == nil {
            eprintln!(
                "barman: cannot initialize font URL for {}; using fallback",
                path.display()
            );
            continue;
        }
        let mut error: id = nil;
        let ok = CTFontManagerRegisterFontsForURL(url, 1, &mut error);
        if !ok {
            eprintln!(
                "barman: cannot register font {}; using fallback",
                path.display()
            );
        }
    }
}

/// Balance an Objective-C +1 ownership claim when this Rust scope ends.
struct RetainedObject(id);
impl Drop for RetainedObject {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.0, release];
        }
    }
}

/// Drain a local autorelease pool on all Rust return paths.
struct PoolGuard(id);
impl Drop for PoolGuard {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.0, drain];
        }
    }
}

/// Run AppKit on the main thread while Lua callbacks remain on dedicated workers.
/// The event loop polls bounded plugin result slots and never waits for Lua.
pub fn run_host(
    session: Session,
    mut runtime: HostRuntime,
    config_path: PathBuf,
    loader: CandidateLoader,
) -> Result<(), String> {
    let Session {
        mut bar,
        mut theme,
        mut style,
        mut groups,
        mut plugins,
        mut font_files,
        publication: _, // The caller has already published the initial session.
    } = session;
    let mut registered_fonts = std::collections::HashSet::new();
    unsafe {
        register_font_files(&font_files, &mut registered_fonts);
    }
    let commands = runtime
        .commands
        .take()
        .expect("host runtime command receiver");
    let snapshot = Arc::clone(&runtime.snapshot);
    let mut reload_result: Option<ReloadResult> = None;
    let mut publication_result: Option<PublicationResult> = None;
    let mut deferred_stops = Vec::new();
    let mut stop_after_publication = false;
    let reload_worker_gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut failed = std::collections::HashSet::<String>::new();
    update_snapshot(&snapshot, &config_path, &plugins, "running", &failed);
    unsafe {
        let _pool = PoolGuard(NSAutoreleasePool::new(nil));
        let app = NSApp();
        app.setActivationPolicy_(NSApplicationActivationPolicyAccessory);
        let screen = NSScreen::mainScreen(nil);
        if screen == nil {
            return Err("AppKit did not report a primary screen".into());
        }
        let screen_frame = NSScreen::frame(screen);
        let mut height = f64::from(bar.height);
        let window_rect = NSRect::new(
            NSPoint::new(
                screen_frame.origin.x,
                screen_frame.origin.y + screen_frame.size.height - height,
            ),
            NSSize::new(screen_frame.size.width, height),
        );
        let window = NSWindow::alloc(nil).initWithContentRect_styleMask_backing_defer_(
            window_rect,
            NSWindowStyleMask::NSBorderlessWindowMask,
            NSBackingStoreBuffered,
            NO,
        );
        if window == nil {
            return Err("could not create the AppKit bar window".into());
        }
        let _window_owner = RetainedObject(window);
        window.setLevel_(25);
        window.setOpaque_(if color_alpha(&bar.background) == 255 {
            YES
        } else {
            NO
        });
        window.setHasShadow_(NO);
        window.setBackgroundColor_(color(&bar.background));
        window.setCollectionBehavior_(
            NSWindowCollectionBehavior::NSWindowCollectionBehaviorCanJoinAllSpaces
                | NSWindowCollectionBehavior::NSWindowCollectionBehaviorStationary
                | NSWindowCollectionBehavior::NSWindowCollectionBehaviorIgnoresCycle,
        );

        let mut items: std::collections::BTreeMap<String, Item> = plugins
            .iter()
            .flat_map(|plugin| {
                plugin
                    .items
                    .iter()
                    .map(move |item| (item.qualified_id(&plugin.manifest.id), item.clone()))
            })
            .collect();
        let mut group_ids: [Vec<String>; 3] =
            std::array::from_fn(|index| groups[index].iter().map(|(id, _)| id.clone()).collect());
        let content_view = window.contentView();
        let mut views: std::collections::BTreeMap<String, ItemView> =
            std::collections::BTreeMap::new();
        let mut placed: Vec<PlacedItem> = render_items(
            content_view,
            screen_frame.size.width,
            height,
            &bar,
            &theme,
            &style,
            &items,
            &group_ids,
            &mut views,
            None,
            None,
        )?;
        let mut hovered: Option<String> = None;
        let mut pressed: Option<String> = None;
        let _: () = msg_send![window, setAcceptsMouseMovedEvents: YES];
        // Explicitly order the window onscreen before entering the event loop.
        window.makeKeyAndOrderFront_(nil);
        app.activateIgnoringOtherApps_(YES);
        let mut next_tick = std::time::Instant::now();
        let mode = NSString::alloc(nil).init_str("kCFRunLoopDefaultMode");
        let _mode_owner = RetainedObject(mode);
        loop {
            let _iteration_pool = PoolGuard(NSAutoreleasePool::new(nil));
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
                    );
                }
                Ok(Command::Manage(operation, reply)) => {
                    start_candidate_load(
                        reply,
                        publication_result.is_some(),
                        &mut reload_result,
                        &reload_worker_gate,
                        &config_path,
                        &loader,
                        Some(operation),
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
            if reload_result.as_ref().is_some_and(|(_, _, started)| {
                reload_deadline_expired(*started, std::time::Instant::now())
            }) {
                retire_timed_out_reload(&mut reload_result);
            }
            if let Some((rx, _, _)) = &reload_result {
                match rx.try_recv() {
                    Ok(candidate) => {
                        let (_, reply, started) =
                            reload_result.take().expect("reload result has owner");
                        if let Some(reply) = reply {
                            if reload_deadline_expired(started, std::time::Instant::now()) {
                                drop(candidate);
                                let _ = reply.send(Err(
                                    "reload exceeded the 45-second host deadline; active configuration unchanged".into(),
                                ));
                                continue;
                            }
                            match candidate {
                                Ok(candidate) => {
                                    if candidate.publication.is_some() {
                                        // Deadline was checked above. This is the sole authorization
                                        // point; after it, wait for the worker rather than timing out.
                                        if let Some(publication) =
                                            start_publication(candidate, reply)
                                        {
                                            publication_result = Some(publication);
                                        }
                                    } else {
                                        apply_session(
                                            candidate,
                                            &mut bar,
                                            &mut theme,
                                            &mut style,
                                            &mut groups,
                                            &mut plugins,
                                            &mut items,
                                            &mut group_ids,
                                            &mut height,
                                            &mut failed,
                                            window,
                                            screen_frame,
                                            &mut views,
                                            &mut placed,
                                            hovered.as_deref(),
                                            pressed.as_deref(),
                                            &mut font_files,
                                            &mut registered_fonts,
                                            &snapshot,
                                            &config_path,
                                        );
                                        let _ = reply.send(Ok(()));
                                    }
                                }
                                Err(error) => {
                                    let _ = reply.send(Err(format!(
                                        "reload rejected; active configuration unchanged: {error}"
                                    )));
                                }
                            }
                        } else {
                            // Retired reload receivers are dropped at timeout, so a late
                            // candidate has no path back to the UI-thread commit point.
                            drop(candidate);
                        }
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if let Some((_, Some(reply), _)) = reload_result.take() {
                            let _ = reply.send(Err("reload worker exited without a candidate; active configuration unchanged".into()));
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            if let Some((rx, _)) = &publication_result {
                match rx.try_recv() {
                    Ok((candidate, result)) => {
                        let (_, reply) =
                            publication_result.take().expect("publication result owner");
                        match result {
                            Ok(()) => {
                                apply_session(
                                    candidate,
                                    &mut bar,
                                    &mut theme,
                                    &mut style,
                                    &mut groups,
                                    &mut plugins,
                                    &mut items,
                                    &mut group_ids,
                                    &mut height,
                                    &mut failed,
                                    window,
                                    screen_frame,
                                    &mut views,
                                    &mut placed,
                                    hovered.as_deref(),
                                    pressed.as_deref(),
                                    &mut font_files,
                                    &mut registered_fonts,
                                    &snapshot,
                                    &config_path,
                                );
                                if let Some(reply) = reply {
                                    let _ = reply.send(Ok(()));
                                }
                            }
                            Err(error) => {
                                if let Some(reply) = reply {
                                    let _ = reply.send(Err(format!(
                                        "package publication: {error}; active UI configuration unchanged"
                                    )));
                                }
                            }
                        }
                        let should_stop = stop_after_publication || !deferred_stops.is_empty();
                        for stop in deferred_stops.drain(..) {
                            let _ = stop.send(Ok(()));
                        }
                        if should_stop {
                            break;
                        }
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        // A worker panic after authorization has an unknown filesystem
                        // outcome. Do not describe it as a rejected publication.
                        let (_, reply) =
                            publication_result.take().expect("publication result owner");
                        if let Some(reply) = reply {
                            let _ = reply.send(Err(
                                "package publication outcome is unknown; active UI configuration unchanged".into(),
                            ));
                        }
                        let should_stop = stop_after_publication || !deferred_stops.is_empty();
                        for stop in deferred_stops.drain(..) {
                            let _ = stop.send(Ok(()));
                        }
                        if should_stop {
                            break;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            // Process at most one AppKit event, with a short deadline so plugin
            // completions and timer ticks are applied without a blocking callback.
            let date: id = msg_send![objc::class!(NSDate), dateWithTimeIntervalSinceNow: 0.02_f64];
            let event: id = msg_send![app, nextEventMatchingMask: u64::MAX untilDate: date inMode: mode dequeue: YES];
            let mut interaction_changed = false;
            if event != nil {
                let event_type: usize = msg_send![event, type];
                match event_type {
                    1 => {
                        // Left mouse down.
                        let location: NSPoint = msg_send![event, locationInWindow];
                        if let Some(hit) = hit_test_placed(&placed, location.x) {
                            let id = hit.id.clone();
                            pressed = Some(id.clone());
                            interaction_changed = true;
                            dispatch_item_event(
                                &plugins,
                                &id,
                                "click",
                                Some(1),
                                event_modifiers(event),
                                None,
                            );
                        }
                    }
                    2 => {
                        // Left mouse up.
                        if pressed.take().is_some() {
                            interaction_changed = true;
                        }
                    }
                    3 => {
                        // Right mouse down: show the item's menu, or send right_click.
                        let location: NSPoint = msg_send![event, locationInWindow];
                        if let Some(hit) = hit_test_placed(&placed, location.x) {
                            let id = hit.id.clone();
                            if let Some(item) = items.get(&id) {
                                if !item.menu.is_empty() {
                                    if let Some(action) =
                                        show_context_menu(content_view, location, &item.menu)
                                    {
                                        dispatch_item_event(
                                            &plugins,
                                            &id,
                                            "menu_action",
                                            Some(2),
                                            event_modifiers(event),
                                            Some(action),
                                        );
                                    }
                                } else {
                                    dispatch_item_event(
                                        &plugins,
                                        &id,
                                        "right_click",
                                        Some(2),
                                        event_modifiers(event),
                                        None,
                                    );
                                }
                            }
                        }
                    }
                    5 => {
                        // Mouse moved: update the host-managed hover state.
                        let location: NSPoint = msg_send![event, locationInWindow];
                        let new_hover =
                            hit_test_placed(&placed, location.x).map(|hit| hit.id.clone());
                        if new_hover != hovered {
                            if let Some(old) = hovered.take() {
                                dispatch_item_event(
                                    &plugins,
                                    &old,
                                    "hover_leave",
                                    None,
                                    Vec::new(),
                                    None,
                                );
                            }
                            if let Some(new) = new_hover {
                                dispatch_item_event(
                                    &plugins,
                                    &new,
                                    "hover_enter",
                                    None,
                                    Vec::new(),
                                    None,
                                );
                                hovered = Some(new);
                            } else {
                                hovered = None;
                            }
                            interaction_changed = true;
                        }
                    }
                    _ => {}
                }
                let _: () = msg_send![app, sendEvent: event];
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
            let mut changed = interaction_changed;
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
                                    changed = true;
                                }
                            }
                        }
                        Err(error) => {
                            eprintln!(
                                "barman: plugin `{}` event failed: {error}",
                                plugin.manifest.id
                            );
                            failed.insert(plugin.manifest.id.clone());
                            items.retain(|id, _| {
                                !id.starts_with(&format!("{}.", plugin.manifest.id))
                            });
                            for group in &mut group_ids {
                                group.retain(|id| {
                                    !id.starts_with(&format!("{}.", plugin.manifest.id))
                                });
                            }
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                update_snapshot(&snapshot, &config_path, &plugins, "running", &failed);
                // Explicit layout stays authoritative: updates affect appearance,
                // not membership or order.
                for group in &mut group_ids {
                    group.retain(|id| items.contains_key(id));
                }
                match render_items(
                    content_view,
                    screen_frame.size.width,
                    height,
                    &bar,
                    &theme,
                    &style,
                    &items,
                    &group_ids,
                    &mut views,
                    hovered.as_deref(),
                    pressed.as_deref(),
                ) {
                    Ok(next) => placed = next,
                    Err(error) => eprintln!("barman: render error: {error}"),
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // Applies all existing AppKit loop state at one commit point.
/// # Safety
/// Must run on the main thread inside a live AppKit autorelease pool with a valid bar
/// content view and plugin handles that outlive this call.
unsafe fn apply_session(
    candidate: Session,
    bar: &mut BarConfig,
    theme: &mut barman_core::Theme,
    style: &mut std::collections::BTreeMap<String, barman_core::ItemStyleOverride>,
    groups: &mut [Vec<(String, Item)>; 3],
    plugins: &mut Vec<barman_plugin::PluginHandle>,
    items: &mut std::collections::BTreeMap<String, Item>,
    group_ids: &mut [Vec<String>; 3],
    height: &mut f64,
    failed: &mut std::collections::HashSet<String>,
    window: id,
    screen_frame: NSRect,
    views: &mut std::collections::BTreeMap<String, ItemView>,
    placed: &mut Vec<PlacedItem>,
    hovered: Option<&str>,
    pressed: Option<&str>,
    font_files: &mut Vec<PathBuf>,
    registered_fonts: &mut std::collections::HashSet<PathBuf>,
    snapshot: &Arc<RwLock<Snapshot>>,
    config_path: &std::path::Path,
) {
    unsafe {
        *bar = candidate.bar;
        *theme = candidate.theme;
        *style = candidate.style;
        *font_files = candidate.font_files;
        register_font_files(font_files, registered_fonts);
        *height = f64::from(bar.height);
        *groups = candidate.groups;
        *plugins = candidate.plugins;
        let frame = NSRect::new(
            NSPoint::new(
                screen_frame.origin.x,
                screen_frame.origin.y + screen_frame.size.height - *height,
            ),
            NSSize::new(screen_frame.size.width, *height),
        );
        window.setFrame_display_(frame, YES);
        window.setOpaque_(if color_alpha(&bar.background) == 255 {
            YES
        } else {
            NO
        });
        window.setBackgroundColor_(color(&bar.background));
        *items = plugins
            .iter()
            .flat_map(|p| {
                p.items
                    .iter()
                    .map(move |item| (item.qualified_id(&p.manifest.id), item.clone()))
            })
            .collect();
        *group_ids = std::array::from_fn(|i| groups[i].iter().map(|(id, _)| id.clone()).collect());
        failed.clear();
        match render_items(
            window.contentView(),
            screen_frame.size.width,
            *height,
            bar,
            theme,
            style,
            items,
            group_ids,
            views,
            hovered,
            pressed,
        ) {
            Ok(next) => *placed = next,
            Err(error) => eprintln!("barman: render error: {error}"),
        }
        update_snapshot(snapshot, config_path, plugins, "running", failed);
    }
}

fn update_snapshot(
    snapshot: &Arc<RwLock<Snapshot>>,
    config_path: &std::path::Path,
    plugins: &[barman_plugin::PluginHandle],
    state: &str,
    failed: &std::collections::HashSet<String>,
) {
    if let Ok(mut value) = snapshot.write() {
        value.state = state.into();
        value.config = config_path.display().to_string();
        value.plugins = plugins
            .iter()
            .map(|p| {
                let status = if failed.contains(&p.manifest.id) {
                    "failed"
                } else {
                    "running"
                };
                (p.manifest.id.clone(), status.to_string())
            })
            .collect();
    }
}

fn apply_update(item: &mut Item, update: barman_core::ItemUpdate) {
    if let Some(value) = update.text {
        item.text = value;
    }
    if let Some(value) = update.icon {
        item.icon = value;
    }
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
    if let Some(rows) = update.rows {
        item.rows = Some(rows);
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PlacedItem {
    id: String,
    x: f64,
    width: f64,
}

#[derive(Clone, Debug)]
struct RowMeasurement {
    metrics: RowMetrics,
    icon_width: f64,
    icon_height: f64,
    icon_gap: f64,
    text_width: f64,
    text_height: f64,
}

#[derive(Clone, Debug)]
struct ItemMeasurement {
    total_width: f64,
    rows: Vec<RowMeasurement>,
}

struct RowView {
    container: id,
    icon_label: id,
    icon_image: id,
    text_label: id,
}

struct ItemView {
    container: id,
    rows: Vec<RowView>,
}

struct ContentRowRef<'a> {
    icon: &'a Icon,
    text: &'a str,
    style: Option<&'a RowStyle>,
    align: Option<TextAlign>,
}

fn content_rows(item: &Item) -> Vec<ContentRowRef<'_>> {
    if let Some(rows) = &item.rows {
        rows.iter()
            .map(|row| ContentRowRef {
                icon: &row.icon,
                text: &row.text,
                style: Some(&row.style),
                align: row.align,
            })
            .collect()
    } else {
        vec![ContentRowRef {
            icon: &item.icon,
            text: &item.text,
            style: None,
            align: None,
        }]
    }
}

enum IconContent {
    None,
    Glyph(String),
    SfSymbol(String),
    Image(String),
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
            IconKind::Image => IconContent::Image(spec.value.clone()),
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
/// The returned font object is only valid while that pool remains alive.
unsafe fn make_font(spec: Option<&FontSpec>, default_size: u32) -> (id, f64) {
    let size = f64::from(spec.and_then(FontSpec::size).unwrap_or(default_size));
    if let Some(name) = spec.and_then(FontSpec::name) {
        let value = NSString::alloc(nil).init_str(name);
        let font: id = msg_send![class!(NSFont), fontWithName: value size: size];
        let _: () = msg_send![value, release];
        if font != nil {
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
    let font: id = if bold {
        msg_send![class!(NSFont), boldSystemFontOfSize: size]
    } else {
        msg_send![class!(NSFont), systemFontOfSize: size]
    };
    (font, size)
}

/// # Safety
/// `font` must be a valid live NSFont object, and this must run on the main thread inside
/// a live autorelease pool.
unsafe fn measure_text(text: &str, font: id) -> (f64, f64) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    let value = NSString::alloc(nil).init_str(text);
    let attributes: id = msg_send![class!(NSMutableDictionary), dictionary];
    let _: () = msg_send![attributes, setObject: font forKey: NSFontAttributeName];
    let size: NSSize = msg_send![value, sizeWithAttributes: attributes];
    let _: () = msg_send![value, release];
    (size.width, size.height)
}

/// # Safety
/// Uses AppKit font measurement and must run on the main thread inside a live autorelease
/// pool.
unsafe fn measure_row(icon: &Icon, text: &str, style: &ResolvedRowStyle) -> RowMeasurement {
    let (text_font, _) = make_font(style.font.as_ref(), 13);
    let icon_spec = style.icon_font.as_ref().or(style.font.as_ref());
    let (icon_font, default_icon_size) = make_font(icon_spec, 13);
    let icon_size = f64::from(style.icon_size.unwrap_or(default_icon_size as u32));
    let (text_width, text_height) = if text.is_empty() {
        (0.0, 0.0)
    } else {
        let (width, height) = measure_text(text, text_font);
        (width + 2.0, height + 2.0)
    };
    let (icon_width, icon_height) = match icon_content(icon) {
        IconContent::None => (0.0, 0.0),
        IconContent::Glyph(glyph) => {
            let (width, height) = measure_text(&glyph, icon_font);
            (width + 2.0, height + 2.0)
        }
        IconContent::SfSymbol(_) | IconContent::Image(_) => (icon_size, icon_size),
    };
    let icon_gap = if icon_width > 0.0 && text_width > 0.0 {
        2.0
    } else {
        0.0
    };
    RowMeasurement {
        metrics: RowMetrics {
            width: icon_width + icon_gap + text_width,
            height: icon_height.max(text_height),
        },
        icon_width,
        icon_height,
        icon_gap,
        text_width,
        text_height,
    }
}

/// # Safety
/// Uses AppKit font/icon measurement and must run on the main thread inside a live
/// autorelease pool.
unsafe fn measure_item(item: &Item, resolved: &ResolvedStyle) -> Result<ItemMeasurement, String> {
    let rows = content_rows(item);
    let mut measurements = Vec::with_capacity(rows.len());
    let mut widest = 0.0_f64;
    for row in &rows {
        let row_style = barman_core::resolve_row_style_with(resolved, row.style, row.align)
            .map_err(|error| error.to_string())?;
        let measurement = measure_row(row.icon, row.text, &row_style);
        widest = widest.max(measurement.metrics.width);
        measurements.push(measurement);
    }
    let natural = f64::from(resolved.padding_x) * 2.0 + widest;
    let total_width = resolved.width.map(f64::from).unwrap_or(natural).max(1.0);
    Ok(ItemMeasurement {
        total_width,
        rows: measurements,
    })
}

fn layout_placed(
    screen_width: f64,
    padding: f64,
    groups: &[Vec<String>; 3],
    items: &std::collections::BTreeMap<String, Item>,
    measurements: &std::collections::BTreeMap<String, ItemMeasurement>,
    spacing: f64,
) -> Vec<PlacedItem> {
    let groups_items: [Vec<(&String, ItemMeasurement)>; 3] = std::array::from_fn(|index| {
        groups[index]
            .iter()
            .filter_map(|id| {
                items.get(id).filter(|item| item.visible).and_then(|_| {
                    measurements
                        .get(id)
                        .cloned()
                        .map(|measurement| (id, measurement))
                })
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
            placed.push(PlacedItem {
                id: (*id).clone(),
                x,
                width,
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

fn hit_test_placed(placed: &[PlacedItem], x: f64) -> Option<&PlacedItem> {
    placed
        .iter()
        .find(|item| x >= item.x && x < item.x + item.width)
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool; the returned raw view id
/// is autoreleased and must be attached or released by the caller before the pool drains.
unsafe fn new_label(frame: NSRect) -> id {
    let label = NSTextField::initWithFrame_(NSTextField::alloc(nil), frame);
    label.setEditable_(NO);
    let _: () = msg_send![label, setBezeled: NO];
    let _: () = msg_send![label, setBordered: NO];
    let _: () = msg_send![label, setDrawsBackground: NO];
    let _: () = msg_send![label, setAlignment: 0usize];
    let cell: id = msg_send![label, cell];
    let _: () = msg_send![cell, setLineBreakMode: 2usize];
    let _: () = msg_send![cell, setUsesSingleLineMode: YES];
    label
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool; `content` must be a valid
/// live NSView that remains alive while the returned item container is attached.
unsafe fn create_item_view(content: id, height: f64) -> ItemView {
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, height));
    let container: id = msg_send![class!(NSView), alloc];
    let container: id = msg_send![container, initWithFrame: frame];
    let _: () = msg_send![container, setWantsLayer: YES];
    content.addSubview_(container);
    let _: () = msg_send![container, release];
    ItemView {
        container,
        rows: Vec::new(),
    }
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool; `parent` must be a valid
/// live NSView that remains alive while the returned row view is attached.
unsafe fn create_row_view(parent: id, height: f64) -> RowView {
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, height));
    let container: id = msg_send![class!(NSView), alloc];
    let container: id = msg_send![container, initWithFrame: frame];
    let _: () = msg_send![container, setWantsLayer: YES];
    let layer: id = msg_send![container, layer];
    let _: () = msg_send![layer, setMasksToBounds: YES];
    let icon_label = new_label(frame);
    let icon_image: id = msg_send![class!(NSImageView), alloc];
    let icon_image: id = msg_send![icon_image, initWithFrame: frame];
    let text_label = new_label(frame);
    parent.addSubview_(container);
    for subview in [icon_label, icon_image, text_label] {
        let _: () = msg_send![container, addSubview: subview];
        let _: () = msg_send![subview, release];
    }
    let _: () = msg_send![container, release];
    RowView {
        container,
        icon_label,
        icon_image,
        text_label,
    }
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool; `label`, `font`, and
/// `text_color` must be valid live Objective-C objects.
unsafe fn set_label(label: id, text: &str, font: id, text_color: id) {
    let value = NSString::alloc(nil).init_str(text);
    let attributes: id = msg_send![class!(NSMutableDictionary), dictionary];
    let color_key = NSString::alloc(nil).init_str("NSColor");
    let ligature_key = NSString::alloc(nil).init_str("NSLigature");
    let ligature: id = msg_send![class!(NSNumber), numberWithInt: 1i32];
    let _: () = msg_send![attributes, setObject: font forKey: NSFontAttributeName];
    let _: () = msg_send![attributes, setObject: text_color forKey: color_key];
    let _: () = msg_send![attributes, setObject: ligature forKey: ligature_key];
    let attributed: id = msg_send![class!(NSAttributedString), alloc];
    let attributed: id = msg_send![attributed, initWithString: value attributes: attributes];
    let _: () = msg_send![label, setAttributedStringValue: attributed];
    let _: () = msg_send![attributed, release];
    let _: () = msg_send![color_key, release];
    let _: () = msg_send![ligature_key, release];
    let _: () = msg_send![value, release];
    let _: () = msg_send![label, setHidden: if text.is_empty() { YES } else { NO }];
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool with valid live row views
/// and finite frame geometry.
unsafe fn update_row_view(
    view: &RowView,
    frame: NSRect,
    icon: &Icon,
    text: &str,
    resolved: &ResolvedRowStyle,
    measurement: &RowMeasurement,
) {
    let _: () = msg_send![view.container, setFrame: frame];
    let row_height = frame.size.height.max(1.0);
    let row_width = frame.size.width;
    let vertical_adjust = -1.25;
    let (text_font, _) = make_font(resolved.font.as_ref(), 13);
    let (icon_font, _) = make_font(resolved.icon_font.as_ref().or(resolved.font.as_ref()), 13);
    let text_color = color(&resolved.foreground);
    let icon_color = color(resolved.icon_color.as_ref().unwrap_or(&resolved.foreground));
    let mut x = 0.0;
    let icon_height = measurement.icon_height.min(row_height).max(1.0);
    let icon_width = measurement.icon_width.min(row_width).max(0.0);
    let icon_y = (row_height - icon_height) / 2.0 + vertical_adjust;
    let icon_frame = NSRect::new(
        NSPoint::new(x, icon_y),
        NSSize::new(icon_width, icon_height),
    );
    let _: () = msg_send![view.icon_label, setFrame: icon_frame];
    let _: () = msg_send![view.icon_image, setFrame: icon_frame];
    match icon_content(icon) {
        IconContent::None => {
            let _: () = msg_send![view.icon_label, setHidden: YES];
            let _: () = msg_send![view.icon_image, setHidden: YES];
        }
        IconContent::Glyph(glyph) => {
            let _: () = msg_send![view.icon_image, setHidden: YES];
            set_label(view.icon_label, &glyph, icon_font, icon_color);
        }
        IconContent::SfSymbol(symbol) => {
            let name = NSString::alloc(nil).init_str(&symbol);
            let image: id = msg_send![
                class!(NSImage),
                imageWithSystemSymbolName: name
                accessibilityDescription: nil
            ];
            let _: () = msg_send![name, release];
            if image != nil {
                let _: () = msg_send![view.icon_label, setHidden: YES];
                let _: () = msg_send![view.icon_image, setImage: image];
                let _: () = msg_send![view.icon_image, setContentTintColor: icon_color];
                let _: () = msg_send![view.icon_image, setHidden: NO];
            } else {
                let _: () = msg_send![view.icon_image, setHidden: YES];
                set_label(view.icon_label, &symbol, icon_font, icon_color);
            }
        }
        IconContent::Image(path) => {
            let value = NSString::alloc(nil).init_str(&path);
            let image: id = msg_send![class!(NSImage), alloc];
            let image: id = msg_send![image, initWithContentsOfFile: value];
            let _: () = msg_send![value, release];
            if image != nil {
                let _: () = msg_send![view.icon_label, setHidden: YES];
                let _: () = msg_send![view.icon_image, setImage: image];
                let _: () = msg_send![view.icon_image, setContentTintColor: icon_color];
                let _: () = msg_send![view.icon_image, setHidden: NO];
                let _: () = msg_send![image, release];
            } else {
                let _: () = msg_send![view.icon_image, setHidden: YES];
                let _: () = msg_send![view.icon_label, setHidden: YES];
            }
        }
    }
    x += measurement.icon_width + measurement.icon_gap;
    let text_width = measurement.text_width.min((row_width - x).max(0.0));
    let text_height = measurement.text_height.min(row_height).max(1.0);
    let text_y = (row_height - text_height) / 2.0 + vertical_adjust;
    let text_frame = NSRect::new(
        NSPoint::new(x, text_y),
        NSSize::new(text_width, text_height),
    );
    let _: () = msg_send![view.text_label, setFrame: text_frame];
    set_label(view.text_label, text, text_font, text_color);
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool with valid live item views,
/// finite frame geometry, and row views owned by the container.
unsafe fn update_item_view(
    view: &mut ItemView,
    placed: &PlacedItem,
    item: &Item,
    measurement: &ItemMeasurement,
    resolved: &ResolvedStyle,
    height: f64,
) -> Result<(), String> {
    let frame = NSRect::new(
        NSPoint::new(placed.x, 0.0),
        NSSize::new(placed.width, height),
    );
    let _: () = msg_send![view.container, setFrame: frame];
    let layer: id = msg_send![view.container, layer];
    let background_color: id = match &resolved.background {
        Some(background) => {
            let ns_color = color(background);
            msg_send![ns_color, CGColor]
        }
        None => {
            let clear: id = msg_send![class!(NSColor), clearColor];
            msg_send![clear, CGColor]
        }
    };
    let _: () = msg_send![layer, setBackgroundColor: background_color];
    let _: () = msg_send![layer, setCornerRadius: f64::from(resolved.corner_radius)];
    let _: () = msg_send![layer, setMasksToBounds: YES];
    if let Some(border) = &resolved.border {
        let border_color = color(&border.color);
        let cg: id = msg_send![border_color, CGColor];
        let _: () = msg_send![layer, setBorderColor: cg];
        let _: () = msg_send![layer, setBorderWidth: f64::from(border.width)];
    } else {
        let _: () = msg_send![layer, setBorderWidth: 0.0_f64];
    }

    let rows = content_rows(item);
    let row_count = rows.len();
    while view.rows.len() > row_count {
        let row = view.rows.pop().expect("checked row count");
        let _: () = msg_send![row.container, removeFromSuperview];
    }
    while view.rows.len() < row_count {
        view.rows.push(create_row_view(view.container, height));
    }
    let mut row_styles = Vec::with_capacity(row_count);
    let mut row_aligns = Vec::with_capacity(row_count);
    for row in &rows {
        let style = barman_core::resolve_row_style_with(resolved, row.style, row.align)
            .map_err(|error| error.to_string())?;
        row_aligns.push(style.align);
        row_styles.push(style);
    }
    for row in &view.rows {
        let _: () = msg_send![row.container, setHidden: YES];
    }
    let padding_x = f64::from(resolved.padding_x);
    let padding_y = f64::from(resolved.padding_y);
    let inner_width = (placed.width - 2.0 * padding_x).max(0.0);
    let inner_height = (height - 2.0 * padding_y).max(0.0);
    let metrics: Vec<RowMetrics> = measurement.rows.iter().map(|row| row.metrics).collect();
    let placements = barman_core::layout_rows(
        &metrics,
        inner_width,
        inner_height,
        f64::from(resolved.row_gap),
        resolved.align,
        &row_aligns,
    );
    let content_top = height - padding_y;
    for placement in placements {
        let index = placement.index;
        let row = &rows[index];
        let style = &row_styles[index];
        let row_measurement = &measurement.rows[index];
        let row_view = &view.rows[index];
        let full_height = row_measurement.metrics.height.max(1.0);
        let row_frame = NSRect::new(
            NSPoint::new(
                padding_x + placement.x,
                content_top - placement.top - full_height,
            ),
            NSSize::new(placement.width, full_height),
        );
        let _: () = msg_send![row_view.container, setHidden: NO];
        update_row_view(
            row_view,
            row_frame,
            row.icon,
            row.text,
            style,
            row_measurement,
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
/// # Safety
/// Must run on the main thread inside a live autorelease pool; `content` must be a valid
/// live NSView and every id in `views` must refer to a view owned by it.
unsafe fn render_items(
    content: id,
    screen_width: f64,
    height: f64,
    bar: &BarConfig,
    theme: &Theme,
    style_overrides: &std::collections::BTreeMap<String, ItemStyleOverride>,
    items: &std::collections::BTreeMap<String, Item>,
    groups: &[Vec<String>; 3],
    views: &mut std::collections::BTreeMap<String, ItemView>,
    hovered: Option<&str>,
    pressed: Option<&str>,
) -> Result<Vec<PlacedItem>, String> {
    let mut measurements = std::collections::BTreeMap::new();
    for id in groups.iter().flatten() {
        if let Some(item) = items.get(id).filter(|item| item.visible) {
            let states = active_states(id, item, hovered, pressed);
            let resolved =
                barman_core::resolve_style_with(bar, theme, style_overrides, id, item, &states)
                    .map_err(|error| error.to_string())?;
            measurements.insert(id.clone(), measure_item(item, &resolved)?);
        }
    }
    let spacing = f64::from(theme.item_spacing.unwrap_or(0));
    let placed = layout_placed(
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
            let _: () = msg_send![view.container, removeFromSuperview];
        }
    }
    for placed_item in &placed {
        let item = items
            .get(&placed_item.id)
            .ok_or_else(|| format!("placed item `{}` is missing", placed_item.id))?;
        let states = active_states(&placed_item.id, item, hovered, pressed);
        let resolved = barman_core::resolve_style_with(
            bar,
            theme,
            style_overrides,
            &placed_item.id,
            item,
            &states,
        )
        .map_err(|error| error.to_string())?;
        let measurement = measurements
            .get(&placed_item.id)
            .cloned()
            .ok_or_else(|| format!("missing measurement for `{}`", placed_item.id))?;
        let view = views
            .entry(placed_item.id.clone())
            .or_insert_with(|| create_item_view(content, height));
        update_item_view(view, placed_item, item, &measurement, &resolved, height)?;
    }
    Ok(placed)
}

fn split_owner<'a, 'b>(
    qualified: &'b str,
    plugins: &'a [barman_plugin::PluginHandle],
) -> Option<(&'a str, &'b str)> {
    let mut best: Option<(&str, &str)> = None;
    for plugin in plugins {
        let prefix = format!("{}.", plugin.manifest.id);
        if let Some(local) = qualified.strip_prefix(&prefix) {
            let longer = match best {
                None => true,
                Some((id, _)) => plugin.manifest.id.len() > id.len(),
            };
            if longer {
                best = Some((plugin.manifest.id.as_str(), local));
            }
        }
    }
    best
}

#[allow(clippy::too_many_arguments)]
fn dispatch_item_event(
    plugins: &[barman_plugin::PluginHandle],
    qualified: &str,
    kind: &str,
    button: Option<u32>,
    modifiers: Vec<String>,
    action: Option<String>,
) {
    let Some((plugin_id, local)) = split_owner(qualified, plugins) else {
        return;
    };
    if let Some(plugin) = plugins
        .iter()
        .find(|plugin| plugin.manifest.id == plugin_id)
    {
        let event = barman_core::PluginEvent {
            kind: kind.into(),
            item: Some(local.into()),
            button,
            modifiers,
            action,
        };
        let _ = plugin.try_event(event);
    }
}

fn event_modifiers(event: id) -> Vec<String> {
    unsafe {
        let flags: u64 = msg_send![event, modifierFlags];
        let mut modifiers = Vec::new();
        if flags & (1 << 17) != 0 {
            modifiers.push("shift".into());
        }
        if flags & (1 << 18) != 0 {
            modifiers.push("ctrl".into());
        }
        if flags & (1 << 19) != 0 {
            modifiers.push("option".into());
        }
        if flags & (1 << 20) != 0 {
            modifiers.push("command".into());
        }
        modifiers
    }
}

static MENU_SELECTION: AtomicUsize = AtomicUsize::new(usize::MAX);
static MISSING_FONTS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();
static MENU_TARGET: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

extern "C" fn menu_action(_this: &Object, _cmd: Sel, sender: id) {
    unsafe {
        let tag: isize = msg_send![sender, tag];
        if tag >= 0 {
            MENU_SELECTION.store(tag as usize, Ordering::SeqCst);
        }
    }
}

fn menu_target_instance() -> id {
    let pointer = *MENU_TARGET.get_or_init(|| unsafe {
        let class: &Class = match ClassDecl::new("BarmanMenuTarget", class!(NSObject)) {
            Some(mut declaration) => {
                declaration.add_method(
                    sel!(menuAction:),
                    menu_action as extern "C" fn(&Object, Sel, id),
                );
                declaration.register()
            }
            None => class!(BarmanMenuTarget),
        };
        let instance: id = msg_send![class, new];
        instance as usize
    });
    pointer as id
}

/// # Safety
/// Must run on the main thread inside a live autorelease pool with a valid live NSView
/// and valid menu entries; AppKit owns menu item targets during tracking.
unsafe fn show_context_menu(view: id, point: NSPoint, entries: &[MenuItemSpec]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let menu: id = msg_send![class!(NSMenu), alloc];
    let menu: id = msg_send![menu, init];
    let _: () = msg_send![menu, setAutoenablesItems: NO];
    let target = menu_target_instance();
    let empty = NSString::alloc(nil).init_str("");
    for (index, entry) in entries.iter().enumerate() {
        if entry.separator {
            let separator: id = msg_send![class!(NSMenuItem), separatorItem];
            let _: () = msg_send![menu, addItem: separator];
            continue;
        }
        let title = NSString::alloc(nil).init_str(entry.title.as_deref().unwrap_or(""));
        let item: id = msg_send![class!(NSMenuItem), alloc];
        let item: id = msg_send![
            item,
            initWithTitle: title
            action: sel!(menuAction:)
            keyEquivalent: empty
        ];
        let _: () = msg_send![item, setTarget: target];
        let _: () = msg_send![item, setTag: index as isize];
        let _: () = msg_send![item, setEnabled: if entry.disabled { NO } else { YES }];
        let _: () = msg_send![item, setState: if entry.checked { 1isize } else { 0isize }];
        let _: () = msg_send![menu, addItem: item];
        let _: () = msg_send![item, release];
        let _: () = msg_send![title, release];
    }
    let _: () = msg_send![empty, release];
    MENU_SELECTION.store(usize::MAX, Ordering::SeqCst);
    let _: bool = msg_send![
        menu,
        popUpMenuPositioningItem: nil
        atLocation: point
        inView: view
    ];
    let _: () = msg_send![menu, release];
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

fn color(value: &str) -> id {
    let hex = value.trim_start_matches('#');
    let red = u8::from_str_radix(&hex[0..2], 16).unwrap_or(255);
    let green = u8::from_str_radix(&hex[2..4], 16).unwrap_or(255);
    let blue = u8::from_str_radix(&hex[4..6], 16).unwrap_or(255);
    let alpha = if hex.len() == 8 {
        u8::from_str_radix(&hex[6..8], 16).unwrap_or(255)
    } else {
        255
    };
    // AppKit's Cocoa binding marks this Objective-C class method unsafe; keep
    // that FFI boundary inside a safe helper because callers provide validated colors.
    unsafe {
        NSColor::colorWithCalibratedRed_green_blue_alpha_(
            nil,
            f64::from(red) / 255.0,
            f64::from(green) / 255.0,
            f64::from(blue) / 255.0,
            f64::from(alpha) / 255.0,
        )
    }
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

    #[test]
    fn hit_testing_routes_clicks_only_to_visible_rendered_items() {
        let mut items = std::collections::BTreeMap::new();
        items.insert(
            "pulse.count".into(),
            barman_core::Item {
                id: "count".into(),
                position: barman_core::Position::Left,
                text: "click me".into(),
                icon: "●".into(),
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
                total_width: 100.0,
                rows: Vec::new(),
            },
        );
        let placed = layout_placed(1000.0, 8.0, &groups, &items, &measurements, 0.0);
        assert_eq!(
            hit_test_placed(&placed, 20.0).map(|item| item.id.as_str()),
            Some("pulse.count")
        );
        assert_eq!(hit_test_placed(&placed, 900.0), None);
        items.get_mut("pulse.count").unwrap().visible = false;
        let placed = layout_placed(1000.0, 8.0, &groups, &items, &measurements, 0.0);
        assert_eq!(hit_test_placed(&placed, 20.0), None);
    }

    #[test]
    fn timed_out_reload_is_retired_and_late_result_cannot_block_new_reload() {
        let (old_tx, old_rx) = mpsc::channel();
        let (old_reply_tx, old_reply_rx) = mpsc::channel();
        let mut current = Some((old_rx, Some(old_reply_tx), std::time::Instant::now()));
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
                style: std::collections::BTreeMap::new(),
                groups: std::array::from_fn(|_| Vec::new()),
                plugins: Vec::new(),
                font_files: Vec::new(),
                publication: Some(publication),
            }
        }

        let (root, _, prepared) = setup();
        let (reply_tx, reply_rx) = mpsc::channel();
        let (result_rx, reply) = start_publication(session(prepared), reply_tx).unwrap();
        let (_, result) = result_rx.recv().unwrap();
        assert!(result.is_ok());
        reply.unwrap().send(Ok(())).unwrap();
        assert_eq!(reply_rx.recv().unwrap(), Ok(()));
        fs::remove_dir_all(root).unwrap();

        let (root, config, prepared) = setup();
        fs::write(&config, "packages = ['stale']\n").unwrap();
        let (reply_tx, reply_rx) = mpsc::channel();
        let (result_rx, reply) = start_publication(session(prepared), reply_tx).unwrap();
        let (_, result) = result_rx.recv().unwrap();
        assert!(result.is_err());
        reply
            .unwrap()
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
            text: "old".into(),
            icon: "◷".into(),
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
                text: Some("now".into()),
                icon: None,
                visible: Some(false),
                padding: None,
                foreground: None,
                background: None,
                ..Default::default()
            },
        );
        assert_eq!(item.text, "now");
        assert_eq!(item.icon.to_string(), "◷");
        assert!(!item.visible);
        assert_eq!(item.position, barman_core::Position::Left);
    }

    #[test]
    fn live_update_replaces_full_row_list() {
        let mut item = barman_core::Item {
            id: "stats".into(),
            rows: Some(vec![barman_core::Row {
                text: "old".into(),
                ..Default::default()
            }]),
            ..Default::default()
        };
        let replacement = vec![
            barman_core::Row {
                text: "one".into(),
                ..Default::default()
            },
            barman_core::Row {
                text: "two".into(),
                ..Default::default()
            },
            barman_core::Row {
                text: "three".into(),
                ..Default::default()
            },
        ];
        apply_update(
            &mut item,
            barman_core::ItemUpdate {
                id: "stats".into(),
                rows: Some(replacement),
                ..Default::default()
            },
        );
        let rows = item.rows.unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].text, "three");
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
    fn layout_placed_applies_spacing_clipping_and_hit_testing() {
        let mut items = std::collections::BTreeMap::new();
        for id in ["a", "b"] {
            items.insert(
                format!("p.{id}"),
                Item {
                    id: id.into(),
                    text: "x".into(),
                    icon: "●".into(),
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
                    total_width: 50.0,
                    rows: Vec::new(),
                },
            );
        }
        let groups = [vec!["p.a".into(), "p.b".into()], Vec::new(), Vec::new()];
        let placed = layout_placed(200.0, 10.0, &groups, &items, &measurements, 6.0);
        assert_eq!(placed.len(), 2);
        assert_eq!(placed[0].x, 10.0);
        assert_eq!(placed[1].x, 66.0);
        assert_eq!(
            hit_test_placed(&placed, 70.0).map(|item| item.id.as_str()),
            Some("p.b")
        );
        let clipped = layout_placed(80.0, 10.0, &groups, &items, &measurements, 6.0);
        assert_eq!(clipped.len(), 2);
        assert!(clipped[1].width < 50.0);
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
            "return {items={{id='widget',text='x'}}, handlers={widget={click=function(e) return {{id='widget',text='clicked '..tostring(e.button)..' '..e.type}} end}}}",
        )
        .unwrap();
        let mut handles = barman_plugin::load_parallel_with_cache_root(
            vec![(root.clone(), None)],
            1,
            &root.join(".test-cache"),
        );
        let handle = handles.pop().unwrap().unwrap();
        dispatch_item_event(
            std::slice::from_ref(&handle),
            "clock.extra.widget",
            "click",
            Some(1),
            Vec::new(),
            None,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let updates = loop {
            if let Some(result) = handle.take_event_result() {
                break result.unwrap();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(updates[0].text.as_deref(), Some("clicked 1 click"));
        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }
}
