//! Parallel loading of the resources a page is about to ask for.
//!
//! The page thread runs scripts and loads stylesheets and images strictly
//! one after another, so on its own it spends most of a page load waiting
//! for one network round trip at a time. After parsing it hands the URLs it
//! can already see to a few helper threads. The loaders then call
//! [`Prefetch::response`] or [`Prefetch::image`] first and fall back to a
//! fetch of their own for everything else, which keeps execution order and
//! results the same as without prefetching.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};

use donnatella_net::FetchResponse;
use donnatella_render::{DecodedImageResource, ImageRequestOptions};

/// Connections per page, close to what other browsers open per host.
const WORKERS: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Response,
    Module,
    Image(ImageRequestOptions),
}

type Key = (Kind, String);

enum Loaded {
    Response(Option<FetchResponse>),
    Image(Option<DecodedImageResource>),
}

enum Slot {
    Queued,
    Loading,
    Done(Loaded),
}

#[derive(Default)]
struct State {
    slots: HashMap<Key, Slot>,
    queue: VecDeque<Key>,
    workers: usize,
    closed: bool,
}

type FetchFn = dyn Fn(&str) -> Option<FetchResponse> + Send + Sync;
type ImageFn = dyn Fn(&str, ImageRequestOptions) -> Option<DecodedImageResource> + Send + Sync;

struct Shared {
    referer: Option<String>,
    fetch: Box<FetchFn>,
    fetch_module: Box<FetchFn>,
    fetch_image: Box<ImageFn>,
    state: Mutex<State>,
    finished: Condvar,
}

/// The page thread's handle. Queued work is dropped along with it.
pub(crate) struct Prefetch(Arc<Shared>);

impl Prefetch {
    pub fn new(
        referer: Option<String>,
        fetch: impl Fn(&str) -> Option<FetchResponse> + Send + Sync + 'static,
        fetch_module: impl Fn(&str) -> Option<FetchResponse> + Send + Sync + 'static,
        fetch_image: impl Fn(&str, ImageRequestOptions) -> Option<DecodedImageResource> + Send + Sync + 'static,
    ) -> Self {
        Prefetch(Arc::new(Shared {
            referer,
            fetch: Box::new(fetch),
            fetch_module: Box::new(fetch_module),
            fetch_image: Box::new(fetch_image),
            state: Mutex::default(),
            finished: Condvar::new(),
        }))
    }

    /// Start loading stylesheets, scripts, fonts or background images.
    pub fn request_responses(&self, urls: impl IntoIterator<Item = String>) {
        self.request(urls.into_iter().map(|url| (Kind::Response, url)));
    }

    /// Speculate with module CORS policy in a separate response slot.
    pub fn request_modules(&self, urls: impl IntoIterator<Item = String>) {
        self.request(urls.into_iter().map(|url| (Kind::Module, url)));
    }

    /// Start loading and decoding images using the selected fetch options.
    pub fn request_image_sources(&self, sources: impl IntoIterator<Item = (String, ImageRequestOptions)>) {
        self.request(sources.into_iter().map(|(url, options)| (Kind::Image(options), url)));
    }

    fn request(&self, requests: impl IntoIterator<Item = Key>) {
        let mut state = self.0.state.lock().unwrap();
        for (kind, url) in requests {
            // Local files and data: URLs gain nothing, and file access is
            // subject to checks that belong to the page's own loaders.
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                continue;
            }
            let key = (kind, url);
            if !state.slots.contains_key(&key) {
                state.slots.insert(key.clone(), Slot::Queued);
                state.queue.push_back(key);
            }
        }
        while state.workers < WORKERS.min(state.queue.len()) {
            state.workers += 1;
            let shared = self.0.clone();
            crate::spawn_worker(move || shared.work());
        }
    }

    /// The prefetched response for `url`, waiting for one that is under way.
    /// `None` means it was not prefetched and the caller has to load it. A
    /// response is handed out once: every loader has its own cache.
    pub fn response(&self, url: &str) -> Option<Option<FetchResponse>> {
        match self.take(Kind::Response, url)? {
            Loaded::Response(response) => Some(response),
            Loaded::Image(_) => None,
        }
    }

    /// Like [`Prefetch::response`], restricted to the module fetch.
    pub fn module(&self, url: &str) -> Option<Option<FetchResponse>> {
        match self.take(Kind::Module, url)? {
            Loaded::Response(response) => Some(response),
            Loaded::Image(_) => None,
        }
    }

    /// Like [`Prefetch::response`], for decoded images.
    pub fn image(&self, url: &str, options: ImageRequestOptions) -> Option<Option<DecodedImageResource>> {
        match self.take(Kind::Image(options), url)? {
            Loaded::Image(image) => Some(image),
            Loaded::Response(_) => None,
        }
    }

    fn take(&self, kind: Kind, url: &str) -> Option<Loaded> {
        let key = (kind, url.to_owned());
        let mut state = self.0.state.lock().unwrap();
        loop {
            match state.slots.get(&key)? {
                Slot::Loading => state = self.0.finished.wait(state).unwrap(),
                Slot::Queued => {
                    // The caller needs it now; do not wait for a free worker.
                    state.queue.retain(|queued| *queued != key);
                    state.slots.remove(&key);
                    return None;
                }
                Slot::Done(_) => {
                    let Some(Slot::Done(loaded)) = state.slots.remove(&key) else { return None };
                    return Some(loaded);
                }
            }
        }
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        // The state is only poisoned if a worker already panicked.
        if let Ok(mut state) = self.0.state.lock() {
            state.closed = true;
            state.queue.clear();
        }
    }
}

