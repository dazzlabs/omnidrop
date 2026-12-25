import SwiftUI

/// Per-transfer protocol selection & capability precheck confirmation sheet.
public struct SendConfirmSheet: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  public let peer: MockNearbyDevice
  @State private var selectedProtocol: ProtocolKind

  public init(peer: MockNearbyDevice) {
    self.peer = peer
    self._selectedProtocol = State(initialValue: peer.preferredProtocol)
  }

  private var precheck: SendPrecheckOutcome {
    appState.precheckSend(items: appState.stagedItems, to: peer, via: selectedProtocol)
  }

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          // Peer Summary Card
          MobileConcentricCard {
            HStack(spacing: 14) {
              Circle()
                .fill(palette.accentSurface)
                .frame(width: 48, height: 48)
                .overlay {
                  MobileIcon(peer.formFactor.symbol, size: 22, weight: .semibold)
                    .foregroundColor(palette.accentText)
                }

              VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                  Text(peer.displayName)
                    .font(.body.weight(.semibold))
                    .foregroundColor(palette.fg)
                  if peer.supportsOmniDrop && peer.trustLevel == .trusted {
                    MobileStatusPill(
                      "已信任",
                      icon: .shieldCheck,
                      foreground: palette.successFg,
                      background: palette.successSurface
                    )
                  }
                }
                Text(
                  "\(peer.distanceHint) · 待发 \(appState.stagedItems.count) 项（\(MobileFormatters.byteCount(appState.stagedTotalBytes))）"
                )
                .font(.caption)
                .foregroundColor(palette.fgMuted)
              }

              Spacer()
            }
            .padding(16)
          }

          // Protocol Selector
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader("选择本次传输协议", trailing: "默认优先 OmniDrop")

            MobileConcentricCard {
              VStack(spacing: 0) {
                ForEach(Array(peer.orderedProtocols.enumerated()), id: \.element) { idx, proto in
                  protocolRow(proto)
                  if idx < peer.orderedProtocols.count - 1 {
                    Divider().padding(.leading, 52)
                  }
                }
              }
            }
          }

          // Capability precheck warning if blocked
          if !precheck.isAllowed, let reason = precheck.reason {
            VStack(alignment: .leading, spacing: 10) {
              HStack(alignment: .top, spacing: 8) {
                MobileIcon(.warningFilled, size: 16)
                  .foregroundColor(palette.warnFg)
                Text(reason)
                  .font(.footnote)
                  .foregroundColor(palette.warnFg)
                  .fixedSize(horizontal: false, vertical: true)
              }

              if let suggested = precheck.suggestedProtocol {
                Button {
                  selectedProtocol = suggested
                } label: {
                  Text("一键切换为 \(suggested.displayName)")
                    .font(.footnote.weight(.semibold))
                    .foregroundColor(palette.onAccent)
                    .padding(.horizontal, 16)
                    .padding(.vertical, 8)
                    .background(palette.accent, in: Capsule())
                }
                .buttonStyle(.plain)
              }
            }
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
              palette.warnSurface, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
          }

          if selectedProtocol.isThirdParty {
            Text("第三方互通协议发送需要对方手动确认，且不参与 OmniDrop 持久化信任。")
              .font(.caption)
              .foregroundColor(palette.fgMuted)
              .padding(.horizontal, 6)
          }

          Button {
            dismiss()
            appState.startMockSend(to: peer, protocolKind: selectedProtocol)
          } label: {
            Text(
              selectedProtocol == .localsend && peer.requiresPin
                ? "输入验证码并发送" : "通过 \(selectedProtocol.displayName) 发送"
            )
            .font(.body.weight(.semibold))
            .foregroundColor(precheck.isAllowed ? palette.onAccent : palette.fgMuted)
            .frame(maxWidth: .infinity, minHeight: 50)
            .background(precheck.isAllowed ? palette.accent : palette.fillStrong, in: Capsule())
          }
          .buttonStyle(.plain)
          .disabled(!precheck.isAllowed)
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle("发送确认")
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton { dismiss() }
        }
      }
    }
    .mobileSheetDetents(isLarge: false)
  }

  private func protocolRow(_ proto: ProtocolKind) -> some View {
    let check = appState.precheckSend(items: appState.stagedItems, to: peer, via: proto)
    let isSelected = selectedProtocol == proto
    let brand = ProtocolBrand.brand(for: proto, palette: palette)

    return Button {
      selectedProtocol = proto
    } label: {
      HStack(spacing: 12) {
        MobileIcon(isSelected ? .checkmarkCircleFilled : .circle, size: 21)
          .foregroundColor(isSelected ? palette.accentText : palette.fgFaint)

        VStack(alignment: .leading, spacing: 2) {
          HStack(spacing: 6) {
            Text(proto.displayName)
              .font(.subheadline.weight(.semibold))
              .foregroundColor(check.isAllowed ? palette.fg : palette.fgMuted)

            if proto == peer.preferredProtocol {
              MobileStatusPill("首选", foreground: brand.foreground, background: brand.background)
            }
          }

          Text(check.isAllowed ? proto.subtitle : (check.reason ?? "当前不可用"))
            .font(.caption)
            .foregroundColor(check.isAllowed ? palette.fgMuted : palette.warnFg)
            .lineLimit(2)
        }

        Spacer(minLength: 4)
      }
      .padding(.horizontal, 16)
      .padding(.vertical, 13)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
  }
}
