import SwiftUI

/// High-priority incoming transfer confirmation sheet (`specs/clients/mobile.md` §7.2).
public struct IncomingOfferSheet: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  public let offer: MockIncomingOffer

  @State private var verificationConfirmed = false
  @State private var conflictOverride: ConflictPolicy
  @State private var showingBlockConfirm = false

  public init(offer: MockIncomingOffer) {
    self.offer = offer
    self._conflictOverride = State(initialValue: .autoRename)
  }

  private var requiresVerification: Bool {
    guard let code = offer.verificationCode else { return false }
    return !code.isEmpty
  }

  private var canAccept: Bool {
    !requiresVerification || verificationConfirmed
  }

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          // Sender summary card
          MobileConcentricCard {
            VStack(alignment: .leading, spacing: 12) {
              HStack(spacing: 12) {
                Circle()
                  .fill(palette.accentSurface)
                  .frame(width: 46, height: 46)
                  .overlay {
                    MobileIcon(offer.senderFormFactor.symbol, size: 20)
                      .foregroundColor(palette.accentText)
                  }

                VStack(alignment: .leading, spacing: 3) {
                  Text(offer.senderName)
                    .font(.body.weight(.semibold))
                    .foregroundColor(palette.fg)

                  HStack(spacing: 6) {
                    MobileProtocolBadge(offer.protocolKind)
                    MobileStatusPill(
                      offer.channel.displayName,
                      foreground: palette.fgSecondary,
                      background: palette.fill
                    )
                    if offer.protocolKind == .dazzdrop {
                      MobileStatusPill(
                        offer.trustLevel.displayName,
                        foreground: offer.trustLevel == .trusted
                          ? palette.successFg : palette.fgMuted,
                        background: offer.trustLevel == .trusted
                          ? palette.successSurface : palette.fill
                      )
                    }
                  }
                }

                Spacer()
              }

              if offer.protocolKind.isThirdParty {
                Text(LocaleKeys.receive.offer.thirdPartyHint.tr())
                  .font(.caption)
                  .foregroundColor(palette.fgMuted)
              }

              Divider()

              ForEach(offer.items) { item in
                HStack(spacing: 10) {
                  MobileIcon(item.symbol, size: 15)
                    .foregroundColor(Color.rgbHex(item.tintHex))
                    .frame(width: 30, height: 30)
                    .background(
                      Color.rgbHex(item.tintHex, alpha: 0.14),
                      in: RoundedRectangle(cornerRadius: 8, style: .continuous))

                  VStack(alignment: .leading, spacing: 1) {
                    Text(item.name)
                      .font(.subheadline.weight(.medium))
                      .foregroundColor(palette.fg)
                    Text(item.subtitle)
                      .font(.caption2)
                      .foregroundColor(palette.fgMuted)
                  }

                  Spacer()

                  Text(item.sizeDisplay)
                    .font(.caption)
                    .foregroundColor(palette.fgMuted)
                }
              }

              HStack {
                Text(LocaleKeys.offer.totalItems.tr(offer.items.count))
                  .font(.caption)
                  .foregroundColor(palette.fgMuted)
                Spacer()
                Text(MobileFormatters.byteCount(offer.totalBytes))
                  .font(.caption.weight(.semibold))
                  .foregroundColor(palette.fg)
              }
            }
            .padding(16)
          }

          // Optional short verification code (`quick_share`)
          if let code = offer.verificationCode, !code.isEmpty {
            MobileConcentricCard(backgroundColor: palette.warnSurface) {
              VStack(alignment: .leading, spacing: 10) {
                HStack {
                  Text(LocaleKeys.receive.offer.shortCode.tr())
                    .font(.subheadline.weight(.semibold))
                    .foregroundColor(palette.warnFg)
                  Spacer()
                  Text(code)
                    .font(.title2.weight(.bold).monospacedDigit())
                    .tracking(4)
                    .foregroundColor(palette.fg)
                }

                Button {
                  verificationConfirmed.toggle()
                } label: {
                  HStack(spacing: 8) {
                    MobileIcon(verificationConfirmed ? .checkmarkCircleFilled : .circle, size: 20)
                      .foregroundColor(verificationConfirmed ? palette.accentText : palette.fgMuted)
                    Text(LocaleKeys.receive.offer.verifyCheckbox.tr())
                      .font(.footnote.weight(.medium))
                      .foregroundColor(palette.fg)
                    Spacer()
                  }
                }
                .buttonStyle(.plain)
              }
              .padding(16)
            }
          }

          // Single-transfer conflict override
          MobileConcentricCard {
            VStack(alignment: .leading, spacing: 10) {
              Text(LocaleKeys.offer.conflictHeader.tr())
                .font(.caption.weight(.semibold))
                .foregroundColor(palette.fgMuted)
              Picker(LocaleKeys.offer.conflictHeader.tr(), selection: $conflictOverride) {
                ForEach(ConflictPolicy.allCases) { policy in
                  Text(policy.displayName).tag(policy)
                }
              }
              .pickerStyle(.segmented)
            }
            .padding(16)
          }

          // Action buttons
          HStack(spacing: 12) {
            Button {
              appState.rejectIncomingOffer(offer)
              dismiss()
            } label: {
              Text(LocaleKeys.common.reject.tr())
                .font(.body.weight(.semibold))
                .foregroundColor(palette.fg)
                .frame(maxWidth: .infinity, minHeight: 48)
                .background(palette.fill, in: Capsule())
            }
            .buttonStyle(.plain)

            Button {
              appState.acceptIncomingOffer(
                offer,
                conflictOverride: conflictOverride,
                verificationConfirmed: canAccept
              )
              dismiss()
            } label: {
              Text(
                requiresVerification
                  ? LocaleKeys.receive.offer.verifyAndAccept.tr() : LocaleKeys.common.accept.tr()
              )
              .font(.body.weight(.semibold))
              .foregroundColor(canAccept ? palette.onAccent : palette.fgMuted)
              .frame(maxWidth: .infinity, minHeight: 48)
              .background(canAccept ? palette.accent : palette.fillStrong, in: Capsule())
            }
            .buttonStyle(.plain)
            .disabled(!canAccept)
          }

          // Quick block strictly scoped to native DazzDrop peers (`specs/clients/mobile.md` §7.2)
          if offer.protocolKind == .dazzdrop && offer.senderFormFactor != .web {
            Button(role: .destructive) {
              showingBlockConfirm = true
            } label: {
              Text(LocaleKeys.offer.blockSender.tr())
                .font(.footnote.weight(.medium))
                .foregroundColor(palette.dangerFg)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
            }
            .buttonStyle(.plain)
          }
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle(LocaleKeys.offer.title.tr())
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton { dismiss() }
        }
      }
      .onAppear {
        conflictOverride = appState.conflictPolicy
      }
      .confirmationDialog(
        LocaleKeys.trusted.blockDialog.message.tr(offer.senderName),
        isPresented: $showingBlockConfirm,
        titleVisibility: .visible
      ) {
        Button(LocaleKeys.trusted.blockDialog.confirm.tr(), role: .destructive) {
          appState.setTrustLevel(peerId: offer.peerId, level: .blocked)
          dismiss()
        }
        Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
      }
    }
    .mobileSheetDetents(isLarge: false)
  }
}
