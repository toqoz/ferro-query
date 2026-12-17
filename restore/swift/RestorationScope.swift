import Foundation
import Observation

/// Keep unmounted fields as bytes. Changed values only need encoding when the
/// writer takes a checkpoint, keeping JSON encoding off the typing path.
enum Field: Codable, Sendable {
    case bytes(Data)
    case edited(any Codable & Sendable)

    init(from decoder: Decoder) throws {
        self = .bytes(try decoder.singleValueContainer().decode(Data.self))
    }

    func encode(to encoder: Encoder) throws {
        let data: Data
        switch self {
        case .bytes(let bytes): data = bytes
        case .edited(let value): data = try JSONEncoder().encode(value)
        }
        var container = encoder.singleValueContainer()
        try container.encode(data)
    }

    func read<Value: Decodable>(_ type: Value.Type) -> Value? {
        switch self {
        case .bytes(let data): try? JSONDecoder().decode(Value.self, from: data)
        case .edited(let value): value as? Value
        }
    }
}

@MainActor @Observable
private final class Slot {
    var value: Field?
    init(_ value: Field? = nil) { self.value = value }
}

/// A single visit's opted-in fields. Observers register on individual slots.
@MainActor
public final class RestorationScope: Observable {
    private var slots: [String: Slot]
    private var changed: (() -> Void)?
    private var onFirstPendingWrite: (() -> Void)?
    var snapshot: [String: Field] { slots.compactMapValues(\.value) }

    init(_ saved: [String: Field] = [:], onFirstPendingWrite: (() -> Void)? = nil) {
        slots = saved.mapValues { Slot($0) }
        self.onFirstPendingWrite = onFirstPendingWrite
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

    public subscript<Value: Codable & Sendable>(_ key: String, default fallback: Value) -> Value {
        get { slot(key).value?.read(Value.self) ?? fallback }
        set {
            if let warn = onFirstPendingWrite {
                onFirstPendingWrite = nil
                warn()
            }
            slot(key).value = .edited(newValue)
            changed?()
        }
    }
}
