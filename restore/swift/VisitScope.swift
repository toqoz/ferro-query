import Foundation
import Observation

/// Keep unmounted fields as bytes. Changed values only need encoding when the
/// writer takes a checkpoint, keeping JSON encoding off the typing path.
enum Field: Codable, Sendable {
    case bytes(Data)
    // An edit is immutable. Its identity lets the writer reuse encoded bytes
    // without comparing or re-encoding an arbitrary Codable value.
    final class Edit: Sendable {
        let value: any Codable & Sendable
        init(_ value: any Codable & Sendable) { self.value = value }

        func encode() throws -> Data {
            let encoder = JSONEncoder()
            encoder.outputFormatting = .sortedKeys
            return try encoder.encode(value)
        }
    }

    case edited(Edit)

    init(from decoder: Decoder) throws {
        self = .bytes(try decoder.singleValueContainer().decode(Data.self))
    }

    func encode(to encoder: Encoder) throws {
        let data: Data
        switch self {
        case .bytes(let bytes): data = bytes
        case .edited(let edit): data = try edit.encode()
        }
        var container = encoder.singleValueContainer()
        try container.encode(data)
    }

    func read<Value: Decodable>(_ type: Value.Type) -> Value? {
        switch self {
        case .bytes(let data): try? JSONDecoder().decode(Value.self, from: data)
        case .edited(let edit): edit.value as? Value
        }
    }
}

@MainActor @Observable
private final class Slot {
    var value: Field?
    #if DEBUG
    @ObservationIgnored var type: ObjectIdentifier?
    @ObservationIgnored var typeName: String?
    @ObservationIgnored var warned = Set<ObjectIdentifier>()
    #endif
    init(_ value: Field? = nil) { self.value = value }
}

/// A single visit's opted-in fields. Observers register on individual slots.
@MainActor
public final class VisitScope: Observable {
    private var slots: [String: Slot]
    private var changed: (() -> Void)?
    private var onFirstPendingWrite: (() -> Void)?
    #if DEBUG
    private let diagnostic: (String) -> Void
    #endif
    var snapshot: [String: Field] { slots.compactMapValues(\.value) }

    init(_ saved: [String: Field] = [:], onFirstPendingWrite: (() -> Void)? = nil,
         diagnostic: ((String) -> Void)? = nil) {
        slots = saved.mapValues { Slot($0) }
        self.onFirstPendingWrite = onFirstPendingWrite
        #if DEBUG
        self.diagnostic = diagnostic ?? { print("WhitRestore warning: " + $0) }
        #endif
    }

    /// Register this same scope, even when the session cannot write to disk.
    func attach(onChange: (() -> Void)?) {
        onFirstPendingWrite = nil
        changed = onChange
    }

    /// End persistence without touching fields still displayed by an outgoing view.
    func detach() {
        changed = nil
    }

    private func slot(_ key: String) -> Slot {
        if let slot = slots[key] { return slot }
        let slot = Slot()
        slots[key] = slot
        return slot
    }

    #if DEBUG
    /// Same-key, same-type sharing is intentional. A conflicting type or a
    /// failed decode is suspicious, but must not prevent a usable editor.
    private func diagnose<Value>(key: String, slot: Slot, type: Value.Type, decodeFailed: Bool) {
        let identity = ObjectIdentifier(type)
        let name = String(reflecting: type)
        if let first = slot.type, first != identity {
            if slot.warned.insert(identity).inserted {
                diagnostic("Field '\(key)' uses conflicting types (\(slot.typeName ?? "?") and \(name)).")
            }
        } else {
            slot.type = identity
            slot.typeName = name
            if decodeFailed, slot.warned.insert(identity).inserted {
                diagnostic("Field '\(key)' could not be decoded as \(name); using its initial value.")
            }
        }
    }
    #endif

    public subscript<Value: Codable & Sendable>(_ key: String, default fallback: Value) -> Value {
        get {
            let slot = slot(key)
            let stored = slot.value
            let value = stored?.read(Value.self)
            #if DEBUG
            diagnose(key: key, slot: slot, type: Value.self, decodeFailed: stored != nil && value == nil)
            #endif
            return value ?? fallback
        }
        set {
            if let warn = onFirstPendingWrite {
                onFirstPendingWrite = nil
                warn()
            }
            let slot = slot(key)
            #if DEBUG
            diagnose(key: key, slot: slot, type: Value.self, decodeFailed: false)
            #endif
            slot.value = .edited(Field.Edit(newValue))
            changed?()
        }
    }
}
