import SwiftUI

/// Multi-protocol adapter management (`specs/clients/mobile.md` §3.1):
/// DazzDrop is always enabled; third-party adapters can be toggled and LocalSend supports PIN setup.
public struct ProtocolsSettingsView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.mobilePalette) private var palette

  @State private var showingPinConfigSheet = false

  public init() {}

  private var dazzdropAdapter: MockAdapterState? {
    appState.adapter(for: .dazzdrop)
  }

  private var thirdPartyAdapters: [MockAdapterState] {
    appState.adapters.filter { $0.protocolKind.isThirdParty }
  }

  public var body: some View {
    List {
      if let core = dazzdropAdapter {
        Section {
          VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 12) {
              MobileSettingsIconBadge(
                icon: .shieldCheck,
                background: palette.accent,
                foreground: palette.onAccent
              )

              VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                  Text(core.protocolKind.displayName)
                    .font(.body.weight(.semibold))
                    .foregroundColor(palette.fg)
                  MobileStatusPill(
                    LocaleKeys.protocolsSettings.coreBadge.tr(),
                    foreground: palette.accentText,
                    background: palette.accentSurface
                  )
                }
                Text(core.statusSummary)
                  .font(.caption)
                  .foregroundColor(palette.successFg)
              }

              Spacer()
            }

            Text(core.protocolKind.subtitle)
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          }
          .padding(.vertical, 4)
          .listRowBackground(palette.cell)
        } header: {
          Text(LocaleKeys.protocolsSettings.coreHeader.tr())
        }
      }

      Section {
        ForEach(thirdPartyAdapters) { adapter in
          thirdPartyRow(adapter)
            .listRowBackground(palette.cell)
        }
      } header: {
        Text(LocaleKeys.protocolsSettings.thirdPartyHeader.tr())
      } footer: {
        Text(LocaleKeys.protocolsSettings.thirdPartyFooter.tr())
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    .navigationTitle(LocaleKeys.protocolsSettings.title.tr())
    .toolbarTitleDisplayMode(.inline)
    .sheet(isPresented: $showingPinConfigSheet) {
      PinPromptSheet(mode: .configureLocalSend)
        .environment(\.mobilePalette, palette)
    }
  }

  private func thirdPartyRow(_ adapter: MockAdapterState) -> some View {
    let brand = ProtocolBrand.brand(for: adapter.protocolKind, palette: palette)
    return VStack(alignment: .leading, spacing: 10) {
      Toggle(
        isOn: Binding(
          get: { adapter.enabled },
          set: { appState.setAdapterEnabled(adapter.protocolKind, enabled: $0) }
        )
      ) {
        HStack(spacing: 12) {
          MobileSettingsIconBadge(
            icon: icon(for: adapter.protocolKind),
            background: brand.badgeColor
          )

          VStack(alignment: .leading, spacing: 2) {
            Text(adapter.protocolKind.displayName)
              .font(.body.weight(.semibold))
              .foregroundColor(palette.fg)
            Text(adapter.statusSummary)
              .font(.caption)
              .foregroundColor(adapter.enabled ? palette.successFg : palette.fgMuted)
          }
        }
      }
      .tint(palette.accent)
      .disabled(adapter.status == .unsupported)

      Text(adapter.protocolKind.subtitle)
        .font(.caption)
        .foregroundColor(palette.fgMuted)

      if adapter.supportsPinVerification && adapter.enabled {
        Divider()
        Button {
          showingPinConfigSheet = true
        } label: {
          HStack {
            MobileIcon(.lock, size: 14)
              .foregroundColor(palette.fgSecondary)
            Text(LocaleKeys.protocolsSettings.pinProtection.tr())
              .font(.subheadline)
              .foregroundColor(palette.fg)
            Spacer()
            Text(
              adapter.requirePin
                ? (adapter.pinConfigured
                  ? LocaleKeys.common.enabled.tr() : LocaleKeys.common.needsSetup.tr())
                : LocaleKeys.common.disabled.tr()
            )
            .font(.caption)
            .foregroundColor(adapter.requirePin ? palette.accentText : palette.fgMuted)
            MobileIcon(.chevronRight, size: 12)
              .foregroundColor(palette.fgFaint)
          }
        }
        .buttonStyle(.plain)
      }
    }
    .padding(.vertical, 4)
  }

  private func icon(for kind: ProtocolKind) -> MobileSymbol {
    switch kind {
    case .dazzdrop: .shieldCheck
    case .localsend: .wifi
    case .quickShare: .proximity
    case .airdrop: .interopDevices
    }
  }
}
