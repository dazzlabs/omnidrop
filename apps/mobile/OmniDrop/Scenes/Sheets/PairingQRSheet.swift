import SwiftUI

/// OmniDrop QR pairing sheet: show my pairing QR, scan/enter pairing code, and confirm SAS verification.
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
      case .myQR: "我的配对码"
      case .join: "输入配对码"
      }
    }
  }

  @State private var selectedTab: Tab = .myQR
  @State private var pairingInput = ""

  private let mockInviteCode = "OD-739-412"

  public init() {}

  private var mockInvitePayload: String {
    "omnidrop://pair?code=\(mockInviteCode)&fp=\(appState.localFingerprint.replacingOccurrences(of: " ", with: ""))"
  }

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(spacing: 18) {
          if let challenge = appState.activePairingChallenge {
            sasVerificationCard(challenge)
          } else {
            Picker("配对方式", selection: $selectedTab) {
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
      .navigationTitle("OmniDrop 设备配对")
      .toolbarTitleDisplayMode(.inline)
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
        if let qr = PlatformQRCode.makeImage(from: mockInvitePayload) {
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
              MobileIcon(.qrCode, size: 54)
                .foregroundColor(palette.fg)
            }
        }

        VStack(spacing: 4) {
          Text(mockInviteCode)
            .font(.title3.weight(.bold).monospacedDigit())
            .tracking(2)
            .foregroundColor(palette.fg)

          Text("\(appState.deviceDisplayName) · 有效期 5 分钟")
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }

        HStack(spacing: 10) {
          Button {
            PlatformClipboard.copy(mockInviteCode)
            appState.showToast("已复制配对短码", icon: .copy)
          } label: {
            Label("复制短码", systemImage: "doc.on.doc")
              .font(.footnote.weight(.semibold))
              .frame(maxWidth: .infinity)
          }
          .mobileGlassButtonStyle(prominent: false)

          Button {
            appState.startMockPairing(codeOrPayload: mockInviteCode)
          } label: {
            Label("模拟对方扫码", systemImage: "sparkles")
              .font(.footnote.weight(.semibold))
              .frame(maxWidth: .infinity)
          }
          .mobileGlassButtonStyle(prominent: false)
        }
      }
      .padding(20)
    }
  }

  private var joinPairingView: some View {
    VStack(spacing: 14) {
      MobileConcentricCard {
        VStack(alignment: .leading, spacing: 12) {
          Text("输入对方设备显示的 6 位配对短码或链接")
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.fg)

          TextField("例如：OD-739-412", text: $pairingInput)
            .textFieldStyle(.roundedBorder)
            .mobileNoAutocapitalization()

          Text("配对完成后将在双方本机钉扎公钥，后续支持「仅信任设备自动接收」与端到端加密中继。")
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }
        .padding(16)
      }

      Button {
        appState.startMockPairing(
          codeOrPayload: pairingInput.isEmpty ? mockInviteCode : pairingInput)
      } label: {
        Text("发起安全核验")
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
              MobileIcon(challenge.formFactor.symbol, size: 22, weight: .semibold)
                .foregroundColor(palette.accentText)
            }

          VStack(spacing: 4) {
            Text("核对安全验证码")
              .font(.headline.weight(.bold))
              .foregroundColor(palette.fg)
            Text("请确认「\(challenge.peerName)」屏幕上也显示相同数字")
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
            Text("对端指纹：\(challenge.peerFingerprint)")
              .font(.caption2.monospaced())
              .foregroundColor(palette.fgMuted)
            Text("本机指纹：\(challenge.localFingerprint)")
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
          Text("不一致 / 取消")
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
          Text("一致并信任")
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
