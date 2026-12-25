import SwiftUI

/// Multi-protocol adapter management (`specs/clients/mobile.md` §3.1):
/// DazzDrop is always enabled; third-party adapters can be toggled and LocalSend supports PIN setup.
public struct ProtocolsSettingsView: View {
  @EnvironmentObject private var appState: AppState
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
                    "核心协议 · 始终启用",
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
          Text("核心协议")
        }
      }

      Section {
        ForEach(thirdPartyAdapters) { adapter in
          thirdPartyRow(adapter)
            .listRowBackground(palette.cell)
        }
      } header: {
        Text("第三方互通协议")
      } footer: {
        Text("第三方互通协议入站传输一律强制人工确认，不会写入持久化信任列表，也不会在失败时静默降级切换协议。")
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    .navigationTitle("互通协议")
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
            Text("接收验证码保护")
              .font(.subheadline)
              .foregroundColor(palette.fg)
            Spacer()
            Text(adapter.requirePin ? (adapter.pinConfigured ? "已开启" : "需设置") : "已关闭")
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
