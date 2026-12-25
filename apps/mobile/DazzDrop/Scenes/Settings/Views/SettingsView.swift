import SwiftUI

public struct SettingsView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.mobilePalette) private var palette

  @State private var showingRenameAlert = false
  @State private var renameDraft = ""

  public init() {}

  private var enabledAdaptersSummary: String {
    let activeCount = appState.adapters.filter(\.enabled).count
    return LocaleKeys.settings.row.protocolsValue.tr(activeCount, appState.adapters.count)
  }

  private var trustedCountSummary: String {
    let count = appState.trustRecords.filter { $0.trustLevel == .trusted }.count
    return LocaleKeys.settings.row.trustedValue.tr(count)
  }

  public var body: some View {
    List {
      // Group 1: Device Identity & Visibility
      Section {
        Button {
          renameDraft = appState.deviceDisplayName
          showingRenameAlert = true
        } label: {
          settingsRow(
            icon: .phone,
            iconBg: palette.accent,
            iconFg: palette.onAccent,
            title: LocaleKeys.settings.row.deviceName.tr(),
            value: appState.deviceDisplayName
          )
        }
        .listRowBackground(palette.cell)

        NavigationLink(value: MobileSettingsRoute.visibility) {
          settingsRow(
            icon: .people,
            iconBg: Color.rgbHex(0x008A79),
            title: LocaleKeys.settings.row.visibility.tr(),
            value: appState.persistentVisibilitySummary
          )
        }
        .listRowBackground(palette.cell)

        Button {
          PlatformClipboard.copy(appState.localFingerprint)
          appState.showToast(LocaleKeys.toast.fingerprintCopied.tr(), icon: .key)
        } label: {
          settingsRow(
            icon: .key,
            iconBg: Color.rgbHex(0x64748B),
            title: LocaleKeys.settings.row.fingerprint.tr(),
            value: String(appState.localFingerprint.prefix(11))
          )
        }
        .listRowBackground(palette.cell)
      } header: {
        sectionHeader(LocaleKeys.settings.section.identity.tr())
      }

      // Group 2: Multi-Protocol Interop & Trust
      Section {
        NavigationLink(value: MobileSettingsRoute.protocols) {
          settingsRow(
            icon: .proximity,
            iconBg: Color.rgbHex(0x2563EB),
            title: LocaleKeys.settings.row.protocols.tr(),
            value: enabledAdaptersSummary
          )
        }
        .listRowBackground(palette.cell)

        NavigationLink(value: MobileSettingsRoute.trustedDevices) {
          settingsRow(
            icon: .shieldCheck,
            iconBg: palette.success,
            title: LocaleKeys.settings.row.trustedDevices.tr(),
            value: trustedCountSummary
          )
        }
        .listRowBackground(palette.cell)
      } header: {
        sectionHeader(LocaleKeys.settings.section.protocols.tr())
      }

      // Group 3: Appearance & Transfer Storage
      Section {
        NavigationLink(value: MobileSettingsRoute.appearance) {
          settingsRow(
            icon: .colorFilled,
            iconBg: Color.rgbHex(0xD97706),
            title: LocaleKeys.settings.row.appearance.tr(),
            value:
              "\(appLocale.displayName(for: appLocale.languageCode)) · \(appState.themeFamily.title)"
          )
        }
        .listRowBackground(palette.cell)

        NavigationLink(value: MobileSettingsRoute.transferStorage) {
          settingsRow(
            icon: .storageFilled,
            iconBg: Color.rgbHex(0x0D9488),
            title: LocaleKeys.settings.row.transferStorage.tr(),
            value: appState.conflictPolicy.displayName
          )
        }
        .listRowBackground(palette.cell)
      } header: {
        sectionHeader(LocaleKeys.settings.section.preferences.tr())
      }

      // Group 4: Support
      Section {
        NavigationLink(value: MobileSettingsRoute.recentFiles) {
          settingsRow(
            icon: .folder,
            iconBg: Color.rgbHex(0x4F46E5),
            title: LocaleKeys.settings.row.recentFiles.tr(),
            value: LocaleKeys.settings.row.recentValue.tr(appState.transferHistory.count)
          )
        }
        .listRowBackground(palette.cell)

        NavigationLink(value: MobileSettingsRoute.about) {
          settingsRow(
            icon: .infoFilled,
            iconBg: Color.rgbHex(0x2563EB),
            title: LocaleKeys.settings.row.about.tr(),
            value: "v\(SampleData.appVersion)"
          )
        }
        .listRowBackground(palette.cell)
      } header: {
        sectionHeader(LocaleKeys.settings.section.support.tr())
      } footer: {
        Text(LocaleKeys.about.privacy.localDetail.tr())
          .font(.footnote)
          .foregroundColor(palette.fgMuted)
          .padding(.top, 4)
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    #if os(iOS)
      .listSectionSpacing(10)
      .contentMargins(.top, 6, for: .scrollContent)
      .environment(\.defaultMinListHeaderHeight, 22)
    #endif
    .navigationTitle(LocaleKeys.settings.title.tr())
    .toolbarTitleDisplayMode(.inline)
    .alert(LocaleKeys.send.rename.title.tr(), isPresented: $showingRenameAlert) {
      TextField(LocaleKeys.send.rename.placeholder.tr(), text: $renameDraft)
      Button(LocaleKeys.common.save.tr()) {
        let trimmed = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
          appState.deviceDisplayName = trimmed
          appState.showToast(LocaleKeys.toast.deviceRenamed.tr())
        }
      }
      Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
    } message: {
      Text(LocaleKeys.send.rename.message.tr())
    }
  }

  private func sectionHeader(_ title: String) -> some View {
    Text(title)
      .font(.footnote.weight(.medium))
      .foregroundColor(palette.fgMuted)
      .textCase(nil)
  }

  private func settingsRow(
    icon: MobileSymbol,
    iconBg: Color,
    iconFg: Color = .white,
    title: String,
    value: String? = nil
  ) -> some View {
    HStack(spacing: 12) {
      MobileSettingsIconBadge(icon: icon, background: iconBg, foreground: iconFg)
      Text(title)
        .foregroundColor(palette.fg)
      Spacer(minLength: 8)
      if let value, !value.isEmpty {
        Text(value)
          .font(.subheadline)
          .foregroundColor(palette.fgMuted)
          .lineLimit(1)
      }
    }
  }
}
