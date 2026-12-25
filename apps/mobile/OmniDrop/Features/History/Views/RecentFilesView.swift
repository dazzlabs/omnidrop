import SwiftUI

/// Searchable, day-grouped recent transfers and downloaded files list.
public struct RecentFilesView: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette

  private enum DirectionFilter: String, Hashable {
    case all
    case incoming
    case outgoing
  }

  @State private var filter: DirectionFilter = .all
  @State private var query = ""
  @State private var selectedRecord: MockTransferRecord?
  @State private var confirmClear = false
  @StateObject private var sheetFeedback = TransientFeedback<String>()

  public init() {}

  private var filteredGroups: [MockHistoryGroup] {
    let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    return appState.groupedHistory.compactMap { group in
      let filtered = group.items.filter { record in
        if filter == .incoming && record.direction != .incoming { return false }
        if filter == .outgoing && record.direction != .outgoing { return false }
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

  public var body: some View {
    List {
      Section {
        Picker("方向筛选", selection: $filter) {
          Text("全部").tag(DirectionFilter.all)
          Text("已接收").tag(DirectionFilter.incoming)
          Text("已发送").tag(DirectionFilter.outgoing)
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
            Text(appState.transferHistory.isEmpty ? "还没有传输记录" : "没有符合条件的记录")
              .font(.headline)
              .foregroundColor(palette.fg)
            Text(
              appState.transferHistory.isEmpty
                ? "接收或发送文件后，记录会按日期显示在这里。"
                : "尝试调整筛选条件或换个搜索关键词。"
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
          Text(group.day)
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
        prompt: "搜索文件名、设备或协议"
      )
    #else
      .searchable(text: $query, prompt: "搜索文件名、设备或协议")
    #endif
    .navigationTitle("近期的文件")
    .toolbarTitleDisplayMode(.inline)
    .toolbar {
      if !appState.transferHistory.isEmpty {
        ToolbarItem(placement: .primaryAction) {
          Button("清空") {
            confirmClear = true
          }
          .foregroundColor(palette.dangerFg)
        }
      }
    }
    .confirmationDialog("将清空传输记录列表（不会删除已保存的文件）。", isPresented: $confirmClear) {
      Button("清空记录", role: .destructive) {
        appState.clearHistory()
      }
      Button("取消", role: .cancel) {}
    }
    .sheet(item: $selectedRecord) { record in
      detailSheet(record)
        .environment(\.mobilePalette, palette)
    }
  }

  private func transferRow(_ record: MockTransferRecord) -> some View {
    let firstItem = record.items.first
    let tintHex = firstItem?.tintHex ?? 0x008A79
    let iconName = firstItem?.symbolName ?? "doc.fill"

    return Button {
      selectedRecord = record
    } label: {
      HStack(spacing: 12) {
        ZStack(alignment: .bottomTrailing) {
          RoundedRectangle(cornerRadius: 12, style: .continuous)
            .fill(Color.rgbHex(tintHex, alpha: palette.isDark ? 0.22 : 0.14))
            .frame(width: 44, height: 44)
            .overlay {
              Image(systemName: iconName)
                .font(.system(size: 18, weight: .semibold))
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
        Label("重发", systemImage: "arrow.up.circle")
      }
      .tint(palette.accent)
    }
    .swipeActions(edge: .trailing, allowsFullSwipe: true) {
      Button(role: .destructive) {
        appState.removeHistoryRecord(id: record.id)
      } label: {
        Label("删除", systemImage: "trash")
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
                    MobileIcon(record.peerFormFactor.symbol, size: 18, weight: .semibold)
                      .foregroundColor(palette.fg)
                  }

                VStack(alignment: .leading, spacing: 2) {
                  Text(record.peerDisplayName)
                    .font(.body.weight(.semibold))
                    .foregroundColor(palette.fg)
                  Text(
                    "\(record.direction.displayName) · \(record.channel.displayName) · \(record.dayGroup) \(record.timeLabel)"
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
                    Image(systemName: item.symbolName)
                      .font(.subheadline.weight(.semibold))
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
                sheetFeedback.trigger("已复制")
              } label: {
                Label(sheetFeedback.active == "已复制" ? "已复制" : "复制内容", systemImage: "doc.on.doc")
                  .font(.subheadline.weight(.semibold))
                  .frame(maxWidth: .infinity)
              }
              .mobileGlassButtonStyle(prominent: false)

              if textItem.kind == .link {
                Button {
                  PlatformSystemActions.openURL(text)
                } label: {
                  Label("浏览器打开", systemImage: "safari")
                    .font(.subheadline.weight(.semibold))
                    .frame(maxWidth: .infinity)
                }
                .mobileGlassButtonStyle(prominent: false)
              }
            } else {
              Button {
                appState.showToast("已在「文件」应用中定位 \(record.primaryTitle)", icon: .folder)
              } label: {
                Label("在文件中查看", systemImage: "folder")
                  .font(.subheadline.weight(.semibold))
                  .frame(maxWidth: .infinity)
              }
              .mobileGlassButtonStyle(prominent: false)

              Button {
                PlatformSystemActions.shareText(record.primaryTitle)
                sheetFeedback.trigger("已调起分享")
              } label: {
                Label("系统分享", systemImage: "square.and.arrow.up")
                  .font(.subheadline.weight(.semibold))
                  .frame(maxWidth: .infinity)
              }
              .mobileGlassButtonStyle(prominent: false)
            }
          }

          Button {
            selectedRecord = nil
            appState.resendHistoryRecord(record)
          } label: {
            Text("重新发送这批内容")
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
      .navigationTitle("传输详情")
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
