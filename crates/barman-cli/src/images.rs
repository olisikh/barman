use barman_core::ImageFit;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::ops::Bound::{Excluded, Unbounded};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub const MAX_IMAGE_DIMENSION: u32 = 4096;
pub const MAX_IMAGE_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_DECODED_IMAGE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_IMAGE_CACHE_BYTES: usize = 128 * 1024 * 1024;
const DECODE_WORKERS: usize = 2;

type CFURLRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFStringRef = *const c_void;
type CGImageSourceRef = *const c_void;
type CGImageRef = *const c_void;
type CGColorSpaceRef = *const c_void;
type CGContextRef = *mut c_void;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: *const c_void,
        buffer: *const u8,
        length: isize,
        is_directory: u8,
    ) -> CFURLRef;
    fn CFRelease(value: *const c_void);
    fn CFDictionaryGetValue(dictionary: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: CFNumberRef, the_type: i32, value_ptr: *mut c_void) -> u8;
    fn CFNumberCreate(
        allocator: *const c_void,
        the_type: i32,
        value_ptr: *const c_void,
    ) -> CFNumberRef;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    static kCFBooleanTrue: *const c_void;
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CGImageSourceCreateWithURL(url: CFURLRef, options: CFDictionaryRef) -> CGImageSourceRef;
    fn CGImageSourceCopyPropertiesAtIndex(
        source: CGImageSourceRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CFDictionaryRef;
    fn CGImageSourceCreateThumbnailAtIndex(
        source: CGImageSourceRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CGImageRef;
    static kCGImagePropertyPixelWidth: CFStringRef;
    static kCGImagePropertyPixelHeight: CFStringRef;
    static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
    static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGImageGetWidth(image: CGImageRef) -> usize;
    fn CGImageGetHeight(image: CGImageRef) -> usize;
    fn CGImageRelease(image: CGImageRef);
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGColorSpaceRelease(space: CGColorSpaceRef);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
    ) -> CGContextRef;
    fn CGBitmapContextCreateImage(context: CGContextRef) -> CGImageRef;
    fn CGContextRelease(context: CGContextRef);
    fn CGContextClipToRect(context: CGContextRef, rect: CGRect);
    fn CGContextSetInterpolationQuality(context: CGContextRef, quality: i32);
    fn CGContextDrawImage(context: CGContextRef, rect: CGRect, image: CGImageRef);
}

struct CfUrl(CFURLRef);
impl Drop for CfUrl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct CfDictionary(CFDictionaryRef);
impl Drop for CfDictionary {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct CfNumber(CFNumberRef);
impl Drop for CfNumber {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct ImageSource(CGImageSourceRef);
impl Drop for ImageSource {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct DecodedCgImage(CGImageRef);
impl DecodedCgImage {
    fn into_raw(self) -> CGImageRef {
        let pointer = self.0;
        std::mem::forget(self);
        pointer
    }
}
impl Drop for DecodedCgImage {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CGImageRelease(self.0) };
        }
    }
}

struct ColorSpace(CGColorSpaceRef);
impl Drop for ColorSpace {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CGColorSpaceRelease(self.0) };
        }
    }
}

struct BitmapContext(CGContextRef);
impl Drop for BitmapContext {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CGContextRelease(self.0) };
        }
    }
}

/// A decoded, display-ready RGBA image owned by the host. The raw CoreGraphics
/// image is immutable and safe to retain across threads.
pub struct RasterImage {
    image: CGImageRef,
    width: u32,
    height: u32,
}

impl std::fmt::Debug for RasterImage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "RasterImage({}x{})", self.width, self.height)
    }
}

unsafe impl Send for RasterImage {}
unsafe impl Sync for RasterImage {}

impl RasterImage {
    #[cfg(test)]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[cfg(test)]
    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn bytes(&self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4)
    }

    pub fn cg_image(&self) -> &CGImage {
        // SAFETY: `self.image` is a non-null immutable CGImageRef retained by self.
        unsafe { &*(self.image as *const CGImage) }
    }
}

