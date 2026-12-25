import SwiftUI

/// Attachment picker card on the Send tab with capsule action button.
public struct FileSelectionCard: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject var sendController: SendTransferController
  @Environment(\.mobilePalette) private var palette

  public let onSelectFiles: () -> Void

  public init(
    sendController: SendTransferController,
    onSelectFiles: @escaping () -> Void
  ) {
    self.sendController = sendController
    self.onSelectFiles = onSelectFiles
  }

  public var body: some View {
    MobileConcentricCard {
      VStack(alignment: .leading, spacing: 14) {
        HStack(alignment: .center, spacing: 14) {
          Circle()
            .fill(sendController.stagedItems.isEmpty ? palette.fgSecondary : palette.accent)
            .frame(width: 44, height: 44)
            .overlay {
              MobileIcon(.paperclip, size: 19)
                .foregroundColor(
                  sendController.stagedItems.isEmpty ? palette.cell : palette.onAccent)
            }

          VStack(alignment: .leading, spacing: 3) {
            Text(
              sendController.stagedItems.isEmpty
                ? LocaleKeys.send.files.titleEmpty.tr() : LocaleKeys.send.files.titleReady.tr()
            )
            .font(.body.weight(.semibold))
            .foregroundColor(palette.fg)

            Text(sendController.stagedSummaryText)
              .font(.footnote)
              .foregroundColor(palette.fgMuted)
              .lineLimit(1)
          }

          Spacer(minLength: 4)
        }

        if !sendController.stagedItems.isEmpty {
          ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
              ForEach(sendController.stagedItems) { item in
                stagedItemChip(item)
              }
            }
          }
        }

        HStack(spacing: 10) {
          if !sendController.stagedItems.isEmpty {
            Button {
              withAnimation(.easeInOut(duration: 0.2)) {
                appState.clearStagedItems()
              }
            } label: {
              Text(LocaleKeys.common.clear.tr())
                .font(.footnote.weight(.medium))
                .foregroundColor(palette.fgMuted)
                .padding(.horizontal, 14)
                .padding(.vertical, 9)
                .background(palette.fill, in: Capsule())
            }
            .buttonStyle(.plain)
          } else {
            Button {
              let sample = PlatformClipboard.paste() ?? "https://dazzdrop.dazzlabs.io"
              appState.addTextOrLinkItem(rawText: sample, isClipboard: true)
            } label: {
              HStack(spacing: 5) {
                MobileIcon(.clipboard, size: 13)
                Text(LocaleKeys.send.files.clipboardSnapshot.tr())
                  .font(.footnote.weight(.medium))
              }
              .foregroundColor(palette.fgSecondary)
              .padding(.horizontal, 12)
              .padding(.vertical, 9)
              .background(palette.inset, in: Capsule())
            }
            .buttonStyle(.plain)
          }

          Spacer()

          Button(action: onSelectFiles) {
            Text(
              sendController.stagedItems.isEmpty
                ? LocaleKeys.common.select.tr() : LocaleKeys.common.change.tr()
            )
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.onAccent)
            .padding(.horizontal, 24)
            .padding(.vertical, 10)
            .background(palette.accent, in: Capsule())
          }
          .buttonStyle(.plain)
          .accessibilityIdentifier("mobile.send.pickContentButton")
        }
      }
      .padding(16)
    }
  }

  private func stagedItemChip(_ item: MockShareItem) -> some View {
    HStack(spacing: 6) {
      MobileIcon(item.symbol, size: 13)
        .foregroundColor(Color.rgbHex(item.tintHex))

      Text(item.name)
        .font(.caption.weight(.medium))
        .foregroundColor(palette.fg)
        .lineLimit(1)
        .frame(maxWidth: 130, alignment: .leading)

      Button {
        withAnimation(.easeInOut(duration: 0.18)) {
          appState.removeStagedItem(id: item.id)
        }
      } label: {
        MobileIcon(.dismiss, size: 10)
          .foregroundColor(palette.fgMuted)
          .frame(width: 18, height: 18)
          .background(palette.fillStrong, in: Circle())
      }
      .buttonStyle(.plain)
      .accessibilityLabel(LocaleKeys.send.files.removeItemA11y.tr(item.name))
    }
    .padding(.leading, 10)
    .padding(.trailing, 6)
    .padding(.vertical, 6)
    .background(palette.inset, in: Capsule())
  }
}
