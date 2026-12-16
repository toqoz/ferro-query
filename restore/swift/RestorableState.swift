#if canImport(SwiftUI)
import SwiftUI

extension View {
    /// Install this visit's storage for the form and its descendants.
    @MainActor public func restorationScope<Navigation>(
        _ id: RestorationID, in session: Restoration<Navigation>
    ) -> some View {
        environment(session.scope(for: id)).id(id)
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
