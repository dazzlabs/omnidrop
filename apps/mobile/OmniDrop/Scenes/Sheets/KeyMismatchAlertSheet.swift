import SwiftUI

/// Non-dismissible security block alert for OmniDrop pinned key mismatches (`specs/clients/mobile.md` §6.1).
public struct KeyMismatchAlertSheet: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette

  public let alert: MockKeyMismatchAlert
  @State private var showingResetConfirmation = false

  public init(alert: MockKeyMismatchAlert) {
    self.alert = alert
  }

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 18) {
          MobileConcentricCard(backgroundColor: palette.dangerSurface) {
            VStack(alignment: .leading, spacing: 10) {
              HStack(spacing: 10) {
                MobileIcon(.shieldWarning, size: 24)
                  .foregroundColor(palette.dangerFg)
                Text("设备身份密钥已变更")
                  .font(.headline.weight(.bold))
                  .foregroundColor(palette.dangerFg)
              }

              Text(
                "已自动中止与「\(alert.displayName)」的本次连接，且不会静默回退至其他通道或第三方协议。若对方近期未重装应用，可能存在中间人伪冒风险。"
              )
              .font(.footnote)
              .foregroundColor(palette.fg)
              .fixedSize(horizontal: false, vertical: true)
            }
            .padding(16)
          }

          MobileConcentricCard {
            VStack(alignment: .leading, spacing: 14) {
              fingerprintRow(
                label: "此前已钉扎指纹",
                value: alert.pinnedFingerprint,
                accent: palette.fgSecondary
              )
              Divider()
              fingerprintRow(
                label: "本次观测到的新指纹",
                value: alert.observedFingerprint,
                accent: palette.dangerFg
              )
            }
            .padding(16)
          }

          Button {
            appState.activeKeyMismatch = nil
          } label: {
            Text("保持阻断并关闭")
              .font(.body.weight(.semibold))
              .foregroundColor(palette.onAccent)
              .frame(maxWidth: .infinity, minHeight: 50)
              .background(palette.accent, in: Capsule())
          }
          .buttonStyle(.plain)

          Button(role: .destructive) {
            showingResetConfirmation = true
          } label: {
            Text("我已确认对方重装应用，重新绑定新密钥")
              .font(.footnote.weight(.semibold))
              .foregroundColor(palette.dangerFg)
              .frame(maxWidth: .infinity)
              .padding(.vertical, 10)
          }
          .buttonStyle(.plain)
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle("安全警告")
      .toolbarTitleDisplayMode(.inline)
      .mobileInteractiveDismissDisabled(true)
      .confirmationDialog(
        "请当面或通过其他可信渠道核对「\(self.alert.displayName)」的新指纹完全一致后再重绑。",
        isPresented: $showingResetConfirmation,
        titleVisibility: .visible
      ) {
        Button("确认重绑新密钥", role: .destructive) {
          appState.resetKeyPinning(for: alert)
        }
        Button("取消", role: .cancel) {}
      }
    }
    .mobileSheetDetents(isLarge: false)
  }

  private func fingerprintRow(label: String, value: String, accent: Color) -> some View {
    VStack(alignment: .leading, spacing: 5) {
      Text(label)
        .font(.caption.weight(.semibold))
        .foregroundColor(palette.fgMuted)
      Text(value)
        .font(.subheadline.weight(.semibold).monospaced())
        .foregroundColor(accent)
        .textSelection(.enabled)
    }
  }
}
