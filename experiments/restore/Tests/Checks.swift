import Foundation

@main @MainActor
struct Checks {
    typealias Store = Restoration<Catalog>
    typealias Disk = Archive<Catalog>

    static func reopen(_ file: URL) async throws -> Store {
        let disk = Disk(file: file)
        return Store(archive: disk, restoring: try await disk.load())
    }

    static func main() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        try await roundTrip(root.appendingPathComponent("sheet"), presentation: \.sheet)
        try await roundTrip(root.appendingPathComponent("panel"), presentation: \.panel)
        try await validation(root.appendingPathComponent("validation"))
        try await isolation(root.appendingPathComponent("one"), root.appendingPathComponent("two"))
        try await invalidFiles(root.appendingPathComponent("invalid"))
        print("Restoration checks passed")
    }

    static func roundTrip(_ file: URL, presentation: WritableKeyPath<Catalog, Visit?>) async throws {
        let scene = try await reopen(file)
        let first = Visit(42), second = Visit(42), child = Visit(42)
        scene.navigation.path = [first, second]
        scene.navigation.select(42)
        let split = scene.navigation.selection!
        scene.navigation.select(42)
        precondition(scene.navigation.selection == split)
        scene.navigation.tab = .browse
        scene.fields(for: split.id)["name"] = "split"
        scene.navigation.tab = .catalog
        scene.navigation[keyPath: presentation] = child
        scene.fields(for: first.id)["name"] = "first"
        scene.fields(for: second.id)["name"] = "second"
        for text in ["a", "ab", "abc"] { scene.fields(for: child.id)["name"] = text }
        precondition(scene.status == .pending)
        await scene.flush()
        precondition(scene.status == .saved)

        let restored = try await reopen(file)
        precondition(restored.navigation == scene.navigation)
        precondition(restored.fields(for: first.id)["name"] == "first")
        precondition(restored.fields(for: split.id)["name"] == "split")
        let popup = restored.fields(for: child.id)
        let top = restored.fields(for: second.id)
        precondition(popup["name"] == "abc" && top["name"] == "second")

        restored.navigation[keyPath: presentation] = nil
        restored.navigation.path.removeLast()
        restored.navigation.tab = .browse
        await restored.flush()
        popup["name"] = "late dismissal callback"
        top["name"] = "late pop callback"
        precondition(restored.status == .saved)
        let disk = try await Disk(file: file).load()
        precondition(Set(disk.fields.keys) == [first.id, split.id])
        let resumed = try await reopen(file)
        precondition(resumed.navigation.tab == .browse && resumed.navigation.path == [first])
        precondition(resumed.fields(for: first.id)["name"] == "first")
        let fresh = Visit(42)
        resumed.navigation.path.append(fresh)
        precondition(resumed.fields(for: fresh.id)["name"].isEmpty)
        await resumed.flush()
    }

    static func validation(_ file: URL) async throws {
        let parent = Visit(1), deleted = Visit(2), descendant = Visit(3)
        let catalog = Catalog(path: [parent, deleted, descendant], sheet: Visit(3), selection: Visit(3))
        let scene = Store(archive: Disk(file: file), restoring: Checkpoint(navigation: catalog))
        scene.fields(for: descendant.id)["name"] = "unsaved"
        scene.navigation.validate(against: nil)
        precondition(scene.navigation == catalog)
        scene.navigation.validate(against: [1, 3])
        await scene.flush()
        let saved = try await Disk(file: file).load()
        precondition(saved.navigation.path == [parent] && saved.navigation.sheet == nil)
        precondition(saved.navigation.selection == catalog.selection)
        precondition(Set(saved.fields.keys) == [parent.id, catalog.selection!.id])
    }

    static func isolation(_ first: URL, _ second: URL) async throws {
        let a = Disk(file: first), b = Disk(file: second)
        let old = Checkpoint(navigation: Catalog(path: [Visit(42)]))
        try await a.save(Checkpoint(), revision: 2)
        try await b.save(old, revision: 1)
        try await a.save(old, revision: 1)
        let clean = try await reopen(first), other = try await reopen(second)
        precondition(clean.navigation.path.isEmpty && other.navigation == old.navigation)
    }

    static func invalidFiles(_ file: URL) async throws {
        let future = try JSONEncoder().encode(Checkpoint<Catalog>(version: 99))
        for bytes in [Data("invalid".utf8), future] {
            try bytes.write(to: file)
            do {
                _ = try await reopen(file)
                preconditionFailure("Invalid checkpoint accepted")
            } catch is DecodingError {
            } catch CocoaError.fileReadCorruptFile {}
            let untouched = try Data(contentsOf: file)
            precondition(untouched == bytes)
        }
    }
}
