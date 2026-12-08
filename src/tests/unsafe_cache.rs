//! Tests for [ResolveOptions::unsafe_cache].

use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use crate::{
    FileMetadata, FileSystem, FileSystemOs, Resolution, ResolveContext, ResolveError,
    ResolveOptions, Resolver, ResolverGeneric, cache::Importer,
};

fn options() -> ResolveOptions {
    ResolveOptions {
        extensions: vec![".ts".into(), ".js".into()],
        unsafe_cache: true,
        ..ResolveOptions::default()
    }
}

fn stored_results(resolver: &Resolver) -> usize {
    resolver.results.as_ref().unwrap().len()
}

#[test]
fn same_resolution_as_without_cache() {
    let f = super::fixture();
    let requests = [
        (f.join("extensions"), "./foo"),
        (f.join("extensions"), "./dir"),
        (f.join("extensions"), "."),
        (f.join("extensions"), "module/"),
        (f.clone(), "./main1.js#fragment?query"),
        (f.clone(), "m1/a.js?query#fragment"),
        (f.join("exports-field"), "exports-field/dist/main.js?foo"),
        (f.join("browser-module"), "./lib/replaced"),
    ];
    let uncached = Resolver::new(ResolveOptions { unsafe_cache: false, ..options() });
    let cached = Resolver::new(options());
    for (path, request) in &requests {
        let expected = uncached.resolve(path, request);
        for _ in 0..2 {
            let resolution = cached.resolve(path, request);
            assert_eq!(resolution, expected, "{} {request}", path.display());
            let (resolution, expected) = (resolution.unwrap(), expected.as_ref().unwrap());
            assert_eq!(
                resolution.package_json().map(|p| p.path()),
                expected.package_json().map(|p| p.path())
            );
            assert_eq!(resolution.module_type(), expected.module_type());
        }
    }
    assert_eq!(stored_results(&cached), requests.len());
}

#[test]
fn hit_returns_stored_resolution() {
    let f = super::fixture().join("extensions");
    let resolver = Resolver::new(options());
    // A result that resolving `./foo` would not give: only a lookup returns it.
    let stored = Resolution {
        path: f.join("foo.js"),
        query: None,
        fragment: None,
        package_json: None,
        module_type: None,
    };
    resolver.results.as_ref().unwrap().insert(
        resolver.cache.generation(),
        Importer::Directory,
        &f,
        "./foo",
        &stored,
    );
    assert_eq!(resolver.resolve(&f, "./foo"), Ok(stored));
    // The same request from a file is a different request.
    assert_eq!(
        resolver.resolve_file(f.join("dir"), "./foo").map(Resolution::into_path_buf),
        Ok(f.join("foo.ts"))
    );
}

#[test]
fn errors_are_not_stored() {
    let f = super::fixture().join("extensions");
    let resolver = Resolver::new(options());
    for _ in 0..2 {
        assert_eq!(
            resolver.resolve(&f, "./missing"),
            Err(ResolveError::NotFound("./missing".into()))
        );
    }
    assert_eq!(stored_results(&resolver), 0);
}

#[test]
fn resolve_and_resolve_file_are_kept_apart() {
    let f = super::fixture().join("extensions");
    let dir = f.join("dir");
    let resolver = Resolver::new(options());
    for _ in 0..2 {
        // `resolve` takes `dir` as the directory, `resolve_file` as a file in `f`.
        assert_eq!(
            resolver.resolve(&dir, "./index").map(Resolution::into_path_buf),
            Ok(dir.join("index.ts"))
        );
        assert_eq!(
            resolver.resolve_file(&dir, "./index").map(Resolution::into_path_buf),
            Ok(f.join("index.ts"))
        );
    }
}

#[test]
fn clone_with_other_options_keeps_its_own_results() {
    let f = super::fixture().join("extensions");
    let resolver = Resolver::new(options());
    let clone = resolver.clone_with_options(ResolveOptions {
        extensions: vec![".js".into(), ".ts".into()],
        ..options()
    });
    for _ in 0..2 {
        assert_eq!(
            resolver.resolve(&f, "./foo").map(Resolution::into_path_buf),
            Ok(f.join("foo.ts"))
        );
        assert_eq!(clone.resolve(&f, "./foo").map(Resolution::into_path_buf), Ok(f.join("foo.js")));
    }
}

#[test]
fn clear_cache_drops_results() {
    let f = super::fixture().join("extensions");
    let resolver = Resolver::new(options());
    resolver.resolve(&f, "./foo").unwrap();
    assert_eq!(stored_results(&resolver), 1);
    resolver.clear_cache();
    assert_eq!(stored_results(&resolver), 0);
    assert_eq!(resolver.resolve(&f, "./foo").map(Resolution::into_path_buf), Ok(f.join("foo.ts")));
}

