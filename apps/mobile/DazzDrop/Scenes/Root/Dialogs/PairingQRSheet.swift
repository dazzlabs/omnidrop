import SwiftUI

/// DazzDrop QR pairing sheet: show my pairing QR, scan/enter pairing code, and confirm SAS verification.
public struct PairingQRSheet: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  private enum Tab: String, CaseIterable, Identifiable {
    case myQR
    case join

    var id: String { rawValue }
    var title: String {
      switch self {
      case .myQR: LocaleKeys.pairing.tab.myQr.tr()
      case .join: LocaleKeys.pairing.tab.join.tr()
      }
    }
  }

  @State private var selectedTab: Tab = .myQR
  @State private var pairingInput = ""

  private let mockInviteCode = "DD-739-412"

  public init() {}

  private var activeInviteCode: String {
    if appState.isUsingRuntime {
      return appState.activePairingInvitation?.pairingCode ?? "···"
    }
    return mockInviteCode
  }

  private var activeInvitePayload: String {
    if appState.isUsingRuntime {
      return appState.activePairingInvitation?.qrPayload ?? ""
    }
    return
      "dazzdrop://pair?code=\(mockInviteCode)&fp=\(appState.localFingerprint.replacingOccurrences(of: " ", with: ""))"
  }

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(spacing: 18) {
          if let challenge = appState.activePairingChallenge {
            sasVerificationCard(challenge)
          } else {
            Picker(LocaleKeys.pairing.methodLabel.tr(), selection: $selectedTab) {
              ForEach(Tab.allCases) { tab in
                Text(tab.title).tag(tab)
              }
            }
            .pickerStyle(.segmented)

            if selectedTab == .myQR {
              myQRView
            } else {
              joinPairingView
            }
          }
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle(LocaleKeys.pairing.title.tr())
      .toolbarTitleDisplayMode(.inline)
      .task {
        if appState.isUsingRuntime && appState.activePairingInvitation == nil
          && appState.activePairingChallenge == nil
        {
          await appState.createPairingInvitation()
        }
      }
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton {
            appState.activePairingChallenge = nil
            appState.showingPairingSheet = false
            dismiss()
          }
        }
      }
    }
    .mobileSheetDetents(isLarge: false)
  }

  private var myQRView: some View {
    MobileConcentricCard {
      VStack(spacing: 16) {
        if !activeInvitePayload.isEmpty,
          let qr = PlatformQRCode.makeImage(from: activeInvitePayload)
        {
          qr
            .interpolation(.none)
            .resizable()
            .scaledToFit()
            .frame(width: 184, height: 184)
            .padding(12)
            .background(Color.white, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        } else {
          RoundedRectangle(cornerRadius: 16, style: .continuous)
            .fill(palette.fill)
            .frame(width: 184, height: 184)
            .overlay {
              if appState.isUsingRuntime && appState.activePairingInvitation == nil {
                ProgressView()
              } else {
                MobileIcon(.qrCode, size: 54)
                  .foregroundColor(palette.fg)
              }
            }
        }

        VStack(spacing: 4) {
          Text(activeInviteCode)
            .font(.title3.weight(.bold).monospacedDigit())
            .tracking(2)
            .foregroundColor(palette.fg)

          Text(LocaleKeys.pairing.valid5m.tr(appState.deviceDisplayName))
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }

        Button {
          PlatformClipboard.copy(activeInviteCode)
          appState.showToast(LocaleKeys.toast.pairingCodeCopied.tr(), icon: .copy)
        } label: {
          HStack(spacing: 6) {
            MobileIcon(.copy, size: 14)
            Text(LocaleKeys.pairing.copyCode.tr())
              .font(.footnote.weight(.semibold))
          }
          .frame(maxWidth: .infinity)
        }
        .mobileGlassButtonStyle(prominent: false)
      }
      .padding(20)
    }
  }

  private var joinPairingView: some View {
    VStack(spacing: 14) {
      MobileConcentricCard {
        VStack(alignment: .leading, spacing: 12) {
          Text(LocaleKeys.pairing.join.prompt.tr())
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.fg)

          TextField(LocaleKeys.pairing.join.placeholder.tr(), text: $pairingInput)
            .textFieldStyle(.roundedBorder)
            .mobileNoAutocapitalization()

          Text(LocaleKeys.pairing.join.note.tr())
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }
        .padding(16)
      }

      Button {
        let code =
          appState.isUsingRuntime
          ? pairingInput : (pairingInput.isEmpty ? mockInviteCode : pairingInput)
        appState.startMockPairing(codeOrPayload: code)
      } label: {
        Text(LocaleKeys.pairing.join.start.tr())
          .font(.body.weight(.semibold))
          .foregroundColor(palette.onAccent)
          .frame(maxWidth: .infinity, minHeight: 48)
          .background(palette.accent, in: Capsule())
      }
      .buttonStyle(.plain)
    }
  }

  private func sasVerificationCard(_ challenge: MockPairingChallenge) -> some View {
    VStack(spacing: 16) {
      MobileConcentricCard {
        VStack(spacing: 14) {
          Circle()
            .fill(palette.accentSurface)
            .frame(width: 52, height: 52)
            .overlay {
              MobileIcon(challenge.formFactor.symbol, size: 22)
                .foregroundColor(palette.accentText)
            }

          VStack(spacing: 4) {
            Text(LocaleKeys.pairing.sas.title.tr())
              .font(.headline.weight(.bold))
              .foregroundColor(palette.fg)
            Text(LocaleKeys.pairing.sas.subtitle.tr(challenge.peerName))
              .font(.footnote)
              .foregroundColor(palette.fgMuted)
              .multilineTextAlignment(.center)
          }

          Text(challenge.sasCode)
            .font(.largeTitle.weight(.bold).monospacedDigit())
            .tracking(4)
            .foregroundColor(palette.accentText)
            .padding(.horizontal, 24)
            .padding(.vertical, 12)
            .background(
              palette.accentSurface, in: RoundedRectangle(cornerRadius: 16, style: .continuous))

          VStack(alignment: .leading, spacing: 6) {
            Text(LocaleKeys.pairing.sas.peerFp.tr(challenge.peerFingerprint))
              .font(.caption2.monospaced())
              .foregroundColor(palette.fgMuted)
            Text(LocaleKeys.pairing.sas.localFp.tr(challenge.localFingerprint))
              .font(.caption2.monospaced())
              .foregroundColor(palette.fgMuted)
          }
          .frame(maxWidth: .infinity, alignment: .leading)
          .padding(12)
          .background(palette.inset, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        }
        .padding(18)
      }

      HStack(spacing: 12) {
        Button {
          appState.rejectPairing()
        } label: {
          Text(LocaleKeys.pairing.sas.mismatch.tr())
            .font(.body.weight(.semibold))
            .foregroundColor(palette.fg)
            .frame(maxWidth: .infinity, minHeight: 48)
            .background(palette.fill, in: Capsule())
        }
        .buttonStyle(.plain)

        Button {
          appState.confirmPairing(challenge)
          dismiss()
        } label: {
          Text(LocaleKeys.pairing.sas.confirm.tr())
            .font(.body.weight(.semibold))
            .foregroundColor(palette.onAccent)
            .frame(maxWidth: .infinity, minHeight: 48)
            .background(palette.accent, in: Capsule())
        }
        .buttonStyle(.plain)
      }
    }
  }
}
