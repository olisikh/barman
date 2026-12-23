#![allow(deprecated, unexpected_cfgs)] // cocoa 0.27 remains usable; its replacement is a larger API migration.

use super::daemon::{Command, HostRuntime, Snapshot};
use barman_core::{BarConfig, Item};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc, RwLock},
};

pub struct Session {
    pub bar: BarConfig,
    pub groups: [Vec<(String, Item)>; 3],
    pub plugins: Vec<barman_plugin::PluginHandle>,
    pub explicit_layout: bool,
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
use objc::{msg_send, sel, sel_impl};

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
        mut groups,
        mut plugins,
        mut explicit_layout,
        publication: _, // The caller has already published the initial session.
    } = session;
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
        let mut item_order: Vec<String> = plugins
            .iter()
            .flat_map(|plugin| {
                plugin
                    .items
                    .iter()
                    .map(move |item| item.qualified_id(&plugin.manifest.id))
            })
            .collect();
        let mut group_ids: [Vec<String>; 3] =
            std::array::from_fn(|index| groups[index].iter().map(|(id, _)| id.clone()).collect());
        if !explicit_layout {
            group_ids = groups_from_items(&items, &item_order);
        }
        draw_items(
            window.contentView(),
            screen_frame.size.width,
            height,
            &bar,
            &items,
            &group_ids,
        );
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
                                            &mut groups,
                                            &mut plugins,
                                            &mut explicit_layout,
                                            &mut items,
                                            &mut item_order,
                                            &mut group_ids,
                                            &mut height,
                                            &mut failed,
                                            window,
                                            screen_frame,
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
                                    &mut groups,
                                    &mut plugins,
                                    &mut explicit_layout,
                                    &mut items,
                                    &mut item_order,
                                    &mut group_ids,
                                    &mut height,
                                    &mut failed,
                                    window,
                                    screen_frame,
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
            if event != nil {
                let event_type: usize = msg_send![event, type];
                if event_type == 1 {
                    // NSEventTypeLeftMouseDown
                    let location: NSPoint = msg_send![event, locationInWindow];
                    if let Some(item_id) = hit_test_item(
                        screen_frame.size.width,
                        f64::from(bar.padding),
                        &items,
                        &group_ids,
                        location.x,
                    ) {
                        if let Some((plugin_id, _)) = item_id.split_once('.') {
                            if let Some(plugin) = plugins
                                .iter()
                                .find(|plugin| plugin.manifest.id == plugin_id)
                            {
                                let _ = plugin.try_event("click");
                            }
                        }
                    }
                }
                let _: () = msg_send![app, sendEvent: event];
            }

            let now = std::time::Instant::now();
            if now >= next_tick {
                for plugin in &plugins {
                    if failed.contains(&plugin.manifest.id) {
                        continue;
                    }
                    let _ = plugin.try_event("tick");
                }
                next_tick = now + std::time::Duration::from_secs(1);
            }
            let mut changed = false;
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
                // Default placement follows item position/visibility. Explicit layout
                // stays authoritative: updates affect appearance, not membership/order.
                if !explicit_layout {
                    group_ids = groups_from_items(&items, &item_order);
                } else {
                    for group in &mut group_ids {
                        group.retain(|id| items.contains_key(id));
                    }
                }
                draw_items(
                    window.contentView(),
                    screen_frame.size.width,
                    height,
                    &bar,
                    &items,
                    &group_ids,
                );
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // Applies all existing AppKit loop state at one commit point.
unsafe fn apply_session(
    candidate: Session,
    bar: &mut BarConfig,
    groups: &mut [Vec<(String, Item)>; 3],
    plugins: &mut Vec<barman_plugin::PluginHandle>,
    explicit_layout: &mut bool,
    items: &mut std::collections::BTreeMap<String, Item>,
    item_order: &mut Vec<String>,
    group_ids: &mut [Vec<String>; 3],
    height: &mut f64,
    failed: &mut std::collections::HashSet<String>,
    window: id,
    screen_frame: NSRect,
    snapshot: &Arc<RwLock<Snapshot>>,
    config_path: &std::path::Path,
) {
    unsafe {
        *bar = candidate.bar;
        *height = f64::from(bar.height);
        *groups = candidate.groups;
        *plugins = candidate.plugins;
        *explicit_layout = candidate.explicit_layout;
        *item_order = plugins
            .iter()
            .flat_map(|p| {
                p.items
                    .iter()
                    .map(move |item| item.qualified_id(&p.manifest.id))
            })
            .collect();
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
        draw_items(
            window.contentView(),
            screen_frame.size.width,
            *height,
            bar,
            items,
            group_ids,
        );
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
}

fn groups_from_items(
    items: &std::collections::BTreeMap<String, Item>,
    order: &[String],
) -> [Vec<String>; 3] {
    let mut groups: [Vec<String>; 3] = std::array::from_fn(|_| Vec::new());
    for (id, item) in order
        .iter()
        .filter_map(|id| items.get(id).map(|item| (id, item)))
        .filter(|(_, item)| item.visible)
    {
        let index = match item.position {
            barman_core::Position::Left => 0,
            barman_core::Position::Center => 1,
            barman_core::Position::Right => 2,
        };
        groups[index].push(id.clone());
    }
    groups
}

fn draw_items(
    content: id,
    screen_width: f64,
    height: f64,
    bar: &BarConfig,
    items: &std::collections::BTreeMap<String, Item>,
    groups: &[Vec<String>; 3],
) {
    unsafe {
        let _pool = PoolGuard(NSAutoreleasePool::new(nil));
        let old: id = msg_send![content, subviews];
        let count: usize = msg_send![old, count];
        for index in (0..count).rev() {
            let view: id = msg_send![old, objectAtIndex: index];
            let _: () = msg_send![view, removeFromSuperview];
        }
        let padding = f64::from(bar.padding);
        let widths: [f64; 3] = std::array::from_fn(|i| {
            groups[i]
                .iter()
                .filter_map(|id| items.get(id))
                .filter(|item| item.visible)
                .map(|item| item_width(item, padding))
                .sum()
        });
        let bounds = group_bounds(screen_width, padding, widths);
        for index in 0..3 {
            let group: Vec<_> = groups[index]
                .iter()
                .filter_map(|id| {
                    items
                        .get(id)
                        .filter(|item| item.visible)
                        .map(|item| (id, item))
                })
                .collect();
            let capacity = (bounds[index].end - bounds[index].start).max(0.0);
            let content_width = widths[index].min(capacity);
            let mut x = match index {
                0 => bounds[index].start,
                1 => bounds[index].start + (capacity - content_width) / 2.0,
                _ => bounds[index].end - content_width,
            };
            let clipped = clipped_item_widths(
                &group
                    .iter()
                    .map(|(_, item)| item_width(item, padding))
                    .collect::<Vec<_>>(),
                content_width,
            );
            for ((_, item), width) in group.iter().zip(clipped) {
                let label = NSTextField::initWithFrame_(
                    NSTextField::alloc(nil),
                    NSRect::new(NSPoint::new(x, 0.0), NSSize::new(width, height)),
                );
                label.setEditable_(NO);
                let text = NSString::alloc(nil).init_str(&format!("{}{}", item.icon, item.text));
                label.setStringValue_(text);
                // NSTextField's cell retains/copies its value; release our alloc/init claim.
                let _: () = msg_send![text, release];
                let _: () = msg_send![label, setBezeled: NO];
                let _: () = msg_send![label, setBordered: NO];
                let _: () = msg_send![label, setDrawsBackground: if item.background.is_some() { YES } else { NO }];
                let _: () = msg_send![label, setTextColor: color(item.foreground.as_ref().unwrap_or(&bar.foreground))];
                if let Some(background) = &item.background {
                    let _: () = msg_send![label, setBackgroundColor: color(background)];
                }
                content.addSubview_(label);
                // The content view now owns the label. Balance alloc/init so removing
                // this subview on the next redraw can deallocate it.
                let _: () = msg_send![label, release];
                x += width;
            }
        }
    }
}

/// Resolve the rendered item under a window-local horizontal click coordinate.
fn hit_test_item(
    screen_width: f64,
    padding: f64,
    items: &std::collections::BTreeMap<String, Item>,
    groups: &[Vec<String>; 3],
    click_x: f64,
) -> Option<String> {
    let widths: [f64; 3] = std::array::from_fn(|index| {
        groups[index]
            .iter()
            .filter_map(|id| items.get(id))
            .filter(|item| item.visible)
            .map(|item| item_width(item, padding))
            .sum()
    });
    let bounds = group_bounds(screen_width, padding, widths);
    for index in 0..3 {
        let group: Vec<_> = groups[index]
            .iter()
            .filter_map(|id| {
                items
                    .get(id)
                    .filter(|item| item.visible)
                    .map(|item| (id, item))
            })
            .collect();
        let capacity = (bounds[index].end - bounds[index].start).max(0.0);
        let content_width = widths[index].min(capacity);
        let mut x = match index {
            0 => bounds[index].start,
            1 => bounds[index].start + (capacity - content_width) / 2.0,
            _ => bounds[index].end - content_width,
        };
        let clipped = clipped_item_widths(
            &group
                .iter()
                .map(|(_, item)| item_width(item, padding))
                .collect::<Vec<_>>(),
            content_width,
        );
        for ((id, _), width) in group.iter().zip(clipped) {
            if click_x >= x && click_x < x + width {
                return Some((**id).clone());
            }
            x += width;
        }
    }
    None
}

fn item_width(item: &Item, fallback_padding: f64) -> f64 {
    let text = format!("{}{}", item.icon, item.text);
    let padding = if item.padding == 0 {
        fallback_padding
    } else {
        f64::from(item.padding)
    };
    (text.chars().count() as f64 * 8.5 + padding * 2.0).max(1.0)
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

fn clipped_item_widths(widths: &[f64], capacity: f64) -> Vec<f64> {
    let mut remaining = capacity.max(0.0);
    let mut clipped = Vec::new();
    for width in widths.iter().copied().map(|width| width.max(0.0)) {
        if remaining <= 0.0 {
            break;
        }
        let visible = width.min(remaining);
        clipped.push(visible);
        remaining -= visible;
    }
    clipped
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
            },
        );
        let groups = [vec!["pulse.count".into()], Vec::new(), Vec::new()];
        assert_eq!(
            hit_test_item(1000.0, 8.0, &items, &groups, 20.0).as_deref(),
            Some("pulse.count")
        );
        assert_eq!(hit_test_item(1000.0, 8.0, &items, &groups, 900.0), None);
        items.get_mut("pulse.count").unwrap().visible = false;
        assert_eq!(hit_test_item(1000.0, 8.0, &items, &groups, 20.0), None);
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
                groups: std::array::from_fn(|_| Vec::new()),
                plugins: Vec::new(),
                explicit_layout: false,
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
    fn live_updates_merge_partial_fields_and_reflow_default_layout() {
        let mut item = barman_core::Item {
            id: "time".into(),
            position: barman_core::Position::Right,
            text: "old".into(),
            icon: "◷".into(),
            visible: true,
            padding: 2,
            foreground: None,
            background: None,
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
            },
        );
        assert_eq!(item.text, "now");
        assert_eq!(item.icon, "◷");
        assert!(!item.visible);
        assert_eq!(item.position, barman_core::Position::Left);
        let mut items = std::collections::BTreeMap::new();
        items.insert("clock.time".into(), item);
        assert!(groups_from_items(&items, &["clock.time".into()])
            .iter()
            .all(Vec::is_empty));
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
    fn overflow_clips_the_last_item_and_omits_later_items() {
        assert_eq!(
            clipped_item_widths(&[100.0, 400.0, 80.0], 250.0),
            [100.0, 150.0]
        );
        assert!(clipped_item_widths(&[20.0], 0.0).is_empty());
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
}
