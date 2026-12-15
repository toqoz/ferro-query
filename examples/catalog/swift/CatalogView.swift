#if canImport(SwiftUI)
import SwiftUI

@available(iOS 18, macOS 15, *)
@MainActor
struct CatalogView: View {
    @State private var search: QueryModel<String, ViewState>
    @State private var feed: QueryModel<VoidKey, FeedState>

    init(searches: SearchStore, feeds: FeedStore) {
        let driver = QueryDriver(runOne: { feeds.runOne() }, wakeAfterMs: { feeds.wakeAfterMs() },
                                 takeChanged: { feeds.takeChanged() })
        _search = State(initialValue: searchModel(searches, driver: searches.makeDriver(), prefix: ""))
        _feed = State(initialValue: feedModel(feeds, driver: driver, count: 10_000))
    }

    var body: some View {
        @Bindable var input = search
        VStack {
            TextField("Search languages", text: $input.key)
            QueryView(search) { result, loading in
                if loading { ProgressView() }
                if result?.error != nil { Text("Search failed") }
                ForEach(result?.items ?? [], id: \.self) { Text($0) }
            }
            InfiniteQueryList(feed, id: \.self) { Text("Row \($0)") }
        }
    }
}
#endif
