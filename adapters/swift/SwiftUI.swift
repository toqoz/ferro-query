#if canImport(SwiftUI)
import SwiftUI

/// The query lifetime follows the enclosing view. Create the model once per
/// identity, e.g. in @State, and mutate its key to reuse the observer.
@available(iOS 17, macOS 14, *)
@MainActor
public struct QueryView<Key: Equatable, Value: Sendable, Content: View>: View {
    private let model: QueryModel<Key, Value>
    private let content: (Value?, Bool) -> Content

    public init(_ model: QueryModel<Key, Value>,
                @ViewBuilder content: @escaping (Value?, Bool) -> Content) {
        self.model = model
        self.content = content
    }

    public var body: some View {
        content(model.value, model.showLoading)
            .task(id: ObjectIdentifier(model)) { await model.run() }
    }
}

/// A seekable list with stable row identities. Scroll offsets remain native.
@available(iOS 18, macOS 15, *)
@MainActor
public struct InfiniteQueryList<Key: Equatable, Row: Sendable, Failure: Sendable,
                                ID: Hashable & Sendable, Content: View>: View {
    private let identity: ObjectIdentifier
    private let run: @MainActor () async -> Void
    private let reportRange: (UInt64, Range<Int>) -> Void
    private let read: () -> (revision: UInt64?, items: [Row], anchorIndex: Int?)
    private let loading: () -> Bool
    private let id: KeyPath<Row, ID>
    private let content: (Row) -> Content
    @State private var top: ID?
    @State private var visibleIDs: [ID] = []

    public init(_ model: QueryModel<Key, PageSlice<Row, Failure>>,
                id: KeyPath<Row, ID>, @ViewBuilder content: @escaping (Row) -> Content) {
        identity = ObjectIdentifier(model)
        run = { await model.run() }
        reportRange = { model.visible(revision: $0, range: $1) }
        read = { (model.value?.revision, model.value?.items ?? [], model.value?.anchorIndex) }
        loading = { model.showLoading }
        self.id = id
        self.content = content
    }

    public init(_ model: ObservedQuery<Key, [Row], Failure>,
                id: KeyPath<Row, ID>, @ViewBuilder content: @escaping (Row) -> Content) {
        identity = ObjectIdentifier(model)
        run = { await model.run() }
        reportRange = { model.visible(revision: $0, range: $1) }
        read = { (model.revision, model.data ?? [], model.window?.anchorIndex) }
        loading = { model.showLoading }
        self.id = id
        self.content = content
    }

    private func report(_ ids: [ID], page: (revision: UInt64?, items: [Row], anchorIndex: Int?)) {
        guard let revision = page.revision, !ids.isEmpty else { return }
        let visible = Set(ids)
        let indices = page.items.indices.filter { visible.contains(page.items[$0][keyPath: id]) }
        guard let first = indices.first, let last = indices.last,
              indices.count == visible.count else { return }
        reportRange(revision, first..<(last + 1))
    }

    public var body: some View {
        let page = read()
        ScrollView {
            LazyVStack {
                ForEach(page.items, id: id) { item in content(item) }
            }
            .scrollTargetLayout()
        }
        .scrollPosition(id: $top, anchor: .top)
        .onScrollTargetVisibilityChange(idType: ID.self, threshold: 0.01) { ids in
            visibleIDs = ids
            report(ids, page: page)
        }
        .onChange(of: page.revision) { _, _ in
            if let top, !page.items.contains(where: { $0[keyPath: id] == top }),
               let index = page.anchorIndex, page.items.indices.contains(index) {
                self.top = page.items[index][keyPath: id]
            }
            report(visibleIDs, page: page)
        }
        .overlay { if loading() { ProgressView() } }
        .task(id: identity) { await run() }
    }
}
#endif
