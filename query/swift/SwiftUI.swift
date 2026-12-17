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
    @State private var position = ScrollPosition(idType: ID.self)
    @State private var tracking = RowTracking<ID>()
    @State private var pending: ID?
    @State private var interacting = false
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
            LazyVStack(spacing: 0) {
                ForEach(page.items, id: id) { item in
                    let key = item[keyPath: id]
                    let space = identity
                    let revision = page.revision
                    let restoring = pending == key
                    content(item)
                        .onGeometryChange(for: RowGeometry.self) { proxy in
                            let frame = proxy.frame(in: .scrollView)
                            if !restoring && (frame.minY > 0 || frame.maxY <= 0) {
                                return RowGeometry(revision: revision, y: 1, bottom: 1, contentY: 0)
                            }
                            return RowGeometry(revision: revision, y: frame.minY, bottom: frame.maxY,
                                               contentY: proxy.frame(in: .named(space)).minY)
                        } action: { geometry in
                            guard geometry.revision == tracking.revision else { return }
                            if pending == key {
                                pending = nil
                                if !interacting && abs(geometry.y - tracking.offset) > 0.5 {
                                    position.scrollTo(y: max(0, geometry.contentY - tracking.offset))
                                }
                            } else if pending == nil && geometry.y <= 0 && geometry.bottom > 0 {
                                tracking.first = key
                                tracking.offset = geometry.y
                            }
                        }
                }
            }
            .coordinateSpace(name: identity)
            .scrollTargetLayout()
        }
        .scrollPosition($position, anchor: .top)
        .onScrollPhaseChange { _, phase in
            interacting = phase != .idle && phase != .animating
            if interacting { pending = nil }
        }
        .onScrollTargetVisibilityChange(idType: ID.self, threshold: 0.01) { ids in
            visibleIDs = ids
            report(ids, page: page)
        }
        .onChange(of: page.revision, initial: true) { old, revision in
            tracking.revision = revision
            pending = nil
            if revision == nil {
                position.scrollTo(edge: .top)
                tracking.first = nil
                tracking.offset = 0
            } else if !interacting, let index = page.anchorIndex, page.items.indices.contains(index) {
                let fallback = page.items[index][keyPath: id]
                let retained = tracking.first.flatMap { first in
                    page.items.contains { $0[keyPath: id] == first } ? first : nil
                }
                if (old == nil && index > 0) || (old != nil && tracking.first != nil) {
                    let target = retained ?? fallback
                    tracking.first = target
                    pending = target
                    position.scrollTo(id: target, anchor: .top)
                }
            }
            report(visibleIDs, page: page)
        }
        .overlay { if loading() { ProgressView() } }
        .task(id: identity) { await run() }
    }
}
private struct RowGeometry: Equatable, Sendable {
    let revision: UInt64?
    let y: CGFloat
    let bottom: CGFloat
    let contentY: CGFloat
}

// Updating the saved offset must not invalidate the view on every pixel.
private final class RowTracking<ID> {
    var revision: UInt64?
    var first: ID?
    var offset: CGFloat = 0
}
#endif