impl Drop for RasterImage {
    fn drop(&mut self) {
        if !self.image.is_null() {
            unsafe { CGImageRelease(self.image) };
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum SourceStamp {
    Present { len: u64, modified_nanos: u128 },
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageKey {
    path: PathBuf,
    stamp: SourceStamp,
    fit: ImageFit,
    width: u32,
    height: u32,
    scale_milli: u32,
}

impl ImageKey {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageRequest {
    pub path: PathBuf,
    /// Output bitmap width in device pixels.
    pub width: u32,
    /// Output bitmap height in device pixels.
    pub height: u32,
    /// Backing scale in thousandths (for example 2000 for Retina 2x).
    pub scale_milli: u32,
    pub fit: ImageFit,
}

#[derive(Clone, Debug)]
pub enum ImageLookup {
    Pending,
    Ready {
        key: ImageKey,
        image: Arc<RasterImage>,
    },
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageDisplayAction {
    Keep,
    Apply,
    Clear,
}

/// Decide whether a view should replace its retained raster. Pending and failed
/// replacements keep the previous image visible; removing an image clears it.
pub fn image_display_action(
    current_key: Option<&ImageKey>,
    desired: Option<&ImageLookup>,
) -> ImageDisplayAction {
    match desired {
        None => ImageDisplayAction::Clear,
        Some(ImageLookup::Pending) | Some(ImageLookup::Failed) => ImageDisplayAction::Keep,
        Some(ImageLookup::Ready { key, .. }) => {
            if current_key == Some(key) {
                ImageDisplayAction::Keep
            } else {
                ImageDisplayAction::Apply
            }
        }
    }
}

/// Compute the destination rectangle for one of the fit modes in output pixel
/// coordinates. `scale_milli` only affects `none` and `scale_down`, where the
/// image's native pixel size is interpreted as logical points.
pub fn fit_destination(
    source_width: u32,
    source_height: u32,
    box_width: u32,
    box_height: u32,
    fit: ImageFit,
    scale_milli: u32,
) -> (f64, f64, f64, f64) {
    if source_width == 0 || source_height == 0 || box_width == 0 || box_height == 0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let source_width = f64::from(source_width);
    let source_height = f64::from(source_height);
    let box_width = f64::from(box_width);
    let box_height = f64::from(box_height);
    let scale = f64::from(scale_milli.max(1)) / 1000.0;
    let (width, height) = match fit {
        ImageFit::Contain => {
            let factor = (box_width / source_width).min(box_height / source_height);
            (source_width * factor, source_height * factor)
        }
        ImageFit::Cover => {
            let factor = (box_width / source_width).max(box_height / source_height);
            (source_width * factor, source_height * factor)
        }
        ImageFit::Fill => (box_width, box_height),
        ImageFit::None => (source_width * scale, source_height * scale),
        ImageFit::ScaleDown => {
            let native_width = source_width * scale;
            let native_height = source_height * scale;
            if native_width <= box_width && native_height <= box_height {
                (native_width, native_height)
            } else {
                let factor = (box_width / source_width).min(box_height / source_height);
                (source_width * factor, source_height * factor)
            }
        }
    };
    let x = (box_width - width) / 2.0;
    let y = (box_height - height) / 2.0;
    (width, height, x, y)
}

// A token belongs to one retained view. Worker jobs hold weak, thread-safe identity,
// never an AppKit object. A new request invalidates earlier queued work for that view.
pub struct ImageConsumer(Arc<ConsumerToken>);
struct ConsumerToken {
    id: u64,
    generation: AtomicU64,
}
impl Default for ImageConsumer {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(Arc::new(ConsumerToken {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            generation: AtomicU64::new(0),
        }))
    }
}
impl ImageConsumer {
    fn advance(&self) -> u64 {
        self.0.generation.fetch_add(1, Ordering::AcqRel) + 1
    }
}
const MAX_DIAGNOSTICS: usize = 256;
const MAX_JOBS: usize = 16;
const MAX_RESULTS: usize = 2;
const REVALIDATE: Duration = Duration::from_secs(1);
struct ImageJob {
    consumer: Weak<ConsumerToken>,
    id: u64,
    generation: u64,
    request: ImageRequest,
    previous: Option<ImageKey>,
}
impl ImageJob {
    fn is_current(&self) -> bool {
        self.consumer
            .upgrade()
            .is_some_and(|token| token.generation.load(Ordering::Acquire) == self.generation)
    }
}
enum JobOutcome {
    Retry,
    Unchanged(ImageKey),
    Decoded(ImageKey, RasterImage),
    Failed(ImageKey, String),
}
type ImageResult = (u64, u64, JobOutcome);

struct ConsumerState {
    token: Weak<ConsumerToken>,
    request: ImageRequest,
    generation: u64,
    queued: bool,
    key: Option<ImageKey>,
    shown: Option<ImageKey>,
    failed: bool,
    next_check: Instant,
}

struct CacheEntry {
    image: Arc<RasterImage>,
    last_used: u64,
    bytes: usize,
}

pub struct ImageService {
    sender: SyncSender<ImageJob>,
    results: Receiver<ImageResult>,
    // Exactly one lightweight entry per live image view; retired views are pruned.
    consumers: BTreeMap<u64, ConsumerState>,
    cursor: u64,
    unavailable: bool,
    cache: HashMap<ImageKey, CacheEntry>,
    diagnostics: Vec<String>,
    total_bytes: usize,
    tick: u64,
}

impl Default for ImageService {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageService {
    pub fn new() -> Self {
        let (job_sender, job_receiver) = mpsc::sync_channel::<ImageJob>(MAX_JOBS);
        let job_receiver = Arc::new(Mutex::new(job_receiver));
        let (result_sender, result_receiver) = mpsc::sync_channel::<ImageResult>(MAX_RESULTS);
        for worker in 0..DECODE_WORKERS {
            let receiver = Arc::clone(&job_receiver);
            let sender = result_sender.clone();
            let _ = std::thread::Builder::new()
                .name(format!("barman-image-{worker}"))
                .spawn(move || loop {
                    let job = {
                        let guard = receiver
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.recv()
                    };
                    let Ok(job) = job else { break };
                    if !job.is_current() {
                        continue;
                    }
                    let outcome = run_job(&job);
                    if job.is_current() && sender.send((job.id, job.generation, outcome)).is_err() {
                        break;
                    }
                });
        }
        Self {
            sender: job_sender,
            results: result_receiver,
            consumers: BTreeMap::new(),
            cursor: 0,
            unavailable: false,
            cache: HashMap::new(),
            diagnostics: Vec::new(),
            total_bytes: 0,
            tick: 0,
        }
    }

    pub fn take_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(&mut self.diagnostics)
    }

    fn stamp(path: &Path) -> Result<SourceStamp, String> {
        let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
        if !metadata.is_file() {
            return Err("path is not a regular file".into());
        }
        let modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        Ok(SourceStamp::Present {
            len: metadata.len(),
            modified_nanos,
        })
    }
    fn key_for(request: &ImageRequest, stamp: SourceStamp) -> ImageKey {
        ImageKey {
            path: request.path.clone(),
            stamp,
            fit: request.fit,
            width: request.width,
            height: request.height,
            scale_milli: request.scale_milli,
        }
    }

    pub fn retire(&mut self, consumer: &ImageConsumer) {
        if self.consumers.remove(&consumer.0.id).is_some() {
            consumer.advance();
        }
    }
    pub fn lookup_for(&mut self, consumer: &ImageConsumer, request: &ImageRequest) -> ImageLookup {
        if self.unavailable {
            return ImageLookup::Failed;
        }
        let state = self
            .consumers
            .entry(consumer.0.id)
            .or_insert_with(|| ConsumerState {
                token: Arc::downgrade(&consumer.0),
                request: request.clone(),
                generation: consumer.advance(),
                queued: false,
                key: None,
                shown: None,
                failed: false,
                next_check: Instant::now(),
            });
        if state.request != *request {
            state.request = request.clone();
            state.generation = consumer.advance();
            state.queued = false;
            state.key = None;
            state.shown = None;
            state.failed = false;
            state.next_check = Instant::now();
        }
        if state.failed {
            return ImageLookup::Failed;
        }
        if let Some(key) = &state.key {
            if let Some(entry) = self.cache.get_mut(key) {
                self.tick += 1;
                entry.last_used = self.tick;
                state.shown = Some(key.clone());
                return ImageLookup::Ready {
                    key: key.clone(),
                    image: Arc::clone(&entry.image),
                };
            }
        }
        ImageLookup::Pending
    }
    fn schedule(&mut self) {
        if self.unavailable {
            return;
        }
        let now = Instant::now();
        let start = self.cursor;
        let mut schedule = |id: u64, state: &mut ConsumerState| {
            if state.queued || state.next_check > now || state.token.strong_count() == 0 {
                return true;
            }
            let previous = state
                .key
                .as_ref()
                .filter(|key| {
                    state.shown.as_ref() == Some(*key)
                        || self.cache.contains_key(*key)
                        || state.failed
                })
                .cloned();
            let job = ImageJob {
                consumer: state.token.clone(),
                id,
                generation: state.generation,
                request: state.request.clone(),
                previous,
            };
            match self.sender.try_send(job) {
                Ok(()) => {
                    state.queued = true;
                    self.cursor = id;
                    true
                }
                Err(TrySendError::Full(_)) => false,
                Err(TrySendError::Disconnected(_)) => {
                    self.unavailable = true;
                    self.diagnostics.push("image workers unavailable".into());
                    false
                }
            }
        };
        // Resume after the last admitted view so a busy prefix can't starve later ones.
        for (&id, state) in self.consumers.range_mut((Excluded(start), Unbounded)) {
            if !schedule(id, state) {
                return;
            }
        }
        for (&id, state) in self.consumers.range_mut(..=start) {
            if !schedule(id, state) {
                return;
            }
        }
    }
    pub fn poll_results(&mut self) -> bool {
        self.consumers
            .retain(|_, state| state.token.strong_count() > 0);
        let mut changed = false;
        // Keep a single host iteration bounded even when workers immediately refill the queue.
        for _ in 0..MAX_RESULTS {
            let Ok((id, generation, outcome)) = self.results.try_recv() else {
                break;
            };
            let Some(state) = self.consumers.get_mut(&id) else {
                continue;
            };
            if state.generation != generation {
                continue;
            }
            state.queued = false;
            state.next_check = Instant::now() + REVALIDATE;
            match outcome {
                JobOutcome::Retry => {
                    state.next_check = Instant::now();
                }
                JobOutcome::Unchanged(key) => {
                    state.key = Some(key);
                }
                JobOutcome::Decoded(key, image) => {
                    let bytes = image.bytes();
                    self.tick += 1;
                    if let Some(previous) = self.cache.insert(
                        key.clone(),
                        CacheEntry {
                            image: Arc::new(image),
                            last_used: self.tick,
                            bytes,
                        },
                    ) {
                        self.total_bytes = self.total_bytes.saturating_sub(previous.bytes);
                    }
                    self.total_bytes = self.total_bytes.saturating_add(bytes);
                    state.key = Some(key.clone());
                    state.failed = false;
                    self.evict_over_budget(&key);
                    changed = true;
                }
                JobOutcome::Failed(key, error) => {
                    if !state.failed || state.key.as_ref() != Some(&key) {
                        if self.diagnostics.len() < MAX_DIAGNOSTICS {
                            self.diagnostics
                                .push(format!("image `{}`: {error}", key.path().display()));
                        }
                        changed = true;
                    }
                    state.key = Some(key);
                    state.failed = true;
                }
            }
        }
        self.schedule();
        changed
    }

    fn evict_over_budget(&mut self, keep: &ImageKey) {
        while self.total_bytes > MAX_IMAGE_CACHE_BYTES && self.cache.len() > 1 {
            let victim = self
                .cache
                .iter()
                .filter(|(key, _)| *key != keep)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone());
            let Some(victim) = victim else { break };
            if let Some(entry) = self.cache.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            }
        }
    }
}

fn run_job(job: &ImageJob) -> JobOutcome {
    let stamp = match ImageService::stamp(&job.request.path) {
        Ok(stamp) => stamp,
        Err(error) => {
            return JobOutcome::Failed(
                ImageService::key_for(&job.request, SourceStamp::Missing),
                error,
            )
        }
    };
    let key = ImageService::key_for(&job.request, stamp);
    if job.previous.as_ref() == Some(&key) {
        return JobOutcome::Unchanged(key);
    }
    match decode_job(job) {
        Ok(image) => {
            if ImageService::stamp(&job.request.path).ok().as_ref() != Some(&key.stamp) {
                JobOutcome::Retry
            } else {
                JobOutcome::Decoded(key, image)
            }
        }
        Err(error) => JobOutcome::Failed(key, error),
    }
}

fn property_u32(dictionary: CFDictionaryRef, key: CFStringRef) -> Option<u32> {
    if dictionary.is_null() {
        return None;
    }
    let number = unsafe { CFDictionaryGetValue(dictionary, key) };
    if number.is_null() {
        return None;
    }
    let mut value = 0_i64;
    let ok = unsafe {
        CFNumberGetValue(
            number,
            4, // kCFNumberSInt64Type
            &mut value as *mut i64 as *mut c_void,
        )
    };
    if ok == 0 || value <= 0 || value > i64::from(u32::MAX) {
        None
    } else {
        Some(value as u32)
    }
}

fn validate_source_dimensions(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("image has zero dimensions".into());
    }
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(format!(
            "source image {width}x{height} exceeds the {MAX_IMAGE_DIMENSION}-pixel dimension limit"
        ));
    }
    let decoded = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if decoded > MAX_DECODED_IMAGE_BYTES {
        return Err(format!(
            "source image decoded size is {decoded} bytes, exceeding the {MAX_DECODED_IMAGE_BYTES}-byte decoded-memory limit"
        ));
    }
    Ok(())
}

fn decode_job(job: &ImageJob) -> Result<RasterImage, String> {
    let metadata = std::fs::metadata(&job.request.path).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("path is not a regular file".into());
    }
    if metadata.len() > MAX_IMAGE_SOURCE_BYTES {
        return Err(format!(
            "source is {} bytes, exceeding the {MAX_IMAGE_SOURCE_BYTES}-byte limit",
            metadata.len()
        ));
    }
    if job.request.width == 0 || job.request.height == 0 {
        return Err("display size must be greater than 0".into());
    }
    if job.request.width > MAX_IMAGE_DIMENSION || job.request.height > MAX_IMAGE_DIMENSION {
        return Err(format!(
            "display size {}x{} exceeds the {MAX_IMAGE_DIMENSION}-pixel dimension limit",
            job.request.width, job.request.height
        ));
    }
    let output_bytes = (job.request.width as usize)
        .saturating_mul(job.request.height as usize)
        .saturating_mul(4);
    if output_bytes > MAX_DECODED_IMAGE_BYTES {
        return Err(format!(
            "display bitmap is {output_bytes} bytes, exceeding the {MAX_DECODED_IMAGE_BYTES}-byte decoded-memory limit"
        ));
    }

