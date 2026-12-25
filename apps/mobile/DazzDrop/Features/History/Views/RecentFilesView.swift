import SwiftUI

/// Searchable, day-grouped recent transfers and downloaded files list.
public struct RecentFilesView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.mobilePalette) private var palette

  @State private var filter: HistoryDirectionFilter = .all
  @State private var query = ""
  @State private var selectedRecord: MockTransferRecord?
  @State private var confirmClear = false
  @StateObject private var sheetFeedback = TransientFeedback<String>()

  public init() {}

  private var filteredGroups: [MockHistoryGroup] {
    HistoryGrouping.filter(groups: appState.groupedHistory, direction: filter, query: query)
  }

  public var body: some View {
    List {
      Section {
        Picker(LocaleKeys.history.filter.label.tr(), selection: $filter) {
          Text(LocaleKeys.history.filter.all.tr()).tag(HistoryDirectionFilter.all)
          Text(LocaleKeys.history.filter.incoming.tr()).tag(HistoryDirectionFilter.incoming)
          Text(LocaleKeys.history.filter.outgoing.tr()).tag(HistoryDirectionFilter.outgoing)
        }
        .pickerStyle(.segmented)
        .listRowInsets(EdgeInsets(top: 0, leading: 0, bottom: 2, trailing: 0))
        .listRowBackground(Color.clear)
      }

      if filteredGroups.isEmpty {
        Section {
          VStack(spacing: 10) {
            MobileIcon(.folder, size: 30)
              .foregroundColor(palette.fgFaint)
            Text(
              appState.transferHistory.isEmpty
                ? LocaleKeys.history.empty.title.tr()
                : LocaleKeys.history.empty.filteredTitle.tr()
            )
            .font(.headline)
            .foregroundColor(palette.fg)
            Text(
              appState.transferHistory.isEmpty
                ? LocaleKeys.history.empty.subtitle.tr()
                : LocaleKeys.history.empty.filteredSubtitle.tr()
            )
            .font(.footnote)
            .foregroundColor(palette.fgMuted)
            .multilineTextAlignment(.center)
          }
          .frame(maxWidth: .infinity)
          .padding(.vertical, 34)
          .listRowBackground(palette.cell)
        }
      }

      ForEach(filteredGroups) { group in
        Section {
          ForEach(group.items) { record in
            transferRow(record)
              .listRowBackground(palette.cell)
          }
        } header: {
          Text(HistoryGrouping.localizedDayTitle(group.day))
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.fgSecondary)
            .textCase(nil)
        }
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    #if os(iOS)
      .searchable(
        text: $query,
        placement: .navigationBarDrawer(displayMode: .always),
        prompt: LocaleKeys.history.searchPrompt.tr()
      )
    #else
      .searchable(text: $query, prompt: LocaleKeys.history.searchPrompt.tr())
    #endif
    .navigationTitle(LocaleKeys.history.title.tr())
    .toolbarTitleDisplayMode(.inline)
    .toolbar {
      if !appState.transferHistory.isEmpty {
        ToolbarItem(placement: .primaryAction) {
          Button(LocaleKeys.common.clear.tr()) {
            confirmClear = true
          }
          .foregroundColor(palette.dangerFg)
        }
      }
    }
    .confirmationDialog(LocaleKeys.history.clearDialog.message.tr(), isPresented: $confirmClear) {
      Button(LocaleKeys.history.clearDialog.confirm.tr(), role: .destructive) {
        appState.clearHistory()
      }
      Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
    }
    .sheet(item: $selectedRecord) { record in
      detailSheet(record)
        .environment(\.mobilePalette, palette)
    }
  }

  private func transferRow(_ record: MockTransferRecord) -> some View {
    let firstItem = record.items.first
    let tintHex = firstItem?.tintHex ?? 0x008A79
    let iconSymbol = firstItem?.symbol ?? .document

    return Button {
      selectedRecord = record
    } label: {
      HStack(spacing: 12) {
        ZStack(alignment: .bottomTrailing) {
          RoundedRectangle(cornerRadius: 12, style: .continuous)
            .fill(Color.rgbHex(tintHex, alpha: palette.isDark ? 0.22 : 0.14))
            .frame(width: 44, height: 44)
            .overlay {
              MobileIcon(iconSymbol, size: 18)
                .foregroundColor(Color.rgbHex(tintHex))
            }

          MobileIcon(
            record.direction == .incoming ? .arrowDownCircle : .arrowUpCircle,
            size: 14
          )
          .foregroundColor(record.direction == .incoming ? palette.successFg : palette.accentText)
          .background(palette.cell, in: Circle())
          .offset(x: 3, y: 3)
        }

        VStack(alignment: .leading, spacing: 4) {
          HStack(spacing: 6) {
            Text(record.primaryTitle)
              .font(.subheadline.weight(.semibold))
              .foregroundColor(palette.fg)
              .lineLimit(1)

            Spacer(minLength: 4)

            Text(record.timeLabel)
              .font(.caption2)
              .foregroundColor(palette.fgMuted)
          }

          HStack(spacing: 6) {
            Text(record.summarySubtitle)
              .font(.caption)
              .foregroundColor(palette.fgMuted)
              .lineLimit(1)

            Spacer(minLength: 4)

            MobileProtocolBadge(record.protocolKind, isPrimary: false)
          }

          if record.state != .completed || record.conflictResolution != .none {
            HStack(spacing: 6) {
              if record.state != .completed {
                MobileStatusPill(
                  record.state.displayName,
                  foreground: record.state == .failed ? palette.dangerFg : palette.warnFg,
                  background: record.state == .failed ? palette.dangerSurface : palette.warnSurface
                )
              }
              if record.conflictResolution != .none {
                MobileStatusPill(
                  record.conflictResolution.displayName,
                  foreground: palette.fgSecondary,
                  background: palette.fill
                )
              }
            }
            .padding(.top, 2)
          }
        }
      }
      .padding(.vertical, 3)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .swipeActions(edge: .leading, allowsFullSwipe: true) {
      Button {
        appState.resendHistoryRecord(record)
      } label: {
        Label {
          Text(LocaleKeys.common.resend.tr())
        } icon: {
          MobileSymbol.arrowUpCircle.image
        }
      }
      .tint(palette.accent)
    }
    .swipeActions(edge: .trailing, allowsFullSwipe: true) {
      Button(role: .destructive) {
        appState.removeHistoryRecord(id: record.id)
      } label: {
        Label {
          Text(LocaleKeys.common.delete.tr())
        } icon: {
          MobileSymbol.delete.image
        }
      }
    }
  }

  private func detailSheet(_ record: MockTransferRecord) -> some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          MobileConcentricCard {
            VStack(alignment: .leading, spacing: 12) {
              HStack(spacing: 10) {
                Circle()
                  .fill(palette.fill)
                  .frame(width: 42, height: 42)
                  .overlay {
                    MobileIcon(record.peerFormFactor.symbol, size: 18)
                      .foregroundColor(palette.fg)
                  }

                VStack(alignment: .leading, spacing: 2) {
                  Text(record.peerDisplayName)
                    .font(.body.weight(.semibold))
                    .foregroundColor(palette.fg)
                  Text(
                    "\(record.direction.displayName) · \(record.channel.displayName) · \(HistoryGrouping.localizedDayTitle(record.dayGroup)) \(record.timeLabel)"
                  )
                  .font(.caption)
                  .foregroundColor(palette.fgMuted)
                }

                Spacer()

                MobileProtocolBadge(record.protocolKind)
              }

              Divider()

              ForEach(record.items) { item in
                VStack(alignment: .leading, spacing: 8) {
                  HStack(spacing: 10) {
                    MobileIcon(item.symbol, size: 16)
                      .foregroundColor(Color.rgbHex(item.tintHex))
                      .frame(width: 32, height: 32)
                      .background(
                        Color.rgbHex(item.tintHex, alpha: 0.14),
                        in: RoundedRectangle(cornerRadius: 9, style: .continuous))

                    VStack(alignment: .leading, spacing: 2) {
                      Text(item.name)
                        .font(.subheadline.weight(.medium))
                        .foregroundColor(palette.fg)
                      Text("\(item.subtitle) · \(item.sizeDisplay)")
                        .font(.caption)
                        .foregroundColor(palette.fgMuted)
                    }
                    Spacer()
                  }

                  if let inlineText = item.inlineText, !inlineText.isEmpty {
                    Text(inlineText)
                      .font(.subheadline.monospaced())
                      .foregroundColor(palette.fgSecondary)
                      .padding(12)
                      .frame(maxWidth: .infinity, alignment: .leading)
                      .background(
                        palette.inset, in: RoundedRectangle(cornerRadius: 12, style: .continuous)
                      )
                      .textSelection(.enabled)
                  }
                }
              }
            }
            .padding(16)
          }

          HStack(spacing: 10) {
            if let textItem = record.items.first(where: { $0.inlineText != nil }),
              let text = textItem.inlineText
            {
              Button {
                PlatformClipboard.copy(text)
                sheetFeedback.trigger("copied")
              } label: {
                HStack(spacing: 6) {
                  MobileIcon(.copy, size: 15)
                  Text(
                    sheetFeedback.active == "copied"
                      ? LocaleKeys.common.copied.tr()
                      : LocaleKeys.history.detail.copyContent.tr()
                  )
                  .font(.subheadline.weight(.semibold))
                }
                .frame(maxWidth: .infinity)
              }
              .mobileGlassButtonStyle(prominent: false)

              if textItem.kind == .link {
                Button {
                  PlatformSystemActions.openURL(text)
                } label: {
                  HStack(spacing: 6) {
                    MobileIcon(.externalLink, size: 15)
                    Text(LocaleKeys.history.detail.openBrowser.tr())
                      .font(.subheadline.weight(.semibold))
                  }
                  .frame(maxWidth: .infinity)
                }
                .mobileGlassButtonStyle(prominent: false)
              }
            } else {
              Button {
                appState.showToast(
                  LocaleKeys.history.detail.revealToast.tr(record.primaryTitle), icon: .folder)
              } label: {
                HStack(spacing: 6) {
                  MobileIcon(.folder, size: 15)
                  Text(LocaleKeys.history.detail.revealFiles.tr())
                    .font(.subheadline.weight(.semibold))
                }
                .frame(maxWidth: .infinity)
              }
              .mobileGlassButtonStyle(prominent: false)

              Button {
                let targetPath =
                  record.direction == .incoming
                  ? record.items.first?.finalPath
                  : record.items.first?.sourcePath
                if let path = targetPath, FileManager.default.fileExists(atPath: path) {
                  PlatformSystemActions.shareFileURL(URL(fileURLWithPath: path))
                } else {
                  PlatformSystemActions.shareText(record.primaryTitle)
                }
                sheetFeedback.trigger("shared")
              } label: {
                HStack(spacing: 6) {
                  MobileIcon(.share, size: 15)
                  Text(LocaleKeys.history.detail.systemShare.tr())
                    .font(.subheadline.weight(.semibold))
                }
                .frame(maxWidth: .infinity)
              }
              .mobileGlassButtonStyle(prominent: false)
            }
          }

          Button {
            selectedRecord = nil
            appState.resendHistoryRecord(record)
          } label: {
            Text(LocaleKeys.history.detail.resendBatch.tr())
              .font(.body.weight(.semibold))
              .foregroundColor(palette.onAccent)
              .frame(maxWidth: .infinity, minHeight: 46)
              .background(palette.accent, in: Capsule())
          }
          .buttonStyle(.plain)
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle(LocaleKeys.history.detail.title.tr())
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton {
            selectedRecord = nil
          }
        }
      }
    }
    .mobileSheetDetents(isLarge: false)
  }
}
