use super::*;

#[test]
fn preparing_a_large_snapshot_preserves_active_documents_until_eviction() {
    let mut cache = SourceCache::default();
    let cancel = CancellationToken::default();
    let active: Vec<_> = (0..MIN_DOCUMENT_CAPACITY + 1)
        .map(|_| Arc::new(SourceFile::new("active.kgr", "")))
        .collect();
    let history: Vec<_> = (0..SNAPSHOT_HEADROOM)
        .map(|_| Arc::new(SourceFile::new("history.kgr", "")))
        .collect();
    for source in active.iter().chain(&history) {
        cache
            .document(source, ParseLimits::default(), &cancel)
            .unwrap();
    }
    cache.finish_prepare(active.len());
    assert_eq!(cache.stats.evictions, 0);

    // Many revisions of one ID must not displace another active file.
    let prior = Arc::downgrade(&active[0]);
    let mut active = active;
    for _ in 0..SNAPSHOT_HEADROOM {
        active[0] = Arc::new((*active[0]).clone());
        cache
            .document(&active[0], ParseLimits::default(), &cancel)
            .unwrap();
        cache.finish_prepare(active.len());
    }
    assert!(prior.upgrade().is_none());
    assert_eq!(cache.stats.evictions, 0);
    let misses = active.len() + history.len() + SNAPSHOT_HEADROOM;
    assert_eq!(cache.stats.misses, misses);

    let edited = Arc::new(SourceFile::new("active.kgr", "// new revision"));
    for source in [&edited].into_iter().chain(&active[..active.len() - 1]) {
        cache
            .document(source, ParseLimits::default(), &cancel)
            .unwrap();
    }
    cache.finish_prepare(active.len());
    assert_eq!(cache.stats.hits, active.len() - 1);
    assert_eq!(cache.stats.misses, misses + 1);
    assert_eq!(cache.stats.evictions, 1);

    cache
        .document(&history[0], ParseLimits::default(), &cancel)
        .unwrap();
    assert_eq!(cache.stats.hits, active.len());
    cache
        .document(active.last().unwrap(), ParseLimits::default(), &cancel)
        .unwrap();
    assert_eq!(cache.stats.misses, misses + 2);
}

#[test]
fn transferred_syntax_requires_matching_bytes_limits_and_exclusive_ownership() {
    let cancel = CancellationToken::default();
    let old = SourceFile::new("old", "fn read() {}");
    let current = SourceFile::new("current", old.text());
    let options = ParseOptions::default();
    let parsed = parse(&old, options, &cancel).unwrap();
    let mut stricter = options;
    stricter.limits.max_nesting = 1;
    assert!(parsed.clone().into_source(&current, options).is_none());
    assert!(
        parse(&old, options, &cancel)
            .unwrap()
            .into_source(&current, stricter)
            .is_none()
    );
    let moved = parsed.into_source(&current, options).unwrap();
    assert_eq!(moved.source().id(), current.id());
    let changed = SourceFile::new("current", "fn edit() {}");
    assert!(moved.into_source(&changed, options).is_none());
    let bad = SourceFile::new("bad", "fn {");
    let recovery = parse(&bad, options, &cancel).unwrap();
    assert!(!recovery.diagnostics().is_empty());
    assert!(recovery.into_source(&bad, options).is_none());
}