    let path_bytes = job.request.path.as_os_str().as_bytes();
    let url = unsafe {
        CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            path_bytes.as_ptr(),
            path_bytes.len() as isize,
            0,
        )
    };
    if url.is_null() {
        return Err("cannot create a file URL".into());
    }
    let url = CfUrl(url);
    let source = unsafe { CGImageSourceCreateWithURL(url.0, std::ptr::null()) };
    if source.is_null() {
        return Err("cannot open image".into());
    }
    let source = ImageSource(source);
    let properties = unsafe { CGImageSourceCopyPropertiesAtIndex(source.0, 0, std::ptr::null()) };
    if properties.is_null() {
        return Err("cannot read image properties".into());
    }
    let properties = CfDictionary(properties);
    let source_width = unsafe { property_u32(properties.0, kCGImagePropertyPixelWidth) }
        .ok_or_else(|| "image properties are missing pixel width".to_string())?;
    let source_height = unsafe { property_u32(properties.0, kCGImagePropertyPixelHeight) }
        .ok_or_else(|| "image properties are missing pixel height".to_string())?;
    validate_source_dimensions(source_width, source_height)?;

    // Bound ImageIO's decode allocation even if a malformed file reports
    // misleading properties: thumbnail-only decoding with a max pixel size
    // keeps the decoded raster within the dimension cap. We verify the result
    // still matches the checked metadata below.
    let max_pixel = MAX_IMAGE_DIMENSION as i64;
    let max_pixel_number = CfNumber(unsafe {
        CFNumberCreate(
            std::ptr::null(),
            4,
            &max_pixel as *const i64 as *const c_void,
        )
    });
    if max_pixel_number.0.is_null() {
        return Err("cannot create the decode-size option".into());
    }
    let option_keys: [CFStringRef; 2] = unsafe {
        [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceThumbnailMaxPixelSize,
        ]
    };
    let option_values: [*const c_void; 2] = unsafe { [kCFBooleanTrue, max_pixel_number.0] };
    let decode_options = CfDictionary(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            option_keys.as_ptr(),
            option_values.as_ptr(),
            option_keys.len() as isize,
            std::ptr::null(),
            std::ptr::null(),
        )
    });
    if decode_options.0.is_null() {
        return Err("cannot create the decode options".into());
    }
    let decoded = unsafe { CGImageSourceCreateThumbnailAtIndex(source.0, 0, decode_options.0) };
    if decoded.is_null() {
        return Err("failed to decode image".into());
    }
    let decoded = DecodedCgImage(decoded);
    let width = unsafe { CGImageGetWidth(decoded.0) };
    let height = unsafe { CGImageGetHeight(decoded.0) };
    let width = u32::try_from(width).map_err(|_| "image width is out of range".to_string())?;
    let height = u32::try_from(height).map_err(|_| "image height is out of range".to_string())?;
    validate_source_dimensions(width, height)?;
    if width != source_width || height != source_height {
        return Err(format!(
            "decoded image {width}x{height} does not match checked metadata {source_width}x{source_height}"
        ));
    }
    render_raster(job, decoded, width, height)
}

