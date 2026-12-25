import SwiftUI

/// Content picker sheet for choosing photos, files, folders, text, or clipboard snapshots.
public struct ContentPickerSheet: View {
  @EnvironmentObject private var appState: AppState

  public init() {}

  public var body: some View {
    ContentPickerContentView(sendController: appState.sendController)
  }
}

private struct ContentPickerContentView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject var sendController: SendTransferController
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  @State private var customText = ""
  @State private var showingTextInput = false

  private let catalog = SampleData.pickerCatalog()

  private var mediaItems: [MockShareItem] {
    catalog.filter { $0.symbol == .photo || $0.symbol == .video }
  }

  private var fileItems: [MockShareItem] {
    catalog.filter {
      $0.kind == .file && $0.symbol != .photo && $0.symbol != .video
    }
  }

  private var folderItems: [MockShareItem] {
    catalog.filter { $0.kind == .directory }
  }

  var body: some View {
    NavigationStack {
      List {
        Section(LocaleKeys.picker.section.quickAdd.tr()) {
          Button {
            let clip = PlatformClipboard.paste() ?? "https://dazzdrop.dazzlabs.io/share-demo"
            appState.addTextOrLinkItem(rawText: clip, isClipboard: true)
          } label: {
            HStack(spacing: 12) {
              MobileSettingsIconBadge(icon: .clipboard, background: Color.rgbHex(0x6366F1))
              VStack(alignment: .leading, spacing: 2) {
                Text(LocaleKeys.picker.pasteClipboard.title.tr())
                  .foregroundColor(palette.fg)
                Text(LocaleKeys.picker.pasteClipboard.subtitle.tr())
                  .font(.caption)
                  .foregroundColor(palette.fgMuted)
              }
              Spacer()
              MobileIcon(.add, size: 15)
                .foregroundColor(palette.accentText)
            }
          }
          .listRowBackground(palette.cell)

          DisclosureGroup(LocaleKeys.picker.textInput.title.tr(), isExpanded: $showingTextInput) {
            VStack(alignment: .leading, spacing: 10) {
              TextField(
                LocaleKeys.picker.textInput.placeholder.tr(), text: $customText, axis: .vertical
              )
              .lineLimit(2...4)
              .textFieldStyle(.roundedBorder)

              HStack {
                Spacer()
                Button(LocaleKeys.picker.textInput.add.tr()) {
                  appState.addTextOrLinkItem(rawText: customText)
                  customText = ""
                  showingTextInput = false
                }
                .font(.footnote.weight(.semibold))
                .foregroundColor(palette.onAccent)
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
                .background(
                  customText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    ? palette.fillStrong : palette.accent,
                  in: Capsule()
                )
                .disabled(customText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
              }
            }
            .padding(.vertical, 6)
          }
          .listRowBackground(palette.cell)
        }

        Section(LocaleKeys.picker.section.media.tr()) {
          ForEach(mediaItems) { item in
            catalogRow(item)
          }
        }

        Section(LocaleKeys.picker.section.files.tr()) {
          ForEach(fileItems) { item in
            catalogRow(item)
          }
        }

        Section {
          ForEach(folderItems) { item in
            catalogRow(item)
          }
        } header: {
          Text(LocaleKeys.picker.section.folders.tr())
        } footer: {
          Text(LocaleKeys.picker.section.foldersFooter.tr())
        }
      }
      .listStyle(.insetGrouped)
      .mobileGroupedListCanvas(palette.grouped)
      .navigationTitle(LocaleKeys.picker.title.tr())
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton { dismiss() }
        }
        ToolbarItem(placement: .confirmationAction) {
          MobileSheetConfirmButton(
            sendController.stagedItems.isEmpty
              ? LocaleKeys.common.done.tr()
              : LocaleKeys.picker.doneCount.tr(sendController.stagedItems.count)
          ) {
            dismiss()
          }
        }
      }
    }
    .mobileSheetDetents(isLarge: true)
  }

  private func catalogRow(_ item: MockShareItem) -> some View {
    let isSelected = sendController.stagedItems.contains(where: { $0.id == item.id })

    return Button {
      appState.toggleStagedItem(item)
    } label: {
      HStack(spacing: 12) {
        RoundedRectangle(cornerRadius: 10, style: .continuous)
          .fill(Color.rgbHex(item.tintHex, alpha: palette.isDark ? 0.22 : 0.14))
          .frame(width: 40, height: 40)
          .overlay {
            MobileIcon(item.symbol, size: 17)
              .foregroundColor(Color.rgbHex(item.tintHex))
          }

        VStack(alignment: .leading, spacing: 2) {
          Text(item.name)
            .font(.subheadline.weight(.medium))
            .foregroundColor(palette.fg)
            .lineLimit(1)
          Text("\(item.subtitle) · \(item.sizeDisplay)")
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }

        Spacer(minLength: 8)

        MobileIcon(isSelected ? .checkmarkCircleFilled : .circle, size: 22)
          .foregroundColor(isSelected ? palette.accentText : palette.fgFaint)
      }
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .listRowBackground(palette.cell)
  }
}
