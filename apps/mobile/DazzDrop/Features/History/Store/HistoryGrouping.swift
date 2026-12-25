import Foundation

public enum HistoryDirectionFilter: String, Hashable, Sendable {
  case all
  case incoming
  case outgoing
}

/// Pure grouping and filtering helpers for mobile transfer history.
public enum HistoryGrouping {
  private static let dayOrder = ["今天", "昨天", "更早"]

  public static func localizedDayTitle(_ day: String) -> String {
    switch day {
    case "今天": return LocaleKeys.common.today.tr()
    case "昨天": return LocaleKeys.common.yesterday.tr()
    case "更早": return LocaleKeys.common.earlier.tr()
    default: return day
    }
  }

  public static func group(_ records: [MockTransferRecord]) -> [MockHistoryGroup] {
    var buckets: [String: [MockTransferRecord]] = [:]
    for item in records {
      buckets[item.dayGroup, default: []].append(item)
    }
    var result: [MockHistoryGroup] = []
    for day in dayOrder {
      if let items = buckets[day], !items.isEmpty {
        result.append(MockHistoryGroup(day: day, items: items))
      }
    }
    for (day, items) in buckets where !dayOrder.contains(day) && !items.isEmpty {
      result.append(MockHistoryGroup(day: day, items: items))
    }
    return result
  }

  public static func filter(
    groups: [MockHistoryGroup],
    direction: HistoryDirectionFilter,
    query: String
  ) -> [MockHistoryGroup] {
    let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    return groups.compactMap { group in
      let filtered = group.items.filter { record in
        if direction == .incoming && record.direction != .incoming { return false }
        if direction == .outgoing && record.direction != .outgoing { return false }
        if !trimmed.isEmpty {
          let haystack =
            "\(record.primaryTitle) \(record.peerDisplayName) \(record.protocolKind.displayName)"
            .lowercased()
          if !haystack.contains(trimmed) { return false }
        }
        return true
      }
      return filtered.isEmpty ? nil : MockHistoryGroup(day: group.day, items: filtered)
    }
  }
}
