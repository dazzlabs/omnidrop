import SwiftUI

/// Transfer routing, conflict policy, encrypted relay, web guest sessions, and storage settings.
public struct TransferStorageSettingsView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.mobilePalette) private var palette

  @State private var confirmClearHistory = false

  public init() {}

  public var body: some View {
    List {
      Section {
        Picker(LocaleKeys.storage.conflictPolicy.tr(), selection: $appState.conflictPolicy) {
          ForEach(ConflictPolicy.allCases) { policy in
            Text(policy.displayName).tag(policy)
          }
        }
        .listRowBackground(palette.cell)

        HStack {
          Text(LocaleKeys.storage.defaultDir.tr())
            .foregroundColor(palette.fg)
          Spacer()
          Text(
            appState.isUsingRuntime
              ? (appState.receiveDirectory as NSString).lastPathComponent
              : LocaleKeys.storage.defaultDirValue.tr()
          )
          .font(.subheadline)
          .foregroundColor(palette.fgMuted)
        }
        .listRowBackground(palette.cell)
      } header: {
        Text(LocaleKeys.storage.section.receiving.tr())
      } footer: {
        Text(LocaleKeys.storage.receivingFooter.tr())
      }

      Section {
        Toggle(isOn: $appState.allowEncryptedRelay) {
          VStack(alignment: .leading, spacing: 2) {
            Text(LocaleKeys.storage.relay.title.tr())
              .foregroundColor(palette.fg)
            Text(LocaleKeys.storage.relay.subtitle.tr())
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          }
        }
        .tint(palette.accent)
        .listRowBackground(palette.cell)

        if appState.allowEncryptedRelay {
          HStack {
            Text(LocaleKeys.storage.relay.endpoint.tr())
              .foregroundColor(palette.fg)
            Spacer()
            Text(appState.relayEndpoint)
              .font(.caption.monospaced())
              .foregroundColor(palette.fgMuted)
              .lineLimit(1)
          }
          .listRowBackground(palette.cell)
        }

        Toggle(isOn: $appState.allowWebSessions) {
          VStack(alignment: .leading, spacing: 2) {
            Text(LocaleKeys.storage.web.title.tr())
              .foregroundColor(palette.fg)
            Text(LocaleKeys.storage.web.subtitle.tr())
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          }
        }
        .tint(palette.accent)
        .listRowBackground(palette.cell)
      } header: {
        Text(LocaleKeys.storage.section.channels.tr())
      }

      Section(LocaleKeys.storage.section.history.tr()) {
        Button(role: .destructive) {
          confirmClearHistory = true
        } label: {
          HStack {
            Text(LocaleKeys.storage.clearHistory.tr())
            Spacer()
            Text(LocaleKeys.storage.historyCount.tr(appState.transferHistory.count))
              .font(.subheadline)
              .foregroundColor(palette.fgMuted)
          }
        }
        .disabled(appState.transferHistory.isEmpty)
        .listRowBackground(palette.cell)
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    .navigationTitle(LocaleKeys.storage.title.tr())
    .toolbarTitleDisplayMode(.inline)
    .confirmationDialog(
      LocaleKeys.history.clearDialog.message.tr(), isPresented: $confirmClearHistory
    ) {
      Button(LocaleKeys.history.clearDialog.confirm.tr(), role: .destructive) {
        appState.clearHistory()
      }
      Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
    }
  }
}
