import DazzUI
import SwiftUI

#if os(macOS) && canImport(UniformTypeIdentifiers)
  import UniformTypeIdentifiers
#endif

/// Shared layout metrics for the Mobile-aligned Desktop interface.
enum DesktopLayout {
  static let horizontalInset: CGFloat = 20
  static let cardCornerRadius: CGFloat = 20
  static let nestedCornerRadius: CGFloat = 14
  static let maxStageWidth: CGFloat = 620
}

/// High-radius concentric surface card backed by the active DazzUI theme palette.
struct DesktopConcentricCard<Content: View>: View {
  @Environment(\.theme) private var theme
  let isHighlighted: Bool
  let content: Content

  init(isHighlighted: Bool = false, @ViewBuilder content: () -> Content) {
    self.isHighlighted = isHighlighted
    self.content = content()
  }

  var body: some View {
    let vars = theme.vars
    content
      .background(
        vars.colorSurfaceRaised,
        in: RoundedRectangle(cornerRadius: DesktopLayout.cardCornerRadius, style: .continuous)
      )
      .overlay(
        RoundedRectangle(cornerRadius: DesktopLayout.cardCornerRadius, style: .continuous)
          .stroke(
            isHighlighted ? vars.colorPrimary[500] : vars.colorBorderMuted,
            lineWidth: isHighlighted ? 1.5 : vars.strokeHairline
          )
      )
  }
}

/// Section header row mirroring Mobile's clean title + trailing status cadence.
struct DesktopSectionHeader: View {
  @Environment(\.theme) private var theme
  let title: String
  var trailing: String? = nil

  init(_ title: String, trailing: String? = nil) {
    self.title = title
    self.trailing = trailing
  }

  var body: some View {
    let vars = theme.vars
    HStack(alignment: .firstTextBaseline, spacing: 8) {
      Text(title)
        .font(.subheadline.weight(.semibold))
        .foregroundStyle(vars.colorContentSecondary)

      Spacer(minLength: 8)

      if let trailing, !trailing.isEmpty {
        Text(trailing)
          .font(.caption)
          .foregroundStyle(vars.colorContentMuted)
          .lineLimit(1)
      }
    }
    .padding(.horizontal, 4)
  }
}

/// Circular top-bar / accessory icon button matching Mobile's crisp circular chrome.
struct DesktopCircleIconButton: View {
  @Environment(\.theme) private var theme
  let symbol: String
  let helpText: String
  var size: CGFloat = 34
  var iconSize: CGFloat = 14
  var badgeCount: Int = 0
  let action: () -> Void

  var body: some View {
    let vars = theme.vars
    SwiftUI.Button(action: action) {
      ZStack(alignment: .topTrailing) {
        Image(systemName: symbol)
          .font(.system(size: iconSize, weight: .semibold))
          .foregroundStyle(vars.colorContent)
          .frame(width: size, height: size)
          .background(vars.colorSurfaceRaised, in: Circle())
          .overlay(
            Circle()
              .stroke(vars.colorBorderMuted, lineWidth: vars.strokeHairline)
          )

        if badgeCount > 0 {
          Text("\(min(badgeCount, 99))")
            .font(.system(size: 9, weight: .bold).monospacedDigit())
            .foregroundStyle(vars.colorOnAccent)
            .padding(.horizontal, 4)
            .frame(minWidth: 15, minHeight: 15)
            .background(vars.colorPrimary[500], in: Capsule())
            .offset(x: 4, y: -3)
        }
      }
    }
    .buttonStyle(.plain)
    .help(helpText)
    .accessibilityLabel(helpText)
  }
}

/// Compact capsule pill used beneath device avatars and inside status headers.
struct DesktopStatusPill: View {
  let text: String
  let foreground: Color
  let background: Color

  var body: some View {
    Text(text)
      .font(.caption2.weight(.semibold))
      .foregroundStyle(foreground)
      .lineLimit(1)
      .padding(.horizontal, 8)
      .padding(.vertical, 3)
      .background(background, in: Capsule())
  }
}

/// Theme-aware protocol badge consistent across Receive, Send, History, and Modals.
struct DesktopProtocolBadge: View {
  @Environment(\.theme) private var theme
  let proto: ProtocolKind
  var highlighted: Bool = false

  var body: some View {
    let vars = theme.vars
    let isPrimary = highlighted || proto == .dazzdrop
    DesktopStatusPill(
      text: proto.displayName,
      foreground: isPrimary ? vars.colorPrimary[600] : vars.colorContentSubtle,
      background: isPrimary ? vars.colorPrimary[500].opacity(0.14) : vars.colorSurfaceInset
    )
  }
}

/// Drag-and-drop modifier shared by Send staging card, circular device tiles, and Drop Shelf.
struct DeviceDropModifier: ViewModifier {
  @Binding var isTargeted: Bool
  let disabled: Bool
  let onItems: ([DraftItemInput]) -> Void

  func body(content: Content) -> some View {
    #if os(macOS) && canImport(UniformTypeIdentifiers)
      content.onDrop(of: [UTType.fileURL, UTType.plainText], isTargeted: $isTargeted) { providers in
        guard !disabled else { return false }
        return DropPayloadExtractor.extract(providers: providers, completion: onItems)
      }
    #else
      content
    #endif
  }
}

enum DropPayloadExtractor {
  #if os(macOS) && canImport(UniformTypeIdentifiers)
    static func extract(
      providers: [NSItemProvider],
      completion: @escaping ([DraftItemInput]) -> Void
    ) -> Bool {
      guard !providers.isEmpty else { return false }
      let group = DispatchGroup()
      let lock = NSLock()
      var collected: [DraftItemInput] = []
      var accepted = false

      for provider in providers {
        if provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
          accepted = true
          group.enter()
          provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
            defer { group.leave() }
            var resolvedURL: URL?
            if let data = item as? Data {
              resolvedURL = URL(dataRepresentation: data, relativeTo: nil)
            } else if let url = item as? URL {
              resolvedURL = url
            } else if let str = item as? String {
              resolvedURL = URL(string: str)
            }
            if let url = resolvedURL, url.isFileURL {
              let path = url.standardizedFileURL.path
              var isDir: ObjCBool = false
              if FileManager.default.fileExists(atPath: path, isDirectory: &isDir) {
                let draftItem =
                  isDir.boolValue
                  ? DraftItemInput.directory(path: path)
                  : DraftItemInput.file(path: path)
                lock.lock()
                collected.append(draftItem)
                lock.unlock()
              }
            }
          }
        } else if provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier) {
          accepted = true
          group.enter()
          provider.loadItem(forTypeIdentifier: UTType.plainText.identifier, options: nil) {
            item, _ in
            defer { group.leave() }
            var textValue: String?
            if let str = item as? String {
              textValue = str
            } else if let data = item as? Data {
              textValue = String(data: data, encoding: .utf8)
            }
            if let text = textValue, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
              let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
              let draftItem: DraftItemInput
              if let url = URL(string: trimmed),
                let scheme = url.scheme?.lowercased(),
                scheme == "http" || scheme == "https",
                url.host != nil
              {
                draftItem = DraftItemInput.link(trimmed)
              } else {
                draftItem = DraftItemInput.text(text)
              }
              lock.lock()
              collected.append(draftItem)
              lock.unlock()
            }
          }
        }
      }

      if accepted {
        group.notify(queue: .main) {
          if !collected.isEmpty {
            completion(collected)
          }
        }
      }
      return accepted
    }
  #endif
}
