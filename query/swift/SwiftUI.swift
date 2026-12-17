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
    private let run: @MainActor (QueryPosition?) async -> Void
    private let reportRange: (UInt64, Range<Int>) -> Void
    private let read: () -> ListPage<Row>
    private let capture: (UInt64, Int) -> String?
    private let filter: () -> Key
    private let checkpoint: Binding<QueryPosition?>?
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.scenePhase) private var scenePhase
    private let loading: () -> Bool
    private let id: KeyPath<Row, ID>
    private let content: (Row) -> Content
    @State private var position = ScrollPosition(idType: ID.self)
    @State private var tracking = RowTracking<ID>()
    @State private var pending: ID?
    @State private var interacting = false
    @State private var idle = true
    @State private var visibleIDs: [ID] = []
    // Row heights depend on the width (rotation, Split View, Stage Manager).
    @State private var width = 0

    public init(_ model: QueryModel<Key, PageSlice<Row, Failure>>,
                id: KeyPath<Row, ID>, @ViewBuilder content: @escaping (Row) -> Content) {
        identity = ObjectIdentifier(model)
        run = { _ in await model.run() }
        reportRange = { model.visible(revision: $0, range: $1) }
        read = { ListPage(revision: model.value?.revision, items: model.value?.items ?? [],
                          anchorIndex: model.value?.anchorIndex, hasBefore: model.value?.hasBefore ?? false) }
        capture = { _, _ in nil }
        filter = { model.key }
        checkpoint = nil
        loading = { model.showLoading }
        self.id = id
        self.content = content
    }

    public init(_ model: ObservedQuery<Key, [Row], Failure>,
                id: KeyPath<Row, ID>, restoring checkpoint: Binding<QueryPosition?>? = nil,
                @ViewBuilder content: @escaping (Row) -> Content) {
        identity = ObjectIdentifier(model)
        run = { await model.run(restoring: $0) }
        reportRange = { model.visible(revision: $0, range: $1) }
        read = { ListPage(revision: model.revision, items: model.data ?? [],
                          anchorIndex: model.window?.anchorIndex, anchorExact: model.window?.anchorExact ?? false,
                          hasBefore: model.window?.hasBefore ?? false, session: model.window?.session, initial: model.window?.initialPosition,
                          previous: model.isPreviousData || model.isPlaceholderData,
                          loading: model.isFetching) }
        capture = { model.positionAt(revision: $0, index: $1) }
        filter = { model.key }
        self.checkpoint = checkpoint
        loading = { model.showLoading }
        self.id = id
        self.content = content
    }

    private func report(_ ids: [ID], page: ListPage<Row>) {
        guard let revision = page.revision, !ids.isEmpty, pending == nil,
              tracking.initialSession == page.session else { return }
        let visible = Set(ids)
        let indices = page.items.indices.filter { visible.contains(page.items[$0][keyPath: id]) }
        guard let first = indices.first, let last = indices.last,
              indices.count == visible.count else { return }
        tracking.reportedPage = page.identity
        reportRange(revision, first..<(last + 1))
    }

    private var layout: String { "\(typeSize)/\(width)" }

    private func savePosition(_ page: ListPage<Row>) {
        guard let checkpoint, tracking.userMoved, pending == nil,
              !page.previous, !page.loading, tracking.page == page.identity,
              let revision = page.revision, let first = tracking.observedFirst,
              visibleIDs.contains(first),
              let index = page.items.firstIndex(where: { $0[keyPath: id] == first }),
              let token = capture(revision, index) else { return }
        let saved = QueryPosition(token: token, offset: Double(max(0, -tracking.observedOffset)), layout: layout)
        if saved != checkpoint.wrappedValue { checkpoint.wrappedValue = saved }
        tracking.userMoved = false
    }

    public var body: some View {
        let page = read()
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(page.items, id: id) { item in
                    let key = item[keyPath: id]
                    let space = identity
                    let revision = page.identity
                    let restoring = pending == key
                    let atHead = !page.hasBefore && page.items.first.map { $0[keyPath: id] } == key
                    content(item)
                        .onGeometryChange(for: RowGeometry.self) { proxy in
                            let frame = proxy.frame(in: .scrollView)
                            if !restoring && ((!atHead && frame.minY > 0) || frame.maxY <= 0) {
                                return RowGeometry(revision: revision, y: 1, bottom: 1, contentY: 0)
                            }
                            return RowGeometry(revision: revision, y: frame.minY, bottom: frame.maxY,
                                               contentY: proxy.frame(in: .named(space)).minY)
                        } action: { geometry in
                            guard geometry.revision == tracking.page else { return }
                            if pending == key {
                                // Apply the clipped-row offset only to an exact match,
                                // and clamp it to the current row height.
                                tracking.offset = max(tracking.offset, -max(0, geometry.bottom - geometry.y - 1))
                                pending = nil
                                if !interacting && abs(geometry.y - tracking.offset) > 0.5 {
                                    position.scrollTo(y: max(0, geometry.contentY - tracking.offset))
                                }
                            } else if pending == nil && (geometry.y <= 0 || atHead) && geometry.bottom > 0 && geometry.bottom > geometry.y {
                                tracking.first = key
                                tracking.offset = geometry.y
                                tracking.observedFirst = key
                                tracking.observedOffset = geometry.y
                                if tracking.reportedPage != page.identity, visibleIDs.contains(key) {
                                    report(visibleIDs, page: page)
                                }
                                if idle { savePosition(read()) }
                            } else if tracking.observedFirst == key {
                                tracking.observedFirst = nil
                            }
                        }
                }
            }
            .coordinateSpace(name: identity)
            .scrollTargetLayout()
        }
        .scrollPosition($position, anchor: .top)
        .onGeometryChange(for: Int.self) { Int($0.size.width.rounded()) } action: { width = $0 }
        .onScrollPhaseChange { _, phase in
            idle = phase == .idle
            interacting = phase != .idle && phase != .animating
            if interacting {
                pending = nil
                if phase != .tracking { tracking.userMoved = true }
            } else if phase == .idle {
                savePosition(read())
            }
        }
        .onScrollTargetVisibilityChange(idType: ID.self, threshold: 0.01) { ids in
            visibleIDs = ids
            report(ids, page: page)
            if idle { savePosition(page) }
        }
        .onChange(of: page.identity, initial: true) { old, identity in
            tracking.page = identity
            tracking.observedFirst = nil
            pending = nil
            if page.previous { report(visibleIDs, page: page); return }
            let initial = page.session != nil && tracking.initialSession != page.session
            tracking.initialSession = page.session
            if page.revision == nil {
                position.scrollTo(edge: .top)
                tracking.first = nil
                tracking.offset = 0
            } else if !interacting, let index = page.anchorIndex, page.items.indices.contains(index) {
                let fallback = page.items[index][keyPath: id]
                let retained = tracking.first.flatMap { first in
                    page.items.contains { $0[keyPath: id] == first } ? first : nil
                }
                if initial, let saved = page.initial {
                    tracking.userMoved = false
                    tracking.offset = -CGFloat(saved.offset(in: layout, exact: page.anchorExact))
                    tracking.first = fallback
                    pending = fallback
                    position.scrollTo(id: fallback, anchor: .top)
                } else if (old.revision == nil && index > 0) || (old.revision != nil && tracking.first != nil) {
                    let target = retained ?? fallback
                    if retained == nil { tracking.offset = 0 }
                    tracking.first = target
                    pending = target
                    position.scrollTo(id: target, anchor: .top)
                }
            }
            report(visibleIDs, page: page)
        }
        .onChange(of: filter()) { _, _ in tracking.userMoved = false }
        .onChange(of: page.loading) { _, value in
            if !value && idle { savePosition(read()) }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase != .active { savePosition(read()) }
        }
        .overlay { if loading() { ProgressView() } }
        .task(id: identity) { await run(checkpoint?.wrappedValue) }
    }
}
private struct PageIdentity: Equatable, Sendable {
    let revision: UInt64?
    let session: UInt64?
    let previous: Bool
}
private struct ListPage<Row> {
    let revision: UInt64?
    let items: [Row]
    let anchorIndex: Int?
    var anchorExact = false
    var hasBefore = false
    var session: UInt64? = nil
    var initial: QueryPosition? = nil
    var previous = false
    var loading = false
    var identity: PageIdentity { PageIdentity(revision: revision, session: session, previous: previous) }
}
private struct RowGeometry: Equatable, Sendable {
    let revision: PageIdentity
    let y: CGFloat
    let bottom: CGFloat
    let contentY: CGFloat
}

// Updating the saved offset must not invalidate the view on every pixel.
private final class RowTracking<ID> {
    var page: PageIdentity?
    var reportedPage: PageIdentity?
    var initialSession: UInt64?
    var userMoved = false
    var observedFirst: ID?
    var observedOffset: CGFloat = 0
    var first: ID?
    var offset: CGFloat = 0
}
#endif
