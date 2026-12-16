#if canImport(SwiftUI)
import SwiftUI

extension View {
    /// Install this visit's storage for the form and its descendants.
    @MainActor public func restorationScope<Navigation>(
        _ id: RestorationID, in session: Restoration<Navigation>
    ) -> some View {
        ScopedContent(self, scope: session.scope(for: id))
            .id(ScopeIdentity(session: ObjectIdentifier(session), visit: id))
    }
}

private struct ScopeIdentity: Hashable {
    let session: ObjectIdentifier
    let visit: RestorationID
}

/// The visit leaves the checkpoint immediately on dismissal. Keep its original
/// scope alive for as long as SwiftUI is still rendering the departing form.
private struct ScopedContent<Content: View>: View {
    let content: Content
    @State private var scope: RestorationScope

    init(_ content: Content, scope: RestorationScope) {
        self.content = content
        _scope = State(initialValue: scope)
    }

    var body: some View {
        content.environment(scope)
    }
}

/// A field persisted in the nearest restoration scope. Use one stable key per
/// field and an inexpensive initial value for a fresh visit.
@propertyWrapper @MainActor
public struct RestorableState<Value: Codable & Sendable>: DynamicProperty {
    @Environment(RestorationScope.self) private var scope
    private let initial: Value
    private let key: String

    public init(wrappedValue: Value, _ key: String) {
        self.initial = wrappedValue
        self.key = key
    }

    public var wrappedValue: Value {
        get { scope[key, default: initial] }
        nonmutating set { scope[key, default: initial] = newValue }
    }

    public var projectedValue: Binding<Value> {
        Binding(get: { wrappedValue }, set: { wrappedValue = $0 })
    }
}
#endif