fn render_raster(
    job: &ImageJob,
    decoded: DecodedCgImage,
    width: u32,
    height: u32,
) -> Result<RasterImage, String> {
    let output_bytes = (job.request.width as usize)
        .saturating_mul(job.request.height as usize)
        .saturating_mul(4);

    let color_space = ColorSpace(unsafe { CGColorSpaceCreateDeviceRGB() });
    if color_space.0.is_null() {
        return Err("cannot create an RGB color space".into());
    }
    let bytes_per_row = (job.request.width as usize)
        .checked_mul(4)
        .ok_or_else(|| "output bitmap row size overflowed".to_string())?;
    let mut data = vec![0_u8; output_bytes];
    let bitmap_info = 1 | (4 << 12); // kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big
    let context = BitmapContext(unsafe {
        CGBitmapContextCreate(
            data.as_mut_ptr() as *mut c_void,
            job.request.width as usize,
            job.request.height as usize,
            8,
            bytes_per_row,
            color_space.0,
            bitmap_info,
        )
    });
    if context.0.is_null() {
        return Err("cannot allocate the output bitmap".into());
    }
    let (dest_width, dest_height, dest_x, dest_y) = fit_destination(
        width,
        height,
        job.request.width,
        job.request.height,
        job.request.fit,
        job.request.scale_milli,
    );
    if dest_width > 0.0 && dest_height > 0.0 {
        let clip = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(f64::from(job.request.width), f64::from(job.request.height)),
        );
        let destination = CGRect::new(
            CGPoint::new(dest_x, dest_y),
            CGSize::new(dest_width, dest_height),
        );
        unsafe {
            CGContextClipToRect(context.0, clip);
            CGContextSetInterpolationQuality(context.0, 3); // kCGInterpolationHigh
            CGContextDrawImage(context.0, destination, decoded.0);
        }
    }
    let output = unsafe { CGBitmapContextCreateImage(context.0) };
    if output.is_null() {
        return Err("cannot create the output image".into());
    }
    let output = DecodedCgImage(output).into_raw();
    Ok(RasterImage {
        image: output,
        width: job.request.width,
        height: job.request.height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const TEST_PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6,
        0, 0, 0, 114, 182, 13, 36, 0, 0, 0, 18, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240,
        31, 12, 129, 52, 24, 0, 0, 73, 200, 9, 247, 249, 171, 182, 13, 0, 0, 0, 0, 73, 69, 78, 68,
        174, 66, 96, 130,
    ];

    fn temp_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "barman-images-{name}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn request(path: &Path, fit: ImageFit, width: u32, height: u32) -> ImageRequest {
        ImageRequest {
            path: path.to_path_buf(),
            width,
            height,
            scale_milli: 1000,
            fit,
        }
    }

    fn wait_ready(
        service: &mut ImageService,
        consumer: &ImageConsumer,
        request: &ImageRequest,
    ) -> ImageLookup {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let _ = service.poll_results();
            let lookup = service.lookup_for(consumer, request);
            if !matches!(lookup, ImageLookup::Pending) {
                return lookup;
            }
            assert!(Instant::now() < deadline, "image decode timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn saturated_worker_queue_coalesces_and_delivers_latest_per_consumer() {
        let (sender, jobs) = mpsc::sync_channel(MAX_JOBS);
        let (results, receiver) = mpsc::sync_channel(MAX_RESULTS);
        let mut service = ImageService {
            sender,
            results: receiver,
            consumers: BTreeMap::new(),
            cursor: 0,
            unavailable: false,
            cache: HashMap::new(),
            diagnostics: Vec::new(),
            total_bytes: 0,
            tick: 0,
        };
        let consumers: Vec<_> = (0..300).map(|_| ImageConsumer::default()).collect();
        let mut req = request(Path::new("/tmp/old"), ImageFit::Contain, 8, 8);
        let started = Instant::now();
        for consumer in &consumers {
            assert!(matches!(
                service.lookup_for(consumer, &req),
                ImageLookup::Pending
            ));
        }
        service.poll_results();
        for n in 0..100 {
            req.path = PathBuf::from(format!("/tmp/latest-{n}"));
            let _ = service.lookup_for(&consumers[0], &req);
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(service.consumers.len(), 300);
        let first = jobs.recv().unwrap();
        assert!(!first.is_current());
        let key = ImageService::key_for(&first.request, SourceStamp::Missing);
        results
            .send((
                first.id,
                first.generation,
                JobOutcome::Failed(key, "obsolete".into()),
            ))
            .unwrap();
        service.poll_results();
        let mut delivered = false;
        let mut last_seen = false;
        for _ in 0..100 {
            while let Ok(job) = jobs.try_recv() {
                last_seen |= job.id == consumers[299].0.id;
                let key = ImageService::key_for(&job.request, SourceStamp::Missing);
                let image = RasterImage {
                    image: std::ptr::null(),
                    width: 8,
                    height: 8,
                };
                results
                    .send((job.id, job.generation, JobOutcome::Decoded(key, image)))
                    .unwrap();
                service.poll_results();
            }
            service.poll_results();
            if let ImageLookup::Ready { key, .. } = service.lookup_for(&consumers[0], &req) {
                assert_eq!(key.path(), req.path);
                delivered = true;
                if last_seen {
                    break;
                }
            }
        }
        assert!(delivered, "latest request must eventually be delivered");
        assert!(
            last_seen,
            "all live consumers must be reachable through the bounded queue"
        );
    }

    #[test]
    fn retired_consumer_cannot_accept_an_old_completion() {
        let (sender, jobs) = mpsc::sync_channel(MAX_JOBS);
        let (results, receiver) = mpsc::sync_channel(MAX_RESULTS);
        let mut service = ImageService {
            sender,
            results: receiver,
            consumers: BTreeMap::new(),
            cursor: 0,
            unavailable: false,
            cache: HashMap::new(),
            diagnostics: Vec::new(),
            total_bytes: 0,
            tick: 0,
        };
        let consumer = ImageConsumer::default();
        let req = request(Path::new("/tmp/image"), ImageFit::Contain, 8, 8);
        service.lookup_for(&consumer, &req);
        service.poll_results();
        let old = jobs.recv().unwrap();
        service.retire(&consumer);
        service.lookup_for(&consumer, &req);
        let key = ImageService::key_for(&req, SourceStamp::Missing);
        results
            .send((
                old.id,
                old.generation,
                JobOutcome::Failed(key, "stale".into()),
            ))
            .unwrap();
        assert!(!service.poll_results());
        assert!(matches!(
            service.lookup_for(&consumer, &req),
            ImageLookup::Pending
        ));
        assert!(service.take_diagnostics().is_empty());
    }

    #[test]
    fn fit_modes_apply_strict_contain_cover_stretch_and_native_geometry() {
        assert_eq!(
            fit_destination(100, 50, 60, 60, ImageFit::Contain, 1000),
            (60.0, 30.0, 0.0, 15.0)
        );
        assert_eq!(
            fit_destination(100, 50, 60, 60, ImageFit::Cover, 1000),
            (120.0, 60.0, -30.0, 0.0)
        );
        assert_eq!(
            fit_destination(100, 50, 60, 60, ImageFit::Fill, 1000),
            (60.0, 60.0, 0.0, 0.0)
        );
        assert_eq!(
            fit_destination(100, 50, 60, 60, ImageFit::None, 1000),
            (100.0, 50.0, -20.0, 5.0)
        );
        assert_eq!(
            fit_destination(100, 50, 60, 60, ImageFit::ScaleDown, 1000),
            (60.0, 30.0, 0.0, 15.0)
        );
        assert_eq!(
            fit_destination(20, 10, 60, 60, ImageFit::ScaleDown, 1000),
            (20.0, 10.0, 20.0, 25.0)
        );
        assert_eq!(
            fit_destination(20, 10, 60, 60, ImageFit::None, 2000),
            (40.0, 20.0, 10.0, 20.0)
        );
        assert_eq!(
            fit_destination(0, 10, 60, 60, ImageFit::Contain, 1000),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn source_dimension_and_file_size_caps_return_deterministic_diagnostics() {
        assert!(validate_source_dimensions(4096, 4096).is_ok());
        let error = validate_source_dimensions(4097, 1).unwrap_err();
        assert!(error.contains("4096"));
        let error = validate_source_dimensions(4096, 4097).unwrap_err();
        assert!(error.contains("4096"));
        let dir = temp_dir("caps");
        let missing = dir.join("missing.png");
        let mut service = ImageService::new();
        let consumer = ImageConsumer::default();
        let req = request(&missing, ImageFit::Contain, 8, 8);
        assert!(matches!(
            wait_ready(&mut service, &consumer, &req),
            ImageLookup::Failed
        ));
        assert_eq!(service.take_diagnostics().len(), 1);
        assert!(matches!(
            wait_ready(&mut service, &consumer, &req),
            ImageLookup::Failed
        ));
        assert!(service.take_diagnostics().is_empty());

        let huge = dir.join("huge.png");
        let file = std::fs::File::create(&huge).unwrap();
        file.set_len(MAX_IMAGE_SOURCE_BYTES + 1).unwrap();
        let req = request(&huge, ImageFit::Contain, 8, 8);
        assert!(matches!(
            wait_ready(&mut service, &consumer, &req),
            ImageLookup::Failed
        ));
        let diagnostics = service.take_diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].contains("32 MiB") || diagnostics[0].contains("33554432"));

        let small = dir.join("small.png");
        std::fs::write(&small, TEST_PNG).unwrap();
        let req = request(&small, ImageFit::Contain, 4097, 8);
        assert!(matches!(
            wait_ready(&mut service, &consumer, &req),
            ImageLookup::Failed
        ));
        let diagnostics = service.take_diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].contains("4096"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cache_memory_budget_evicts_least_recently_used_entries() {
        let mut service = ImageService::new();
        let entries = [
            ImageKey {
                path: PathBuf::from("/tmp/one.png"),
                stamp: SourceStamp::Missing,
                fit: ImageFit::Contain,
                width: 8,
                height: 8,
                scale_milli: 1000,
            },
            ImageKey {
                path: PathBuf::from("/tmp/two.png"),
                stamp: SourceStamp::Missing,
                fit: ImageFit::Contain,
                width: 8,
                height: 8,
                scale_milli: 1000,
            },
            ImageKey {
                path: PathBuf::from("/tmp/three.png"),
                stamp: SourceStamp::Missing,
                fit: ImageFit::Contain,
                width: 8,
                height: 8,
                scale_milli: 1000,
            },
        ];
        let bytes = 48 * 1024 * 1024;
        for (index, key) in entries.iter().enumerate() {
            let image = Arc::new(RasterImage {
                image: std::ptr::null(),
                width: 4096,
                height: 3072,
            });
            assert_eq!(image.bytes(), bytes);
            service.cache.insert(
                key.clone(),
                CacheEntry {
                    image,
                    last_used: index as u64 + 1,
                    bytes,
                },
            );
            service.total_bytes += bytes;
        }
        assert!(service.total_bytes > MAX_IMAGE_CACHE_BYTES);
        service.evict_over_budget(&entries[2]);
        assert!(service.total_bytes <= MAX_IMAGE_CACHE_BYTES);
        assert!(!service.cache.contains_key(&entries[0]));
        assert!(service.cache.contains_key(&entries[1]));
        assert!(service.cache.contains_key(&entries[2]));
    }

    #[test]
    fn async_decode_is_nonblocking_and_invalidates_by_file_metadata() {
        let dir = temp_dir("decode");
        let path = dir.join("art.png");
        std::fs::write(&path, TEST_PNG).unwrap();
        let mut service = ImageService::new();
        let consumer = ImageConsumer::default();
        let req = request(&path, ImageFit::Cover, 4, 4);
        let key_one = ImageService::key_for(&req, ImageService::stamp(&path).unwrap());
        let first = service.lookup_for(&consumer, &req);
        assert!(matches!(first, ImageLookup::Pending));
        let ready = wait_ready(&mut service, &consumer, &req);
        let image = match ready {
            ImageLookup::Ready { image, .. } => image,
            other => panic!("expected ready image, got {other:?}"),
        };
        assert_eq!((image.width(), image.height()), (4, 4));
        assert_eq!(image.bytes(), 64);
        assert!(service.take_diagnostics().is_empty());

        std::fs::write(&path, [TEST_PNG, &[0]].concat()).unwrap();
        let key_two = ImageService::key_for(&req, ImageService::stamp(&path).unwrap());
        assert_ne!(key_one, key_two);
        service
            .consumers
            .get_mut(&consumer.0.id)
            .unwrap()
            .next_check = Instant::now();
        let changed = service.lookup_for(&consumer, &req);
        assert!(matches!(changed, ImageLookup::Ready { .. }));
        while !service.poll_results() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let ready = wait_ready(&mut service, &consumer, &req);
        assert!(matches!(ready, ImageLookup::Ready { .. }));

        let invalid = dir.join("invalid.png");
        std::fs::write(&invalid, b"not an image").unwrap();
        let bad_req = request(&invalid, ImageFit::Contain, 8, 8);
        assert!(matches!(
            service.lookup_for(&consumer, &bad_req),
            ImageLookup::Pending
        ));
        let failed = wait_ready(&mut service, &consumer, &bad_req);
        assert!(matches!(failed, ImageLookup::Failed));
        let diagnostics = service.take_diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].contains("invalid.png"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn retained_view_state_keeps_previous_image_until_replacement_is_ready() {
        let dir = temp_dir("retention");
        let path = dir.join("art.png");
        std::fs::write(&path, TEST_PNG).unwrap();
        let mut service = ImageService::new();
        let consumer = ImageConsumer::default();
        let req = request(&path, ImageFit::Contain, 4, 4);
        let ready = wait_ready(&mut service, &consumer, &req);
        let ImageLookup::Ready { key: old_key, .. } = ready else {
            panic!("expected ready image")
        };

        std::fs::write(&path, [TEST_PNG, &[0]].concat()).unwrap();
        service
            .consumers
            .get_mut(&consumer.0.id)
            .unwrap()
            .next_check = Instant::now();
        let pending = service.lookup_for(&consumer, &req);
        assert!(matches!(pending, ImageLookup::Ready { .. }));
        assert_eq!(
            image_display_action(Some(&old_key), Some(&pending)),
            ImageDisplayAction::Keep
        );
        while !service.poll_results() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let ready_new = wait_ready(&mut service, &consumer, &req);
        assert_eq!(
            image_display_action(Some(&old_key), Some(&ready_new)),
            ImageDisplayAction::Apply
        );
        let ImageLookup::Ready { key: new_key, .. } = &ready_new else {
            panic!("expected new image")
        };
        assert_eq!(
            image_display_action(Some(new_key), Some(&ready_new)),
            ImageDisplayAction::Keep
        );
        assert_eq!(
            image_display_action(Some(&old_key), None),
            ImageDisplayAction::Clear
        );

        let missing = ImageService::new();
        drop(missing);
        let failed = ImageLookup::Failed;
        assert_eq!(
            image_display_action(Some(&old_key), Some(&failed)),
            ImageDisplayAction::Keep
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
