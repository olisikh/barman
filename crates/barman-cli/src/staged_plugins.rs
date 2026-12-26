//! Unpublished workers must never start unbounded shutdown work on rejection.
use barman_plugin::PluginHandle;

#[derive(Default)]
pub(crate) struct StagedPlugins(Vec<PluginHandle>);

impl StagedPlugins {
    pub(crate) fn push(&mut self, plugin: PluginHandle) {
        self.0.push(plugin);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn activate(mut self) -> Vec<PluginHandle> {
        std::mem::take(&mut self.0)
    }
}

impl std::ops::Deref for StagedPlugins {
    type Target = [PluginHandle];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for StagedPlugins {
    fn drop(&mut self) {
        retire_rejected_plugins(std::mem::take(&mut self.0));
    }
}

/// A rejected candidate must release the loader even if its shutdown hook blocks.
/// Allow one best-effort cleanup at a time; when occupied, close unpublished workers
/// without starting more hooks. The active session never goes through this path.
fn retire_rejected_plugins(runtimes: Vec<PluginHandle>) {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    static CLEANUP_ACTIVE: AtomicBool = AtomicBool::new(false);
    struct CleanupSlot;
    impl Drop for CleanupSlot {
        fn drop(&mut self) {
            CLEANUP_ACTIVE.store(false, Ordering::Release);
        }
    }

    if runtimes.is_empty() {
        return;
    }
    let discard = |runtimes: Vec<PluginHandle>| {
        eprintln!("barman: rejected candidate cleanup unavailable; skipping shutdown hooks");
        for runtime in runtimes {
            runtime.discard_unpublished();
        }
    };
    if CLEANUP_ACTIVE.swap(true, Ordering::AcqRel) {
        discard(runtimes);
        return;
    }
    let slot = CleanupSlot;
    let (send, receive) = mpsc::sync_channel::<Vec<PluginHandle>>(1);
    match std::thread::Builder::new()
        .name("barman-candidate-cleanup".into())
        .spawn(move || {
            let _slot = slot;
            if let Ok(runtimes) = receive.recv() {
                for mut runtime in runtimes {
                    if let Err(error) = runtime.shutdown() {
                        eprintln!(
                            "barman: rejected plugin `{}` shutdown failed: {error}",
                            runtime.manifest.id
                        );
                    }
                }
            }
        }) {
        Ok(_) => {
            if let Err(mpsc::SendError(runtimes)) = send.send(runtimes) {
                discard(runtimes);
            }
        }
        Err(_) => discard(runtimes),
    }
}
