//! Tests for [ResolveOptions::unsafe_cache].

use crate::{Resolution, ResolveContext, ResolveError, ResolveOptions, Resolver, cache::Importer};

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
    resolver.results.as_ref().unwrap().insert(Importer::Directory, &f, "./foo", &stored);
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
    resolver.results.as_ref().unwrap().insert(Importer::Directory, &f, "./foo", &stored);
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
