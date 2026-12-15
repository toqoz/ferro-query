#if canImport(SwiftUI)
import SwiftUI

@available(iOS 18, macOS 15, *)
@MainActor
struct CatalogView: View {
    @State private var search: SearchModel
    @State private var feed: FeedModel

    init(searches: SearchQueries, feeds: FeedQueries) {
        _search = State(initialValue: searches.observed("", debounceMs: 30, keepPrevious: true))
        _feed = State(initialValue: feeds.observed(10_000))
    }

    var body: some View {
        @Bindable var input = search
        VStack {
            TextField("Search languages", text: $input.key)
            SearchStatus(model: search)
            ForEach(search.data ?? [], id: \.self) { Text($0) }
            InfiniteQueryList(feed, id: \.self) { Text("Row \($0)") }
        }
        .task(id: ObjectIdentifier(search)) { await search.run() }
    }
}

@available(iOS 17, macOS 14, *)
private struct SearchStatus: View {
    let model: SearchModel

    var body: some View {
        if model.showLoading { ProgressView() }
        if model.error != nil { Text("Search failed") }
    }
}
#endif