#[test]
fn clear_cache_of_a_clone_sharing_the_cache_drops_results() {
    let f = super::fixture().join("extensions");
    let resolver = Resolver::new(options());
    let clone = resolver.clone_with_options(options());
    let stored = Resolution {
        path: f.join("foo.js"),
        query: None,
        fragment: None,
        package_json: None,
        module_type: None,
    };
    resolver.results.as_ref().unwrap().insert(
        resolver.cache.generation(),
        Importer::Directory,
        &f,
        "./foo",
        &stored,
    );
    clone.clear_cache();
    // The file system cache the result came from is gone, so the result is not used.
    assert_eq!(resolver.resolve(&f, "./foo").map(Resolution::into_path_buf), Ok(f.join("foo.ts")));
}

#[test]
fn resolve_with_context_still_reports_dependencies() {
    let f = super::fixture().join("extensions");
    let resolver = Resolver::new(options());
    resolver.resolve(&f, "./foo").unwrap();
    let mut context = ResolveContext::default();
    let resolution = resolver.resolve_with_context(&f, "./foo", None, &mut context);
    assert_eq!(resolution.map(Resolution::into_path_buf), Ok(f.join("foo.ts")));
    assert!(context.file_dependencies.contains(&f.join("foo.ts")));
}

/// [FileSystemOs] that hides `foo.ts` until `reveal_foo_ts` is set, and holds the first metadata
/// lookup of `foo.js` until the test lets it go.
struct GatedFs {
    os: FileSystemOs,
    reveal_foo_ts: Arc<AtomicBool>,
    /// The lookup of `foo.js` sends on the first channel, then waits on the second.
    gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl GatedFs {
    fn os() -> FileSystemOs {
        cfg_select! {
            feature = "yarn_pnp" => FileSystemOs::new(false),
            _ => FileSystemOs::new(),
        }
    }

    fn check(&self, path: &Path) -> io::Result<()> {
        if path.file_name() == Some(OsStr::new("foo.ts"))
            && !self.reveal_foo_ts.load(Ordering::SeqCst)
        {
            return Err(io::ErrorKind::NotFound.into());
        }
        if path.file_name() == Some(OsStr::new("foo.js")) {
            let gate = self.gate.lock().unwrap().take();
            if let Some((started, release)) = gate {
                started.send(()).unwrap();
                // Ends early when the test drops the sender.
                let _ = release.recv();
            }
        }
        Ok(())
    }
}

impl FileSystem for GatedFs {
    #[cfg(not(feature = "yarn_pnp"))]
    fn new() -> Self {
        Self { os: Self::os(), reveal_foo_ts: Arc::default(), gate: Mutex::default() }
    }

    #[cfg(feature = "yarn_pnp")]
    fn new(_yarn_pnp: bool) -> Self {
        Self { os: Self::os(), reveal_foo_ts: Arc::default(), gate: Mutex::default() }
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.check(path)?;
        self.os.read(path)
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        self.check(path)?;
        self.os.read_to_string(path)
    }

    fn metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.check(path)?;
        self.os.metadata(path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.check(path)?;
        self.os.symlink_metadata(path)
    }

    fn read_link(&self, path: &Path) -> Result<PathBuf, ResolveError> {
        self.os.read_link(path)
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.check(path)?;
        self.os.canonicalize(path)
    }
}

/// `clear_cache` during a resolve may make that resolve return an old result, but later
/// requests must not get it.
#[test]
#[cfg_attr(target_os = "wasi", ignore)]
fn clear_cache_during_resolve_does_not_keep_its_result() {
    let f = super::fixture().join("extensions");
    let reveal_foo_ts = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let fs = GatedFs {
        os: GatedFs::os(),
        reveal_foo_ts: Arc::clone(&reveal_foo_ts),
        gate: Mutex::new(Some((started_tx, release_rx))),
    };
    let resolver = ResolverGeneric::new_with_file_system(fs, options());
    thread::scope(|s| {
        // Dropped if an assertion fails, so the held lookup returns.
        let release = release_tx;
        // `foo.ts` is hidden, so this resolve finds `foo.js` and stops at its lookup.
        let in_flight = s.spawn(|| resolver.resolve(&f, "./foo"));
        started_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        reveal_foo_ts.store(true, Ordering::SeqCst);
        resolver.clear_cache();
        // Another request uses the resolver after the clear.
        assert_eq!(
            resolver.resolve(&f, "./index").map(Resolution::into_path_buf),
            Ok(f.join("index.ts"))
        );
        release.send(()).unwrap();
        // The running resolve still sees the files from before the clear.
        assert_eq!(in_flight.join().unwrap().map(Resolution::into_path_buf), Ok(f.join("foo.js")));
    });
    assert_eq!(resolver.resolve(&f, "./foo").map(Resolution::into_path_buf), Ok(f.join("foo.ts")));
}
