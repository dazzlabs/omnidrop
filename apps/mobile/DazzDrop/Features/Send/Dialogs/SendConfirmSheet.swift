import SwiftUI

/// Per-transfer protocol selection & capability precheck confirmation sheet.
public struct SendConfirmSheet: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject private var appLocale = AppLocale.shared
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
                  MobileIcon(peer.formFactor.symbol, size: 22)
                    .foregroundColor(palette.accentText)
                }

              VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                  Text(peer.displayName)
                    .font(.body.weight(.semibold))
                    .foregroundColor(palette.fg)
                  if peer.supportsDazzDrop && peer.trustLevel == .trusted {
                    MobileStatusPill(
                      LocaleKeys.sendConfirm.trustedPill.tr(),
                      icon: .shieldCheck,
                      foreground: palette.successFg,
                      background: palette.successSurface
                    )
                  }
                }
                Text(
                  LocaleKeys.sendConfirm.summary.tr(
                    peer.distanceHint,
                    appState.stagedItems.count,
                    MobileFormatters.byteCount(appState.stagedTotalBytes)
                  )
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
            MobileSectionHeader(
              LocaleKeys.sendConfirm.protocolHeader.tr(),
              trailing: LocaleKeys.sendConfirm.protocolHint.tr()
            )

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
                  Text(LocaleKeys.sendConfirm.switchTo.tr(suggested.displayName))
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
            Text(LocaleKeys.sendConfirm.thirdPartyNote.tr())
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
                ? LocaleKeys.sendConfirm.enterPinAndSend.tr()
                : LocaleKeys.sendConfirm.sendVia.tr(selectedProtocol.displayName)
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
      .navigationTitle(LocaleKeys.sendConfirm.title.tr())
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
              MobileStatusPill(
                LocaleKeys.sendConfirm.preferredPill.tr(),
                foreground: brand.foreground,
                background: brand.background
              )
            }
          }

          Text(
            check.isAllowed
              ? proto.subtitle : (check.reason ?? LocaleKeys.sendConfirm.unavailable.tr())
          )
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
