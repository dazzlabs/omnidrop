import SwiftUI

/// App information and privacy/security highlights, with hidden 10-tap Developer Tools entry.
public struct AboutSettingsView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.mobilePalette) private var palette

  @StateObject private var versionCopyFeedback = TransientFeedback<Bool>()
  @State private var versionTapCount = 0
  @State private var lastVersionTap: Date?
  @State private var showingDevTools = false

  public init() {}

  public var body: some View {
    List {
      Section {
        VStack(spacing: 10) {
          MobileSettingsIconBadge(
            icon: .shieldCheck,
            background: palette.accent,
            foreground: palette.onAccent,
            size: 54
          )
          Text(LocaleKeys.app.name.tr())
            .font(.title3.weight(.bold))
            .foregroundColor(palette.fg)
          Text(LocaleKeys.app.tagline.tr())
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 14)
        .listRowBackground(Color.clear)
      }

      Section {
        Button(action: handleVersionTap) {
          HStack(spacing: 12) {
            MobileSettingsIconBadge(icon: .infoFilled, background: palette.fgTertiary)
            Text(LocaleKeys.about.version.tr())
              .foregroundColor(palette.fg)
            Spacer()
            Text(
              versionCopyFeedback.active == true
                ? LocaleKeys.common.copied.tr()
                : "\(SampleData.appVersion) (\(SampleData.buildNumber))"
            )
            .foregroundColor(palette.fgMuted)
          }
        }
        .listRowBackground(palette.cell)
      }

      Section(LocaleKeys.about.section.privacy.tr()) {
        infoRow(
          title: LocaleKeys.about.privacy.localTitle.tr(),
          detail: LocaleKeys.about.privacy.localDetail.tr()
        )
        infoRow(
          title: LocaleKeys.about.privacy.relayTitle.tr(),
          detail: LocaleKeys.about.privacy.relayDetail.tr()
        )
        infoRow(
          title: LocaleKeys.about.privacy.interopTitle.tr(),
          detail: LocaleKeys.about.privacy.interopDetail.tr()
        )
      }

      Section {
        EmptyView()
      } footer: {
        Text("\(LocaleKeys.app.name.tr()) \(SampleData.appVersion) (\(SampleData.buildNumber))")
          .font(.caption)
          .foregroundColor(palette.fgMuted)
          .frame(maxWidth: .infinity, alignment: .center)
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    .navigationTitle(LocaleKeys.about.title.tr())
    .toolbarTitleDisplayMode(.inline)
    .sheet(isPresented: $showingDevTools) {
      DeveloperToolsSheetView()
        .environment(\.mobilePalette, palette)
    }
    .onDisappear {
      versionCopyFeedback.clear()
    }
  }

  private func infoRow(title: String, detail: String) -> some View {
    VStack(alignment: .leading, spacing: 3) {
      Text(title)
        .font(.subheadline.weight(.semibold))
        .foregroundColor(palette.fg)
      Text(detail)
        .font(.caption)
        .foregroundColor(palette.fgMuted)
        .fixedSize(horizontal: false, vertical: true)
    }
    .padding(.vertical, 4)
    .listRowBackground(palette.cell)
  }

  private func handleVersionTap() {
    let now = Date()
    if let last = lastVersionTap, now.timeIntervalSince(last) <= 2.0 {
      versionTapCount += 1
    } else {
      versionTapCount = 1
    }
    lastVersionTap = now

    if versionTapCount >= 10 {
      versionTapCount = 0
      lastVersionTap = nil
      showingDevTools = true
      return
    }

    PlatformClipboard.copy(SampleData.appVersion)
    versionCopyFeedback.trigger(true)
  }
}
