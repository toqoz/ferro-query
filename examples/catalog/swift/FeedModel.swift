typealias FeedState = PageSlice<UInt32, FeedPageError>

@MainActor
func feedModel(_ store: FeedStore, driver: QueryDriver, count: UInt32) -> QueryModel<VoidKey, FeedState> {
    QueryModel(key: VoidKey.single, loading: { $0.loading }) { _ in
        let feed = store.observe(filter: count)
        let subscription: Subscription<FeedState> = driver.observe(token: feed.token(), read: { last in
            guard let snapshot = feed.snapshot(applied: last?.revision) else { return nil }
            let cached = last?.revision == snapshot.revision ? last : nil
            let rows = snapshot.updated
            return FeedState(
                revision: snapshot.revision, items: rows?.items ?? cached?.items ?? [],
                loading: snapshot.loading, error: snapshot.error,
                anchorIndex: rows.map { $0.anchorIndex.map(Int.init) } ?? cached?.anchorIndex,
                hasBefore: rows?.hasBefore ?? cached?.hasBefore ?? false,
                hasAfter: rows?.hasAfter ?? cached?.hasAfter ?? false
            )
        }, release: { feed.unsubscribe() })
        return QuerySession(subscription: subscription, setKey: { _ in }, visible: { revision, range in
            if feed.visible(revision: revision, start: UInt32(range.lowerBound), end: UInt32(range.upperBound)) {
                driver.wake()
            }
        })
    }
}

enum VoidKey { case single }
