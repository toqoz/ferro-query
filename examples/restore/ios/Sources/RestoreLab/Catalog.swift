import WhitRestore

/// Identity belongs to the presentation, even for two visits to the same product.
struct Visit: Identifiable, Hashable, Codable, Sendable {
    let id: RestorationID
    let product: Int

    init(_ product: Int) {
        self.id = RestorationID()
        self.product = product
    }
}

struct Catalog: Codable, Equatable, Sendable {
    enum Tab: String, Codable { case catalog, browse }

    var tab = Tab.catalog
    var path: [Visit] = []
    var sheet: Visit?
    var panel: Visit?
    var selection: Visit?
    // A new post has no server ID. Each press of New post creates a visit.
    var post: RestorationID?

    mutating func select(_ product: Int?) {
        if selection?.product != product { selection = product.map(Visit.init) }
    }

    /// nil means the product source is still loading. Only an authoritative
    /// result can invalidate a route. Never use a partially loaded page here.
    mutating func validate(against available: Set<Int>?) {
        guard let available else { return }
        if let index = path.firstIndex(where: { !available.contains($0.product) }) {
            path.removeSubrange(index...)
            sheet = nil
            panel = nil
        }
        if let sheet, !available.contains(sheet.product) { self.sheet = nil }
        if let panel, !available.contains(panel.product) { self.panel = nil }
        if let selection, !available.contains(selection.product) { self.selection = nil }
    }
}