/// Clears a slot whose load panicked, so that nobody waits for it forever.
struct Unfinished<'a>(&'a Shared, Option<Key>);

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        let Some(key) = self.1.take() else { return };
        if let Ok(mut state) = self.0.state.lock() {
            state.slots.remove(&key);
            state.workers -= 1;
        }
        self.0.finished.notify_all();
    }
}

impl Shared {
    fn work(&self) {
        donnatella_net::set_thread_referer(self.referer.clone());
        loop {
            let key = {
                let mut state = self.state.lock().unwrap();
                let next = if state.closed { None } else { state.queue.pop_front() };
                let Some(key) = next else {
                    state.workers -= 1;
                    return;
                };
                state.slots.insert(key.clone(), Slot::Loading);
                key
            };
            let mut unfinished = Unfinished(self, Some(key.clone()));
            let loaded = match key.0 {
                Kind::Response => Loaded::Response((self.fetch)(&key.1)),
                Kind::Module => Loaded::Response((self.fetch_module)(&key.1)),
                Kind::Image(options) => Loaded::Image((self.fetch_image)(&key.1, options)),
            };
            unfinished.1 = None;
            self.state.lock().unwrap().slots.insert(key, Slot::Done(loaded));
            self.finished.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn response(url: &str) -> FetchResponse {
        FetchResponse {
            final_url: donnatella_net::Url::parse(url).unwrap(),
            crossed_origin: false,
            status: 200,
            reason: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: Vec::new(),
            body: url.as_bytes().to_vec(),
        }
    }

    #[test]
    fn loads_overlap_and_each_result_is_handed_out_once() {
        static ACTIVE: AtomicUsize = AtomicUsize::new(0);
        static PEAK: AtomicUsize = AtomicUsize::new(0);
        let prefetch = Prefetch::new(None, |url| {
            PEAK.fetch_max(ACTIVE.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(50));
            ACTIVE.fetch_sub(1, Ordering::SeqCst);
            Some(response(url))
        }, |_| None, |_, _| None);
        let urls: Vec<_> = (0..4).map(|n| format!("http://example.test/{n}")).collect();
        prefetch.request_responses(urls.clone());
        // Give the workers time to claim everything; an unclaimed URL is
        // left to the caller by design.
        std::thread::sleep(Duration::from_millis(25));
        for url in &urls {
            let loaded = prefetch.response(url).expect("prefetched").expect("loaded");
            assert_eq!(loaded.body, url.as_bytes());
            assert!(prefetch.response(url).is_none());
        }
        assert!(PEAK.load(Ordering::SeqCst) > 1);
    }

    #[test]
    fn failures_are_reported_and_other_schemes_are_left_alone() {
        let prefetch = Prefetch::new(None, |_| None, |_| None, |_, _| None);
        prefetch.request_responses(["https://example.test/a".into(), "file:///etc/passwd".into()]);
        std::thread::sleep(Duration::from_millis(50));
        assert!(matches!(prefetch.response("https://example.test/a"), Some(None)));
        assert!(prefetch.response("file:///etc/passwd").is_none());
    }

    #[test]
    fn module_responses_remain_separate_from_ordinary_responses() {
        let url = "https://example.test/script.js";
        let prefetch = Prefetch::new(None, |url| Some(response(url)), |url| {
            let mut module = response(url);
            module.status = 206;
            Some(module)
        }, |_, _| None);
        prefetch.request_responses([url.to_owned()]);
        prefetch.request_modules([url.to_owned()]);

        let state = prefetch.0.state.lock().unwrap();
        let (state, _) = prefetch.0.finished.wait_timeout_while(state, Duration::from_secs(1), |state| {
            state.slots.values().any(|slot| !matches!(slot, Slot::Done(_)))
        }).unwrap();
        drop(state);

        assert_eq!(prefetch.response(url).flatten().unwrap().status, 200);
        assert!(prefetch.response(url).is_none());
        assert_eq!(prefetch.module(url).flatten().unwrap().status, 206);
        assert!(prefetch.module(url).is_none());
    }

    #[test]
    fn image_prefetch_does_not_reuse_a_response_from_another_request_mode() {
        let url = "https://example.test/sample.png";
        let anonymous = ImageRequestOptions {
            cors: Some(donnatella_net::CorsMode::Anonymous), responsive: false,
        };
        let responsive = ImageRequestOptions { responsive: true, ..Default::default() };
        let prefetch = Prefetch::new(None, |_| None, |_| None, |url, options| {
            (options == ImageRequestOptions::default()).then(|| {
                DecodedImageResource::from_navigation(
                    donnatella_render::Image::from_rgba(1, 1, vec![255, 0, 0, 255]),
                    donnatella_net::Url::parse(url).unwrap(),
                )
            })
        });
        prefetch.request_image_sources([
            (url.to_owned(), Default::default()),
            (url.to_owned(), anonymous),
            (url.to_owned(), responsive),
        ]);
        let state = prefetch.0.state.lock().unwrap();
        let (state, _) = prefetch.0.finished.wait_timeout_while(state, Duration::from_secs(1), |state| {
            state.slots.values().any(|slot| !matches!(slot, Slot::Done(_)))
        }).unwrap();
        drop(state);

        assert!(matches!(prefetch.image(url, Default::default()), Some(Some(_))));
        assert!(matches!(prefetch.image(url, anonymous), Some(None)));
        assert!(matches!(prefetch.image(url, responsive), Some(None)));
    }

    #[test]
    fn a_panicking_load_does_not_strand_the_page() {
        let prefetch = Prefetch::new(None, |_| panic!("decoder bug"), |_| None, |_, _| None);
        prefetch.request_responses(["https://example.test/a".into()]);
        std::thread::sleep(Duration::from_millis(50));
        assert!(prefetch.response("https://example.test/a").is_none());
    }
}
