import SwiftUI

#if os(macOS) && canImport(UniformTypeIdentifiers)
  import UniformTypeIdentifiers
#endif

/// Multi-protocol deduplicated peer device card displaying hardware icon, channel badge,
/// protocol tags with `preferred_protocol` highlighted, and `dazzdrop`-only trust shield.
struct DeviceCardView: View {
  let device: Device
  let isSelected: Bool
  let onSelect: () -> Void
  let onDropItems: ([DraftItemInput]) -> Void
  let onKeyMismatchTap: () -> Void

  @State private var isDropTargeted: Bool = false

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack(alignment: .top, spacing: 10) {
        ZStack {
          RoundedRectangle(cornerRadius: 10)
            .fill(
              device.keyMismatch
                ? DesignTokens.statusDangerTint
                : (device.isOnline ? DesignTokens.brandTint : DesignTokens.surfaceSoft)
            )
            .frame(width: 38, height: 38)
          Image(systemName: device.deviceKind.symbolName)
            .font(.system(size: 16, weight: .semibold))
            .foregroundColor(
              device.keyMismatch
                ? DesignTokens.statusDanger
                : (device.isOnline ? DesignTokens.brandPrimary : DesignTokens.inkMuted)
            )
        }

        VStack(alignment: .leading, spacing: 2) {
          HStack(spacing: 5) {
            Text(device.displayName)
              .font(.subheadline.weight(.semibold))
              .foregroundColor(DesignTokens.inkPrimary)
              .lineLimit(1)
            if device.supportsDazzDrop {
              trustIcon
            }
          }
          if let channel = device.availableChannels.first {
            Label(channel.displayName, systemImage: channel.symbolName)
              .font(.caption2)
              .foregroundColor(DesignTokens.inkMuted)
              .lineLimit(1)
          } else if !device.isOnline {
            Text(LocaleKeys.device.offlineHint.tr())
              .font(.caption2)
              .foregroundColor(DesignTokens.inkMuted)
          }
        }

        Spacer(minLength: 0)
      }

      if device.keyMismatch {
        HStack(spacing: 4) {
          Image(systemName: "exclamationmark.triangle.fill")
            .font(.caption2)
          Text(LocaleKeys.device.keyChangedPaused.tr())
            .font(.caption2.weight(.medium))
        }
        .foregroundColor(DesignTokens.statusDanger)
      } else {
        HStack(spacing: 4) {
          ForEach(device.supportedProtocols, id: \.self) { proto in
            ProtocolBadgeView(proto: proto, highlighted: proto == device.preferredProtocol)
          }
        }
      }
    }
    .padding(12)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(
      isDropTargeted ? DesignTokens.brandTint.opacity(0.65) : DesignTokens.surfacePaper,
      in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(
          borderColor,
          lineWidth: isSelected || isDropTargeted ? 1.5 : 1
        )
    )
    .contentShape(Rectangle())
    .onTapGesture {
      if device.keyMismatch {
        onKeyMismatchTap()
      } else {
        onSelect()
      }
    }
    .modifier(
      DeviceDropModifier(isTargeted: $isDropTargeted, disabled: device.keyMismatch) { items in
        onDropItems(items)
      })
  }

  private var borderColor: Color {
    if device.keyMismatch { return DesignTokens.statusDanger.opacity(0.6) }
    if isDropTargeted || isSelected { return DesignTokens.brandPrimary }
    return DesignTokens.borderSubtle
  }

  @ViewBuilder
  private var trustIcon: some View {
    if device.keyMismatch {
      Image(systemName: "exclamationmark.shield.fill")
        .font(.caption)
        .foregroundColor(DesignTokens.statusDanger)
        .help(LocaleKeys.device.keyChangedHelp.tr())
    } else if device.trustLevel == .trusted {
      Image(systemName: "checkmark.shield.fill")
        .font(.caption)
        .foregroundColor(DesignTokens.brandPrimary)
        .help(LocaleKeys.device.trustedHelp.tr())
    } else if device.trustLevel == .blocked {
      Image(systemName: "nosign")
        .font(.caption)
        .foregroundColor(DesignTokens.statusDanger)
        .help(LocaleKeys.trust.blocked.tr())
    }
  }
}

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
