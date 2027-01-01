import Foundation


public indirect enum PaneLayout: Codable, Equatable, Sendable {
    case pane(UUID)
    case split(PaneSplit)

    public var paneIDs: [UUID] {
        switch self {
        case .pane(let id): [id]
        case .split(let split): split.children.flatMap(\.paneIDs)
        }
    }

    public func inserting(_ added: UUID, beside pane: UUID, edge: PaneEdge) -> PaneLayout {
        switch self {
        case .pane(let id):
            guard id == pane else { return self }
            let children: [PaneLayout] = edge.after ? [.pane(id), .pane(added)] : [.pane(added), .pane(id)]
            return .split(PaneSplit(axis: edge.axis, children: children, fractions: [0.5, 0.5]))
        case .split(var split):
            if split.axis == edge.axis, let index = split.children.firstIndex(of: .pane(pane)) {
                let half = split.fractions[index] / 2
                split.fractions[index] = half
                split.children.insert(.pane(added), at: edge.after ? index + 1 : index)
                split.fractions.insert(half, at: edge.after ? index + 1 : index)
                return .split(split)
            }
            split.children = split.children.map { $0.inserting(added, beside: pane, edge: edge) }
            return .split(split)
        }
    }

    public func removing(_ pane: UUID) -> PaneLayout? {
        switch self {
        case .pane(let id): return id == pane ? nil : self
        case .split(var split):
            var children: [PaneLayout] = []
            var fractions: [Double] = []
            for (child, fraction) in zip(split.children, split.fractions) {
                if let kept = child.removing(pane) { children.append(kept); fractions.append(fraction) }
            }
            guard let first = children.first else { return nil }
            if children.count == 1 { return first }
            split.children = children
            split.fractions = fractions
            return PaneLayout.split(split).normalized()
        }
    }

    public func resizing(at path: [Int], fractions: [Double]) -> PaneLayout {
        guard case .split(var split) = self else { return self }
        guard let index = path.first else {
            guard fractions.count == split.children.count else { return self }
            split.fractions = fractions
            return PaneLayout.split(split).normalized()
        }
        guard split.children.indices.contains(index) else { return self }
        split.children[index] = split.children[index].resizing(at: Array(path.dropFirst()), fractions: fractions)
        return .split(split)
    }

    public func split(at path: [Int]) -> PaneSplit? {
        guard case .split(let split) = self else { return nil }
        guard let index = path.first else { return split }
        guard split.children.indices.contains(index) else { return nil }
        return split.children[index].split(at: Array(path.dropFirst()))
    }

    public func path(to pane: UUID) -> [Int]? {
        switch self {
        case .pane(let id): return id == pane ? [] : nil
        case .split(let split):
            for (index, child) in split.children.enumerated() {
                if let rest = child.path(to: pane) { return [index] + rest }
            }
            return nil
        }
    }

    public func normalized() -> PaneLayout {
        guard case .split(var split) = self else { return self }
        var children: [PaneLayout] = []
        var fractions: [Double] = []
        let shares = PaneSplit.normalizedFractions(split.fractions, count: split.children.count)
        for (child, share) in zip(split.children.map { $0.normalized() }, shares) {
            if case .split(let inner) = child, inner.axis == split.axis {
                children += inner.children
                fractions += inner.fractions.map { $0 * share }
            } else {
                children.append(child)
                fractions.append(share)
            }
        }
        if children.count == 1 { return children[0] }
        guard !children.isEmpty else { return self }
        split.children = children
        split.fractions = PaneSplit.normalizedFractions(fractions, count: children.count)
        return .split(split)
    }
}

public struct PaneSplit: Codable, Equatable, Sendable {
    public enum Axis: String, Codable, Sendable { case horizontal, vertical }
    public var axis: Axis
    public var children: [PaneLayout]
    public var fractions: [Double]

    public init(axis: Axis, children: [PaneLayout], fractions: [Double]) {
        self.axis = axis
        self.children = children
        self.fractions = fractions
    }

    static func normalizedFractions(_ fractions: [Double], count: Int) -> [Double] {
        guard count > 0 else { return [] }
        let equal = 1 / Double(count)
        let valid = (0..<count).map { index -> Double in
            guard index < fractions.count, fractions[index].isFinite, fractions[index] > 0 else { return equal }
            return fractions[index]
        }
        let total = valid.reduce(0, +)
        if abs(total - 1) < 1e-9 { return valid }
        return valid.map { $0 / total }
    }
}

public enum PaneEdge: Equatable, Sendable {
    case leading, trailing, top, bottom
    public var axis: PaneSplit.Axis { self == .leading || self == .trailing ? .horizontal : .vertical }
    public var after: Bool { self == .trailing || self == .bottom }
}

public enum PaneDropZone: Equatable, Sendable {
    case center
    case edge(PaneEdge)
}
